use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use http::{HeaderMap, StatusCode};
use laravel::Application;
use tachyon_shared::ApiErrorCode;
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::actions::github_webhooks::ingest_github_webhook;
use crate::config::proxy::ProxyConfig;
use crate::config::surfaces::SurfacesConfig;
use crate::http::api::ApiError;
use crate::http::middleware::{
    CacheJobClaims, CacheJobTokenState, CacheJobTokenVerifier, GitHubHmacState, cache_job_token_middleware,
    github_hmac_middleware,
};
use crate::services::cache::{CacheService, build_blob_capability_router};
use crate::services::github::{GitHubCredentialBroker, LiveWebhookSecret};
use crate::services::proxy::{ContainerProxyState, ProxyCaService, ProxyHookChain, serve_container_surface};
use crate::services::{DaemonRuntime, JobCancellationRegistry, JobEventBroadcaster, LogService};
use crate::support::trim_non_empty;

/// GitHub event-type header naming the webhook delivery's payload schema.
pub const GITHUB_EVENT_HEADER: &str = "x-github-event";
/// GitHub per-delivery GUID header (logged for redelivery correlation).
pub const GITHUB_DELIVERY_HEADER: &str = "x-github-delivery";

/// Standard Docker bridge gateway address preferred for Container Ingress when `TACHYON_CACHE_BIND` is unset.
pub const DOCKER_BRIDGE_IP: Ipv4Addr = Ipv4Addr::new(172, 17, 0, 1);

/// Non-overlapping Axum routers and proxy state for Tachyon's three trust-zone HTTP surfaces.
pub struct SurfaceRouters {
    pub control_plane: Router,
    pub webhook: Router,
    pub container: Router,
    pub container_proxy: ContainerProxyState,
}

/// Bound TCP listeners for the three trust-zone HTTP surfaces.
pub struct BoundListeners {
    pub control_plane: TcpListener,
    pub webhook: TcpListener,
    pub container: TcpListener,
}

/// Resolved local socket addresses for the three bound listeners.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceAddresses {
    pub control_plane: SocketAddr,
    pub webhook: SocketAddr,
    pub container: SocketAddr,
}

impl BoundListeners {
    /// Read the local socket addresses of all three bound listeners.
    pub fn local_addrs(&self) -> io::Result<SurfaceAddresses> {
        Ok(SurfaceAddresses {
            control_plane: self.control_plane.local_addr()?,
            webhook: self.webhook.local_addr()?,
            container: self.container.local_addr()?,
        })
    }

    /// Bind all three surfaces to ephemeral loopback ports (`127.0.0.1:0`) for parallel-safe tests.
    pub async fn bind_ephemeral_loopback() -> io::Result<Self> {
        let (control_plane, webhook, container) = tokio::try_join!(
            TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
            TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
            TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
        )?;
        Ok(Self {
            control_plane,
            webhook,
            container,
        })
    }
}

/// Build the `CacheJobTokenVerifier` from application configuration.
///
/// Prefers explicit `TACHYON_CACHE_TOKEN_SECRET`, falling back to `APP_KEY`. Fails closed if neither is set.
#[must_use]
pub fn cache_job_token_verifier(app: &Application) -> CacheJobTokenVerifier {
    cache_job_token_verifier_from_config(app.config())
}

/// Build the `CacheJobTokenVerifier` directly from `laravel::config::Config`.
#[must_use]
pub fn cache_job_token_verifier_from_config(config: &laravel::config::Config) -> CacheJobTokenVerifier {
    let surfaces = config.section::<SurfacesConfig>();
    let material = trim_non_empty(surfaces.cache_token_secret.as_deref())
        .or_else(|| trim_non_empty(config.app.key.as_deref()))
        .map(str::as_bytes);

    CacheJobTokenVerifier::from_secret_material(material)
}

