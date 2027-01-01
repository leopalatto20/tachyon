use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body as AxumBody;
use axum::extract::ConnectInfo;
use http::{HeaderValue, Method, Request, Response, StatusCode, Uri, header};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::client::conn::http1 as client_http1;
use hyper::server::conn::http1 as server_http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::ServerName;
use tachyon_shared::{ApiErrorCode, ApiErrorResponse};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, watch};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_util::task::TaskTracker;
use tower::ServiceExt;

use crate::http::middleware::{CacheJobClaims, CacheJobTokenError, CacheJobTokenVerifier};
use crate::services::proxy::ca::{HostAllowlist, ProxyCaService};
use crate::services::proxy::egress::{EgressError, EgressPolicy, ValidatedTarget};
use crate::services::proxy::headers::{extract_proxy_basic_token, strip_hop_by_hop_headers};
use crate::services::proxy::hooks::{
    InterceptContext, InterceptDisposition, ProxyBody, ProxyBodyError, ProxyHookChain, WiretapDirection,
    WiretapStreamMeta, empty_body, full_body, incoming_body,
};

/// Shared runtime state for the Container Ingress forward HTTPS proxy.
#[derive(Clone)]
pub struct ContainerProxyState {
    pub verifier: CacheJobTokenVerifier,
    pub ca: ProxyCaService,
    pub allowlist: HostAllowlist,
    pub egress: EgressPolicy,
    pub hooks: ProxyHookChain,
    pub upstream_tls: Option<Arc<ClientConfig>>,
}

impl ContainerProxyState {
    /// Construct production proxy state with strict egress ACL, `webpki-roots` upstream TLS
    /// verification, and default `PassThrough` L7 hook chain.
    #[must_use]
    pub fn new(verifier: CacheJobTokenVerifier, ca: ProxyCaService, allowlist: HostAllowlist) -> Self {
        let upstream_tls = match default_upstream_tls_config() {
            Ok(cfg) => Some(Arc::new(cfg)),
            Err(err) => {
                tracing::error!(error = %err, "failed to initialize upstream TLS client config");
                None
            }
        };
        Self {
            verifier,
            ca,
            allowlist,
            egress: EgressPolicy::strict(),
            hooks: ProxyHookChain::new(),
            upstream_tls,
        }
    }

    #[must_use]
    pub fn with_egress_policy(mut self, egress: EgressPolicy) -> Self {
        self.egress = egress;
        self
    }

    #[must_use]
    pub fn with_hooks(mut self, hooks: ProxyHookChain) -> Self {
        self.hooks = hooks;
        self
    }

    #[must_use]
    pub fn with_upstream_tls(mut self, upstream_tls: Arc<ClientConfig>) -> Self {
        self.upstream_tls = Some(upstream_tls);
        self
    }
}

/// Build the default upstream `rustls::ClientConfig` trusting `webpki-roots` and advertising `http/1.1` ALPN.
pub fn default_upstream_tls_config() -> Result<ClientConfig, rustls::Error> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    build_upstream_tls_config_with_roots(roots)
}

