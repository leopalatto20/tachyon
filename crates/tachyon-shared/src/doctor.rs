use serde::{Deserialize, Serialize};

/// Provenance of the target runner labels used by `tachyon repo doctor`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelSource {
    /// Explicitly supplied via `--labels`.
    CliFlag,
    /// Fetched live from `GET /api/v1/host/status` (`node.labels`).
    HostStatus,
    /// Offline fallback (`["self-hosted", "tachyon"]`) when no host is configured or reachable.
    OfflineFallback,
}

/// SARIF-aligned severity for a workflow diagnostic.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Info,
    Warning,
    Error,
}

/// Machine-readable diagnostic rule identifier.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCode {
    /// Static GitHub-hosted runner compatible with the target node OS (safe to auto-rewrite).
    GithubHostedRunner,
    /// Dynamic GitHub Actions expression in `runs-on` (e.g. `${{ matrix.os }}`).
    DynamicRunsOn,
    /// Static runner targets an OS incompatible with the target Tachyon node.
    IncompatibleRunnerOs,
    /// Object-form `runs-on:` (e.g. `{ group: ..., labels: ... }`).
    ObjectRunsOn,
    /// YAML alias in `runs-on:` (e.g. `*default_runner`).
    AliasRunsOn,
    /// Static custom/self-hosted labels not satisfied by the target runner labels.
    UnsatisfiedCustomLabels,
    /// Workflow file contains malformed YAML.
    MalformedYaml,
}

/// Whether a diagnostic's suggested fix may be applied automatically by `--fix`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixApplicability {
    Safe,
    WarningOnly,
}

/// Exact source span with 0-based UTF-8 byte offsets and 1-based line/column positions.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SourceSpan {
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

/// Surgical, non-overlapping byte-range replacement within a workflow file.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TextEdit {
    pub start_byte: usize,
    pub end_byte: usize,
    pub replacement: String,
}

/// Structured fix proposal attached to a diagnostic.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SuggestedFix {
    pub description: String,
    pub applicability: FixApplicability,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<TextEdit>,
}

/// SARIF-style diagnostic for a single workflow file or job.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowDiagnostic {
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    pub code: DiagnosticCode,
    pub severity: DiagnosticSeverity,
    pub applicability: FixApplicability,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<SourceSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_runs_on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_fix: Option<SuggestedFix>,
}

/// Per-file unified diff generated for dry-run preview or applied `--fix`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FileDiff {
    pub file: String,
    pub applied: bool,
    pub diff: String,
}

/// Aggregate counts across all scanned workflow files.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct DoctorSummary {
    pub files_scanned: usize,
    pub jobs_inspected: usize,
    pub jobs_already_compatible: usize,
    pub safe_fixes: usize,
    pub warnings: usize,
    pub errors: usize,
    pub files_modified: usize,
}

/// Top-level structured report emitted by `tachyon repo doctor [--fix] --json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub root: String,
    pub fix_applied: bool,
    pub label_source: LabelSource,
    pub target_labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_os: Option<String>,
    pub summary: DoctorSummary,
    pub diagnostics: Vec<WorkflowDiagnostic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diffs: Vec<FileDiff>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_report_round_trips_json() {
        let report = DoctorReport {
            root: ".".to_owned(),
            fix_applied: false,
            label_source: LabelSource::OfflineFallback,
            target_labels: vec!["self-hosted".to_owned(), "tachyon".to_owned()],
            target_os: Some("linux".to_owned()),
            summary: DoctorSummary {
                files_scanned: 1,
                jobs_inspected: 1,
                jobs_already_compatible: 0,
                safe_fixes: 1,
                warnings: 0,
                errors: 0,
                files_modified: 0,
            },
            diagnostics: vec![WorkflowDiagnostic {
                file: ".github/workflows/ci.yml".to_owned(),
                job_id: Some("build".to_owned()),
                code: DiagnosticCode::GithubHostedRunner,
                severity: DiagnosticSeverity::Warning,
                applicability: FixApplicability::Safe,
                message: "Job `build` uses GitHub-hosted runner `ubuntu-latest`".to_owned(),
                span: Some(SourceSpan {
                    start_byte: 42,
                    end_byte: 55,
                    start_line: 6,
                    start_column: 14,
                    end_line: 6,
                    end_column: 27,
                }),
                current_runs_on: Some("ubuntu-latest".to_owned()),
                suggested_fix: Some(SuggestedFix {
                    description: "Replace `runs-on` with `[self-hosted, tachyon]`".to_owned(),
                    applicability: FixApplicability::Safe,
                    edits: vec![TextEdit {
                        start_byte: 42,
                        end_byte: 55,
                        replacement: "[self-hosted, tachyon]".to_owned(),
                    }],
                }),
            }],
            diffs: vec![FileDiff {
                file: ".github/workflows/ci.yml".to_owned(),
                applied: false,
                diff: "--- a/.github/workflows/ci.yml\n+++ b/.github/workflows/ci.yml\n".to_owned(),
            }],
        };

        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["label_source"], "offline_fallback");
        assert_eq!(json["diagnostics"][0]["code"], "github_hosted_runner");
        assert_eq!(json["diagnostics"][0]["applicability"], "safe");

        let decoded: DoctorReport = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, report);
    }
}
