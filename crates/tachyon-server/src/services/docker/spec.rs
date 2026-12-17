use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use crate::config::docker::{DEFAULT_CPU_SHARES, DEFAULT_PIDS_LIMIT, DEFAULT_STOP_GRACE_SECONDS, DockerConfig};
use crate::models::Repository;
use crate::services::docker::cache::WarmCacheLayout;
use crate::services::docker::fencing::{ContainerLabels, ParsedContainerLabels};
use crate::services::proxy::PROXY_BASIC_USERNAME;
use crate::support::{NonEmptyString, SecretString};

/// Extra-host mapping allowing job containers to reach Tachyon's Container Ingress listener on the host.
pub const HOST_GATEWAY_EXTRA_HOST: &str = "host.docker.internal:host-gateway";

/// Hostname containers use to reach Tachyon's Container Ingress listener.
pub const HOST_GATEWAY_NAME: &str = "host.docker.internal";

/// Container-side mount path for the host Docker daemon socket when [`DockerCapability::HostSocket`] is active.
pub const CONTAINER_DOCKER_SOCKET_PATH: &str = "/var/run/docker.sock";

/// Container-side read-only mount path for Tachyon's local proxy Root CA certificate PEM.
///
/// Activating this mount triggers `docker/entrypoint.sh`'s multi-runtime trust store injection
/// (OpenSSL/`.NET`, Node, Python, curl, and git).
pub const CONTAINER_CA_CERT_PATH: &str = "/run/tachyon/ca.crt";

/// Default `NO_PROXY` / `no_proxy` bypass list injected alongside `HTTPS_PROXY`.
pub const DEFAULT_CONTAINER_NO_PROXY: &str = "localhost,127.0.0.1,host.docker.internal";

/// Minimum hard memory ceiling (256 MiB) when host RAM detection yields a very small value.
const MIN_HARD_MEMORY_CEILING_BYTES: i64 = 256 * 1024 * 1024;

/// Opaque Docker container identifier returned by `ContainerDriver::create`.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct ContainerId(NonEmptyString);

impl ContainerId {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        NonEmptyString::parse(raw).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for ContainerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Exit status reported by Docker when a container terminates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContainerExit {
    pub status_code: i64,
    pub error: Option<String>,
}

impl ContainerExit {
    #[must_use]
    pub const fn succeeded(&self) -> bool {
        self.status_code == 0 && self.error.is_none()
    }
}

/// Normalized Docker container lifecycle state used by the Orphan Reaper.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ContainerState {
    Created,
    Running,
    Paused,
    Restarting,
    Removing,
    Exited,
    Dead,
    Unknown(String),
}

impl ContainerState {
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "created" => Self::Created,
            "running" => Self::Running,
            "paused" => Self::Paused,
            "restarting" => Self::Restarting,
            "removing" => Self::Removing,
            "exited" => Self::Exited,
            "dead" => Self::Dead,
            other => Self::Unknown(other.to_owned()),
        }
    }

    /// Returns `true` when the container has already exited or died and only needs cleanup.
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(self, Self::Exited | Self::Dead)
    }
}

/// Snapshot of a `managed-by=tachyon` container returned by `ContainerDriver::list_managed`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManagedContainer {
    pub id: ContainerId,
    pub name: Option<String>,
    pub state: ContainerState,
    pub created_at_unix: Option<i64>,
    pub labels: ParsedContainerLabels,
}

/// Conditional Docker / BuildKit access granted to a job container.
///
/// Only repositories with `repositories.docker_enabled == true` may receive either BuildKit
/// or host Docker socket access.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum DockerCapability {
    /// No Docker socket or BuildKit endpoint is exposed (`repositories.docker_enabled == false`).
    #[default]
    Disabled,
    /// Expose a BuildKit daemon endpoint via `BUILDKIT_HOST` without mounting `/var/run/docker.sock`.
    BuildKit { endpoint: NonEmptyString },
    /// Bind-mount the host Docker socket into `/var/run/docker.sock` and set `DOCKER_HOST`.
    ///
    /// # Security & Privilege Boundary
    /// Mounting the raw host Docker socket grants the job container root-equivalent control over
    /// the host `dockerd` daemon. Containers launched by the job are created as **sibling
    /// containers** directly on the host daemon, outside this job container's cgroup memory/PID
    /// ceilings and without Tachyon's `managed-by=tachyon` labels. Only enable for trusted
    /// repositories (`repositories.docker_enabled == true`).
    HostSocket { host_socket_path: PathBuf },
}

