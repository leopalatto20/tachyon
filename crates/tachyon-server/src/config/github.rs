use std::time::Duration;

use laravel::config::Section;

/// Default GitHub REST API base URL.
pub const DEFAULT_GITHUB_API_BASE_URL: &str = "https://api.github.com";

/// Default GitHub web base URL used for App Manifest registration redirects.
pub const DEFAULT_GITHUB_WEB_BASE_URL: &str = "https://github.com";

/// GitHub REST API version header pinned across all outgoing requests.
pub const GITHUB_API_VERSION: &str = "2022-11-28";

/// Configuration for Tachyon's GitHub App credential broker and REST client.
#[derive(Clone, Debug, Section)]
pub struct GitHubConfig {
    /// Base URL for GitHub REST API requests (overridable for GHES or mock servers).
    #[env("TACHYON_GITHUB_API_BASE_URL", default = "https://api.github.com")]
    pub api_base_url: String,

    /// Base URL for GitHub web endpoints (Manifest flow form target).
    #[env("TACHYON_GITHUB_WEB_BASE_URL", default = "https://github.com")]
    pub web_base_url: String,

    /// Explicit public webhook URL (e.g. Tailscale Funnel endpoint `https://host.ts.net/webhooks/github`).
    #[env("TACHYON_WEBHOOK_PUBLIC_URL")]
    pub webhook_public_url: Option<String>,

    /// Tailscale Funnel hostname used to auto-populate `https://<host>/webhooks/github` when
    /// `TACHYON_WEBHOOK_PUBLIC_URL` is not set.
    #[env("TACHYON_TAILSCALE_FUNNEL_HOST")]
    pub tailscale_funnel_host: Option<String>,

    /// How many seconds before expiry an installation access token is proactively refreshed.
    #[env("TACHYON_GITHUB_TOKEN_REFRESH_AHEAD_SECONDS", default = 300)]
    pub token_refresh_ahead_seconds: u64,

    /// Maximum number of retries on GitHub rate-limit (`429` / `403` with `Retry-After`) responses.
    #[env("TACHYON_GITHUB_MAX_RATE_LIMIT_RETRIES", default = 3)]
    pub max_rate_limit_retries: u32,

    /// Maximum `Retry-After` sleep duration (in seconds) before failing with rate-limit error.
    #[env("TACHYON_GITHUB_MAX_RETRY_AFTER_SECONDS", default = 60)]
    pub max_retry_after_seconds: u64,

    /// Lifetime (in seconds) of a CSRF `state` token issued for GitHub App Manifest registration.
    #[env("TACHYON_GITHUB_MANIFEST_STATE_TTL_SECONDS", default = 900)]
    pub manifest_state_ttl_seconds: i64,
}

impl GitHubConfig {
    #[must_use]
    pub fn normalized_api_base_url(&self) -> String {
        let trimmed = self.api_base_url.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            DEFAULT_GITHUB_API_BASE_URL.to_owned()
        } else {
            trimmed.to_owned()
        }
    }

    #[must_use]
    pub fn normalized_web_base_url(&self) -> String {
        let trimmed = self.web_base_url.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            DEFAULT_GITHUB_WEB_BASE_URL.to_owned()
        } else {
            trimmed.to_owned()
        }
    }

    #[must_use]
    pub fn refresh_ahead_duration(&self) -> Duration {
        Duration::from_secs(self.token_refresh_ahead_seconds)
    }

    #[must_use]
    pub fn max_retry_after_duration(&self) -> Duration {
        Duration::from_secs(self.max_retry_after_seconds)
    }

    /// Resolve a configured public webhook URL from explicit config or Tailscale Funnel host.
    #[must_use]
    pub fn configured_webhook_url(&self) -> Option<String> {
        if let Some(url) = self
            .webhook_public_url
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            return Some(url.to_owned());
        }

        self.tailscale_funnel_host
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|host| {
                let host = host
                    .trim_start_matches("https://")
                    .trim_start_matches("http://")
                    .trim_end_matches('/');
                format!("https://{host}/webhooks/github")
            })
    }
}
