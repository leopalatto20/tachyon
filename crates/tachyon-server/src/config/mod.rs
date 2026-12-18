use std::path::{Component, Path, PathBuf};

use crate::support::trim_non_empty;

pub mod cache;
mod cors;
pub mod database;
pub mod docker;
pub mod github;
pub mod logs;
pub mod proxy;
pub mod runner;
pub mod surfaces;

/// Resolve a configured storage directory to an absolute host filesystem path.
///
/// Relative paths are joined onto `base_path`; if the combined path is still
/// relative (for example when `app.base_path` is `.`), it is joined onto the
/// current working directory and `.`/`..` components are normalized away so
/// Docker bind mounts always receive an absolute host path.
#[must_use]
pub fn resolve_absolute_path(raw: Option<&str>, default: &str, base_path: &Path) -> PathBuf {
    let candidate = PathBuf::from(trim_non_empty(raw).unwrap_or(default));
    let joined = if candidate.is_absolute() {
        candidate
    } else if base_path.is_absolute() {
        base_path.join(candidate)
    } else {
        let cwd = std::env::current_dir().unwrap_or_default();
        cwd.join(base_path).join(candidate)
    };
    normalize_path(&joined)
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}
