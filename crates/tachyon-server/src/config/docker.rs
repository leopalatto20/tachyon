use std::path::{Path, PathBuf};
use std::time::Duration;

use laravel::config::Section;

use crate::config::resolve_absolute_path;
use crate::support::{NonEmptyString, trim_non_empty};

/// Default path to the host Docker daemon Unix socket.
pub const DEFAULT_DOCKER_SOCKET_PATH: &str = "/var/run/docker.sock";

/// Default Docker image used for ephemeral Tachyon CI job containers.
pub const DEFAULT_RUNNER_IMAGE: &str = "tachyon-runner:local";

/// Default host directory for arch-scoped warm NVMe build caches.
pub const DEFAULT_WARM_CACHE_ROOT: &str = "storage/app/warm-cache";

/// Default grace period between `SIGTERM` and `SIGKILL` when stopping a job container.
pub const DEFAULT_STOP_GRACE_SECONDS: u64 = 10;

/// Default host memory headroom (in MiB) reserved for `tachyon-server`, `dockerd`, and the OS.
pub const DEFAULT_HOST_MEMORY_HEADROOM_MB: u64 = 1024;

/// Default per-container PIDs ceiling to prevent fork bombs from starving the host.
pub const DEFAULT_PIDS_LIMIT: i64 = 4096;

/// Default relative CPU weight (`cpu_shares`) enabling full burst access to idle host cores.
pub const DEFAULT_CPU_SHARES: i64 = 1024;

/// Default interval (in seconds) between periodic Orphan Reaper reconciliation passes.
pub const DEFAULT_REAPER_INTERVAL_SECONDS: u64 = 60;

/// Default launch grace window (in seconds) protecting newly created containers from premature reaping.
pub const DEFAULT_REAPER_LAUNCH_GRACE_SECONDS: u64 = 30;

/// Configuration for the local Bollard Docker task driver, warm cache mounts, and Orphan Reaper.
#[derive(Clone, Debug, Section)]
pub struct DockerConfig {
    /// Optional explicit Docker daemon Unix socket path. When unset, uses Bollard's local default.
    #[env("TACHYON_DOCKER_SOCKET_PATH")]
    pub socket_path: Option<String>,

    /// Default OCI image used for ephemeral job containers.
    #[env("TACHYON_RUNNER_IMAGE", default = "tachyon-runner:local")]
    pub runner_image: String,

    /// Host directory root under which `<os>-<arch>/<cache>` warm bind-mount directories live.
    #[env("TACHYON_WARM_CACHE_ROOT", default = "storage/app/warm-cache")]
    pub warm_cache_root: String,

    /// Optional BuildKit daemon endpoint (e.g. `tcp://127.0.0.1:1234` or `unix:///run/buildkit/buildkitd.sock`).
    /// When set and `repositories.docker_enabled == true`, exposed via `BUILDKIT_HOST` instead of raw socket mount
    /// unless `TACHYON_DOCKER_USE_HOST_SOCKET=true`.
    #[env("TACHYON_BUILDKIT_HOST")]
    pub buildkit_host: Option<String>,

    /// When `true` and `repositories.docker_enabled == true`, prefer binding the raw host Docker socket
    /// even when `TACHYON_BUILDKIT_HOST` is also configured.
    #[env("TACHYON_DOCKER_USE_HOST_SOCKET", default = false)]
    pub use_host_socket: bool,

    /// Graceful termination window in seconds (`SIGTERM` -> `SIGKILL`).
    #[env("TACHYON_CONTAINER_STOP_GRACE_SECONDS", default = 10)]
    pub stop_grace_seconds: u64,

    /// Host RAM headroom (in MiB) kept outside each container's hard memory ceiling.
    #[env("TACHYON_CONTAINER_HOST_MEMORY_HEADROOM_MB", default = 1024)]
    pub host_memory_headroom_mb: u64,

    /// Per-container `pids_limit` ceiling.
    #[env("TACHYON_CONTAINER_PIDS_LIMIT", default = 4096)]
    pub pids_limit: i64,

    /// Soft relative CPU weight (`cpu_shares`) for burst-capable host CPU access.
    #[env("TACHYON_CONTAINER_CPU_SHARES", default = 1024)]
    pub cpu_shares: i64,

    /// Periodic Orphan Reaper interval in seconds.
    #[env("TACHYON_REAPER_INTERVAL_SECONDS", default = 60)]
    pub reaper_interval_seconds: u64,

