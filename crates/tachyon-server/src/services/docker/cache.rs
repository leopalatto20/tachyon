use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// Concurrency sharing semantics for a host-backed warm build cache bind-mount.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CacheSharingMode {
    /// Multiple concurrent job containers mount the same host directory (best-effort concurrency).
    Shared,
    /// Exclusive lock per host directory when concurrent writers conflict (reserved for future use).
    Locked,
    /// Isolated per-slot/per-job directory with no cross-job sharing (reserved for future use).
    Private,
}

impl CacheSharingMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Locked => "locked",
            Self::Private => "private",
        }
    }
}

/// Built-in arch-scoped warm NVMe cache directories mounted into every ephemeral runner container.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum WarmCacheKind {
    Toolcache,
    Cargo,
    Sccache,
    Pnpm,
    Npm,
    Composer,
    Uv,
    Gomod,
}

impl WarmCacheKind {
    /// All built-in warm cache kinds in deterministic order.
    pub const ALL: [Self; 8] = [
        Self::Toolcache,
        Self::Cargo,
        Self::Sccache,
        Self::Pnpm,
        Self::Npm,
        Self::Composer,
        Self::Uv,
        Self::Gomod,
    ];

    /// Subdirectory name under `<cache_root>/<os>-<arch>/`.
    #[must_use]
    pub const fn dir_name(self) -> &'static str {
        match self {
            Self::Toolcache => "toolcache",
            Self::Cargo => "cargo",
            Self::Sccache => "sccache",
            Self::Pnpm => "pnpm",
            Self::Npm => "npm",
            Self::Composer => "composer",
            Self::Uv => "uv",
            Self::Gomod => "gomod",
        }
    }

    /// Mount destination inside the ephemeral runner container (`runner` user, home `/home/runner`).
    #[must_use]
    pub const fn container_path(self) -> &'static str {
        match self {
            Self::Toolcache => "/opt/hostedtoolcache",
            Self::Cargo => "/home/runner/.cargo",
            Self::Sccache => "/home/runner/.cache/sccache",
            Self::Pnpm => "/home/runner/.cache/pnpm",
            Self::Npm => "/home/runner/.npm",
            Self::Composer => "/home/runner/.cache/composer",
            Self::Uv => "/home/runner/.cache/uv",
            Self::Gomod => "/home/runner/go/pkg/mod",
        }
    }

    /// Default sharing mode for this cache mount.
    #[must_use]
    pub const fn default_sharing_mode(self) -> CacheSharingMode {
        CacheSharingMode::Shared
    }

    /// Environment variables wired into the container so toolchains use the mounted warm cache.
    #[must_use]
    pub const fn env_vars(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Toolcache => &[
                ("RUNNER_TOOL_CACHE", "/opt/hostedtoolcache"),
                ("AGENT_TOOLSDIRECTORY", "/opt/hostedtoolcache"),
            ],
            Self::Cargo => &[("CARGO_HOME", "/home/runner/.cargo")],
            Self::Sccache => &[
                ("RUSTC_WRAPPER", "sccache"),
                ("SCCACHE_DIR", "/home/runner/.cache/sccache"),
            ],
            Self::Pnpm => &[("PNPM_STORE_DIR", "/home/runner/.cache/pnpm")],
            Self::Npm => &[("NPM_CONFIG_CACHE", "/home/runner/.npm")],
            Self::Composer => &[("COMPOSER_CACHE_DIR", "/home/runner/.cache/composer")],
            Self::Uv => &[("UV_CACHE_DIR", "/home/runner/.cache/uv")],
            Self::Gomod => &[("GOMODCACHE", "/home/runner/go/pkg/mod")],
        }
    }
}

/// Normalized `<os>-<arch>` scope for container warm caches so incompatible binaries never collide.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct TargetPlatform {
    pub os: String,
    pub arch: String,
}

impl TargetPlatform {
    /// Construct a normalized `<os>-<arch>` platform scope.
    #[must_use]
    pub fn new(os: &str, arch: &str) -> Self {
        Self {
            os: normalize_os(os),
            arch: normalize_arch(arch),
        }
    }

    /// Default Linux container platform matching the current host CPU architecture.
    #[must_use]
    pub fn linux_for_host() -> Self {
        Self::new("linux", std::env::consts::ARCH)
    }

    /// Return the `<os>-<arch>` directory segment (e.g., `linux-arm64` or `linux-amd64`).
    #[must_use]
    pub fn slug(&self) -> String {
        format!("{}-{}", self.os, self.arch)
    }
}

fn normalize_os(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() { "linux".to_owned() } else { lower }
}

fn normalize_arch(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "x86_64" | "amd64" | "x64" => "amd64".to_owned(),
        "aarch64" | "arm64" => "arm64".to_owned(),
        other if !other.is_empty() => other.to_owned(),
        _ => "unknown".to_owned(),
    }
}

/// One resolved host-to-container bind-mount entry for a warm cache.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WarmCacheMount {
    pub kind: WarmCacheKind,
    pub host_path: PathBuf,
    pub container_path: String,
    pub sharing: CacheSharingMode,
    pub env_vars: Vec<(String, String)>,
}

