use saphyr_parser::{Event, Marker, Parser, ScalarStyle, ScanError, Span};
use tachyon_shared::doctor::{
    DiagnosticCode, DiagnosticSeverity, FixApplicability, SourceSpan, SuggestedFix, TextEdit, WorkflowDiagnostic,
};
use tachyon_shared::labels_satisfied;

/// Resolved target runner capabilities for classifying workflow jobs.
#[derive(Debug, Clone)]
pub struct TargetCapabilities {
    pub labels: Vec<String>,
    pub target_os: Option<String>,
}

/// Result of analyzing a single workflow YAML file.
#[derive(Debug, Clone)]
pub struct FileAnalysis {
    pub jobs_inspected: usize,
    pub jobs_already_compatible: usize,
    pub diagnostics: Vec<WorkflowDiagnostic>,
}

/// Analyze a single workflow file losslessly, returning structured diagnostics and safe `TextEdit`s.
#[must_use]
pub fn analyze_workflow_source(rel_path: &str, source: &str, target: &TargetCapabilities) -> FileAnalysis {
    let char_offsets = CharByteMap::new(source);
    let eol = detect_line_ending(source);

    let mut events = Vec::new();
    for item in Parser::new_from_str(source) {
        match item {
            Ok(pair) => events.push(pair),
            Err(err) => {
                return FileAnalysis {
                    jobs_inspected: 0,
                    jobs_already_compatible: 0,
                    diagnostics: vec![malformed_yaml_diagnostic(rel_path, source, &char_offsets, &err)],
                };
            }
        }
    }

    let jobs = extract_jobs(&events, source, &char_offsets);
    let mut jobs_inspected = 0usize;
    let mut jobs_already_compatible = 0usize;
    let mut diagnostics = Vec::new();

    for job in jobs {
        // Reusable workflow call jobs (`uses: ...`) without `runs-on:` are valid and require no runner migration.
        let Some(runs_on) = job.runs_on else {
            continue;
        };

        jobs_inspected += 1;
        if let Some(diag) = classify_job(rel_path, &job.id, &runs_on, source, eol, target) {
            diagnostics.push(diag);
        } else {
            jobs_already_compatible += 1;
        }
    }

    FileAnalysis {
        jobs_inspected,
        jobs_already_compatible,
        diagnostics,
    }
}

/// Normalize a runner OS string (`linux`, `macos`, `windows`).
#[must_use]
pub fn normalize_os(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "linux" => Some("linux"),
        "macos" | "osx" | "darwin" => Some("macos"),
        "windows" | "win32" => Some("windows"),
        _ => None,
    }
}

/// Infer target OS from a set of runner labels if an OS label is present.
#[must_use]
pub fn infer_os_from_labels(labels: &[String]) -> Option<String> {
    for label in labels {
        if let Some(os) = normalize_os(label) {
            return Some(os.to_owned());
        }
    }
    None
}

/// Determine the OS of a known GitHub-hosted runner label, or `None` for custom/self-hosted labels.
#[must_use]
pub fn github_hosted_runner_os(label: &str) -> Option<&'static str> {
    let lower = label.trim().to_ascii_lowercase();
    if lower.starts_with("ubuntu-") {
        Some("linux")
    } else if lower.starts_with("macos-") {
        Some("macos")
    } else if lower.starts_with("windows-") {
        Some("windows")
    } else {
        None
    }
}

fn contains_expression(value: &str) -> bool {
    value.contains("${{")
}

fn detect_line_ending(source: &str) -> &'static str {
    if source.contains("\r\n") { "\r\n" } else { "\n" }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum QuotePreference {
    Plain,
    Single,
    Double,
}

impl QuotePreference {
    fn from_scalar_style(style: ScalarStyle) -> Self {
        match style {
            ScalarStyle::SingleQuoted => Self::Single,
            ScalarStyle::DoubleQuoted => Self::Double,
            ScalarStyle::Plain | ScalarStyle::Literal | ScalarStyle::Folded => Self::Plain,
        }
    }
}

#[derive(Debug)]
struct ExtractedJob {
    id: String,
    runs_on: Option<ParsedRunsOn>,
}

#[derive(Debug)]
struct SequenceItem {
    value: String,
    quote: QuotePreference,
    end_byte: usize,
}

