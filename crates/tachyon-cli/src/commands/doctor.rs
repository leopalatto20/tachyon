use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use clap::Args;
use tachyon_shared::HostStatusResponse;
use tachyon_shared::doctor::{
    DiagnosticSeverity, DoctorReport, DoctorSummary, FileDiff, FixApplicability, LabelSource, WorkflowDiagnostic,
};

use crate::client::TachyonClient;
use crate::config::{CliEnv, resolve_host};
use crate::doctor::{
    DEFAULT_OFFLINE_LABELS, TargetCapabilities, analyze_workflow_source, apply_text_edits, collect_safe_edits,
    discover_workflows, infer_os_from_labels, normalize_os, unified_diff, write_file_atomically,
};
use crate::error::CliError;
use crate::output::{OutputStyle, Tone, write_json};

#[derive(Debug, Args)]
pub struct RepoDoctorArgs {
    /// Apply safe runner migrations atomically in place (default is read-only dry-run).
    #[arg(long)]
    pub fix: bool,

    /// Explicit target runner labels (comma-separated or repeatable; overrides live host status).
    #[arg(long = "labels", value_delimiter = ',')]
    pub labels: Vec<String>,

    /// Repository root directory containing `.github/workflows` (defaults to `.`).
    #[arg(long, default_value = ".")]
    pub path: PathBuf,
}

pub async fn run(
    args: RepoDoctorArgs,
    cli_host: Option<&str>,
    env: &CliEnv,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let (label_source, target) = resolve_capabilities(&args.labels, cli_host, env).await?;
    let workflow_files = discover_workflows(&args.path)?;

    let mut summary = DoctorSummary {
        files_scanned: workflow_files.len(),
        ..DoctorSummary::default()
    };
    let mut all_diagnostics = Vec::new();
    let mut diffs = Vec::new();

    for (rel_path, abs_path) in workflow_files {
        let source = fs::read_to_string(&abs_path).map_err(|source| CliError::FileRead {
            path: abs_path.clone(),
            source,
        })?;

        let analysis = analyze_workflow_source(&rel_path, &source, &target);
        summary.jobs_inspected += analysis.jobs_inspected;
        summary.jobs_already_compatible += analysis.jobs_already_compatible;

        for diag in &analysis.diagnostics {
            match (diag.severity, diag.applicability) {
                (DiagnosticSeverity::Error, _) => summary.errors += 1,
                (_, FixApplicability::Safe) => summary.safe_fixes += 1,
                (_, FixApplicability::WarningOnly) => summary.warnings += 1,
            }
        }

        let safe_edits = collect_safe_edits(&analysis.diagnostics);
        if let Some(patched) = apply_text_edits(&source, &safe_edits)
            && let Some(diff_text) = unified_diff(&rel_path, &source, &patched)
        {
            if args.fix {
                write_file_atomically(&abs_path, &patched)?;
                summary.files_modified += 1;
            }
            diffs.push(FileDiff {
                file: rel_path,
                applied: args.fix,
                diff: diff_text,
            });
        }

        all_diagnostics.extend(analysis.diagnostics);
    }

    let report = DoctorReport {
        root: args.path.to_string_lossy().replace('\\', "/"),
        fix_applied: args.fix,
        label_source,
        target_labels: target.labels,
        target_os: target.target_os,
        summary,
        diagnostics: all_diagnostics,
        diffs,
    };

    render_report(&report, style, out)
}

async fn resolve_capabilities(
    cli_labels: &[String],
    cli_host: Option<&str>,
    env: &CliEnv,
) -> Result<(LabelSource, TargetCapabilities), CliError> {
    if !cli_labels.is_empty() {
        let parsed = parse_cli_labels(cli_labels)?;
        let target_os = infer_os_from_labels(&parsed).or_else(|| Some("linux".to_owned()));
        return Ok((
            LabelSource::CliFlag,
            TargetCapabilities {
                labels: parsed,
                target_os,
            },
        ));
    }

    // Attempt live host status resolution without failing when offline or unconfigured.
    let resolved_host = match resolve_host(cli_host, env) {
        Ok(host) => host,
        Err(err) if cli_host.is_some() => return Err(err),
        Err(_) => None,
    };

    if let Some(server) = resolved_host
        && let Ok(client) = TachyonClient::new(server)
        && let Ok(status) = client.get_json::<HostStatusResponse>("/api/v1/host/status", &[]).await
        && !status.node.labels.is_empty()
    {
        let target_os = normalize_os(&status.node.os)
            .map(str::to_owned)
            .or_else(|| infer_os_from_labels(&status.node.labels))
            .or_else(|| Some("linux".to_owned()));
        return Ok((
            LabelSource::HostStatus,
            TargetCapabilities {
                labels: status.node.labels,
                target_os,
            },
        ));
    }

    let fallback: Vec<String> = DEFAULT_OFFLINE_LABELS.iter().map(|s| (*s).to_owned()).collect();
    Ok((
        LabelSource::OfflineFallback,
        TargetCapabilities {
            labels: fallback,
            target_os: Some("linux".to_owned()),
        },
    ))
}

