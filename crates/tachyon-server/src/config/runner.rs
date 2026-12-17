use std::time::Duration;

use laravel::config::Section;

/// Default maximum job execution deadline when `repositories.timeout_seconds` is unset or non-positive (60 minutes).
pub const DEFAULT_JOB_TIMEOUT_SECONDS: u64 = 3600;

/// Default base backoff (in milliseconds) when releasing a job whose slot or repo concurrency is busy.
pub const DEFAULT_SLOT_BUSY_BACKOFF_BASE_MS: u64 = 1000;

/// Default maximum capped backoff (in milliseconds) when releasing a busy job.
pub const DEFAULT_SLOT_BUSY_BACKOFF_MAX_MS: u64 = 10_000;

/// Default embedded queue worker poll interval (in milliseconds) when idle.
pub const DEFAULT_WORKER_POLL_INTERVAL_MS: u64 = 500;

/// Default DB cancellation fallback poll interval (in milliseconds) for standalone `queue:work`.
pub const DEFAULT_STANDALONE_CANCEL_POLL_MS: u64 = 2000;

#[derive(Clone, Debug, Section)]
pub struct RunnerConfig {
    /// Stable unique identifier for the local runner node row.
    #[env("TACHYON_LOCAL_NODE_KEY", default = "local")]
    pub local_node_key: String,

    /// Optional display name override for the local runner node (defaults to detected hostname).
    #[env("TACHYON_LOCAL_NODE_NAME")]
    pub local_node_name: Option<String>,

    /// Target number of runner slots to maintain on the local node.
    #[env("TACHYON_LOCAL_SLOTS", default = 2)]
    pub local_slots: u32,

    /// Optional embedded queue worker concurrency override (clamped to `>= max(local_slots, 1)`).
    #[env("TACHYON_WORKER_CONCURRENCY")]
    pub worker_concurrency: Option<usize>,

    /// Idle poll interval (in milliseconds) for the embedded queue worker pool.
    #[env("TACHYON_WORKER_POLL_INTERVAL_MS", default = 500)]
    pub worker_poll_interval_ms: u64,

    /// Base backoff delay (in milliseconds) when releasing a job because slots or repo concurrency are busy.
    #[env("TACHYON_SLOT_BUSY_BACKOFF_BASE_MS", default = 1000)]
    pub slot_busy_backoff_base_ms: u64,

    /// Maximum capped backoff delay (in milliseconds) when releasing a busy job.
    #[env("TACHYON_SLOT_BUSY_BACKOFF_MAX_MS", default = 10_000)]
    pub slot_busy_backoff_max_ms: u64,

    /// Default job execution timeout in seconds (60 minutes).
    #[env("TACHYON_DEFAULT_JOB_TIMEOUT_SECONDS", default = 3600)]
    pub default_job_timeout_seconds: u64,

    /// Database cancellation poll interval (in milliseconds) used when running outside `serve` (`queue:work`).
    #[env("TACHYON_STANDALONE_CANCEL_POLL_MS", default = 2000)]
    pub standalone_cancel_poll_ms: u64,
}

impl RunnerConfig {
    /// Effective embedded queue worker concurrency, always sized `>= max(local_slots, 1)`.
    #[must_use]
    pub fn effective_worker_concurrency(&self) -> usize {
        let slots = usize::try_from(self.local_slots).unwrap_or(1).max(1);
        self.worker_concurrency.unwrap_or(slots).max(slots)
    }

    #[must_use]
    pub fn worker_poll_interval(&self) -> Duration {
        Duration::from_millis(self.worker_poll_interval_ms.max(10))
    }

    #[must_use]
    pub fn slot_busy_backoff_base(&self) -> Duration {
        Duration::from_millis(self.slot_busy_backoff_base_ms.max(10))
    }

    #[must_use]
    pub fn slot_busy_backoff_max(&self) -> Duration {
        let base = self.slot_busy_backoff_base_ms.max(10);
        Duration::from_millis(self.slot_busy_backoff_max_ms.max(base))
    }

    #[must_use]
    pub fn default_job_timeout(&self) -> Duration {
        Duration::from_secs(self.default_job_timeout_seconds.max(1))
    }

    #[must_use]
    pub fn standalone_cancel_poll_interval(&self) -> Duration {
        Duration::from_millis(self.standalone_cancel_poll_ms.max(50))
    }
}
