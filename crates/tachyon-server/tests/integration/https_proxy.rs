#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use app::http::middleware::CacheJobTokenVerifier;
use app::http::surfaces::build_container_router;
use app::services::proxy::{
    ContainerProxyState, EgressPolicy, HostAllowlist, InterceptContext, InterceptDisposition, LocalResponder,
    ProxyBody, ProxyCaService, ProxyHook, ProxyHookChain, UpstreamResolver, WiretapDirection, WiretapHandle,
    build_upstream_tls_config_with_roots, full_body, serve_container_surface,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::client::conn::http1 as client_http1;
use hyper::server::conn::http1 as server_http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use laravel::crypt::{Cipher, Encrypter};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, SanType,
};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use uuid::Uuid;

use crate::common;

/// Send a raw HTTP/1.1 `CONNECT` request and return `(status_code, response_headers_raw, upgraded_stream)`.
async fn send_raw_connect(
    proxy_addr: SocketAddr,
    authority: &str,
    proxy_auth_header: Option<&str>,
) -> (u16, String, TcpStream) {
    let mut stream = TcpStream::connect(proxy_addr).await.expect("connect proxy");
    let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(auth) = proxy_auth_header {
        req.push_str(&format!("Proxy-Authorization: {auth}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await.expect("write CONNECT");

    let mut raw = Vec::new();
    let mut byte = [0_u8; 1];
    while !raw.ends_with(b"\r\n\r\n") {
        let n = stream.read(&mut byte).await.expect("read response header");
        assert!(n > 0, "unexpected EOF reading CONNECT response");
        raw.push(byte[0]);
    }
    let header_text = String::from_utf8(raw).expect("utf8 headers");
    let status_line = header_text.lines().next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("u16 status");
    (status, header_text, stream)
}

fn basic_proxy_auth(token: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("tachyon:{token}")))
}

#[tokio::test]
async fn connect_requires_valid_basic_token_and_enforces_strict_egress_ssrf_acl() {
    let server = common::spawn_app().await;
    let proxy_addr = server.addrs.container;

    // 1. Missing Proxy-Authorization -> 407 with Basic challenge.
    let (status, headers, _) =
        send_raw_connect(proxy_addr, "results-receiver.actions.githubusercontent.com:443", None).await;
    assert_eq!(status, 407);
    assert!(
        headers.to_ascii_lowercase().contains("proxy-authenticate: basic"),
        "expected Basic Proxy-Authenticate header, got:\n{headers}"
    );

    // 2. Malformed scheme (Bearer instead of Basic) -> 407.
    let valid_token = server
        .cache_tokens
        .issue(42, Duration::from_secs(300))
        .expect("issue token");
    let (status, _, _) = send_raw_connect(
        proxy_addr,
        "results-receiver.actions.githubusercontent.com:443",
        Some(&format!("Bearer {valid_token}")),
    )
    .await;
    assert_eq!(status, 407);

    // 3. Expired token -> 407.
    let expired_token = server
        .cache_tokens
        .issue_at(
            42,
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            Duration::from_secs(60),
        )
        .expect("issue expired");
    let (status, _, _) = send_raw_connect(
        proxy_addr,
        "results-receiver.actions.githubusercontent.com:443",
        Some(&basic_proxy_auth(&expired_token)),
    )
    .await;
    assert_eq!(status, 407);

    // 4. Wrong-secret token -> 407.
    let wrong_verifier = CacheJobTokenVerifier::from_secret_material(Some(b"wrong-secret"));
    let wrong_token = wrong_verifier.issue(42, Duration::from_secs(300)).expect("issue wrong");
    let (status, _, _) = send_raw_connect(
        proxy_addr,
        "results-receiver.actions.githubusercontent.com:443",
        Some(&basic_proxy_auth(&wrong_token)),
    )
    .await;
    assert_eq!(status, 407);

    // 5. Authenticated CONNECT to loopback, private, link-local, Tailscale CGNAT, or non-443 ports -> 403.
    let auth = basic_proxy_auth(&valid_token);
    for forbidden_target in [
        "127.0.0.1:443",
        "[::1]:443",
        "10.0.0.1:443",
        "172.17.0.1:443",
        "192.168.1.1:443",
        "169.254.169.254:443",
        "100.64.0.1:443",
        "example.com:80",
        "example.com:8443",
    ] {
        let (status, _, _) = send_raw_connect(proxy_addr, forbidden_target, Some(&auth)).await;
        assert_eq!(
            status, 403,
            "expected 403 Forbidden for CONNECT {forbidden_target}, got {status}"
        );
    }

    // 6. Origin-form Container Ingress endpoint still works on the same multiplexed listener.
    let health = server
        .client
        .get(server.container_url("/v1/cache/health"))
        .header(header::AUTHORIZATION, format!("Bearer {valid_token}"))
        .send()
        .await
        .expect("origin health request");
    assert_eq!(health.status(), StatusCode::OK);
}

struct MapResolver {
    hosts: HashMap<String, SocketAddr>,
}

impl UpstreamResolver for MapResolver {
    fn resolve(
        &self,
        host: String,
        _port: u16,
    ) -> Pin<Box<dyn std::future::Future<Output = std::io::Result<Vec<SocketAddr>>> + Send + '_>> {
        let addr = self.hosts.get(&host).copied();
        Box::pin(async move {
            match addr {
                Some(sa) => Ok(vec![sa]),
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("unmapped test host `{host}`"),
                )),
            }
        })
    }
}