/// Build the three isolated surface routers from a configured `Application`.
#[must_use]
pub async fn build_surface_routers(app: &Application) -> SurfaceRouters {
    let surfaces = app.config().section::<SurfacesConfig>();
    let proxy_config = app.config().section::<ProxyConfig>();

    let mut hmac_state = GitHubHmacState::new(
        app.encrypter().ok().cloned(),
        surfaces.github_webhook_secret_encrypted.clone(),
        surfaces.webhook_max_body_bytes,
    );
    let live_secret = app.resolve::<LiveWebhookSecret>().await;
    hmac_state = hmac_state.with_live_secret((*live_secret).clone());

    let logs = (*app.resolve::<LogService>().await).clone();
    logs.attach_app(app.clone());

    let webhook_state = WebhookState {
        app: app.clone(),
        broker: (*app.resolve::<GitHubCredentialBroker>().await).clone(),
        cancellations: (*app.resolve::<JobCancellationRegistry>().await).clone(),
        runtime: (*app.resolve::<DaemonRuntime>().await).clone(),
        events: (*app.resolve::<JobEventBroadcaster>().await).clone(),
        logs,
    };
    let webhook = build_webhook_router(webhook_state, hmac_state, surfaces.webhook_max_body_bytes);
    let verifier = cache_job_token_verifier(app);
    let cache_service = (*app.resolve::<CacheService>().await).clone();
    cache_service.attach_app(app.clone());
    let container = build_container_router_with_cache(verifier.clone(), Some(cache_service));
    let proxy_ca = (*app.resolve::<ProxyCaService>().await).clone();
    let proxy_hooks = (*app.resolve::<ProxyHookChain>().await).clone();
    let container_proxy =
        ContainerProxyState::new(verifier, proxy_ca, proxy_config.intercept_host_allowlist()).with_hooks(proxy_hooks);
    let control_plane = app.clone().into_router();

    SurfaceRouters {
        control_plane,
        webhook,
        container,
        container_proxy,
    }
}

/// Services the Webhook Ingress handler needs; it never calls the GitHub REST API (fast-ACK).
#[derive(Clone)]
pub struct WebhookState {
    pub app: Application,
    pub broker: GitHubCredentialBroker,
    pub cancellations: JobCancellationRegistry,
    pub runtime: DaemonRuntime,
    pub events: JobEventBroadcaster,
    pub logs: LogService,
}

/// Build the isolated Webhook Ingress router (`POST /webhooks/github` only; all other methods/paths return `404`).
pub fn build_webhook_router(state: WebhookState, hmac_state: GitHubHmacState, max_body_bytes: usize) -> Router {
    Router::new()
        .route("/webhooks/github", post(github_webhook_handler))
        .with_state(state)
        .route_layer(axum::middleware::from_fn_with_state(hmac_state, github_hmac_middleware))
        .route_layer(DefaultBodyLimit::max(max_body_bytes))
        .method_not_allowed_fallback(surface_not_found)
        .fallback(surface_not_found)
}

/// Build the isolated Container Ingress router (ephemeral job-container endpoints only; all other paths return `404`).
pub fn build_container_router(verifier: CacheJobTokenVerifier) -> Router {
    build_container_router_with_cache(verifier, None)
}

/// Build the isolated Container Ingress router with optional capability-authenticated NVMe cache blob routes.
///
/// `/v1/cache/health` remains behind `cache_job_token_middleware`, while `/v1/cache/blobs/{entry_id}`
/// is mounted on a separate sub-router that verifies HMAC capability URL signatures in constant time.
pub fn build_container_router_with_cache(verifier: CacheJobTokenVerifier, cache: Option<CacheService>) -> Router {
    let health_router = Router::new()
        .route("/v1/cache/health", get(cache_health_handler))
        .route_layer(axum::middleware::from_fn_with_state(
            CacheJobTokenState::origin(verifier),
            cache_job_token_middleware,
        ));

    let router = match cache {
        Some(cache_service) => health_router.merge(build_blob_capability_router(cache_service)),
        None => health_router,
    };

    router
        .method_not_allowed_fallback(surface_not_found)
        .fallback(surface_not_found)
}

/// Bind a loopback-only listener (used by Control Plane behind Tailscale Serve).
///
/// Refuses non-loopback bind addresses so trusted-header IAP auth is never exposed off-host.
pub async fn bind_loopback_listener(host: &str, port: u16) -> io::Result<TcpListener> {
    let trimmed = host.trim();
    let ip: IpAddr = if trimmed.eq_ignore_ascii_case("localhost") {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        trimmed.parse().map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid loopback bind address `{trimmed}`: {error}"),
            )
        })?
    };

    if !ip.to_canonical().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing to bind Control Plane to non-loopback address `{ip}`"),
        ));
    }

    TcpListener::bind(SocketAddr::new(ip, port)).await
}

/// Bind the Container Ingress listener, preferring an explicit bind IP if given, otherwise trying
/// the Docker bridge IP (`172.17.0.1`) and falling back to loopback (`127.0.0.1`) when unavailable.
pub async fn bind_container_listener(explicit_bind: Option<&str>, port: u16) -> io::Result<TcpListener> {
    if let Some(raw_bind) = trim_non_empty(explicit_bind) {
        let ip: IpAddr = raw_bind.parse().map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid container ingress bind address `{raw_bind}`: {error}"),
            )
        })?;
        return TcpListener::bind(SocketAddr::new(ip, port)).await;
    }

    let docker_addr = SocketAddr::new(IpAddr::V4(DOCKER_BRIDGE_IP), port);
    match TcpListener::bind(docker_addr).await {
        Ok(listener) => Ok(listener),
        Err(error) if error.kind() == io::ErrorKind::AddrNotAvailable => {
            tracing::info!(
                docker_addr = %docker_addr,
                "Docker bridge IP unavailable; falling back to loopback for Container Ingress"
            );
            TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)).await
        }
        Err(error) => Err(error),
    }
}