impl DockerCapability {
    /// Resolve the container's Docker capability strictly from `repositories.docker_enabled` and `DockerConfig`.
    #[must_use]
    pub fn from_docker_enabled(docker_enabled: bool, config: &DockerConfig) -> Self {
        if !docker_enabled {
            return Self::Disabled;
        }

        if !config.use_host_socket
            && let Some(endpoint) = config.normalized_buildkit_host()
        {
            return Self::BuildKit { endpoint };
        }

        Self::HostSocket {
            host_socket_path: config.host_docker_socket_path(),
        }
    }

    /// Resolve the container's Docker capability for a [`Repository`] row.
    #[must_use]
    pub fn from_repository(repo: &Repository, config: &DockerConfig) -> Self {
        Self::from_docker_enabled(repo.docker_enabled, config)
    }

    /// Optional Docker socket bind-mount (`<host_socket>:/var/run/docker.sock`).
    #[must_use]
    pub fn bind_spec(&self) -> Option<String> {
        match self {
            Self::HostSocket { host_socket_path } => Some(format!(
                "{}:{}",
                host_socket_path.display(),
                CONTAINER_DOCKER_SOCKET_PATH
            )),
            Self::Disabled | Self::BuildKit { .. } => None,
        }
    }

    /// Optional environment variable exposing the enabled Docker/BuildKit endpoint.
    #[must_use]
    pub fn env_var(&self) -> Option<(&'static str, String)> {
        match self {
            Self::Disabled => None,
            Self::BuildKit { endpoint } => Some(("BUILDKIT_HOST", endpoint.as_str().to_owned())),
            Self::HostSocket { .. } => Some(("DOCKER_HOST", format!("unix://{CONTAINER_DOCKER_SOCKET_PATH}"))),
        }
    }
}

/// Burst-capable cgroup resource configuration protecting `tachyon-server` and `dockerd`.
///
/// Uses soft CPU/RAM defaults (`cpu_shares`, `memory_reservation`) so single jobs can burst across
/// idle host cores and RAM, paired with a hard host-headroom memory ceiling (`memory`) and
/// `pids_limit` so runaway jobs cannot OOM-kill or fork-bomb the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResourceLimits {
    pub cpu_shares: Option<i64>,
    pub memory_reservation_bytes: Option<i64>,
    pub memory_hard_limit_bytes: Option<i64>,
    pub pids_limit: Option<i64>,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            cpu_shares: Some(DEFAULT_CPU_SHARES),
            memory_reservation_bytes: None,
            memory_hard_limit_bytes: None,
            pids_limit: Some(DEFAULT_PIDS_LIMIT),
        }
    }
}

impl ResourceLimits {
    /// Compute burst-capable defaults from detected host RAM, configured slot count, and `DockerConfig`.
    #[must_use]
    pub fn from_host_memory(total_memory_bytes: i64, local_slots: u32, config: &DockerConfig) -> Self {
        let headroom = config.host_memory_headroom_bytes();
        let hard_limit = if total_memory_bytes > 0 {
            let ten_percent = total_memory_bytes / 10;
            let reserved = headroom.max(ten_percent);
            Some((total_memory_bytes - reserved).max(MIN_HARD_MEMORY_CEILING_BYTES))
        } else {
            None
        };

        let reservation = hard_limit.map(|ceiling| {
            let divisor = i64::from(local_slots.max(1));
            (ceiling / divisor).max(MIN_HARD_MEMORY_CEILING_BYTES).min(ceiling)
        });

        Self {
            cpu_shares: (config.cpu_shares > 0).then_some(config.cpu_shares),
            memory_reservation_bytes: reservation,
            memory_hard_limit_bytes: hard_limit,
            pids_limit: (config.pids_limit > 0).then_some(config.pids_limit),
        }
    }
}

/// Scoped proxy environment and read-only Root CA bind-mount injected into a job container.
#[derive(Clone)]
pub struct ProxyInjection {
    pub ca_cert_host_path: PathBuf,
    pub https_proxy_url: SecretString,
    pub no_proxy: String,
}