struct MockTlsUpstream {
    addr: SocketAddr,
    root_ca_der: CertificateDer<'static>,
    local_bypass_hits: Arc<AtomicUsize>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for MockTlsUpstream {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn spawn_mock_tls_upstream(hostnames: &[&str]) -> MockTlsUpstream {
    let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("ca key");
    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "Mock Upstream Root CA");
    ca_params.distinguished_name = dn;
    let ca_cert = ca_params.self_signed(&ca_key).expect("self signed upstream ca");
    let root_ca_der = ca_cert.der().clone();
    let issuer = Issuer::new(ca_params, ca_key);

    let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("leaf key");
    let mut leaf_params = CertificateParams::default();
    leaf_params.is_ca = IsCa::NoCa;
    leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf_params.subject_alt_names = hostnames
        .iter()
        .map(|h| SanType::DnsName((*h).to_owned().try_into().expect("ia5")))
        .collect();
    let leaf_cert = leaf_params.signed_by(&leaf_key, &issuer).expect("sign upstream leaf");

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut server_cfg = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf_cert.der().clone(), root_ca_der.clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
        )
        .expect("server cfg");
    server_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));

    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .expect("bind mock upstream");
    let addr = listener.local_addr().expect("local addr");
    let local_bypass_hits = Arc::new(AtomicUsize::new(0));
    let hits_for_task = Arc::clone(&local_bypass_hits);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            let hits = Arc::clone(&hits_for_task);
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(stream).await else {
                    return;
                };
                let service = service_fn(move |req: Request<Incoming>| {
                    let hits = Arc::clone(&hits);
                    async move {
                        let path = req.uri().path().to_owned();
                        if path.contains("CacheService") {
                            hits.fetch_add(1, Ordering::SeqCst);
                        }
                        let auth = req
                            .headers()
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_owned();
                        let leaked_proxy_auth = req.headers().contains_key(header::PROXY_AUTHORIZATION);
                        let leaked_custom_hop = req.headers().contains_key("x-hop-secret");
                        let body_bytes = req
                            .into_body()
                            .collect()
                            .await
                            .expect("collect upstream body")
                            .to_bytes();

                        let payload = serde_json::json!({
                            "path": path,
                            "authorization": auth,
                            "leaked_proxy_auth": leaked_proxy_auth,
                            "leaked_custom_hop": leaked_custom_hop,
                            "body_len": body_bytes.len(),
                            "body_utf8": String::from_utf8_lossy(&body_bytes),
                        });
                        let resp = Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, "application/json")
                            .body(Full::new(Bytes::from(serde_json::to_vec(&payload).expect("json"))))
                            .expect("resp");
                        Ok::<_, Infallible>(resp)
                    }
                });
                let _ = server_http1::Builder::new()
                    .serve_connection(TokioIo::new(tls), service)
                    .await;
            });
        }
    });

    MockTlsUpstream {
        addr,
        root_ca_der,
        local_bypass_hits,
        handle,
    }
}

struct TestL7Hook {
    wiretap: WiretapHandle,
}

impl ProxyHook for TestL7Hook {
    fn decide(&self, ctx: &InterceptContext) -> InterceptDisposition {
        let path = ctx.uri.path();
        if path == "/twirp/github.actions.results.api.v1.CacheService/GetCacheEntryDownloadURL" {
            let body = serde_json::json!({
                "ok": true,
                "source": "tachyon-local-cache",
                "job_id": ctx.job_id,
            });
            let resp = Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .body(full_body(serde_json::to_vec(&body).expect("json")))
                .expect("local resp");
            return InterceptDisposition::RespondLocal(LocalResponder::immediate(resp));
        }

        if path.starts_with("/_apis/logs/") {
            return InterceptDisposition::TapAndPassThrough(self.wiretap.clone());
        }

        InterceptDisposition::PassThrough
    }
}