fn parse_cli_labels(raw: &[String]) -> Result<Vec<String>, CliError> {
    let mut seen = HashSet::new();
    let mut labels = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            return Err(CliError::Usage("`--labels` must not contain blank entries".to_owned()));
        }
        if seen.insert(trimmed.to_ascii_lowercase()) {
            labels.push(trimmed.to_owned());
        }
    }
    if labels.is_empty() {
        return Err(CliError::Usage("`--labels` must contain at least one label".to_owned()));
    }
    Ok(labels)
}

fn render_report(report: &DoctorReport, style: OutputStyle, out: &mut impl Write) -> Result<(), CliError> {
    if style.json {
        return write_json(out, report);
    }

    let source_label = match report.label_source {
        LabelSource::CliFlag => "cli flag",
        LabelSource::HostStatus => "host status",
        LabelSource::OfflineFallback => "offline fallback",
    };
    let os_suffix = report
        .target_os
        .as_deref()
        .map_or_else(String::new, |os| format!(" (target os: {os})"));

    writeln!(
        out,
        "Target labels: [{}] ({source_label}){os_suffix}",
        report.target_labels.join(", ")
    )?;

    if report.summary.files_scanned == 0 {
        writeln!(out, "No workflow files found under .github/workflows.")?;
        return Ok(());
    }

    if report.diagnostics.is_empty() {
        writeln!(
            out,
            "{} Scanned {} workflow file(s), {} job(s) already compatible.",
            style.tone("OK", Tone::Green),
            report.summary.files_scanned,
            report.summary.jobs_already_compatible
        )?;
        return Ok(());
    }

    for diag in &report.diagnostics {
        render_diagnostic(diag, style, out)?;
    }

    if !report.diffs.is_empty() {
        writeln!(out)?;
        for file_diff in &report.diffs {
            write!(out, "{}", file_diff.diff)?;
        }
    }

    writeln!(out)?;
    if report.fix_applied {
        writeln!(
            out,
            "Summary: {} file(s) scanned, {} modified, {} safe fix(es) applied, {} warning(s), {} error(s).",
            report.summary.files_scanned,
            report.summary.files_modified,
            report.summary.safe_fixes,
            report.summary.warnings,
            report.summary.errors
        )?;
    } else {
        writeln!(
            out,
            "Summary (dry-run): {} file(s) scanned, {} safe fix(es) available, {} warning(s), {} error(s).",
            report.summary.files_scanned, report.summary.safe_fixes, report.summary.warnings, report.summary.errors
        )?;
        if report.summary.safe_fixes > 0 {
            writeln!(out, "Run `tachyon repo doctor --fix` to apply safe fixes.")?;
        }
    }

    Ok(())
}

fn render_diagnostic(diag: &WorkflowDiagnostic, style: OutputStyle, out: &mut impl Write) -> Result<(), CliError> {
    let badge = match (diag.severity, diag.applicability) {
        (DiagnosticSeverity::Error, _) => style.tone("error", Tone::Red),
        (_, FixApplicability::Safe) => style.tone("fixable", Tone::Cyan),
        (DiagnosticSeverity::Warning, FixApplicability::WarningOnly) => style.tone("warning", Tone::Yellow),
        (DiagnosticSeverity::Info, FixApplicability::WarningOnly) => style.tone("info", Tone::Dim),
    };

    let location = match diag.span {
        Some(span) => format!("{}:{}:{}", diag.file, span.start_line, span.start_column),
        None => diag.file.clone(),
    };

    writeln!(out, "{badge} [{location}] {}", diag.message)?;
    Ok(())
}
