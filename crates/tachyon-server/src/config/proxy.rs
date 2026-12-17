use std::path::{Path, PathBuf};
use std::time::Duration;

use laravel::config::Section;

use crate::services::proxy::HostAllowlist;

/// Default directory (relative to `app.base_path`) for persisting Tachyon's local proxy Root CA.
pub const DEFAULT_PROXY_CA_DIR: &str = "storage/app/proxy-ca";

/// Default comma-separated allowlist of GitHub Actions hostnames subject to TLS interception.
pub const DEFAULT_PROXY_INTERCEPT_HOSTS: &str =
    "results-receiver.actions.githubusercontent.com,pipelines*.actions.githubusercontent.com";

/// Default maximum number of minted leaf TLS `ServerConfig`s retained in memory.
pub const DEFAULT_LEAF_CERT_CACHE_CAPACITY: usize = 256;

/// Default validity window (24 hours) for minted leaf TLS certificates.
pub const DEFAULT_LEAF_CERT_TTL_SECONDS: u64 = 86_400;

/// Configuration for Tachyon's Container Ingress explicit forward HTTPS proxy and local Root CA.
#[derive(Clone, Debug, Section)]
pub struct ProxyConfig {
    /// Directory storing `ca.crt` (public PEM) and `ca.key.enc` (`APP_KEY`-encrypted private key).
    #[env("TACHYON_PROXY_CA_DIR", default = "storage/app/proxy-ca")]
    pub ca_dir: String,

    /// Comma-separated hostnames or single-label wildcard patterns (`*`) eligible for TLS bumping.
    /// Non-matching hosts are blindly TCP-spliced without TLS termination.
    #[env(
        "TACHYON_PROXY_INTERCEPT_HOSTS",
        default = "results-receiver.actions.githubusercontent.com,pipelines*.actions.githubusercontent.com"
    )]
    pub intercept_hosts: String,

    /// Maximum number of minted leaf certificates cached in memory.
    #[env("TACHYON_PROXY_LEAF_CACHE_CAPACITY", default = 256)]
    pub leaf_cache_capacity: usize,

    /// Validity lifetime (in seconds) of on-the-fly minted leaf certificates.
    #[env("TACHYON_PROXY_LEAF_TTL_SECONDS", default = 86400)]
    pub leaf_ttl_seconds: u64,
}

impl ProxyConfig {
    /// Resolve the on-disk CA directory relative to `base_path` when configured as a relative path.
    #[must_use]
    pub fn ca_dir_path(&self, base_path: &Path) -> PathBuf {
        let trimmed = self.ca_dir.trim();
        let raw = if trimmed.is_empty() {
            PathBuf::from(DEFAULT_PROXY_CA_DIR)
        } else {
            PathBuf::from(trimmed)
        };
        if raw.is_absolute() { raw } else { base_path.join(raw) }
    }

    /// Parse the configured `intercept_hosts` allowlist into normalized hostname patterns.
    #[must_use]
    pub fn intercept_host_allowlist(&self) -> HostAllowlist {
        HostAllowlist::parse(&self.intercept_hosts)
    }

    /// Bounded in-memory leaf certificate cache capacity (always at least 1).
    #[must_use]
    pub fn effective_leaf_cache_capacity(&self) -> usize {
        self.leaf_cache_capacity.max(1)
    }

    /// Leaf certificate validity duration (always at least 60 seconds).
    #[must_use]
    pub fn leaf_ttl(&self) -> Duration {
        Duration::from_secs(self.leaf_ttl_seconds.max(60))
    }
}
