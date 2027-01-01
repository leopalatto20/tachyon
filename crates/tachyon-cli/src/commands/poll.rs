use std::io::Write;
use std::time::Duration;

use clap::{ArgGroup, Args};
use tachyon_shared::{JobEventKind, JobEventLevel, PollEvent, PollOutcome, PollResponse};
use tokio::time::Instant;

use crate::client::TachyonClient;
use crate::error::{CliError, EXIT_POLL_TIMEOUT};
use crate::output::{OutputStyle, Tone, write_json};

/// Server-side `wait` cap in seconds; the CLI loops across slices up to the caller's `--wait` deadline.
const MAX_SERVER_WAIT_SLICE_SECS: u64 = 60;

#[derive(Debug, Args)]
#[command(group(
    ArgGroup::new("scope")
        .required(true)
        .multiple(false)
        .args(["sha", "branch", "run_id"])
))]
pub struct PollArgs {
    /// Repository ID or `owner/name`.
    #[arg(long)]
    pub repo: String,

    /// Commit SHA to watch.
    #[arg(long)]
    pub sha: Option<String>,

    /// Branch name to watch (resolves to the latest head SHA on that branch).
    #[arg(long)]
    pub branch: Option<String>,

    /// Specific GitHub workflow run ID to watch.
    #[arg(long)]
    pub run_id: Option<i64>,

    /// Only return job events strictly after this event ID cursor.
    #[arg(long, default_value_t = 0)]
    pub since: i64,

    /// Overall deadline in seconds to wait for completion (`0` for a single immediate check).
    #[arg(long, default_value_t = 300)]
    pub wait: u64,

    /// Return immediately with exit code `1` as soon as any job fails.
    #[arg(long)]
    pub fail_fast: bool,
}

pub async fn run(
    args: PollArgs,
    client: &TachyonClient,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<u8, CliError> {
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(args.wait))
        .ok_or_else(|| CliError::Usage("`--wait` duration is too large".to_owned()))?;
    let mut cursor = args.since.max(0);
    let mut all_events: Vec<PollEvent> = Vec::new();

    let mut final_response = loop {
        let now = Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        let slice_secs = if args.wait == 0 || remaining.is_zero() {
            0
        } else {
            remaining.as_secs().clamp(1, MAX_SERVER_WAIT_SLICE_SECS)
        };

        let mut query = vec![
            ("repo", args.repo.clone()),
            ("since", cursor.to_string()),
            ("wait", slice_secs.to_string()),
        ];
        if let Some(sha) = &args.sha {
            query.push(("sha", sha.clone()));
        } else if let Some(branch) = &args.branch {
            query.push(("branch", branch.clone()));
        } else if let Some(run_id) = args.run_id {
            query.push(("run_id", run_id.to_string()));
        }
        if args.fail_fast {
            query.push(("fail_fast", "true".to_owned()));
        }

        let mut response: PollResponse = client.get_json_long_poll("/api/v1/poll", &query).await?;
        cursor = response.cursor.max(cursor);
        all_events.extend(std::mem::take(&mut response.events));

        let should_stop =
            response.done || (args.fail_fast && response.failed) || args.wait == 0 || Instant::now() >= deadline;

        if should_stop {
            break response;
        }
    };

    final_response.cursor = cursor;
    final_response.events = all_events;
    if !final_response.done && !(args.fail_fast && final_response.failed) {
        final_response.timed_out = true;
    }

    render_poll_response(&final_response, style, out)?;

    let exit_code = final_response.outcome().exit_code().unwrap_or(EXIT_POLL_TIMEOUT);
    Ok(exit_code)
}

fn render_poll_response(response: &PollResponse, style: OutputStyle, out: &mut impl Write) -> Result<(), CliError> {
    if style.json {
        return write_json(out, response);
    }

    for event in &response.events {
        let level = match event.level {
            JobEventLevel::Error => style.tone("ERROR", Tone::Red),
            JobEventLevel::Warn => style.tone("WARN", Tone::Yellow),
            JobEventLevel::Info => style.tone("INFO", Tone::Cyan),
            JobEventLevel::Debug => style.tone("DEBUG", Tone::Dim),
        };
        let kind = event_kind_label(event.kind);
        writeln!(
            out,
            "[#{}] {} {} [job {} {}] {}",
            event.id, level, kind, event.job_id, event.job_name, event.message
        )?;
        for line in &event.error_tail {
            writeln!(out, "    {line}")?;
        }
    }

    let outcome_text = match response.outcome() {
        PollOutcome::Succeeded => style.tone("succeeded", Tone::Green),
        PollOutcome::Failed => style.tone("failed", Tone::Red),
        PollOutcome::TimedOut => style.tone("timed_out", Tone::Yellow),
        PollOutcome::Pending => style.tone("pending", Tone::Cyan),
    };
    let jobs = &response.summary.jobs;
    writeln!(
        out,
        "Poll {outcome_text} (cursor={}, runs={}, jobs: total={}, succeeded={}, failed={}, in_progress={}, queued={}, cancelled={}, skipped={})",
        response.cursor,
        response.summary.runs.len(),
        jobs.total,
        jobs.succeeded,
        jobs.failed,
        jobs.in_progress,
        jobs.queued,
        jobs.cancelled,
        jobs.skipped,
    )?;

    Ok(())
}

const fn event_kind_label(kind: JobEventKind) -> &'static str {
    match kind {
        JobEventKind::JobQueued => "job_queued",
        JobEventKind::JobStarted => "job_started",
        JobEventKind::JobCompleted => "job_completed",
        JobEventKind::StatusChanged => "status_changed",
        JobEventKind::SlotAssigned => "slot_assigned",
        JobEventKind::LogChunk => "log_chunk",
        JobEventKind::StepStarted => "step_started",
        JobEventKind::StepCompleted => "step_completed",
        JobEventKind::StepFailed => "step_failed",
        JobEventKind::Error => "error",
        JobEventKind::Metric => "metric",
    }
}
