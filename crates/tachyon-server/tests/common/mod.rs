// Integration test helper module (compiled only for `tests/*`).
#![allow(clippy::expect_used, clippy::unwrap_used, dead_code)]

use app::config::surfaces::DEFAULT_WEBHOOK_MAX_BODY_BYTES;
use app::http::middleware::CacheJobTokenVerifier;
use app::http::surfaces::{
    BoundListeners, SurfaceAddresses, build_surface_routers, cache_job_token_verifier, serve_surfaces,
};
use laravel::crypt::{Cipher, Encrypter};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// Configuration knobs for spawning an isolated three-surface `TestApp`.
#[derive(Clone, Debug)]
pub struct TestAppOptions {
    pub tailscale_allowed_logins: String,
    pub tailscale_dev_bypass: bool,
    pub webhook_secret_plaintext: Option<String>,
    pub webhook_secret_encrypted_override: Option<String>,
    pub webhook_max_body_bytes: usize,
    pub cache_token_secret: Option<String>,
    pub cors_allowed_origins: String,
    pub github_api_base_url: Option<String>,
    pub tailscale_funnel_host: Option<String>,
    pub database_url: Option<String>,
}

impl Default for TestAppOptions {
    fn default() -> Self {
        Self {
            tailscale_allowed_logins: "alice@example.com".to_owned(),
            tailscale_dev_bypass: false,
            webhook_secret_plaintext: Some("test-github-webhook-secret".to_owned()),
            webhook_secret_encrypted_override: None,
            webhook_max_body_bytes: DEFAULT_WEBHOOK_MAX_BODY_BYTES,
            cache_token_secret: Some("test-cache-job-token-secret".to_owned()),
            cors_allowed_origins: "https://tachyon.tailnet.ts.net".to_owned(),
            github_api_base_url: None,
            tailscale_funnel_host: None,
            database_url: None,
        }
    }
}

/// Parallel-safe black-box HTTP test server binding all three trust-zone listeners on ephemeral ports.
pub struct TestApp {
    pub app: laravel::Application,
    pub addrs: SurfaceAddresses,
    pub control_plane_url: String,
    pub webhook_url: String,
    pub container_url: String,
    pub client: reqwest::Client,
    pub cache_tokens: CacheJobTokenVerifier,
    pub webhook_secret: Option<String>,
    shutdown: Option<oneshot::Sender<()>>,
    server_handle: Option<JoinHandle<std::io::Result<()>>>,
}

impl TestApp {
    #[must_use]
    pub fn control_url(&self, path: &str) -> String {
        format!("{}{}", self.control_plane_url, path)
    }

    #[must_use]
    pub fn webhook_url(&self, path: &str) -> String {
        format!("{}{}", self.webhook_url, path)
    }

    #[must_use]
    pub fn container_url(&self, path: &str) -> String {
        format!("{}{}", self.container_url, path)
    }

    /// Trigger the shared graceful shutdown signal and wait for all three listeners to stop cleanly.
    pub async fn shutdown(mut self) -> std::io::Result<()> {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.server_handle.take() {
            handle.await.expect("surface server task panicked")?;
        }
        Ok(())
    }
}

impl Drop for TestApp {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

/// Boot an isolated three-surface `tachyon-server` instance with default test credentials.
pub async fn spawn_app() -> TestApp {
    spawn_app_with(TestAppOptions::default()).await
}

/// Boot an isolated three-surface `tachyon-server` instance with custom surface options.
pub async fn spawn_app_with(options: TestAppOptions) -> TestApp {
    let raw_key = [0x42_u8; 32];
    let app_key = format!(
        "base64:{}",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, raw_key)
    );
    let encrypter = Encrypter::new(raw_key, Cipher::Aes256Cbc).expect("valid generated APP_KEY");

    let encrypted_webhook_secret = match (
        &options.webhook_secret_encrypted_override,
        &options.webhook_secret_plaintext,
    ) {
        (Some(override_ciphertext), _) => override_ciphertext.clone(),
        (None, Some(plaintext)) => encrypter
            .encrypt_string(plaintext)
            .expect("encrypt test webhook secret"),
        (None, None) => String::new(),
    };

    let mut envs = vec![
        ("APP_KEY", app_key),
        ("TACHYON_TAILSCALE_ALLOWED_LOGINS", options.tailscale_allowed_logins),
        (
            "TACHYON_TAILSCALE_DEV_BYPASS",
            if options.tailscale_dev_bypass {
                "true".to_owned()
            } else {
                "false".to_owned()
            },
        ),
        ("TACHYON_GITHUB_WEBHOOK_SECRET_ENCRYPTED", encrypted_webhook_secret),
        (
            "TACHYON_WEBHOOK_MAX_BODY_BYTES",
            options.webhook_max_body_bytes.to_string(),
        ),
        (
            "TACHYON_CACHE_TOKEN_SECRET",
            options.cache_token_secret.unwrap_or_default(),
        ),
        ("TACHYON_CORS_ALLOWED_ORIGINS", options.cors_allowed_origins),
    ];

    if let Some(api_base_url) = options.github_api_base_url {
        envs.push(("TACHYON_GITHUB_API_BASE_URL", api_base_url));
    }
    if let Some(funnel_host) = options.tailscale_funnel_host {
        envs.push(("TACHYON_TAILSCALE_FUNNEL_HOST", funnel_host));
    }
    if let Some(database_url) = options.database_url {
        envs.push(("DATABASE_URL", database_url));
    }

    let application = app::testing::configure().with_envs(envs).create();
    application
        .boot()
        .await
        .expect("tachyon-server test application failed to boot");

    let listeners = BoundListeners::bind_ephemeral_loopback()
        .await
        .expect("failed to bind three ephemeral loopback ports");
    let addrs = listeners
        .local_addrs()
        .expect("failed to read bound ephemeral surface addresses");

    let cache_tokens = cache_job_token_verifier(&application);
    let routers = build_surface_routers(&application).await;
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    let server_handle = tokio::spawn(async move {
        serve_surfaces(listeners, routers, async move {
            let _ = shutdown_rx.await;
        })
        .await
    });

    TestApp {
        app: application,
        addrs,
        control_plane_url: format!("http://{}", addrs.control_plane),
        webhook_url: format!("http://{}", addrs.webhook),
        container_url: format!("http://{}", addrs.container),
        client: reqwest::Client::new(),
        cache_tokens,
        webhook_secret: options.webhook_secret_plaintext,
        shutdown: Some(shutdown_tx),
        server_handle: Some(server_handle),
    }
}
