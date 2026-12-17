use std::io::Write;

use clap::{ArgGroup, Args, Subcommand};
use tachyon_shared::{
    CancelOutcome, JobCancelResponse, JobConclusion, JobStatus, RerunOutcome, RunListResponse, RunLookupResponse,
    RunRerunRequest, RunRerunResponse, RunStatus,
};

use crate::client::TachyonClient;
use crate::error::CliError;
use crate::output::{OutputStyle, Tone, format_duration_ms, write_json, write_table};

#[derive(Debug, Subcommand)]
pub enum RunsCommand {
    /// List recent workflow runs (keyset-paginated, newest first).
    List(RunsListArgs),
    /// Show the latest run attempt for a repository and scope, including jobs and failed-step excerpts.
    Status(RunsStatusArgs),
    /// Cancel a workflow job (cancels its upstream GitHub run and stops local execution).
    Cancel {
        /// Tachyon workflow job ID.
        job_id: i64,
    },
    /// Re-run a GitHub workflow run.
    Rerun {
        /// GitHub workflow run ID.
        run_id: i64,
        /// Re-run only failed jobs.
        #[arg(long)]
        failed_only: bool,
    },
}

#[derive(Debug, Args)]
pub struct RunsListArgs {
    /// Filter by repository ID or `owner/name`.
    #[arg(long)]
    pub repo: Option<String>,

    /// Filter by head branch name.
    #[arg(long)]
    pub branch: Option<String>,

    /// Filter by head commit SHA.
    #[arg(long)]
    pub sha: Option<String>,

    /// Opaque pagination cursor from a previous `runs list` response.
    #[arg(long)]
    pub cursor: Option<String>,

    /// Maximum number of runs to return.
    #[arg(long)]
    pub limit: Option<u64>,
}

#[derive(Debug, Args)]
#[command(group(
    ArgGroup::new("scope")
        .required(true)
        .multiple(false)
        .args(["sha", "branch", "run_id"])
))]
pub struct RunsStatusArgs {
    /// Repository ID or `owner/name`.
    #[arg(long)]
    pub repo: String,

    /// Commit SHA to look up.
    #[arg(long)]
    pub sha: Option<String>,

    /// Branch name to look up.
    #[arg(long)]
    pub branch: Option<String>,

    /// GitHub workflow run ID to look up.
    #[arg(long)]
    pub run_id: Option<i64>,
}

pub async fn run(
    cmd: RunsCommand,
    client: &TachyonClient,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    match cmd {
        RunsCommand::List(args) => {
            let mut query = Vec::new();
            if let Some(repo) = args.repo {
                query.push(("repo", repo));
            }
            if let Some(branch) = args.branch {
                query.push(("branch", branch));
            }
            if let Some(sha) = args.sha {
                query.push(("sha", sha));
            }
            if let Some(cursor) = args.cursor {
                query.push(("cursor", cursor));
            }
            if let Some(limit) = args.limit {
                query.push(("limit", limit.to_string()));
            }
            let list: RunListResponse = client.get_json("/api/v1/runs", &query).await?;
            render_run_list(&list, style, out)
        }
        RunsCommand::Status(args) => {
            let mut query = vec![("repo", args.repo)];
            if let Some(sha) = args.sha {
                query.push(("sha", sha));
            } else if let Some(branch) = args.branch {
                query.push(("branch", branch));
            } else if let Some(run_id) = args.run_id {
                query.push(("run_id", run_id.to_string()));
            }
            let lookup: RunLookupResponse = client.get_json("/api/v1/runs/lookup", &query).await?;
            render_run_lookup(&lookup, style, out)
        }
        RunsCommand::Cancel { job_id } => {
            let response: JobCancelResponse = client.post_empty(&format!("/api/v1/jobs/{job_id}/cancel")).await?;
            render_cancel(&response, style, out)
        }
        RunsCommand::Rerun { run_id, failed_only } => {
            let response: RunRerunResponse = client
                .post_json(
                    &format!("/api/v1/runs/{run_id}/rerun"),
                    &RunRerunRequest { failed_only },
                )
                .await?;
            render_rerun(&response, style, out)
        }
    }
}

fn render_run_list(list: &RunListResponse, style: OutputStyle, out: &mut impl Write) -> Result<(), CliError> {
    if style.json {
        return write_json(out, list);
    }

    if list.runs.is_empty() {
        writeln!(out, "No workflow runs found.")?;
        return Ok(());
    }

    let rows: Vec<Vec<String>> = list
        .runs
        .iter()
        .map(|run| {
            let jobs_summary = format!("{}/{} ok", run.jobs.succeeded, run.jobs.total);
            vec![
                run.run_id.to_string(),
                format!("#{}", run.run_attempt),
                run.repository.clone(),
                run.head_branch.as_deref().unwrap_or("-").to_owned(),
                run_status_label(run.status).to_owned(),
                run.conclusion.map_or("-", conclusion_label).to_owned(),
                jobs_summary,
                run.workflow_name.as_deref().unwrap_or("-").to_owned(),
            ]
        })
        .collect();

    write_table(
        out,
        style,
        &[
            "RUN_ID",
            "ATTEMPT",
            "REPOSITORY",
            "BRANCH",
            "STATUS",
            "CONCLUSION",
            "JOBS",
            "WORKFLOW",
        ],
        &rows,
    )?;

    if let Some(cursor) = &list.next_cursor {
        writeln!(out, "Next cursor: {cursor}")?;
    }

    Ok(())
}