struct TunnelRequest<'a> {
    proxy_addr: SocketAddr,
    token: &'a str,
    host: &'a str,
    port: u16,
    trust_root_der: CertificateDer<'static>,
    method: Method,
    path: &'a str,
    extra_headers: HeaderMap,
    body: Bytes,
}

async fn send_https_over_connect(req_spec: TunnelRequest<'_>) -> (StatusCode, Bytes) {
    let authority = format!("{}:{}", req_spec.host, req_spec.port);
    let (status, _, tcp) =
        send_raw_connect(req_spec.proxy_addr, &authority, Some(&basic_proxy_auth(req_spec.token))).await;
    assert_eq!(status, 200, "expected 200 Connection Established for {authority}");

    let mut roots = RootCertStore::empty();
    roots.add(req_spec.trust_root_der).expect("add root");
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut client_cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    client_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];

    let connector = TlsConnector::from(Arc::new(client_cfg));
    let server_name = ServerName::try_from(req_spec.host.to_owned()).expect("sni");
    let tls_stream = connector
        .connect(server_name, tcp)
        .await
        .expect("TLS handshake over CONNECT tunnel");

    let (mut sender, conn) = client_http1::handshake(TokioIo::new(tls_stream))
        .await
        .expect("http1 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(req_spec.method)
        .uri(req_spec.path)
        .header(header::HOST, req_spec.host);
    for (k, v) in &req_spec.extra_headers {
        builder = builder.header(k, v);
    }
    let req: Request<ProxyBody> = builder.body(full_body(req_spec.body)).expect("build req");
    let resp = sender.send_request(req).await.expect("send request over tunnel");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect resp").to_bytes();
    (status, bytes)
}

