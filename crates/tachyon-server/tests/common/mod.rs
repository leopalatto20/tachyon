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

pub mod mock_github;

/// Throwaway RSA key used to sign App JWTs against mock GitHub servers.
pub const TEST_RSA_PKCS1_PEM: &str = "\
-----BEGIN RSA PRIVATE KEY-----
MIIEowIBAAKCAQEAouDZjUPwfJW40abjnBXmdkFusDP4Lcmkkb+t1cv4jyOlD1XS
R70govcS62tOFWt4e/KiXikuKmAHiZOiqXpk31v2ErHxm7+OLeP2E3kd6Z87MkNU
vUotttye1Wg5vvTsR1OvtoLAMdPwufqb7R2JIs5t/wjgYqbNj1tQ0ZPa/DM92XKD
jnaOOEeQIpa7rpgpjd7mgPmTEi0/wnTLDC8/KpMDyP8flindta40pmOxeOGHDaM9
lakf/DI3Yq7zDkAxzkgjyhFW9AZiwhYhxMtsDhdKyYIC8H1T8kPJ78JJXjzJMndY
lzNvnZ99F5xsjeYbeTYKrtE5KIxbFbTEj/Qx8QIDAQABAoIBAAIo4xmZbgXo4lN9
WAVI0Q5+XZ5eggrxYopANWjhVIFpYpXqeGhVHKqshgazHIzyKN3T4M1I1IDhVxg+
6eg/ZDkF+iRTUbXT+2mmXSvy7i+b2egXtnbwFd0X3c9Mm39ptfxYIrtTzoKaodWF
ei3Rt3DLte+syXTla1JcTp0Izd2MNvdxulsVa5yGi2OViZxShHel8k34KquhBVCs
dOOgPzQrwF23eK135Heq/jQ2jrDlGphKejv3c5aN/AEQumEc03zCPPK+HX2LJSJg
7QFy/9TxLh+2S0d3T+lrdjyerQ1c14HtCq3fdnxJsBcfsYRvW0AQzEgtDr8tM++K
EP6UsAECgYEA2gbWCMRNqkqdGyhVx9osClMdCLBJcrgOTvcSFAEwJw3yjBgdCkCg
wQo2e4wAhTVupmW2f1UzW2nj1YPHdUB9oWO61tB3893M7lOcNRgs7ec/OuL+zsze
f8+1h+a9ByGgGaMiL5FjOHP+9lFK7pUxmqQ9fVsuybJHwmkt+i3mUQECgYEAvz8c
ZClg89otR93+nKwGjMTMfFSGsfC/gmmmArqIbIlYImqGDfyyFEGS3PuGjVhs12hF
jhpBdjVXWZuFjlkKj/MHWQ8V7jwKHtiC8ZJmJJz4vgkmtFtrKfCo31KxsP3lMYsL
7FytDbLbCexiY7cMYl1aQQkAujgfvUd7JO0x8PECgYEA2XAX5YZhLoRbSspfQoGD
ioh5XEDz/0Uwf/BIR0soCssOKkmiLKdnqx3UWEK4AiHXyHuIFlWScoiYgEh8k6NN
p7cejz45YyzBRK5+CzWhGWKW3NOl6/jFrhIoqPCldIdEdE0NuwL0QUjt7hoE8Qw5
/E/wQyS89MqoZmsfP3KnUAECgYApEqnLTSO4W2QcKi4zgbKKav2rug+Pia/nlz8D
GQKRpNGb2prdyCaKuSaMdSyJkLMXdBp0EWl7tKsE4KTHVJIzJjOuydGg754Qz9kX
fqSXOmsljRuV4ohaYogyJjVpWK3vfPhbk+/KoF3wfKcI2Vg8i+YFT6SrWcBfS0nE
PXjbUQKBgGob56LR8X3o5zpz0ufrHv/GoyteKA5B72rtm4HeANKj3CKPeNn904Em
L9WkQxv0Y6i+gleYvNQ/IFVHI9QaPOLN49fctAgOYRy5+ozmgyf15scw1tyC7piz
Sfnivp3MQPX4zFz/1Tz9WNzRSTAWcwTmBStSZxqeKJlHRyaLZ39I
-----END RSA PRIVATE KEY-----";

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
    pub queue_connection: Option<String>,
    pub proxy_ca_dir: Option<std::path::PathBuf>,
    pub proxy_intercept_hosts: Option<String>,
    pub cache_dir: Option<std::path::PathBuf>,
    pub cache_max_bytes: Option<u64>,
    pub cache_capability_host: Option<String>,
    pub logs_dir: Option<std::path::PathBuf>,
    pub log_max_bytes_per_job: Option<u64>,
    pub poll_max_wait_seconds: Option<u64>,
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
            queue_connection: None,
            proxy_ca_dir: None,
            proxy_intercept_hosts: None,
            cache_dir: None,
            cache_max_bytes: None,
            cache_capability_host: Some("127.0.0.1".to_owned()),
            logs_dir: None,
            log_max_bytes_per_job: None,
            poll_max_wait_seconds: None,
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
    pub proxy_ca_dir: std::path::PathBuf,
    cleanup_proxy_ca_dir: bool,
    pub cache_dir: std::path::PathBuf,
    cleanup_cache_dir: bool,
    pub logs_dir: std::path::PathBuf,
    cleanup_logs_dir: bool,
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
        if self.cleanup_proxy_ca_dir {
            let _ = std::fs::remove_dir_all(&self.proxy_ca_dir);
        }
        if self.cleanup_cache_dir {
            let _ = std::fs::remove_dir_all(&self.cache_dir);
        }
        if self.cleanup_logs_dir {
            let _ = std::fs::remove_dir_all(&self.logs_dir);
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
    if let Some(queue_connection) = options.queue_connection {
        envs.push(("QUEUE_CONNECTION", queue_connection));
    }

    let (proxy_ca_dir, cleanup_proxy_ca_dir) = match options.proxy_ca_dir {
        Some(dir) => (dir, false),
        None => (
            std::env::temp_dir().join(format!(
                "tachyon-test-ca-{}-{}",
                std::process::id(),
                uuid::Uuid::new_v4()
            )),
            true,
        ),
    };
    envs.push(("TACHYON_PROXY_CA_DIR", proxy_ca_dir.display().to_string()));
    if let Some(intercept_hosts) = options.proxy_intercept_hosts {
        envs.push(("TACHYON_PROXY_INTERCEPT_HOSTS", intercept_hosts));
    }

    let (cache_dir, cleanup_cache_dir) = match options.cache_dir {
        Some(dir) => (dir, false),
        None => (
            std::env::temp_dir().join(format!(
                "tachyon-test-cache-{}-{}",
                std::process::id(),
                uuid::Uuid::new_v4()
            )),
            true,
        ),
    };
    envs.push(("TACHYON_CACHE_DIR", cache_dir.display().to_string()));
    if let Some(max_bytes) = options.cache_max_bytes {
        envs.push(("CACHE_MAX_BYTES", max_bytes.to_string()));
    }
    if let Some(cap_host) = options.cache_capability_host {
        envs.push(("TACHYON_CACHE_CAPABILITY_HOST", cap_host));
    }

    let (logs_dir, cleanup_logs_dir) = match options.logs_dir {
        Some(dir) => (dir, false),
        None => (
            std::env::temp_dir().join(format!(
                "tachyon-test-logs-{}-{}",
                std::process::id(),
                uuid::Uuid::new_v4()
            )),
            true,
        ),
    };
    envs.push(("TACHYON_LOGS_DIR", logs_dir.display().to_string()));
    if let Some(max_bytes) = options.log_max_bytes_per_job {
        envs.push(("TACHYON_LOG_MAX_BYTES_PER_JOB", max_bytes.to_string()));
    }

    if let Some(max_wait) = options.poll_max_wait_seconds {
        envs.push(("TACHYON_POLL_MAX_WAIT_SECONDS", max_wait.to_string()));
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
    let runtime = (*application.resolve::<app::services::DaemonRuntime>().await).clone();
    runtime.set_container_ingress_port(addrs.container.port());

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
        proxy_ca_dir,
        cleanup_proxy_ca_dir,
        cache_dir,
        cleanup_cache_dir,
        logs_dir,
        cleanup_logs_dir,
        shutdown: Some(shutdown_tx),
        server_handle: Some(server_handle),
    }
}