/// Build an upstream `rustls::ClientConfig` from an explicit `RootCertStore` (used in production
/// with `webpki-roots` and in integration tests with a local mock upstream CA).
pub fn build_upstream_tls_config_with_roots(roots: RootCertStore) -> Result<ClientConfig, rustls::Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Serve the multiplexed Container Ingress surface:
/// - `CONNECT` (`authority-form`) requests are dispatched to the explicit forward HTTPS proxy
///   (with `407` auth, `403` egress ACL, and selective splice vs. TLS bump).
/// - All other (`origin-form`) requests are dispatched to the Container Ingress Axum `Router`.
pub async fn serve_container_surface(
    listener: TcpListener,
    router: Router,
    proxy: ContainerProxyState,
    shutdown_tx: watch::Sender<bool>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> io::Result<()> {
    let tracker = TaskTracker::new();

    loop {
        let accepted = tokio::select! {
            biased;
            () = wait_for_shutdown(&mut shutdown_rx) => break,
            res = listener.accept() => res,
        };

        let (stream, peer_addr) = match accepted {
            Ok(conn) => conn,
            Err(err) => {
                if is_transient_accept_error(&err) {
                    tracing::warn!(error = %err, "transient accept error on Container Ingress");
                    continue;
                }
                let _ = shutdown_tx.send(true);
                return Err(err);
            }
        };

        let _ = stream.set_nodelay(true);
        let router = router.clone();
        let proxy = proxy.clone();
        let tunnel_tracker = tracker.clone();
        let mut conn_shutdown_rx = shutdown_rx.clone();
        let tunnel_shutdown_rx = shutdown_rx.clone();

        tracker.spawn(async move {
            let service = service_fn(move |req: Request<Incoming>| {
                let router = router.clone();
                let proxy = proxy.clone();
                let tunnel_tracker = tunnel_tracker.clone();
                let tunnel_shutdown_rx = tunnel_shutdown_rx.clone();
                async move {
                    let response = if req.method() == Method::CONNECT {
                        handle_connect_request(req, proxy, tunnel_tracker, tunnel_shutdown_rx).await
                    } else {
                        forward_to_origin_router(req, peer_addr, router).await
                    };
                    Ok::<_, Infallible>(response)
                }
            });

            let conn = server_http1::Builder::new()
                .preserve_header_case(false)
                .keep_alive(true)
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades();
            tokio::pin!(conn);

            tokio::select! {
                biased;
                res = conn.as_mut() => {
                    if let Err(err) = res {
                        tracing::debug!(peer = %peer_addr, error = %err, "Container Ingress HTTP connection ended");
                    }
                }
                () = wait_for_shutdown(&mut conn_shutdown_rx) => {
                    conn.as_mut().graceful_shutdown();
                    if let Err(err) = conn.await {
                        tracing::debug!(peer = %peer_addr, error = %err, "Container Ingress HTTP connection drained with error");
                    }
                }
            }
        });
    }

    tracker.close();
    tracker.wait().await;
    Ok(())
}

async fn wait_for_shutdown(shutdown_rx: &mut watch::Receiver<bool>) {
    if *shutdown_rx.borrow() {
        return;
    }
    let _ = shutdown_rx.wait_for(|shutting_down| *shutting_down).await;
}

fn is_transient_accept_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::Interrupted
    )
}

async fn forward_to_origin_router(
    req: Request<Incoming>,
    peer_addr: SocketAddr,
    router: Router,
) -> Response<ProxyBody> {
    let (mut parts, body) = req.into_parts();
    parts.extensions.insert(ConnectInfo(peer_addr));
    let axum_req = Request::from_parts(parts, AxumBody::new(body));

    match router.oneshot(axum_req).await {
        Ok(resp) => {
            let (parts, body) = resp.into_parts();
            Response::from_parts(parts, body.map_err(ProxyBodyError::Axum).boxed_unsync())
        }
        Err(never) => match never {},
    }
}