fn render_run_lookup(lookup: &RunLookupResponse, style: OutputStyle, out: &mut impl Write) -> Result<(), CliError> {
    if style.json {
        return write_json(out, lookup);
    }

    let run = &lookup.run;
    let conclusion = run.conclusion.map_or("-", conclusion_label);
    writeln!(
        out,
        "Run {} (attempt #{}) — {} [{} / {}]",
        run.run_id,
        run.run_attempt,
        run.repository,
        run_status_label(run.status),
        conclusion
    )?;
    if let Some(branch) = &run.head_branch {
        writeln!(
            out,
            "  Branch: {}  SHA: {}",
            branch,
            run.head_sha.as_deref().unwrap_or("-")
        )?;
    } else if let Some(sha) = &run.head_sha {
        writeln!(out, "  SHA: {sha}")?;
    }

    if !lookup.jobs.is_empty() {
        let rows: Vec<Vec<String>> = lookup
            .jobs
            .iter()
            .map(|job| {
                vec![
                    job.id.to_string(),
                    job.name.clone(),
                    job_status_label(job.status).to_owned(),
                    job.conclusion.map_or("-", conclusion_label).to_owned(),
                    job.duration_ms.map_or_else(|| "-".to_owned(), format_duration_ms),
                ]
            })
            .collect();
        write_table(
            out,
            style,
            &["JOB_ID", "NAME", "STATUS", "CONCLUSION", "DURATION"],
            &rows,
        )?;
    }

    for job in &lookup.jobs {
        for step in &job.failed_steps {
            writeln!(
                out,
                "Failed step [job {} / step {} {}] ({}):",
                job.id, step.number, step.name, step.conclusion
            )?;
            for line in &step.error_tail {
                writeln!(out, "  {line}")?;
            }
        }
    }

    Ok(())
}

fn render_cancel(response: &JobCancelResponse, style: OutputStyle, out: &mut impl Write) -> Result<(), CliError> {
    if style.json {
        return write_json(out, response);
    }

    let outcome = match response.outcome {
        CancelOutcome::Cancelled => style.tone("cancelled", Tone::Yellow),
        CancelOutcome::AlreadyTerminal => style.tone("already_terminal", Tone::Dim),
    };
    writeln!(
        out,
        "Job {} (run {}): {} (status={}, upstream_cancelled={}, executor_signalled={})",
        response.job_id,
        response.run_id,
        outcome,
        job_status_label(response.status),
        response.upstream_run_cancelled,
        response.executor_signalled
    )?;
    Ok(())
}

fn render_rerun(response: &RunRerunResponse, style: OutputStyle, out: &mut impl Write) -> Result<(), CliError> {
    if style.json {
        return write_json(out, response);
    }

    let outcome = match response.outcome {
        RerunOutcome::Requested => style.tone("requested", Tone::Green),
        RerunOutcome::AlreadyRunning => style.tone("already_running", Tone::Yellow),
        RerunOutcome::NoFailedJobs => style.tone("no_failed_jobs", Tone::Dim),
    };
    writeln!(
        out,
        "Run {} (attempt #{}): {} (failed_only={})",
        response.run_id, response.run_attempt, outcome, response.failed_only
    )?;
    Ok(())
}

const fn run_status_label(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Queued => "queued",
        RunStatus::InProgress => "in_progress",
        RunStatus::Completed => "completed",
    }
}

const fn job_status_label(status: JobStatus) -> &'static str {
    match status {
        JobStatus::Queued => "queued",
        JobStatus::InProgress => "in_progress",
        JobStatus::Completed => "completed",
        JobStatus::Cancelled => "cancelled",
        JobStatus::Failed => "failed",
    }
}

const fn conclusion_label(conclusion: JobConclusion) -> &'static str {
    match conclusion {
        JobConclusion::Success => "success",
        JobConclusion::Failure => "failure",
        JobConclusion::Cancelled => "cancelled",
        JobConclusion::TimedOut => "timed_out",
        JobConclusion::Skipped => "skipped",
        JobConclusion::Neutral => "neutral",
        JobConclusion::ActionRequired => "action_required",
        JobConclusion::Stale => "stale",
    }
}