/// Unique on-disk SQLite URL so concurrently running black-box tests never share state.
pub fn unique_sqlite_url(label: &str) -> (String, std::path::PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let path = std::env::temp_dir().join(format!("tachyon-test-{label}-{}-{nanos}.sqlite", std::process::id()));
    let url = format!(
        "sqlite://{}?mode=rwc&journal_mode=wal&synchronous=normal&busy_timeout=5000",
        path.display()
    );
    (url, path)
}

/// Pair a GitHub App through the Control Plane so the broker can mint App JWTs.
pub async fn pair_github_app(server: &TestApp, webhook_secret: &str) {
    let response = server
        .client
        .post(server.control_url("/api/v1/github/setup"))
        .header(app::http::middleware::TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .json(&tachyon_shared::GithubAppSetupRequest {
            app_id: 424_242,
            slug: "tachyon-test".to_owned(),
            webhook_url: "https://tachyon.tailnet.ts.net/webhooks/github".to_owned(),
            private_key_pem: TEST_RSA_PKCS1_PEM.to_owned(),
            webhook_secret: webhook_secret.to_owned(),
            name: None,
            html_url: None,
        })
        .send()
        .await
        .expect("pair request");
    assert_eq!(response.status(), reqwest::StatusCode::OK, "GitHub App pairing failed");
}