#[derive(Debug)]
enum ParsedRunsOn {
    Scalar {
        value: String,
        quote: QuotePreference,
        span: SourceSpan,
    },
    FlowSequence {
        items: Vec<SequenceItem>,
        has_alias: bool,
        has_non_scalar: bool,
        span: SourceSpan,
    },
    BlockSequence {
        items: Vec<SequenceItem>,
        has_alias: bool,
        has_non_scalar: bool,
        span: SourceSpan,
        first_dash_byte: usize,
        last_item_end_byte: usize,
    },
    Object {
        span: SourceSpan,
    },
    Alias {
        span: SourceSpan,
    },
}

fn classify_job(
    rel_path: &str,
    job_id: &str,
    runs_on: &ParsedRunsOn,
    source: &str,
    eol: &str,
    target: &TargetCapabilities,
) -> Option<WorkflowDiagnostic> {
    match runs_on {
        ParsedRunsOn::Object { span } => Some(WorkflowDiagnostic {
            file: rel_path.to_owned(),
            job_id: Some(job_id.to_owned()),
            code: DiagnosticCode::ObjectRunsOn,
            severity: DiagnosticSeverity::Warning,
            applicability: FixApplicability::WarningOnly,
            message: format!("Job `{job_id}` uses an object-form `runs-on:` selector; review and migrate it manually"),
            span: Some(*span),
            current_runs_on: slice_trimmed(source, *span),
            suggested_fix: None,
        }),
        ParsedRunsOn::Alias { span } => Some(WorkflowDiagnostic {
            file: rel_path.to_owned(),
            job_id: Some(job_id.to_owned()),
            code: DiagnosticCode::AliasRunsOn,
            severity: DiagnosticSeverity::Warning,
            applicability: FixApplicability::WarningOnly,
            message: format!("Job `{job_id}` uses a YAML alias in `runs-on:`; review and migrate it manually"),
            span: Some(*span),
            current_runs_on: slice_trimmed(source, *span),
            suggested_fix: None,
        }),
        ParsedRunsOn::Scalar { value, quote, span } => {
            if contains_expression(value) {
                return Some(WorkflowDiagnostic {
                    file: rel_path.to_owned(),
                    job_id: Some(job_id.to_owned()),
                    code: DiagnosticCode::DynamicRunsOn,
                    severity: DiagnosticSeverity::Warning,
                    applicability: FixApplicability::WarningOnly,
                    message: format!(
                        "Job `{job_id}` uses a dynamic expression `{value}` in `runs-on:`; review manually"
                    ),
                    span: Some(*span),
                    current_runs_on: Some(value.clone()),
                    suggested_fix: None,
                });
            }

            let job_labels = vec![value.clone()];
            let ctx = StaticLabelContext {
                rel_path,
                job_id,
                span: *span,
                source,
                target,
                edit_start_byte: span.start_byte,
                edit_end_byte: span.end_byte,
            };
            classify_static_labels(&ctx, &job_labels, || {
                build_scalar_or_flow_replacement(&target.labels, *quote, false)
            })
        }
        ParsedRunsOn::FlowSequence {
            items,
            has_alias,
            has_non_scalar,
            span,
        } => {
            if *has_alias {
                return Some(WorkflowDiagnostic {
                    file: rel_path.to_owned(),
                    job_id: Some(job_id.to_owned()),
                    code: DiagnosticCode::AliasRunsOn,
                    severity: DiagnosticSeverity::Warning,
                    applicability: FixApplicability::WarningOnly,
                    message: format!(
                        "Job `{job_id}` uses a YAML alias inside `runs-on:`; review and migrate it manually"
                    ),
                    span: Some(*span),
                    current_runs_on: slice_trimmed(source, *span),
                    suggested_fix: None,
                });
            }
            if *has_non_scalar {
                return Some(WorkflowDiagnostic {
                    file: rel_path.to_owned(),
                    job_id: Some(job_id.to_owned()),
                    code: DiagnosticCode::ObjectRunsOn,
                    severity: DiagnosticSeverity::Warning,
                    applicability: FixApplicability::WarningOnly,
                    message: format!("Job `{job_id}` uses a non-scalar element inside `runs-on:`; review manually"),
                    span: Some(*span),
                    current_runs_on: slice_trimmed(source, *span),
                    suggested_fix: None,
                });
            }
            if let Some(expr) = items.iter().find(|item| contains_expression(&item.value)) {
                return Some(WorkflowDiagnostic {
                    file: rel_path.to_owned(),
                    job_id: Some(job_id.to_owned()),
                    code: DiagnosticCode::DynamicRunsOn,
                    severity: DiagnosticSeverity::Warning,
                    applicability: FixApplicability::WarningOnly,
                    message: format!(
                        "Job `{job_id}` uses a dynamic expression `{}` in `runs-on:`; review manually",
                        expr.value
                    ),
                    span: Some(*span),
                    current_runs_on: slice_trimmed(source, *span),
                    suggested_fix: None,
                });
            }

            let job_labels: Vec<String> = items.iter().map(|i| i.value.clone()).collect();
            let quote = dominant_quote_preference(items);
            let ctx = StaticLabelContext {
                rel_path,
                job_id,
                span: *span,
                source,
                target,
                edit_start_byte: span.start_byte,
                edit_end_byte: span.end_byte,
            };
            classify_static_labels(&ctx, &job_labels, || {
                build_scalar_or_flow_replacement(&target.labels, quote, true)
            })
        }
        ParsedRunsOn::BlockSequence {
            items,
            has_alias,
            has_non_scalar,
            span,
            first_dash_byte,
            last_item_end_byte,
        } => {
            if *has_alias {
                return Some(WorkflowDiagnostic {
                    file: rel_path.to_owned(),
                    job_id: Some(job_id.to_owned()),
                    code: DiagnosticCode::AliasRunsOn,
                    severity: DiagnosticSeverity::Warning,
                    applicability: FixApplicability::WarningOnly,
                    message: format!(
                        "Job `{job_id}` uses a YAML alias inside `runs-on:`; review and migrate it manually"
                    ),
                    span: Some(*span),
                    current_runs_on: slice_trimmed(source, *span),
                    suggested_fix: None,
                });
            }
            if *has_non_scalar {
                return Some(WorkflowDiagnostic {
                    file: rel_path.to_owned(),
                    job_id: Some(job_id.to_owned()),
                    code: DiagnosticCode::ObjectRunsOn,
                    severity: DiagnosticSeverity::Warning,
                    applicability: FixApplicability::WarningOnly,
                    message: format!("Job `{job_id}` uses a non-scalar element inside `runs-on:`; review manually"),
                    span: Some(*span),
                    current_runs_on: slice_trimmed(source, *span),
                    suggested_fix: None,
                });
            }
            if let Some(expr) = items.iter().find(|item| contains_expression(&item.value)) {
                return Some(WorkflowDiagnostic {
                    file: rel_path.to_owned(),
                    job_id: Some(job_id.to_owned()),
                    code: DiagnosticCode::DynamicRunsOn,
                    severity: DiagnosticSeverity::Warning,
                    applicability: FixApplicability::WarningOnly,
                    message: format!(
                        "Job `{job_id}` uses a dynamic expression `{}` in `runs-on:`; review manually",
                        expr.value
                    ),
                    span: Some(*span),
                    current_runs_on: slice_trimmed(source, *span),
                    suggested_fix: None,
                });
            }

            let job_labels: Vec<String> = items.iter().map(|i| i.value.clone()).collect();
            let quote = dominant_quote_preference(items);
            let indent = line_indent_before(source, *first_dash_byte);
            let ctx = StaticLabelContext {
                rel_path,
                job_id,
                span: *span,
                source,
                target,
                edit_start_byte: *first_dash_byte,
                edit_end_byte: *last_item_end_byte,
            };
            classify_static_labels(&ctx, &job_labels, || {
                build_block_sequence_replacement(&target.labels, quote, indent, eol)
            })
        }
    }
}