#[tokio::test]
async fn selective_splice_and_bumped_l7_hooks_passthrough_wiretap_and_local_respond() {
    let bumped_host = "results-receiver.actions.githubusercontent.com";
    let spliced_host = "api.github.com";

    let upstream = spawn_mock_tls_upstream(&[bumped_host, spliced_host]).await;
    let upstream_port = upstream.addr.port();

    // Initialize an isolated Tachyon Root CA.
    let ca_dir = std::env::temp_dir().join(format!("tachyon-proxy-int-{}", Uuid::new_v4()));
    let encrypter = Encrypter::new([0x77_u8; 32], Cipher::Aes256Cbc).expect("encrypter");
    let ca_service = ProxyCaService::new();
    let ca = ca_service
        .initialize(&ca_dir, &encrypter, 32, Duration::from_secs(3600))
        .expect("init ca");

    let verifier = CacheJobTokenVerifier::from_secret_material(Some(b"proxy-int-secret"));
    let allowlist =
        HostAllowlist::parse("results-receiver.actions.githubusercontent.com,pipelines*.actions.githubusercontent.com");

    let mut host_map = HashMap::new();
    host_map.insert(bumped_host.to_owned(), upstream.addr);
    host_map.insert(spliced_host.to_owned(), upstream.addr);

    let egress = EgressPolicy::strict()
        .with_allowed_ports(vec![upstream_port])
        .with_allow_non_public_ips(true)
        .with_resolver(Arc::new(MapResolver { hosts: host_map }));

    let mut upstream_roots = RootCertStore::empty();
    upstream_roots.add(upstream.root_ca_der.clone()).expect("upstream root");
    let upstream_tls = Arc::new(build_upstream_tls_config_with_roots(upstream_roots).expect("upstream tls"));

    let (tap_tx, mut tap_rx) = mpsc::channel(16);
    let wiretap = WiretapHandle::new(tap_tx).with_directions(true, false);
    let hooks = ProxyHookChain::new().with_hook(Arc::new(TestL7Hook { wiretap }));

    let proxy_state = ContainerProxyState::new(verifier.clone(), ca_service, allowlist)
        .with_egress_policy(egress)
        .with_upstream_tls(upstream_tls)
        .with_hooks(hooks);

    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .expect("bind proxy");
    let proxy_addr = listener.local_addr().expect("proxy addr");
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let router = build_container_router(verifier.clone());

    let server_task = tokio::spawn(serve_container_surface(
        listener,
        router,
        proxy_state,
        shutdown_tx.clone(),
        shutdown_rx,
    ));

    let token = verifier.issue(108, Duration::from_secs(300)).expect("issue token");

    // 1. Blind TCP splice for non-allowlisted host (`api.github.com`):
    //    Client trusts ONLY the upstream's independent CA (NOT Tachyon's CA) -> proves zero MITM!
    let (status, body) = send_https_over_connect(TunnelRequest {
        proxy_addr,
        token: &token,
        host: spliced_host,
        port: upstream_port,
        trust_root_der: upstream.root_ca_der.clone(),
        method: Method::GET,
        path: "/repos/org/repo",
        extra_headers: HeaderMap::new(),
        body: Bytes::new(),
    })
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).expect("splice json");
    assert_eq!(json["path"], "/repos/org/repo");

    // 2. Bumped tunnel `PassThrough` (e.g. ArtifactService):
    //    Client trusts ONLY Tachyon's Root CA (`ca.ca_cert_der()`).
    //    Verifies hop-by-hop stripping (including Proxy-Authorization) & Authorization JWT preservation.
    let mut artifact_headers = HeaderMap::new();
    artifact_headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer github-actions-jwt-token"),
    );
    artifact_headers.insert(
        header::PROXY_AUTHORIZATION,
        HeaderValue::from_static("Basic c2hvdWxkLWJlLXN0cmlwcGVk"),
    );
    artifact_headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive, x-hop-secret"));
    artifact_headers.insert("x-hop-secret", HeaderValue::from_static("never-forward"));

    let (status, body) = send_https_over_connect(TunnelRequest {
        proxy_addr,
        token: &token,
        host: bumped_host,
        port: upstream_port,
        trust_root_der: ca.ca_cert_der().clone(),
        method: Method::POST,
        path: "/_apis/artifact/ArtifactService/CreateArtifact",
        extra_headers: artifact_headers,
        body: Bytes::from_static(b"artifact-stream-payload"),
    })
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).expect("artifact json");
    assert_eq!(json["authorization"], "Bearer github-actions-jwt-token");
    assert_eq!(json["leaked_proxy_auth"], false);
    assert_eq!(json["leaked_custom_hop"], false);
    assert_eq!(json["body_utf8"], "artifact-stream-payload");

    // 3. Bumped tunnel `TapAndPassThrough` (live step logs):
    let (status, body) = send_https_over_connect(TunnelRequest {
        proxy_addr,
        token: &token,
        host: bumped_host,
        port: upstream_port,
        trust_root_der: ca.ca_cert_der().clone(),
        method: Method::POST,
        path: "/_apis/logs/steps/1",
        extra_headers: HeaderMap::new(),
        body: Bytes::from_static(b"2026-12-17T08:00:00Z Running cargo test...\n"),
    })
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).expect("logs json");
    assert_eq!(json["body_utf8"], "2026-12-17T08:00:00Z Running cargo test...\n");

    let tapped = tokio::time::timeout(Duration::from_secs(2), tap_rx.recv())
        .await
        .expect("wiretap timeout")
        .expect("wiretap event");
    assert_eq!(tapped.job_id, 108);
    assert_eq!(tapped.host, bumped_host);
    assert_eq!(tapped.path, "/_apis/logs/steps/1");
    assert_eq!(tapped.direction, WiretapDirection::Request);
    assert_eq!(
        tapped.chunk(),
        Some(&Bytes::from_static(b"2026-12-17T08:00:00Z Running cargo test...\n"))
    );
    let eos = tokio::time::timeout(Duration::from_secs(2), tap_rx.recv())
        .await
        .expect("wiretap eos timeout")
        .expect("wiretap eos event");
    assert_eq!(eos.stream_id, tapped.stream_id);
    assert!(matches!(
        eos.kind,
        app::services::proxy::WiretapKind::EndOfStream {
            dropped_chunks: 0,
            truncated: false
        }
    ));

    // 4. Bumped tunnel `RespondLocal` (local cache substitution):
    let (status, body) = send_https_over_connect(TunnelRequest {
        proxy_addr,
        token: &token,
        host: bumped_host,
        port: upstream_port,
        trust_root_der: ca.ca_cert_der().clone(),
        method: Method::POST,
        path: "/twirp/github.actions.results.api.v1.CacheService/GetCacheEntryDownloadURL",
        extra_headers: HeaderMap::new(),
        body: Bytes::from_static(b"{}"),
    })
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).expect("local json");
    assert_eq!(json["source"], "tachyon-local-cache");
    assert_eq!(json["job_id"], 108);
    assert_eq!(
        upstream.local_bypass_hits.load(Ordering::SeqCst),
        0,
        "RespondLocal must never contact upstream"
    );

    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), server_task).await;
    let _ = std::fs::remove_dir_all(&ca_dir);
}