    /// Launch grace window in seconds for containers belonging to the current boot fencing token.
    #[env("TACHYON_REAPER_LAUNCH_GRACE_SECONDS", default = 30)]
    pub reaper_launch_grace_seconds: u64,
}

impl DockerConfig {
    /// Return the configured Docker socket path override, if non-empty.
    #[must_use]
    pub fn normalized_socket_path(&self) -> Option<PathBuf> {
        trim_non_empty(self.socket_path.as_deref()).map(PathBuf::from)
    }

    /// Return the host Docker socket path to bind-mount when raw socket mode is enabled.
    #[must_use]
    pub fn host_docker_socket_path(&self) -> PathBuf {
        self.normalized_socket_path()
            .unwrap_or_else(|| PathBuf::from(DEFAULT_DOCKER_SOCKET_PATH))
    }

    /// Return the configured BuildKit endpoint, if non-empty.
    #[must_use]
    pub fn normalized_buildkit_host(&self) -> Option<NonEmptyString> {
        NonEmptyString::parse_optional(self.buildkit_host.as_deref())
    }

    /// Return the normalized warm cache root path resolved to an absolute host directory.
    #[must_use]
    pub fn warm_cache_root_path(&self, base_path: &Path) -> PathBuf {
        resolve_absolute_path(Some(self.warm_cache_root.as_str()), DEFAULT_WARM_CACHE_ROOT, base_path)
    }

    /// Return the configured runner image, falling back to [`DEFAULT_RUNNER_IMAGE`] if blank.
    #[must_use]
    pub fn normalized_runner_image(&self) -> String {
        trim_non_empty(Some(self.runner_image.as_str()))
            .unwrap_or(DEFAULT_RUNNER_IMAGE)
            .to_owned()
    }

    #[must_use]
    pub fn stop_grace_period(&self) -> Duration {
        Duration::from_secs(self.stop_grace_seconds.max(1))
    }

    #[must_use]
    pub fn host_memory_headroom_bytes(&self) -> i64 {
        let bytes = self.host_memory_headroom_mb.saturating_mul(1024 * 1024);
        i64::try_from(bytes).unwrap_or(i64::MAX)
    }

    #[must_use]
    pub fn reaper_interval(&self) -> Duration {
        Duration::from_secs(self.reaper_interval_seconds.max(1))
    }

    #[must_use]
    pub fn reaper_launch_grace(&self) -> Duration {
        Duration::from_secs(self.reaper_launch_grace_seconds)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::services::docker::{ContainerLabels, ContainerSpec, FencingToken, TargetPlatform, WarmCacheLayout};
    use crate::support::{NonEmptyString, RunnerSlotId, WorkflowJobId};

    use super::*;

    #[test]
    fn relative_warm_cache_root_produces_absolute_bind_sources() {
        let config = DockerConfig {
            socket_path: None,
            runner_image: DEFAULT_RUNNER_IMAGE.to_owned(),
            warm_cache_root: DEFAULT_WARM_CACHE_ROOT.to_owned(),
            buildkit_host: None,
            use_host_socket: false,
            stop_grace_seconds: DEFAULT_STOP_GRACE_SECONDS,
            host_memory_headroom_mb: DEFAULT_HOST_MEMORY_HEADROOM_MB,
            pids_limit: DEFAULT_PIDS_LIMIT,
            cpu_shares: DEFAULT_CPU_SHARES,
            reaper_interval_seconds: DEFAULT_REAPER_INTERVAL_SECONDS,
            reaper_launch_grace_seconds: DEFAULT_REAPER_LAUNCH_GRACE_SECONDS,
        };

        let resolved = config.warm_cache_root_path(Path::new("."));
        assert!(
            resolved.is_absolute(),
            "expected absolute path, got {}",
            resolved.display()
        );
        assert!(resolved.ends_with("storage/app/warm-cache"));

        let layout = WarmCacheLayout::new(resolved, TargetPlatform::new("linux", "arm64"));
        let labels = ContainerLabels::new(
            RunnerSlotId::new(1),
            WorkflowJobId::new(1),
            FencingToken::new("boot-test", 1),
        );
        let spec =
            ContainerSpec::new(NonEmptyString::parse("tachyon-runner:local").unwrap(), labels).with_warm_caches(layout);

        let binds = spec.effective_binds();
        assert!(!binds.is_empty());
        for bind in &binds {
            let source = bind.split(':').next().unwrap_or("");
            assert!(
                Path::new(source).is_absolute(),
                "expected absolute bind source in `{bind}`"
            );
        }
    }
}