struct StaticLabelContext<'a> {
    rel_path: &'a str,
    job_id: &'a str,
    span: SourceSpan,
    source: &'a str,
    target: &'a TargetCapabilities,
    edit_start_byte: usize,
    edit_end_byte: usize,
}

fn classify_static_labels<F>(
    ctx: &StaticLabelContext<'_>,
    job_labels: &[String],
    build_replacement: F,
) -> Option<WorkflowDiagnostic>
where
    F: FnOnce() -> String,
{
    let StaticLabelContext {
        rel_path,
        job_id,
        span,
        source,
        target,
        edit_start_byte,
        edit_end_byte,
    } = *ctx;
    if job_labels.is_empty() || job_labels.iter().all(|l| l.trim().is_empty()) {
        return Some(WorkflowDiagnostic {
            file: rel_path.to_owned(),
            job_id: Some(job_id.to_owned()),
            code: DiagnosticCode::UnsatisfiedCustomLabels,
            severity: DiagnosticSeverity::Warning,
            applicability: FixApplicability::WarningOnly,
            message: format!("Job `{job_id}` has an empty `runs-on:` value; review manually"),
            span: Some(span),
            current_runs_on: slice_trimmed(source, span),
            suggested_fix: None,
        });
    }

    // Already satisfied by target labels (using exact shared label-matching semantics) -> clean no-op.
    if labels_satisfied(job_labels, &target.labels, &[]) {
        return None;
    }

    let target_os = target.target_os.as_deref().unwrap_or("linux");

    // Pure single GitHub-hosted runner label (scalar or single-element sequence).
    if job_labels.len() == 1
        && let Some(runner_os) = github_hosted_runner_os(&job_labels[0])
    {
        if runner_os == target_os {
            let replacement = build_replacement();
            let formatted_target = format_labels_inline(&target.labels);
            return Some(WorkflowDiagnostic {
                file: rel_path.to_owned(),
                job_id: Some(job_id.to_owned()),
                code: DiagnosticCode::GithubHostedRunner,
                severity: DiagnosticSeverity::Warning,
                applicability: FixApplicability::Safe,
                message: format!(
                    "Job `{job_id}` uses GitHub-hosted runner `{}` (compatible with `{target_os}` target)",
                    job_labels[0]
                ),
                span: Some(span),
                current_runs_on: Some(job_labels[0].clone()),
                suggested_fix: Some(SuggestedFix {
                    description: format!("Replace `runs-on` with `{formatted_target}`"),
                    applicability: FixApplicability::Safe,
                    edits: vec![TextEdit {
                        start_byte: edit_start_byte,
                        end_byte: edit_end_byte,
                        replacement,
                    }],
                }),
            });
        }

        return Some(WorkflowDiagnostic {
            file: rel_path.to_owned(),
            job_id: Some(job_id.to_owned()),
            code: DiagnosticCode::IncompatibleRunnerOs,
            severity: DiagnosticSeverity::Warning,
            applicability: FixApplicability::WarningOnly,
            message: format!(
                "Job `{job_id}` requests `{}` (`{runner_os}`), which is incompatible with target OS `{target_os}`",
                job_labels[0]
            ),
            span: Some(span),
            current_runs_on: Some(job_labels[0].clone()),
            suggested_fix: None,
        });
    }

    // Multi-label selector containing an incompatible GitHub-hosted runner OS.
    if let Some((label, runner_os)) = job_labels.iter().find_map(|label| {
        github_hosted_runner_os(label)
            .filter(|&os| os != target_os)
            .map(|os| (label, os))
    }) {
        return Some(WorkflowDiagnostic {
            file: rel_path.to_owned(),
            job_id: Some(job_id.to_owned()),
            code: DiagnosticCode::IncompatibleRunnerOs,
            severity: DiagnosticSeverity::Warning,
            applicability: FixApplicability::WarningOnly,
            message: format!(
                "Job `{job_id}` requests `{label}` (`{runner_os}`), which is incompatible with target OS `{target_os}`"
            ),
            span: Some(span),
            current_runs_on: slice_trimmed(source, span),
            suggested_fix: None,
        });
    }

    // Custom / self-hosted labels not satisfied by the target node -> warning only.
    Some(WorkflowDiagnostic {
        file: rel_path.to_owned(),
        job_id: Some(job_id.to_owned()),
        code: DiagnosticCode::UnsatisfiedCustomLabels,
        severity: DiagnosticSeverity::Warning,
        applicability: FixApplicability::WarningOnly,
        message: format!(
            "Job `{job_id}` requests labels `[{}]` not satisfied by target labels `[{}]`",
            job_labels.join(", "),
            target.labels.join(", ")
        ),
        span: Some(span),
        current_runs_on: slice_trimmed(source, span),
        suggested_fix: None,
    })
}

