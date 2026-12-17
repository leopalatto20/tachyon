pub mod analyzer;
pub mod diff;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use tachyon_shared::doctor::{FixApplicability, TextEdit, WorkflowDiagnostic};

use crate::error::CliError;

pub use analyzer::{TargetCapabilities, analyze_workflow_source, infer_os_from_labels, normalize_os};
pub use diff::unified_diff;

static ATOMIC_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Default offline target runner labels when no `--labels` flag or live host status is available.
pub const DEFAULT_OFFLINE_LABELS: &[&str] = &["self-hosted", "tachyon"];

/// Discover `.github/workflows/*.yml` and `.github/workflows/*.yaml` under `root`, sorted deterministically.
pub fn discover_workflows(root: &Path) -> Result<Vec<(String, PathBuf)>, CliError> {
    if !root.exists() {
        return Err(CliError::Usage(format!(
            "repository path `{}` does not exist",
            root.display()
        )));
    }
    if !root.is_dir() {
        return Err(CliError::Usage(format!(
            "repository path `{}` is not a directory",
            root.display()
        )));
    }

    let workflows_dir = root.join(".github").join("workflows");
    if !workflows_dir.is_dir() {
        return Ok(Vec::new());
    }

    let entries = fs::read_dir(&workflows_dir).map_err(|source| CliError::FileRead {
        path: workflows_dir.clone(),
        source,
    })?;

    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| CliError::FileRead {
            path: workflows_dir.clone(),
            source,
        })?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_yaml = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml"));
        if !is_yaml {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        files.push((rel, path));
    }

    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

/// Collect all `Safe` `TextEdit`s from diagnostics for a single file.
#[must_use]
pub fn collect_safe_edits(diagnostics: &[WorkflowDiagnostic]) -> Vec<TextEdit> {
    let mut edits = Vec::new();
    for diag in diagnostics {
        if diag.applicability != FixApplicability::Safe {
            continue;
        }
        if let Some(fix) = &diag.suggested_fix
            && fix.applicability == FixApplicability::Safe
        {
            edits.extend(fix.edits.iter().cloned());
        }
    }
    edits
}

/// Apply non-overlapping byte-span `TextEdit`s to `source`, returning the patched string.
///
/// Returns `None` if `edits` is empty or if any edit is out-of-bounds or overlapping.
#[must_use]
pub fn apply_text_edits(source: &str, edits: &[TextEdit]) -> Option<String> {
    if edits.is_empty() {
        return None;
    }

    let mut sorted: Vec<&TextEdit> = edits.iter().collect();
    sorted.sort_by_key(|edit| (edit.start_byte, edit.end_byte));

    // Validate bounds, UTF-8 char boundaries, and strict non-overlap.
    let mut prev_end = 0usize;
    for edit in &sorted {
        if edit.start_byte > edit.end_byte
            || edit.end_byte > source.len()
            || edit.start_byte < prev_end
            || !source.is_char_boundary(edit.start_byte)
            || !source.is_char_boundary(edit.end_byte)
        {
            return None;
        }
        prev_end = edit.end_byte;
    }

    let mut patched = String::with_capacity(source.len() + 64);
    let mut cursor = 0usize;
    for edit in sorted {
        patched.push_str(&source[cursor..edit.start_byte]);
        patched.push_str(&edit.replacement);
        cursor = edit.end_byte;
    }
    patched.push_str(&source[cursor..]);
    Some(patched)
}

/// Atomically replace `target` with `contents` via write-temp-sync-rename in the same directory,
/// preserving existing file permissions on Unix.
pub fn write_file_atomically(target: &Path, contents: &str) -> Result<(), CliError> {
    let parent = target.parent().ok_or_else(|| {
        CliError::Usage(format!(
            "cannot atomically write `{}`: path has no parent directory",
            target.display()
        ))
    })?;

    let existing_permissions = fs::metadata(target).ok().map(|meta| meta.permissions());
    let file_name = target.file_name().and_then(|n| n.to_str()).unwrap_or("workflow.yml");
    let pid = std::process::id();
    let seq = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tachyon-tmp.{pid}.{seq}"));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp_path)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        if let Some(perms) = existing_permissions {
            fs::set_permissions(&tmp_path, perms)?;
        }
        Ok(())
    })();

    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(CliError::FileWrite {
            path: target.to_path_buf(),
            source,
        });
    }

    if let Err(source) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CliError::FileWrite {
            path: target.to_path_buf(),
            source,
        });
    }

    Ok(())
}