/// Run all three trust-zone HTTP listeners concurrently with `ConnectInfo<SocketAddr>` enabled
/// and coordinated graceful shutdown across every listener.
pub async fn serve_surfaces(
    listeners: BoundListeners,
    routers: SurfaceRouters,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    serve_surfaces_with_grace(listeners, routers, shutdown, None).await
}

/// Run all three trust-zone HTTP listeners concurrently with an optional grace-period deadline
/// after shutdown begins so stalled keep-alive connections cannot block process exit indefinitely.
pub async fn serve_surfaces_with_grace(
    listeners: BoundListeners,
    routers: SurfaceRouters,
    shutdown: impl Future<Output = ()> + Send + 'static,
    shutdown_grace: Option<Duration>,
) -> io::Result<()> {
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let signal_tx = shutdown_tx.clone();
    let signal_task = tokio::spawn(async move {
        shutdown.await;
        let _ = signal_tx.send(true);
    });

    let mut deadline_rx = shutdown_rx.clone();
    let drain_deadline = async move {
        let Some(grace) = shutdown_grace.filter(|duration| !duration.is_zero()) else {
            std::future::pending::<()>().await;
            return;
        };
        if !*deadline_rx.borrow() && deadline_rx.wait_for(|shutting_down| *shutting_down).await.is_err() {
            std::future::pending::<()>().await;
            return;
        }
        tokio::time::sleep(grace).await;
    };

    let servers = async {
        let control_plane = serve_one(
            listeners.control_plane,
            routers.control_plane,
            shutdown_tx.clone(),
            shutdown_rx.clone(),
        );
        let webhook = serve_one(
            listeners.webhook,
            routers.webhook,
            shutdown_tx.clone(),
            shutdown_rx.clone(),
        );
        let container = serve_container_surface(
            listeners.container,
            routers.container,
            routers.container_proxy,
            shutdown_tx,
            shutdown_rx,
        );

        let (r_control, r_webhook, r_container) = tokio::join!(control_plane, webhook, container);
        r_control.and(r_webhook).and(r_container)
    };

    let result = tokio::select! {
        res = servers => res,
        () = drain_deadline => {
            tracing::warn!("graceful shutdown deadline reached; terminating remaining connections");
            Ok(())
        }
    };

    signal_task.abort();
    result
}

async fn serve_one(
    listener: TcpListener,
    router: Router,
    shutdown_tx: watch::Sender<bool>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> io::Result<()> {
    let result = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move {
            if *shutdown_rx.borrow() {
                return;
            }
            let _ = shutdown_rx.wait_for(|shutting_down| *shutting_down).await;
        })
        .await;

    if result.is_err() {
        let _ = shutdown_tx.send(true);
    }

    result
}

async fn github_webhook_handler(State(state): State<WebhookState>, headers: HeaderMap, body: Bytes) -> Response {
    let event = header_str(&headers, GITHUB_EVENT_HEADER);
    let delivery = header_str(&headers, GITHUB_DELIVERY_HEADER).unwrap_or("-");

    let result = state
        .app
        .scope(async || {
            ingest_github_webhook(
                event,
                &body,
                &state.broker,
                &state.cancellations,
                &state.runtime,
                &state.events,
                &state.logs,
            )
            .await
        })
        .await;

    match result {
        Ok(ack) => {
            tracing::info!(delivery, event = %ack.event, action = ?ack.action, status = ?ack.status, reason = ?ack.reason, "processed GitHub webhook");
            (StatusCode::OK, Json(ack)).into_response()
        }
        Err(error) => {
            tracing::warn!(delivery, event = ?event, error = %error, "failed to process GitHub webhook");
            error.into_response()
        }
    }
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

async fn cache_health_handler(Extension(claims): Extension<CacheJobClaims>) -> impl IntoResponse {
    Json(serde_json::json!({
        "status": "ok",
        "job_id": claims.job_id,
    }))
}

async fn surface_not_found() -> impl IntoResponse {
    ApiError::new(StatusCode::NOT_FOUND, ApiErrorCode::NotFound, "route not found")
}