impl WarmCacheMount {
    /// Format as a Docker `HostConfig.binds` entry (`<host_path>:<container_path>`).
    #[must_use]
    pub fn to_bind_spec(&self) -> String {
        format!("{}:{}", self.host_path.display(), self.container_path)
    }
}

/// Complete arch-scoped warm NVMe cache layout mounted into an ephemeral job container.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WarmCacheLayout {
    root: PathBuf,
    platform: TargetPlatform,
    mounts: Vec<WarmCacheMount>,
}

impl WarmCacheLayout {
    /// Build the default 8-cache arch-scoped layout under `<root>/<os>-<arch>/`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, platform: TargetPlatform) -> Self {
        let root = root.into();
        let platform_dir = root.join(platform.slug());
        let mounts = WarmCacheKind::ALL
            .into_iter()
            .map(|kind| WarmCacheMount {
                kind,
                host_path: platform_dir.join(kind.dir_name()),
                container_path: kind.container_path().to_owned(),
                sharing: kind.default_sharing_mode(),
                env_vars: kind
                    .env_vars()
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
            })
            .collect();

        Self { root, platform, mounts }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn platform(&self) -> &TargetPlatform {
        &self.platform
    }

    #[must_use]
    pub fn mounts(&self) -> &[WarmCacheMount] {
        &self.mounts
    }

    /// Return all Docker bind specifications (`<host_path>:<container_path>`).
    #[must_use]
    pub fn bind_specs(&self) -> Vec<String> {
        self.mounts.iter().map(WarmCacheMount::to_bind_spec).collect()
    }

    /// Return all environment variables implied by the mounted warm caches.
    #[must_use]
    pub fn env_vars(&self) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        for mount in &self.mounts {
            for (key, value) in &mount.env_vars {
                env.insert(key.clone(), value.clone());
            }
        }
        env
    }

    /// Create all host-side cache directories before calling Docker so `dockerd` does not
    /// auto-create missing bind targets owned by `root:root`.
    pub async fn ensure_host_dirs(&self) -> io::Result<()> {
        for mount in &self.mounts {
            tokio::fs::create_dir_all(&mount.host_path).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_normalizes_architectures() {
        assert_eq!(TargetPlatform::new("Linux", "x86_64").slug(), "linux-amd64");
        assert_eq!(TargetPlatform::new("linux", "aarch64").slug(), "linux-arm64");
        assert_eq!(TargetPlatform::new("linux", "arm64").slug(), "linux-arm64");
    }

    #[test]
    fn warm_cache_layout_wires_all_eight_mounts_and_env_vars() {
        let layout = WarmCacheLayout::new("/var/lib/tachyon/cache", TargetPlatform::new("linux", "aarch64"));
        assert_eq!(layout.mounts().len(), 8);
        assert!(layout.mounts().iter().all(|m| m.sharing == CacheSharingMode::Shared));

        let binds = layout.bind_specs();
        assert!(binds.contains(&"/var/lib/tachyon/cache/linux-arm64/toolcache:/opt/hostedtoolcache".to_owned()));
        assert!(binds.contains(&"/var/lib/tachyon/cache/linux-arm64/cargo:/home/runner/.cargo".to_owned()));
        assert!(binds.contains(&"/var/lib/tachyon/cache/linux-arm64/sccache:/home/runner/.cache/sccache".to_owned()));
        assert!(binds.contains(&"/var/lib/tachyon/cache/linux-arm64/pnpm:/home/runner/.cache/pnpm".to_owned()));
        assert!(binds.contains(&"/var/lib/tachyon/cache/linux-arm64/npm:/home/runner/.npm".to_owned()));
        assert!(binds.contains(&"/var/lib/tachyon/cache/linux-arm64/composer:/home/runner/.cache/composer".to_owned()));
        assert!(binds.contains(&"/var/lib/tachyon/cache/linux-arm64/uv:/home/runner/.cache/uv".to_owned()));
        assert!(binds.contains(&"/var/lib/tachyon/cache/linux-arm64/gomod:/home/runner/go/pkg/mod".to_owned()));

        let env = layout.env_vars();
        assert_eq!(env.get("RUSTC_WRAPPER").map(String::as_str), Some("sccache"));
        assert_eq!(
            env.get("SCCACHE_DIR").map(String::as_str),
            Some("/home/runner/.cache/sccache")
        );
        assert_eq!(env.get("CARGO_HOME").map(String::as_str), Some("/home/runner/.cargo"));
        assert_eq!(
            env.get("RUNNER_TOOL_CACHE").map(String::as_str),
            Some("/opt/hostedtoolcache")
        );
        assert_eq!(
            env.get("PNPM_STORE_DIR").map(String::as_str),
            Some("/home/runner/.cache/pnpm")
        );
        assert_eq!(
            env.get("NPM_CONFIG_CACHE").map(String::as_str),
            Some("/home/runner/.npm")
        );
        assert_eq!(
            env.get("COMPOSER_CACHE_DIR").map(String::as_str),
            Some("/home/runner/.cache/composer")
        );
        assert_eq!(
            env.get("UV_CACHE_DIR").map(String::as_str),
            Some("/home/runner/.cache/uv")
        );
        assert_eq!(
            env.get("GOMODCACHE").map(String::as_str),
            Some("/home/runner/go/pkg/mod")
        );
    }
}
