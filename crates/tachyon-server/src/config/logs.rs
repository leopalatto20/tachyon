use std::path::{Path, PathBuf};
use std::time::Duration;

use laravel::config::Section;

use crate::support::trim_non_empty;

/// Default directory (relative to `app.base_path`) for per-job append-only NVMe logs and sidecar indexes.
pub const DEFAULT_LOGS_DIR: &str = "storage/app/logs";

/// Default maximum persisted log bytes per job before truncating further disk writes (50 MiB).
pub const DEFAULT_LOG_MAX_BYTES_PER_JOB: u64 = 50 * 1024 * 1024;

/// Default retention window (in days) for completed job log files on NVMe.
pub const DEFAULT_LOG_RETENTION_DAYS: u64 = 14;

/// Default periodic interval (in seconds) between scheduled log retention pruning passes (1 hour).
pub const DEFAULT_LOG_PRUNE_INTERVAL_SECONDS: u64 = 3_600;

/// Configuration for Tachyon's NVMe job log persistence, per-job size cap, and retention pruning.
#[derive(Clone, Debug, Section)]
pub struct LogsConfig {
    /// Directory storing `<job_id>.log` and `<job_id>.idx` files. Resolved relative to `app.base_path` when relative.
    #[env("TACHYON_LOGS_DIR", default = "storage/app/logs")]
    pub logs_dir: String,

    /// Maximum bytes written to a single `<job_id>.log` file before emitting a truncation marker.
    #[env("TACHYON_LOG_MAX_BYTES_PER_JOB", default = 52_428_800)]
    pub max_bytes_per_job: u64,

    /// Number of days to retain job log files on disk before scheduled retention pruning deletes them.
    #[env("TACHYON_LOG_RETENTION_DAYS", default = 14)]
    pub retention_days: u64,

    /// Periodic interval (in seconds) between in-process log retention pruning passes.
    #[env("TACHYON_LOG_PRUNE_INTERVAL_SECONDS", default = 3600)]
    pub prune_interval_seconds: u64,
}

impl LogsConfig {
    /// Resolve the NVMe logs directory relative to `base_path` when configured as a relative path.
    #[must_use]
    pub fn logs_dir_path(&self, base_path: &Path) -> PathBuf {
        let raw = PathBuf::from(trim_non_empty(Some(self.logs_dir.as_str())).unwrap_or(DEFAULT_LOGS_DIR));
        if raw.is_absolute() { raw } else { base_path.join(raw) }
    }

    /// Per-job byte cap (always at least 4 KiB so truncation markers and minimal diagnostics fit).
    #[must_use]
    pub fn effective_max_bytes_per_job(&self) -> u64 {
        self.max_bytes_per_job.max(4096)
    }

    /// Retention duration for NVMe log files.
    #[must_use]
    pub fn retention_duration(&self) -> Duration {
        Duration::from_secs(self.retention_days.saturating_mul(86_400))
    }

    /// Periodic retention pruning interval (always at least 1 second).
    #[must_use]
    pub fn prune_interval(&self) -> Duration {
        Duration::from_secs(self.prune_interval_seconds.max(1))
    }
}