async fn handle_connect_request(
    req: Request<Incoming>,
    proxy: ContainerProxyState,
    tunnel_tracker: TaskTracker,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Response<ProxyBody> {
    let claims = match authenticate_connect(req.headers(), &proxy.verifier) {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let authority = req
        .uri()
        .authority()
        .map(|a| a.as_str().to_owned())
        .unwrap_or_else(|| req.uri().to_string());

    let target = match proxy.egress.resolve_and_validate(&authority).await {
        Ok(target) => target,
        Err(err) => {
            tracing::warn!(
                job_id = claims.job_id,
                authority = %authority,
                error = %err,
                "rejected CONNECT target"
            );
            return egress_error_response(&err);
        }
    };

    let upstream_tcp = match proxy.egress.dial_validated(&target).await {
        Ok(stream) => stream,
        Err(err) => {
            tracing::warn!(
                job_id = claims.job_id,
                host = %target.host,
                port = target.port,
                error = %err,
                "failed to dial validated CONNECT upstream"
            );
            return egress_error_response(&err);
        }
    };

    let should_bump = proxy.allowlist.matches(&target.host);
    if should_bump {
        let Some(ca) = proxy.ca.current() else {
            tracing::error!(
                job_id = claims.job_id,
                host = %target.host,
                "proxy CA unavailable for allowlisted host; failing closed"
            );
            return json_error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                ApiErrorCode::Internal,
                "proxy root CA is not initialized",
                None,
            );
        };

        let server_cfg = match ca.server_config_for_host(&target.host) {
            Ok(cfg) => cfg,
            Err(err) => {
                tracing::error!(
                    job_id = claims.job_id,
                    host = %target.host,
                    error = %err,
                    "failed to mint leaf TLS certificate"
                );
                return json_error_response(
                    StatusCode::BAD_GATEWAY,
                    ApiErrorCode::Internal,
                    "failed to mint TLS certificate for target host",
                    None,
                );
            }
        };

        let Some(upstream_tls) = proxy.upstream_tls.clone() else {
            return json_error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                ApiErrorCode::Internal,
                "upstream TLS client configuration is unavailable",
                None,
            );
        };

        tunnel_tracker.spawn(async move {
            match hyper::upgrade::on(req).await {
                Ok(upgraded) => {
                    let args = BumpedTunnelArgs {
                        upgraded,
                        upstream_tcp,
                        server_cfg,
                        upstream_tls,
                        target,
                        claims,
                        proxy,
                        shutdown_rx,
                    };
                    if let Err(err) = run_bumped_tunnel(args).await {
                        tracing::debug!(error = %err, "bumped HTTPS tunnel ended with error");
                    }
                }
                Err(err) => {
                    tracing::debug!(error = %err, "CONNECT upgrade failed for bumped tunnel");
                }
            }
        });
    } else {
        tunnel_tracker.spawn(async move {
            match hyper::upgrade::on(req).await {
                Ok(upgraded) => {
                    let mut client_io = TokioIo::new(upgraded);
                    let mut upstream_tcp = upstream_tcp;
                    tokio::select! {
                        biased;
                        res = tokio::io::copy_bidirectional(&mut client_io, &mut upstream_tcp) => {
                            if let Err(err) = res {
                                tracing::debug!(
                                    job_id = claims.job_id,
                                    host = %target.host,
                                    error = %err,
                                    "spliced CONNECT tunnel closed"
                                );
                            }
                        }
                        () = wait_for_shutdown(&mut shutdown_rx) => {
                            tracing::debug!(
                                job_id = claims.job_id,
                                host = %target.host,
                                "spliced CONNECT tunnel terminated by server shutdown"
                            );
                        }
                    }
                }
                Err(err) => {
                    tracing::debug!(error = %err, "CONNECT upgrade failed for spliced tunnel");
                }
            }
        });
    }

    Response::builder()
        .status(StatusCode::OK)
        .body(empty_body())
        .unwrap_or_else(|_| Response::new(empty_body()))
}

fn authenticate_connect(
    headers: &http::HeaderMap,
    verifier: &CacheJobTokenVerifier,
) -> Result<CacheJobClaims, Response<ProxyBody>> {
    let raw_token = extract_proxy_basic_token(headers).map_err(proxy_auth_error_response)?;
    verifier.verify(&raw_token).map_err(proxy_auth_error_response)
}