fn dominant_quote_preference(items: &[SequenceItem]) -> QuotePreference {
    if items.is_empty() {
        return QuotePreference::Plain;
    }
    let first = items[0].quote;
    if items.iter().all(|item| item.quote == first) {
        first
    } else {
        QuotePreference::Plain
    }
}

fn format_labels_inline(labels: &[String]) -> String {
    if labels.len() == 1 {
        format_yaml_scalar(&labels[0], QuotePreference::Plain)
    } else {
        let joined: Vec<String> = labels
            .iter()
            .map(|l| format_yaml_scalar(l, QuotePreference::Plain))
            .collect();
        format!("[{}]", joined.join(", "))
    }
}

fn build_scalar_or_flow_replacement(labels: &[String], quote: QuotePreference, force_flow_seq: bool) -> String {
    if !force_flow_seq && labels.len() == 1 {
        return format_yaml_scalar(&labels[0], quote);
    }
    let joined: Vec<String> = labels.iter().map(|l| format_yaml_scalar(l, quote)).collect();
    format!("[{}]", joined.join(", "))
}

fn build_block_sequence_replacement(labels: &[String], quote: QuotePreference, indent: &str, eol: &str) -> String {
    let mut out = String::new();
    for (idx, label) in labels.iter().enumerate() {
        if idx > 0 {
            out.push_str(eol);
            out.push_str(indent);
        }
        out.push_str("- ");
        out.push_str(&format_yaml_scalar(label, quote));
    }
    out
}

