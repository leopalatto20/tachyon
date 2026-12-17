use std::io::Write;
use std::time::Duration;

use clap::Args;
use serde::{Deserialize, Serialize};
use tachyon_shared::{JobLogLine, JobLogStreamComplete, JobLogsResponse};

use crate::client::TachyonClient;
use crate::error::CliError;
use crate::output::{OutputStyle, write_json};
use crate::sse::{SseEvent, SseParser};

const MAX_SSE_RECONNECT_ATTEMPTS: usize = 5;
const INITIAL_RECONNECT_BACKOFF_MS: u64 = 100;
const MAX_RECONNECT_BACKOFF_MS: u64 = 2_000;

#[derive(Debug, Args)]
pub struct LogsArgs {
    /// Tachyon workflow job ID.
    pub job_id: i64,

    /// Filter logs to a single step number.
    #[arg(long)]
    pub step: Option<i64>,

    /// Show only logs belonging to failed steps (snapshot mode only).
    #[arg(long)]
    pub failed_only: bool,

    /// Return only the last N matching lines (snapshot mode only).
    #[arg(long)]
    pub tail: Option<usize>,

    /// Follow live logs over resumable SSE until the job completes (emits JSON Lines under `--json`).
    #[arg(long, short = 'f')]
    pub follow: bool,
}

/// Self-describing JSON Lines record emitted by `tachyon logs --follow --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum LogStreamRecord {
    Log(JobLogLine),
    Complete(JobLogStreamComplete),
}

pub async fn run(
    args: LogsArgs,
    client: &TachyonClient,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    if args.follow {
        if args.failed_only {
            return Err(CliError::Usage(
                "`--failed-only` cannot be combined with `--follow`".to_owned(),
            ));
        }
        if args.tail.is_some() {
            return Err(CliError::Usage(
                "`--tail` cannot be combined with `--follow`".to_owned(),
            ));
        }
        return run_follow(args.job_id, args.step, client, style, out).await;
    }

    let mut query = Vec::new();
    if let Some(step_num) = args.step {
        query.push(("step", step_num.to_string()));
    }
    if args.failed_only {
        query.push(("failed_only", "true".to_owned()));
    }
    if let Some(tail_lines) = args.tail {
        query.push(("tail", tail_lines.to_string()));
    }

    let path = format!("/api/v1/jobs/{}/logs", args.job_id);
    let logs: JobLogsResponse = client.get_json(&path, &query).await?;

    if style.json {
        return write_json(out, &logs);
    }

    for entry in &logs.lines {
        write_human_log_line(out, entry)?;
    }
    Ok(())
}

async fn run_follow(
    job_id: i64,
    step_filter: Option<i64>,
    client: &TachyonClient,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let path = format!("/api/v1/jobs/{job_id}/logs/stream");
    let full_url = client.server().endpoint(&path);
    let mut last_seq: u64 = 0;
    let mut consecutive_failures: usize = 0;

    loop {
        let resume_id = (last_seq > 0).then_some(last_seq);
        let mut response = match client.open_sse_stream(&path, resume_id).await {
            Ok(resp) => resp,
            Err(err) if is_retryable_stream_error(&err) => {
                consecutive_failures += 1;
                if consecutive_failures > MAX_SSE_RECONNECT_ATTEMPTS {
                    return Err(err);
                }
                sleep_backoff(consecutive_failures).await;
                continue;
            }
            Err(err) => return Err(err),
        };

        let mut parser = SseParser::new();
        let mut stream_completed = false;
        let mut received_progress = false;
        let mut read_error: Option<String> = None;

        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    if !chunk.is_empty() {
                        received_progress = true;
                        consecutive_failures = 0;
                    }
                    for event in parser.push(&chunk) {
                        if handle_sse_event(&event, &full_url, step_filter, &mut last_seq, style, out)? {
                            stream_completed = true;
                            break;
                        }
                    }
                    if stream_completed {
                        break;
                    }
                }
                Ok(None) => {
                    for event in parser.finish() {
                        if handle_sse_event(&event, &full_url, step_filter, &mut last_seq, style, out)? {
                            stream_completed = true;
                            break;
                        }
                    }
                    break;
                }
                Err(err) => {
                    read_error = Some(err.to_string());
                    break;
                }
            }
        }

        if stream_completed {
            return Ok(());
        }

        if !received_progress || read_error.is_some() {
            consecutive_failures += 1;
        } else {
            consecutive_failures = 1;
        }

        if consecutive_failures > MAX_SSE_RECONNECT_ATTEMPTS {
            let reason = read_error.unwrap_or_else(|| "stream closed before receiving `complete` event".to_owned());
            return Err(CliError::StreamError { url: full_url, reason });
        }

        sleep_backoff(consecutive_failures).await;
    }
}

fn handle_sse_event(
    event: &SseEvent,
    url: &str,
    step_filter: Option<i64>,
    last_seq: &mut u64,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<bool, CliError> {
    let kind = event.event.as_deref().unwrap_or("log");
    match kind {
        "complete" => {
            let complete: JobLogStreamComplete =
                serde_json::from_str(&event.data).map_err(|err| CliError::StreamError {
                    url: url.to_owned(),
                    reason: format!("invalid `complete` SSE payload: {err}"),
                })?;
            *last_seq = (*last_seq).max(complete.last_seq);
            if style.json {
                write_json(out, &LogStreamRecord::Complete(complete))?;
                out.flush()?;
            }
            Ok(true)
        }
        "log" | "message" => {
            let line: JobLogLine = serde_json::from_str(&event.data).map_err(|err| CliError::StreamError {
                url: url.to_owned(),
                reason: format!("invalid `log` SSE payload: {err}"),
            })?;
            if line.seq <= *last_seq {
                return Ok(false);
            }
            *last_seq = line.seq;

            if let Some(target_step) = step_filter
                && line.step_number != Some(target_step)
            {
                return Ok(false);
            }

            if style.json {
                write_json(out, &LogStreamRecord::Log(line))?;
            } else {
                write_human_log_line(out, &line)?;
            }
            out.flush()?;
            Ok(false)
        }
        _ => Ok(false),
    }
}

fn write_human_log_line(out: &mut impl Write, entry: &JobLogLine) -> Result<(), CliError> {
    if let Some(step_num) = entry.step_number {
        writeln!(out, "[step {step_num}] {}", entry.line)?;
    } else {
        writeln!(out, "{}", entry.line)?;
    }
    Ok(())
}

fn is_retryable_stream_error(err: &CliError) -> bool {
    match err {
        CliError::RequestFailed { .. } => true,
        CliError::Api { status, .. } | CliError::UnexpectedStatus { status, .. } => *status >= 500,
        _ => false,
    }
}

async fn sleep_backoff(attempt: usize) {
    let shift = u32::try_from(attempt.saturating_sub(1)).unwrap_or(4).min(4);
    let delay_ms = INITIAL_RECONNECT_BACKOFF_MS
        .saturating_mul(1_u64 << shift)
        .min(MAX_RECONNECT_BACKOFF_MS);
    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
}