fn proxy_auth_error_response(err: CacheJobTokenError) -> Response<ProxyBody> {
    match err {
        CacheJobTokenError::SigningKeyUnavailable => json_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            ApiErrorCode::Internal,
            "cache job token verifier is not configured",
            None,
        ),
        CacheJobTokenError::MissingCredentials => json_error_response(
            StatusCode::PROXY_AUTHENTICATION_REQUIRED,
            ApiErrorCode::Unauthenticated,
            "missing proxy credentials",
            Some((header::PROXY_AUTHENTICATE, "Basic realm=\"tachyon-proxy\"")),
        ),
        CacheJobTokenError::MalformedHeader => json_error_response(
            StatusCode::PROXY_AUTHENTICATION_REQUIRED,
            ApiErrorCode::Unauthenticated,
            "malformed proxy authorization header",
            Some((header::PROXY_AUTHENTICATE, "Basic realm=\"tachyon-proxy\"")),
        ),
        CacheJobTokenError::InvalidToken => json_error_response(
            StatusCode::PROXY_AUTHENTICATION_REQUIRED,
            ApiErrorCode::Unauthenticated,
            "invalid proxy job token",
            Some((header::PROXY_AUTHENTICATE, "Basic realm=\"tachyon-proxy\"")),
        ),
        CacheJobTokenError::Expired => json_error_response(
            StatusCode::PROXY_AUTHENTICATION_REQUIRED,
            ApiErrorCode::Unauthenticated,
            "proxy job token has expired",
            Some((header::PROXY_AUTHENTICATE, "Basic realm=\"tachyon-proxy\"")),
        ),
    }
}

fn egress_error_response(err: &EgressError) -> Response<ProxyBody> {
    match err {
        EgressError::MalformedAuthority(_) => json_error_response(
            StatusCode::BAD_REQUEST,
            ApiErrorCode::InvalidRequest,
            &err.to_string(),
            None,
        ),
        EgressError::ForbiddenPort { .. } | EgressError::ForbiddenIp { .. } => {
            json_error_response(StatusCode::FORBIDDEN, ApiErrorCode::Forbidden, &err.to_string(), None)
        }
        EgressError::DnsResolution { .. } | EgressError::NoAddresses { .. } | EgressError::ConnectFailed { .. } => {
            json_error_response(StatusCode::BAD_GATEWAY, ApiErrorCode::Internal, &err.to_string(), None)
        }
    }
}