fn format_yaml_scalar(value: &str, quote: QuotePreference) -> String {
    let effective_quote = if quote == QuotePreference::Plain && needs_yaml_quoting(value) {
        QuotePreference::Double
    } else {
        quote
    };

    match effective_quote {
        QuotePreference::Plain => value.to_owned(),
        QuotePreference::Single => format!("'{}'", value.replace('\'', "''")),
        QuotePreference::Double => {
            let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
            format!("\"{escaped}\"")
        }
    }
}

fn needs_yaml_quoting(value: &str) -> bool {
    if value.is_empty() {
        return true;
    }
    if value.starts_with(char::is_whitespace) || value.ends_with(char::is_whitespace) {
        return true;
    }
    let lower = value.to_ascii_lowercase();
    if matches!(lower.as_str(), "true" | "false" | "null" | "~" | "yes" | "no") {
        return true;
    }
    value.chars().any(|ch| {
        matches!(
            ch,
            ':' | '#' | '[' | ']' | '{' | '}' | ',' | '&' | '*' | '!' | '|' | '>' | '\'' | '"' | '%' | '@' | '`'
        )
    })
}

fn line_indent_before(source: &str, byte_offset: usize) -> &str {
    let prefix = source.get(..byte_offset).unwrap_or("");
    let line_start = prefix.rfind('\n').map_or(0, |pos| pos + 1);
    let between = prefix.get(line_start..).unwrap_or("");
    if between.chars().all(|c| c == ' ' || c == '\t') {
        between
    } else {
        ""
    }
}

fn slice_trimmed(source: &str, span: SourceSpan) -> Option<String> {
    source
        .get(span.start_byte..span.end_byte)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn malformed_yaml_diagnostic(
    rel_path: &str,
    source: &str,
    char_offsets: &CharByteMap,
    err: &ScanError,
) -> WorkflowDiagnostic {
    let marker = err.marker();
    let byte = char_offsets.byte_offset(marker.index()).min(source.len());
    let line = marker.line();
    let col = marker.col() + 1;
    WorkflowDiagnostic {
        file: rel_path.to_owned(),
        job_id: None,
        code: DiagnosticCode::MalformedYaml,
        severity: DiagnosticSeverity::Error,
        applicability: FixApplicability::WarningOnly,
        message: format!("Malformed YAML: {}", err.info()),
        span: Some(SourceSpan {
            start_byte: byte,
            end_byte: byte,
            start_line: line,
            start_column: col,
            end_line: line,
            end_column: col,
        }),
        current_runs_on: None,
        suggested_fix: None,
    }
}

struct CharByteMap {
    offsets: Vec<usize>,
}

impl CharByteMap {
    fn new(source: &str) -> Self {
        let mut offsets: Vec<usize> = source.char_indices().map(|(byte_idx, _)| byte_idx).collect();
        offsets.push(source.len());
        Self { offsets }
    }

    fn byte_offset(&self, char_idx: usize) -> usize {
        self.offsets
            .get(char_idx)
            .copied()
            .unwrap_or_else(|| self.offsets.last().copied().unwrap_or(0))
    }

    fn to_source_span(&self, source: &str, span: Span) -> SourceSpan {
        let start_byte = self.byte_offset(span.start.index()).min(source.len());
        let raw_end_byte = self.byte_offset(span.end.index()).min(source.len());
        let end_byte = trim_trailing_ws(source, start_byte, raw_end_byte);
        self.span_from_bytes(source, start_byte, end_byte, span.start, span.end)
    }

    fn to_scalar_span(&self, source: &str, span: Span, style: ScalarStyle) -> SourceSpan {
        let start_byte = self.byte_offset(span.start.index()).min(source.len());
        let raw_end_byte = self.byte_offset(span.end.index()).min(source.len());
        let exact_end = match style {
            ScalarStyle::DoubleQuoted => find_double_quoted_end(source, start_byte, raw_end_byte),
            ScalarStyle::SingleQuoted => find_single_quoted_end(source, start_byte, raw_end_byte),
            ScalarStyle::Plain | ScalarStyle::Literal | ScalarStyle::Folded => {
                trim_trailing_ws(source, start_byte, raw_end_byte)
            }
        };
        self.span_from_bytes(source, start_byte, exact_end, span.start, span.end)
    }

    fn to_flow_sequence_span(&self, source: &str, span: Span) -> SourceSpan {
        let start_byte = self.byte_offset(span.start.index()).min(source.len());
        let raw_end_byte = self.byte_offset(span.end.index()).min(source.len());
        let exact_end = find_flow_sequence_end(source, start_byte, raw_end_byte);
        self.span_from_bytes(source, start_byte, exact_end, span.start, span.end)
    }

    fn span_from_bytes(
        &self,
        source: &str,
        start_byte: usize,
        end_byte: usize,
        start_marker: Marker,
        end_marker: Marker,
    ) -> SourceSpan {
        let (end_line, end_column) = line_col_at_byte(source, end_byte, end_marker);
        SourceSpan {
            start_byte,
            end_byte,
            start_line: start_marker.line(),
            start_column: start_marker.col() + 1,
            end_line,
            end_column,
        }
    }
}

fn find_double_quoted_end(source: &str, start_byte: usize, fallback_end: usize) -> usize {
    let Some(slice) = source.get(start_byte..) else {
        return fallback_end;
    };
    let mut chars = slice.char_indices();
    if !matches!(chars.next(), Some((_, '"'))) {
        return trim_trailing_ws(source, start_byte, fallback_end);
    }
    let mut escaped = false;
    for (rel_idx, ch) in chars {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' => return start_byte + rel_idx + 1,
            _ => {}
        }
    }
    trim_trailing_ws(source, start_byte, fallback_end)
}

