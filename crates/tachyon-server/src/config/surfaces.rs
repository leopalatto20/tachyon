use std::collections::BTreeSet;

use laravel::config::Section;

/// Default maximum raw request body size accepted on the Webhook Ingress surface (1 MiB).
pub const DEFAULT_WEBHOOK_MAX_BODY_BYTES: usize = 1_048_576;

/// Default Tailscale dev-bypass login identity when `TACHYON_TAILSCALE_DEV_BYPASS=true`
/// and the peer connects over loopback.
pub const DEFAULT_DEV_LOGIN: &str = "dev@local";

/// Listener addresses and per-surface security settings for Tachyon's three HTTP trust zones.
#[derive(Clone, Debug, Section)]
pub struct SurfacesConfig {
    /// Bind host for the Control Plane listener (loopback behind Tailscale Serve).
    #[env("TACHYON_CONTROL_PLANE_HOST", default = "127.0.0.1")]
    pub control_plane_host: String,

    /// Port for the Webhook Ingress listener (bound to `127.0.0.1` behind Tailscale Funnel).
    #[env("TACHYON_WEBHOOK_PORT", default = 8001)]
    pub webhook_port: u16,

    /// Maximum unauthenticated raw body size (in bytes) accepted by Webhook Ingress before HMAC verification.
    #[env("TACHYON_WEBHOOK_MAX_BODY_BYTES", default = 1_048_576)]
    pub webhook_max_body_bytes: usize,

    /// Explicit bind IP for the Container Ingress listener.
    /// When unset, Tachyon prefers the Docker bridge IP (`172.17.0.1`) and falls back to `127.0.0.1`.
    #[env("TACHYON_CACHE_BIND")]
    pub cache_bind: Option<String>,

    /// Port for the Container Ingress listener.
    #[env("TACHYON_CACHE_PORT", default = 8002)]
    pub cache_port: u16,

    /// Comma-separated allowlist of `Tailscale-User-Login` identities permitted on the Control Plane.
    /// An empty allowlist fails closed.
    #[env("TACHYON_TAILSCALE_ALLOWED_LOGINS", default = "")]
    pub tailscale_allowed_logins: String,

    /// Explicit opt-in dev bypass for Control Plane auth.
    /// Honored only when enabled, the app is not in `production`, and the peer connects over loopback.
    #[env("TACHYON_TAILSCALE_DEV_BYPASS", default = false)]
    pub tailscale_dev_bypass: bool,

    /// Login identity recorded when the loopback dev bypass is active.
    #[env("TACHYON_TAILSCALE_DEV_LOGIN", default = "dev@local")]
    pub tailscale_dev_login: String,

    /// `APP_KEY`-encrypted GitHub webhook secret (created via `laravel::crypt::encrypt_string`).
    /// Missing or undecryptable values fail closed on Webhook Ingress.
    #[env("TACHYON_GITHUB_WEBHOOK_SECRET_ENCRYPTED")]
    pub github_webhook_secret_encrypted: Option<String>,

    /// Optional explicit signing secret for `CacheJobToken`.
    /// When omitted, a domain-separated key is derived from `APP_KEY`. Missing keys fail closed.
    #[env("TACHYON_CACHE_TOKEN_SECRET")]
    pub cache_token_secret: Option<String>,

    /// Server-side cap (in seconds) on the `wait` deadline of `GET /api/v1/poll` blocking queries.
    #[env("TACHYON_POLL_MAX_WAIT_SECONDS", default = 60)]
    pub poll_max_wait_seconds: u64,
}

impl SurfacesConfig {
    /// Clamp a client-requested poll `wait` to the configured server cap.
    #[must_use]
    pub fn capped_poll_wait(&self, requested_seconds: u64) -> std::time::Duration {
        std::time::Duration::from_secs(requested_seconds.min(self.poll_max_wait_seconds))
    }

    /// Parse and normalize the configured `Tailscale-User-Login` allowlist.
    #[must_use]
    pub fn normalized_tailscale_allowlist(&self) -> BTreeSet<String> {
        parse_normalized_allowlist(&self.tailscale_allowed_logins)
    }

    /// Return the normalized dev-bypass login identity.
    #[must_use]
    pub fn normalized_dev_login(&self) -> String {
        let trimmed = self.tailscale_dev_login.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            DEFAULT_DEV_LOGIN.to_owned()
        } else {
            trimmed
        }
    }
}

/// Normalize a comma-separated list of Tailscale logins by trimming whitespace and lowercasing.
#[must_use]
pub fn parse_normalized_allowlist(raw: &str) -> BTreeSet<String> {
    raw.split(',')
        .map(|entry| entry.trim().to_ascii_lowercase())
        .filter(|entry| !entry.is_empty())
        .collect()
}
