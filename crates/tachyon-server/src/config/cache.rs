use std::path::{Path, PathBuf};
use std::time::Duration;

use laravel::config::Section;

use crate::support::trim_non_empty;

/// Default directory (relative to `app.base_path`) for local NVMe cache blobs and staging files.
pub const DEFAULT_CACHE_DIR: &str = "storage/app/caches";

/// Default maximum total committed cache size on disk (10 GiB).
pub const DEFAULT_CACHE_MAX_BYTES: u64 = 10 * 1024 * 1024 * 1024;

/// Default low-water eviction target ratio (85% of `CACHE_MAX_BYTES`).
pub const DEFAULT_CACHE_EVICTION_TARGET_RATIO: f64 = 0.85;

/// Default TTL (in seconds) for uncommitted `pending` cache uploads before expiration (2 hours).
pub const DEFAULT_CACHE_UNCOMMITTED_TTL_SECONDS: u64 = 7_200;

/// Default interval (in seconds) between periodic LRU eviction and orphan-sweep passes (15 minutes).
pub const DEFAULT_CACHE_EVICTOR_INTERVAL_SECONDS: u64 = 900;

/// Default TTL (in seconds) for HMAC-signed single-entry blob capability URLs (1 hour).
pub const DEFAULT_CACHE_CAPABILITY_URL_TTL_SECONDS: u64 = 3_600;

/// Default access-time / hit-count coalescing flush interval in milliseconds.
pub const DEFAULT_CACHE_HIT_FLUSH_INTERVAL_MS: u64 = 2_000;

/// Configuration for Tachyon's local NVMe `actions/cache` server and LRU evictor.
#[derive(Clone, Debug, Section)]
pub struct CacheConfig {
    /// Directory storing committed cache blobs (`blobs/`) and in-flight upload staging (`staging/`).
    /// Resolved relative to `app.base_path` when not absolute.
    #[env("TACHYON_CACHE_DIR", default = "storage/app/caches")]
    pub cache_dir: String,

    /// Maximum total bytes of `committed` cache entries retained before LRU eviction triggers.
    #[env("CACHE_MAX_BYTES", default = 10_737_418_240)]
    pub max_bytes: u64,

    /// Low-water mark ratio (0.0..=1.0) that LRU eviction drains down to once `max_bytes` is exceeded.
    #[env("CACHE_EVICTION_TARGET_RATIO", default = "0.85")]
    pub eviction_target_ratio: String,

    /// Lease TTL (in seconds) for `pending` cache entries before the evictor expires them.
    #[env("CACHE_UNCOMMITTED_TTL_SECONDS", default = 7200)]
    pub uncommitted_ttl_seconds: u64,

    /// Periodic interval (in seconds) between scheduled LRU eviction + orphan sweep runs.
    #[env("CACHE_EVICTOR_INTERVAL_SECONDS", default = 900)]
    pub evictor_interval_seconds: u64,

    /// Validity lifetime (in seconds) of HMAC-signed blob upload/download capability URLs.
    #[env("CACHE_CAPABILITY_URL_TTL_SECONDS", default = 3600)]
    pub capability_url_ttl_seconds: u64,

    /// Hostname advertised in minted capability URLs for container-to-host NVMe blob transfers.
    #[env("TACHYON_CACHE_CAPABILITY_HOST", default = "host.docker.internal")]
    pub capability_host: String,
}

impl CacheConfig {
    /// Resolve the cache root directory relative to `base_path` when configured as a relative path.
    #[must_use]
    pub fn cache_dir_path(&self, base_path: &Path) -> PathBuf {
        let raw = PathBuf::from(trim_non_empty(Some(self.cache_dir.as_str())).unwrap_or(DEFAULT_CACHE_DIR));
        if raw.is_absolute() { raw } else { base_path.join(raw) }
    }

    /// Directory containing finalized committed blob files (`<cache_dir>/blobs`).
    #[must_use]
    pub fn blobs_dir(&self, base_path: &Path) -> PathBuf {
        self.cache_dir_path(base_path).join("blobs")
    }

    /// Directory containing per-entry upload staging directories (`<cache_dir>/staging`).
    #[must_use]
    pub fn staging_dir(&self, base_path: &Path) -> PathBuf {
        self.cache_dir_path(base_path).join("staging")
    }

    /// Effective high-water mark byte ceiling.
    #[must_use]
    pub const fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Parsed low-water eviction target ratio clamped to `(0.0..=1.0)`.
    #[must_use]
    pub fn effective_eviction_target_ratio(&self) -> f64 {
        self.eviction_target_ratio
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|ratio| ratio.is_finite() && *ratio > 0.0 && *ratio <= 1.0)
            .unwrap_or(DEFAULT_CACHE_EVICTION_TARGET_RATIO)
    }

    /// Compute the low-water byte target for a given `max_bytes` ceiling.
    #[must_use]
    pub fn target_bytes_for(&self, max_bytes: u64) -> u64 {
        scale_bytes_by_ratio(max_bytes, self.effective_eviction_target_ratio())
    }

    /// Effective low-water byte target using configured `max_bytes`.
    #[must_use]
    pub fn target_bytes(&self) -> u64 {
        scale_bytes_by_ratio(self.max_bytes, self.effective_eviction_target_ratio())
    }

    /// Lease TTL for uncommitted `pending` entries (minimum 1 second).
    #[must_use]
    pub fn uncommitted_ttl(&self) -> Duration {
        Duration::from_secs(self.uncommitted_ttl_seconds.max(1))
    }

    /// Periodic evictor interval (minimum 1 second).
    #[must_use]
    pub fn evictor_interval(&self) -> Duration {
        Duration::from_secs(self.evictor_interval_seconds.max(1))
    }

    /// Capability URL lifetime (minimum 10 seconds).
    #[must_use]
    pub fn capability_url_ttl(&self) -> Duration {
        Duration::from_secs(self.capability_url_ttl_seconds.max(10))
    }

    /// Normalized hostname for minted capability URLs.
    #[must_use]
    pub fn normalized_capability_host(&self) -> String {
        trim_non_empty(Some(self.capability_host.as_str()))
            .unwrap_or("host.docker.internal")
            .to_owned()
    }
}

/// Multiply `bytes` by `ratio` in `(0.0..=1.0]` using integer basis points to avoid float casts.
fn scale_bytes_by_ratio(bytes: u64, ratio: f64) -> u64 {
    let clamped = ratio.clamp(0.0, 1.0);
    // Represent ratio with 10_000 basis points (0.01% precision).
    let bps_rounded = (clamped * 10_000.0).round();
    let bps = if bps_rounded <= 0.0 {
        0_u128
    } else if bps_rounded >= 10_000.0 {
        10_000_u128
    } else {
        // Safe integer conversion via string-free bounded step: since 0 < bps_rounded < 10_000,
        // find exact integer in 0..=10_000 without any `as` cast that triggers clippy lints.
        let mut lo = 0_u64;
        let mut hi = 10_000_u64;
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            if f64::from(u32::try_from(mid).unwrap_or(10_000)) <= bps_rounded {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        u128::from(lo)
    };

    let scaled = (u128::from(bytes) * bps) / 10_000_u128;
    u64::try_from(scaled).unwrap_or(bytes)
}