impl ProxyInjection {
    /// Construct a scoped `HTTPS_PROXY` + `NO_PROXY` + `/run/tachyon/ca.crt:ro` injection for a job.
    #[must_use]
    pub fn for_container_ingress(ca_cert_host_path: PathBuf, ingress_port: u16, job_token: &SecretString) -> Self {
        let proxy_url = format!(
            "http://{PROXY_BASIC_USERNAME}:{}@{HOST_GATEWAY_NAME}:{ingress_port}",
            job_token.expose_secret()
        );
        Self {
            ca_cert_host_path,
            https_proxy_url: SecretString::new(proxy_url),
            no_proxy: DEFAULT_CONTAINER_NO_PROXY.to_owned(),
        }
    }

    /// Read-only bind specification (`<host_ca_path>:/run/tachyon/ca.crt:ro`).
    #[must_use]
    pub fn ca_bind_spec(&self) -> String {
        format!("{}:{CONTAINER_CA_CERT_PATH}:ro", self.ca_cert_host_path.display())
    }
}

impl fmt::Debug for ProxyInjection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyInjection")
            .field("ca_cert_host_path", &self.ca_cert_host_path)
            .field("https_proxy_url", &"[REDACTED]")
            .field("no_proxy", &self.no_proxy)
            .finish()
    }
}

impl PartialEq for ProxyInjection {
    fn eq(&self, other: &Self) -> bool {
        self.ca_cert_host_path == other.ca_cert_host_path
            && self.https_proxy_url.expose_secret() == other.https_proxy_url.expose_secret()
            && self.no_proxy == other.no_proxy
    }
}

impl Eq for ProxyInjection {}

/// Typed specification for an ephemeral Tachyon CI job container.
///
/// Keeps `T-08` (slot leasing / JIT runner config) and `T-09` (proxy & cache ingress env vars)
/// decoupled from raw `bollard` wire types.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContainerSpec {
    pub image: NonEmptyString,
    pub name: Option<NonEmptyString>,
    pub cmd: Vec<String>,
    pub entrypoint: Option<Vec<String>>,
    pub working_dir: Option<NonEmptyString>,
    pub env: BTreeMap<String, String>,
    pub labels: ContainerLabels,
    pub warm_caches: Option<WarmCacheLayout>,
    pub proxy: Option<ProxyInjection>,
    pub extra_binds: Vec<String>,
    pub resources: ResourceLimits,
    pub docker_capability: DockerCapability,
    pub stop_grace_period: Duration,
    pub timeout: Option<Duration>,
}

impl ContainerSpec {
    #[must_use]
    pub fn new(image: NonEmptyString, labels: ContainerLabels) -> Self {
        Self {
            image,
            name: None,
            cmd: Vec::new(),
            entrypoint: None,
            working_dir: None,
            env: BTreeMap::new(),
            labels,
            warm_caches: None,
            proxy: None,
            extra_binds: Vec::new(),
            resources: ResourceLimits::default(),
            docker_capability: DockerCapability::Disabled,
            stop_grace_period: Duration::from_secs(DEFAULT_STOP_GRACE_SECONDS),
            timeout: None,
        }
    }

    #[must_use]
    pub fn with_name(mut self, name: NonEmptyString) -> Self {
        self.name = Some(name);
        self
    }

    #[must_use]
    pub fn with_cmd<I, S>(mut self, cmd: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.cmd = cmd.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn with_entrypoint<I, S>(mut self, entrypoint: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.entrypoint = Some(entrypoint.into_iter().map(Into::into).collect());
        self
    }

    #[must_use]
    pub fn with_working_dir(mut self, working_dir: NonEmptyString) -> Self {
        self.working_dir = Some(working_dir);
        self
    }

    #[must_use]
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }

    #[must_use]
    pub fn with_envs<I, K, V>(mut self, vars: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        for (k, v) in vars {
            self.env.insert(k.into(), v.into());
        }
        self
    }

    #[must_use]
    pub fn with_warm_caches(mut self, layout: WarmCacheLayout) -> Self {
        self.warm_caches = Some(layout);
        self
    }

    #[must_use]
    pub fn with_proxy(mut self, proxy: ProxyInjection) -> Self {
        self.proxy = Some(proxy);
        self
    }