fn find_single_quoted_end(source: &str, start_byte: usize, fallback_end: usize) -> usize {
    let Some(slice) = source.get(start_byte..) else {
        return fallback_end;
    };
    let mut chars = slice.char_indices().peekable();
    if !matches!(chars.next(), Some((_, '\''))) {
        return trim_trailing_ws(source, start_byte, fallback_end);
    }
    while let Some((rel_idx, ch)) = chars.next() {
        if ch == '\'' {
            if matches!(chars.peek(), Some(&(_, '\''))) {
                chars.next();
                continue;
            }
            return start_byte + rel_idx + 1;
        }
    }
    trim_trailing_ws(source, start_byte, fallback_end)
}

fn find_flow_sequence_end(source: &str, start_byte: usize, fallback_end: usize) -> usize {
    let Some(slice) = source.get(start_byte..) else {
        return fallback_end;
    };
    let mut chars = slice.char_indices().peekable();
    if !matches!(chars.next(), Some((_, '['))) {
        return trim_trailing_ws(source, start_byte, fallback_end);
    }

    let mut depth = 1usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut in_comment = false;
    let mut prev_was_ws = false;

    while let Some((rel_idx, ch)) = chars.next() {
        if in_comment {
            if ch == '\n' {
                in_comment = false;
                prev_was_ws = true;
            }
            continue;
        }
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
                prev_was_ws = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                if matches!(chars.peek(), Some(&(_, '\''))) {
                    chars.next();
                } else {
                    in_single = false;
                    prev_was_ws = false;
                }
            }
            continue;
        }

        match ch {
            '"' => {
                in_double = true;
                prev_was_ws = false;
            }
            '\'' => {
                in_single = true;
                prev_was_ws = false;
            }
            '#' if prev_was_ws => {
                in_comment = true;
                prev_was_ws = false;
            }
            '[' => {
                depth += 1;
                prev_was_ws = false;
            }
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return start_byte + rel_idx + 1;
                }
                prev_was_ws = false;
            }
            _ => {
                prev_was_ws = ch.is_whitespace();
            }
        }
    }

    trim_trailing_ws(source, start_byte, fallback_end)
}

fn trim_trailing_ws(source: &str, start_byte: usize, mut end_byte: usize) -> usize {
    while end_byte > start_byte {
        let slice = source.get(start_byte..end_byte).unwrap_or("");
        if let Some(ch) = slice.chars().next_back()
            && matches!(ch, ' ' | '\t' | '\r' | '\n')
        {
            end_byte -= ch.len_utf8();
            continue;
        }
        break;
    }
    end_byte
}