fn json_error_response(
    status: StatusCode,
    code: ApiErrorCode,
    message: &str,
    extra_header: Option<(header::HeaderName, &'static str)>,
) -> Response<ProxyBody> {
    let payload = serde_json::to_vec(&ApiErrorResponse::new(code, message)).unwrap_or_default();
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some((name, value)) = extra_header {
        builder = builder.header(name, value);
    }
    builder
        .body(full_body(payload))
        .unwrap_or_else(|_| Response::new(empty_body()))
}

struct UpstreamHttp1Pool {
    target: ValidatedTarget,
    egress: EgressPolicy,
    tls_connector: TlsConnector,
    server_name: ServerName<'static>,
    sender: Mutex<Option<client_http1::SendRequest<ProxyBody>>>,
}

impl UpstreamHttp1Pool {
    async fn connect_initial(
        upstream_tcp: TcpStream,
        target: ValidatedTarget,
        egress: EgressPolicy,
        tls_config: Arc<ClientConfig>,
    ) -> Result<Self, String> {
        let server_name = ServerName::try_from(target.host.clone())
            .map_err(|err| format!("invalid TLS SNI `{}`: {err}", target.host))?;
        let tls_connector = TlsConnector::from(tls_config);
        let sender = handshake_upstream_http1(upstream_tcp, &tls_connector, server_name.clone()).await?;

        Ok(Self {
            target,
            egress,
            tls_connector,
            server_name,
            sender: Mutex::new(Some(sender)),
        })
    }

    async fn send(&self, request: Request<ProxyBody>) -> Result<Response<Incoming>, String> {
        let mut guard = self.sender.lock().await;

        let mut active_sender = match guard.take() {
            Some(mut existing) => {
                if existing.ready().await.is_ok() {
                    existing
                } else {
                    self.reconnect().await?
                }
            }
            None => self.reconnect().await?,
        };

        let response = active_sender
            .send_request(request)
            .await
            .map_err(|err| format!("upstream HTTP request failed: {err}"))?;

        *guard = Some(active_sender);
        Ok(response)
    }

    async fn reconnect(&self) -> Result<client_http1::SendRequest<ProxyBody>, String> {
        let tcp = self
            .egress
            .dial_validated(&self.target)
            .await
            .map_err(|err| err.to_string())?;
        let mut sender = handshake_upstream_http1(tcp, &self.tls_connector, self.server_name.clone()).await?;
        sender
            .ready()
            .await
            .map_err(|err| format!("upstream HTTP client not ready: {err}"))?;
        Ok(sender)
    }
}

const PROXY_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

async fn handshake_upstream_http1(
    tcp: TcpStream,
    connector: &TlsConnector,
    server_name: ServerName<'static>,
) -> Result<client_http1::SendRequest<ProxyBody>, String> {
    let tls_stream = tokio::time::timeout(PROXY_HANDSHAKE_TIMEOUT, connector.connect(server_name, tcp))
        .await
        .map_err(|_| "upstream TLS handshake timed out".to_owned())?
        .map_err(|err| format!("upstream TLS handshake failed: {err}"))?;
    let (sender, conn) = tokio::time::timeout(
        PROXY_HANDSHAKE_TIMEOUT,
        client_http1::handshake(TokioIo::new(tls_stream)),
    )
    .await
    .map_err(|_| "upstream HTTP/1.1 handshake timed out".to_owned())?
    .map_err(|err| format!("upstream HTTP/1.1 handshake failed: {err}"))?;

    tokio::spawn(async move {
        if let Err(err) = conn.await {
            tracing::debug!(error = %err, "upstream HTTP/1.1 connection closed");
        }
    });

    Ok(sender)
}

struct BumpedTunnelArgs {
    upgraded: hyper::upgrade::Upgraded,
    upstream_tcp: TcpStream,
    server_cfg: Arc<rustls::ServerConfig>,
    upstream_tls: Arc<ClientConfig>,
    target: ValidatedTarget,
    claims: CacheJobClaims,
    proxy: ContainerProxyState,
    shutdown_rx: watch::Receiver<bool>,
}

async fn run_bumped_tunnel(args: BumpedTunnelArgs) -> Result<(), String> {
    let BumpedTunnelArgs {
        upgraded,
        upstream_tcp,
        server_cfg,
        upstream_tls,
        target,
        claims,
        proxy,
        mut shutdown_rx,
    } = args;
    let acceptor = TlsAcceptor::from(server_cfg);
    let client_tls = tokio::time::timeout(PROXY_HANDSHAKE_TIMEOUT, acceptor.accept(TokioIo::new(upgraded)))
        .await
        .map_err(|_| format!("client TLS handshake timed out for `{}`", target.host))?
        .map_err(|err| format!("client TLS handshake failed for `{}`: {err}", target.host))?;

    let upstream = Arc::new(
        UpstreamHttp1Pool::connect_initial(upstream_tcp, target.clone(), proxy.egress.clone(), upstream_tls).await?,
    );

    let host_header_value = if target.port == 443 {
        target.host.clone()
    } else {
        format!("{}:{}", target.host, target.port)
    };

    let service = service_fn(move |req: Request<Incoming>| {
        let upstream = Arc::clone(&upstream);
        let hooks = proxy.hooks.clone();
        let host = target.host.clone();
        let host_header_value = host_header_value.clone();
        let job_id = claims.job_id;
        async move {
            let response = handle_bumped_http_request(req, job_id, host, host_header_value, hooks, upstream).await;
            Ok::<_, Infallible>(response)
        }
    });

    let conn = server_http1::Builder::new()
        .preserve_header_case(false)
        .keep_alive(true)
        .serve_connection(TokioIo::new(client_tls), service);
    tokio::pin!(conn);

    tokio::select! {
        biased;
        res = conn.as_mut() => res.map_err(|err| format!("bumped HTTP/1.1 connection error: {err}")),
        () = wait_for_shutdown(&mut shutdown_rx) => {
            conn.as_mut().graceful_shutdown();
            conn.await.map_err(|err| format!("bumped HTTP/1.1 connection error: {err}"))
        }
    }
}

async fn handle_bumped_http_request(
    mut req: Request<Incoming>,
    job_id: i64,
    host: String,
    host_header_value: String,
    hooks: ProxyHookChain,
    upstream: Arc<UpstreamHttp1Pool>,
) -> Response<ProxyBody> {
    strip_hop_by_hop_headers(req.headers_mut());

    // Normalize request target to origin-form (path + optional query) and set explicit Host header.
    let origin_uri = normalize_origin_uri(req.uri());
    *req.uri_mut() = origin_uri.clone();
    if let Ok(hv) = HeaderValue::from_str(&host_header_value) {
        req.headers_mut().insert(header::HOST, hv);
    }

    let ctx = InterceptContext {
        job_id,
        host: host.clone(),
        method: req.method().clone(),
        uri: origin_uri,
        headers: req.headers().clone(),
    };

    match hooks.decide(&ctx) {
        InterceptDisposition::RespondLocal(responder) => responder.respond(req).await,
        InterceptDisposition::PassThrough => forward_streaming_upstream(req, None, job_id, host, upstream).await,
        InterceptDisposition::TapAndPassThrough(tap) => {
            forward_streaming_upstream(req, Some(tap), job_id, host, upstream).await
        }
    }
}

async fn forward_streaming_upstream(
    req: Request<Incoming>,
    tap: Option<crate::services::proxy::hooks::WiretapHandle>,
    job_id: i64,
    host: String,
    upstream: Arc<UpstreamHttp1Pool>,
) -> Response<ProxyBody> {
    let method = req.method().as_str().to_owned();
    let path = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_owned())
        .unwrap_or_else(|| "/".to_owned());

    let (parts, incoming) = req.into_parts();
    let req_content_encoding = header_value_string(&parts.headers, &header::CONTENT_ENCODING);
    let req_content_type = header_value_string(&parts.headers, &header::CONTENT_TYPE);
    let req_body: ProxyBody = match tap.as_ref().filter(|t| t.tap_request()) {
        Some(handle) => handle
            .wrap_body(
                incoming.map_err(ProxyBodyError::Hyper),
                WiretapStreamMeta {
                    job_id,
                    host: host.clone(),
                    method: method.clone(),
                    path: path.clone(),
                    direction: WiretapDirection::Request,
                    content_encoding: req_content_encoding,
                    content_type: req_content_type,
                },
            )
            .boxed_unsync(),
        None => incoming_body(incoming),
    };

    let upstream_req = Request::from_parts(parts, req_body);
    let upstream_resp = match upstream.send(upstream_req).await {
        Ok(resp) => resp,
        Err(err) => {
            tracing::warn!(job_id, host = %host, path = %path, error = %err, "upstream passthrough request failed");
            return json_error_response(StatusCode::BAD_GATEWAY, ApiErrorCode::Internal, &err, None);
        }
    };

    let (mut resp_parts, resp_incoming) = upstream_resp.into_parts();
    strip_hop_by_hop_headers(&mut resp_parts.headers);
    let resp_content_encoding = header_value_string(&resp_parts.headers, &header::CONTENT_ENCODING);
    let resp_content_type = header_value_string(&resp_parts.headers, &header::CONTENT_TYPE);

    let resp_body: ProxyBody = match tap.as_ref().filter(|t| t.tap_response()) {
        Some(handle) => handle
            .wrap_body(
                resp_incoming.map_err(ProxyBodyError::Hyper),
                WiretapStreamMeta {
                    job_id,
                    host,
                    method,
                    path,
                    direction: WiretapDirection::Response,
                    content_encoding: resp_content_encoding,
                    content_type: resp_content_type,
                },
            )
            .boxed_unsync(),
        None => incoming_body(resp_incoming),
    };

    Response::from_parts(resp_parts, resp_body)
}

fn header_value_string(headers: &http::HeaderMap, name: &header::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn normalize_origin_uri(uri: &Uri) -> Uri {
    let pq = uri.path_and_query().map(|pq| pq.as_str()).unwrap_or("/");
    pq.parse::<Uri>().unwrap_or_else(|_| Uri::from_static("/"))
}