    #[must_use]
    pub fn with_extra_bind(mut self, bind: impl Into<String>) -> Self {
        self.extra_binds.push(bind.into());
        self
    }

    #[must_use]
    pub fn with_resources(mut self, resources: ResourceLimits) -> Self {
        self.resources = resources;
        self
    }

    #[must_use]
    pub fn with_docker_capability(mut self, capability: DockerCapability) -> Self {
        self.docker_capability = capability;
        self
    }

    #[must_use]
    pub fn with_stop_grace_period(mut self, grace_period: Duration) -> Self {
        self.stop_grace_period = grace_period;
        self
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Merge warm cache env vars, conditional Docker/BuildKit env vars, and caller-provided env vars.
    ///
    /// Caller-provided `self.env` takes precedence over warm-cache defaults, while `DOCKER_HOST` /
    /// `BUILDKIT_HOST` from `docker_capability` are only injected when `docker_capability` is enabled.
    #[must_use]
    pub fn effective_env(&self) -> Vec<String> {
        let mut merged = self
            .warm_caches
            .as_ref()
            .map(WarmCacheLayout::env_vars)
            .unwrap_or_default();

        if let Some((key, value)) = self.docker_capability.env_var() {
            merged.insert(key.to_owned(), value);
        }

        if let Some(proxy) = &self.proxy {
            let proxy_url = proxy.https_proxy_url.expose_secret().to_owned();
            merged.insert("HTTPS_PROXY".to_owned(), proxy_url.clone());
            merged.insert("https_proxy".to_owned(), proxy_url);
            merged.insert("NO_PROXY".to_owned(), proxy.no_proxy.clone());
            merged.insert("no_proxy".to_owned(), proxy.no_proxy.clone());
        }

        for (key, value) in &self.env {
            merged.insert(key.clone(), value.clone());
        }

        merged.into_iter().map(|(k, v)| format!("{k}={v}")).collect()
    }

    /// Combine warm cache bind-mounts, optional Docker socket mount, proxy CA mount, and extra caller binds.
    #[must_use]
    pub fn effective_binds(&self) -> Vec<String> {
        let mut binds = self
            .warm_caches
            .as_ref()
            .map(WarmCacheLayout::bind_specs)
            .unwrap_or_default();

        if let Some(socket_bind) = self.docker_capability.bind_spec() {
            binds.push(socket_bind);
        }

        if let Some(proxy) = &self.proxy {
            binds.push(proxy.ca_bind_spec());
        }

        binds.extend(self.extra_binds.iter().cloned());
        binds
    }

    /// Return `HostConfig.extra_hosts`, always wiring `host.docker.internal:host-gateway`
    /// so containers can reach Tachyon's Container Ingress surface.
    #[must_use]
    pub fn effective_extra_hosts(&self) -> Vec<String> {
        vec![HOST_GATEWAY_EXTRA_HOST.to_owned()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::docker::cache::TargetPlatform;
    use crate::services::docker::fencing::FencingToken;
    use crate::support::{RunnerSlotId, WorkflowJobId};

    fn test_docker_config(buildkit_host: Option<&str>, use_host_socket: bool) -> DockerConfig {
        DockerConfig {
            socket_path: None,
            runner_image: "tachyon-runner:local".to_owned(),
            warm_cache_root: "/tmp/tachyon-cache".to_owned(),
            buildkit_host: buildkit_host.map(ToOwned::to_owned),
            use_host_socket,
            stop_grace_seconds: 10,
            host_memory_headroom_mb: 1024,
            pids_limit: 4096,
            cpu_shares: 1024,
            reaper_interval_seconds: 60,
            reaper_launch_grace_seconds: 30,
        }
    }

    #[test]
    fn docker_capability_is_strictly_gated_by_docker_enabled() {
        let config_with_buildkit = test_docker_config(Some("tcp://127.0.0.1:1234"), false);
        assert_eq!(
            DockerCapability::from_docker_enabled(false, &config_with_buildkit),
            DockerCapability::Disabled
        );
        assert_eq!(
            DockerCapability::from_docker_enabled(true, &config_with_buildkit),
            DockerCapability::BuildKit {
                endpoint: NonEmptyString::parse("tcp://127.0.0.1:1234").expect("endpoint"),
            }
        );

        let config_host_socket = test_docker_config(None, false);
        assert_eq!(
            DockerCapability::from_docker_enabled(true, &config_host_socket),
            DockerCapability::HostSocket {
                host_socket_path: PathBuf::from("/var/run/docker.sock"),
            }
        );

        let config_force_socket = test_docker_config(Some("tcp://127.0.0.1:1234"), true);
        assert_eq!(
            DockerCapability::from_docker_enabled(true, &config_force_socket),
            DockerCapability::HostSocket {
                host_socket_path: PathBuf::from("/var/run/docker.sock"),
            }
        );
    }

    #[test]
    fn resource_limits_reserves_host_headroom_and_sets_burst_soft_defaults() {
        let config = test_docker_config(None, false);
        let sixteen_gib = 16 * 1024 * 1024 * 1024_i64;
        let limits = ResourceLimits::from_host_memory(sixteen_gib, 4, &config);

        assert_eq!(limits.cpu_shares, Some(1024));
        assert_eq!(limits.pids_limit, Some(4096));
        let hard = limits.memory_hard_limit_bytes.expect("hard limit");
        let soft = limits.memory_reservation_bytes.expect("soft reservation");
        assert!(hard < sixteen_gib);
        assert!(sixteen_gib - hard >= 1024 * 1024 * 1024);
        assert!(soft <= hard);
        assert!(soft > 0);
    }

    #[test]
    fn container_spec_merges_warm_caches_host_gateway_and_conditional_docker() {
        let labels = ContainerLabels::new(
            RunnerSlotId::new(1),
            WorkflowJobId::new(2),
            FencingToken::new("boot-1", 1),
        );
        let layout = WarmCacheLayout::new("/cache", TargetPlatform::new("linux", "amd64"));
        let spec = ContainerSpec::new(NonEmptyString::parse("tachyon-runner:local").expect("image"), labels)
            .with_warm_caches(layout)
            .with_env("TACHYON_CACHE_URL", "http://host.docker.internal:8002")
            .with_docker_capability(DockerCapability::Disabled);

        assert_eq!(spec.effective_extra_hosts(), vec![HOST_GATEWAY_EXTRA_HOST.to_owned()]);
        assert!(spec.effective_binds().iter().all(|b| !b.contains("docker.sock")));
        assert!(spec.effective_env().contains(&"RUSTC_WRAPPER=sccache".to_owned()));
        assert!(
            spec.effective_env()
                .contains(&"TACHYON_CACHE_URL=http://host.docker.internal:8002".to_owned())
        );
        assert!(spec.effective_env().iter().all(|e| !e.starts_with("DOCKER_HOST=")));
        assert!(spec.effective_env().iter().all(|e| !e.starts_with("BUILDKIT_HOST=")));
    }

    #[test]
    fn container_spec_proxy_injection_mounts_ca_readonly_and_sets_scoped_proxy_env() {
        let labels = ContainerLabels::new(
            RunnerSlotId::new(1),
            WorkflowJobId::new(99),
            FencingToken::new("boot-1", 1),
        );
        let token = SecretString::new("job99.signature");
        let proxy = ProxyInjection::for_container_ingress(PathBuf::from("/var/lib/tachyon/ca.crt"), 8002, &token);

        // Debug must redact the proxy token.
        let debug_str = format!("{proxy:?}");
        assert!(!debug_str.contains("job99.signature"));
        assert!(debug_str.contains("[REDACTED]"));

        let spec =
            ContainerSpec::new(NonEmptyString::parse("tachyon-runner:local").expect("image"), labels).with_proxy(proxy);

        let binds = spec.effective_binds();
        assert!(binds.contains(&"/var/lib/tachyon/ca.crt:/run/tachyon/ca.crt:ro".to_owned()));

        let env = spec.effective_env();
        let expected_proxy = "http://tachyon:job99.signature@host.docker.internal:8002";
        assert!(env.contains(&format!("HTTPS_PROXY={expected_proxy}")));
        assert!(env.contains(&format!("https_proxy={expected_proxy}")));
        assert!(env.contains(&format!("NO_PROXY={DEFAULT_CONTAINER_NO_PROXY}")));
        assert!(env.contains(&format!("no_proxy={DEFAULT_CONTAINER_NO_PROXY}")));
    }
}