fn line_col_at_byte(source: &str, byte_offset: usize, fallback: Marker) -> (usize, usize) {
    let Some(prefix) = source.get(..byte_offset) else {
        return (fallback.line(), fallback.col() + 1);
    };
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let line_start = prefix.rfind('\n').map_or(0, |pos| pos + 1);
    let col = prefix[line_start..].chars().count() + 1;
    (line, col)
}

struct EventCursor<'a, 'input> {
    events: &'a [(Event<'input>, Span)],
    pos: usize,
}

impl<'a, 'input> EventCursor<'a, 'input> {
    fn new(events: &'a [(Event<'input>, Span)]) -> Self {
        Self { events, pos: 0 }
    }

    fn peek(&self) -> Option<&'a (Event<'input>, Span)> {
        self.events.get(self.pos)
    }

    fn next(&mut self) -> Option<&'a (Event<'input>, Span)> {
        let item = self.events.get(self.pos)?;
        self.pos += 1;
        Some(item)
    }

    fn skip_value(&mut self) {
        let Some((event, _)) = self.next() else {
            return;
        };
        match event {
            Event::MappingStart(_, _) | Event::SequenceStart(_, _) => {
                let mut depth = 1usize;
                while depth > 0 {
                    let Some((ev, _)) = self.next() else {
                        break;
                    };
                    match ev {
                        Event::MappingStart(_, _) | Event::SequenceStart(_, _) => depth += 1,
                        Event::MappingEnd | Event::SequenceEnd => depth -= 1,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

fn extract_jobs(events: &[(Event<'_>, Span)], source: &str, char_offsets: &CharByteMap) -> Vec<ExtractedJob> {
    let mut cursor = EventCursor::new(events);
    let mut jobs = Vec::new();

    while let Some((event, _)) = cursor.next() {
        if matches!(event, Event::MappingStart(_, _)) {
            // Top-level workflow document mapping.
            while let Some((ev, _)) = cursor.peek() {
                if matches!(ev, Event::MappingEnd) {
                    cursor.next();
                    break;
                }
                let key_name = match cursor.peek() {
                    Some((Event::Scalar(val, _, _, _), _)) => {
                        let name = val.as_ref().to_owned();
                        cursor.next();
                        Some(name)
                    }
                    _ => {
                        cursor.skip_value();
                        None
                    }
                };

                if key_name.as_deref() == Some("jobs") {
                    parse_jobs_mapping(&mut cursor, source, char_offsets, &mut jobs);
                } else {
                    cursor.skip_value();
                }
            }
            break;
        }
    }

    jobs
}

fn parse_jobs_mapping(
    cursor: &mut EventCursor<'_, '_>,
    source: &str,
    char_offsets: &CharByteMap,
    out: &mut Vec<ExtractedJob>,
) {
    let Some((Event::MappingStart(_, _), _)) = cursor.peek() else {
        cursor.skip_value();
        return;
    };
    cursor.next();

    while let Some((ev, _)) = cursor.peek() {
        if matches!(ev, Event::MappingEnd) {
            cursor.next();
            break;
        }

        let job_id = match cursor.peek() {
            Some((Event::Scalar(val, _, _, _), _)) => {
                let id = val.as_ref().to_owned();
                cursor.next();
                Some(id)
            }
            _ => {
                cursor.skip_value();
                None
            }
        };

        let Some(job_id) = job_id else {
            cursor.skip_value();
            continue;
        };

        if let Some(job) = parse_single_job(cursor, job_id, source, char_offsets) {
            out.push(job);
        }
    }
}

fn parse_single_job(
    cursor: &mut EventCursor<'_, '_>,
    job_id: String,
    source: &str,
    char_offsets: &CharByteMap,
) -> Option<ExtractedJob> {
    let Some((Event::MappingStart(_, _), _)) = cursor.peek() else {
        cursor.skip_value();
        return None;
    };
    cursor.next();

    let mut runs_on = None;

    while let Some((ev, _)) = cursor.peek() {
        if matches!(ev, Event::MappingEnd) {
            cursor.next();
            break;
        }

        let field = match cursor.peek() {
            Some((Event::Scalar(val, _, _, _), _)) => {
                let key = val.as_ref().to_owned();
                cursor.next();
                Some(key)
            }
            _ => {
                cursor.skip_value();
                None
            }
        };

        match field.as_deref() {
            Some("runs-on") => {
                runs_on = parse_runs_on_value(cursor, source, char_offsets);
            }
            _ => cursor.skip_value(),
        }
    }

    Some(ExtractedJob { id: job_id, runs_on })
}

fn parse_runs_on_value(
    cursor: &mut EventCursor<'_, '_>,
    source: &str,
    char_offsets: &CharByteMap,
) -> Option<ParsedRunsOn> {
    let (event, span) = cursor.next()?;
    match event {
        Event::Scalar(val, style, anchor_id, _) => {
            if *anchor_id != 0 {
                return Some(ParsedRunsOn::Alias {
                    span: char_offsets.to_source_span(source, *span),
                });
            }
            Some(ParsedRunsOn::Scalar {
                value: val.as_ref().to_owned(),
                quote: QuotePreference::from_scalar_style(*style),
                span: char_offsets.to_scalar_span(source, *span, *style),
            })
        }
        Event::Alias(_) => Some(ParsedRunsOn::Alias {
            span: char_offsets.to_source_span(source, *span),
        }),
        Event::MappingStart(_, _) => {
            let start_marker = span.start;
            let mut end_marker = span.end;
            let mut depth = 1usize;
            while depth > 0 {
                let Some((ev, ev_span)) = cursor.next() else {
                    break;
                };
                end_marker = ev_span.end;
                match ev {
                    Event::MappingStart(_, _) | Event::SequenceStart(_, _) => depth += 1,
                    Event::MappingEnd | Event::SequenceEnd => depth -= 1,
                    _ => {}
                }
            }
            let full_span = Span::new(start_marker, end_marker);
            Some(ParsedRunsOn::Object {
                span: char_offsets.to_source_span(source, full_span),
            })
        }
        Event::SequenceStart(anchor_id, _) => {
            let seq_start_marker = span.start;
            let seq_start_byte = char_offsets.byte_offset(seq_start_marker.index()).min(source.len());
            let is_flow = source.get(seq_start_byte..).is_some_and(|s| s.starts_with('['));

            let mut items = Vec::new();
            let mut has_alias = *anchor_id != 0;
            let mut has_non_scalar = false;
            let mut seq_end_marker = span.end;

            while let Some((ev, ev_span)) = cursor.peek() {
                if matches!(ev, Event::SequenceEnd) {
                    seq_end_marker = ev_span.end;
                    cursor.next();
                    break;
                }
                match ev {
                    Event::Scalar(val, style, item_anchor_id, _) => {
                        if *item_anchor_id != 0 {
                            has_alias = true;
                        }
                        let item_span = char_offsets.to_scalar_span(source, *ev_span, *style);
                        items.push(SequenceItem {
                            value: val.as_ref().to_owned(),
                            quote: QuotePreference::from_scalar_style(*style),
                            end_byte: item_span.end_byte,
                        });
                        cursor.next();
                    }
                    Event::Alias(_) => {
                        has_alias = true;
                        cursor.next();
                    }
                    _ => {
                        has_non_scalar = true;
                        cursor.skip_value();
                    }
                }
            }

            let full_span = Span::new(seq_start_marker, seq_end_marker);

            if is_flow {
                let source_span = char_offsets.to_flow_sequence_span(source, full_span);
                Some(ParsedRunsOn::FlowSequence {
                    items,
                    has_alias,
                    has_non_scalar,
                    span: source_span,
                })
            } else {
                let source_span = char_offsets.to_source_span(source, full_span);
                let first_dash_byte = find_block_dash_byte(source, seq_start_byte);
                let last_item_end_byte = items.last().map_or(source_span.end_byte, |item| item.end_byte);
                Some(ParsedRunsOn::BlockSequence {
                    items,
                    has_alias,
                    has_non_scalar,
                    span: source_span,
                    first_dash_byte,
                    last_item_end_byte,
                })
            }
        }
        _ => None,
    }
}

fn find_block_dash_byte(source: &str, seq_start_byte: usize) -> usize {
    if source.as_bytes().get(seq_start_byte) == Some(&b'-') {
        return seq_start_byte;
    }
    if let Some(rest) = source.get(seq_start_byte..) {
        let mut in_comment = false;
        for (rel, ch) in rest.char_indices() {
            if in_comment {
                if ch == '\n' {
                    in_comment = false;
                }
                continue;
            }
            if ch == '#' {
                in_comment = true;
                continue;
            }
            if ch == '-' {
                return seq_start_byte + rel;
            }
        }
    }
    seq_start_byte
}
