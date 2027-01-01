//! Idempotent job/run control commands reconciling local executors with GitHub.

use laravel::model::update;
use tachyon_shared::{CancelOutcome, JobCancelResponse, RerunOutcome, RunRerunResponse, RunStatus};

use super::ControlPlaneError;
use super::runs::{group_runs, summarize_run};
use crate::actions::job_events::{PendingJobEvent, record_dedup_job_event};
use crate::models::{GithubInstallation, Repository, WorkflowJob, WorkflowJobConclusion, WorkflowJobStatus};
use crate::services::github::{GitHubCredentialBroker, GitHubError};
use crate::services::{JobCancellationRegistry, JobEventBroadcaster, LogService};
use crate::support::{GitHubRunId, WorkflowJobId, write_transaction};

/// Services needed to reconcile a cancellation locally and upstream.
pub struct CancelServices<'a> {
    pub broker: &'a GitHubCredentialBroker,
    pub cancellations: &'a JobCancellationRegistry,
    pub events: &'a JobEventBroadcaster,
    pub logs: &'a LogService,
}

/// Cancel a job's run on GitHub, then stop it locally.
///
/// A job that is already terminal is returned as-is without contacting GitHub. A queued job, or
/// one with no executor in this process, is marked `cancelled` in the database so any executor
/// that leases it later observes the terminal state; a running executor is signalled and settles
/// the job itself.
pub async fn cancel_job(
    job_id: WorkflowJobId,
    services: CancelServices<'_>,
) -> Result<JobCancelResponse, ControlPlaneError> {
    let job = find_job(job_id).await?;
    if job.status.is_terminal() {
        return Ok(cancel_response(&job, CancelOutcome::AlreadyTerminal, false, false));
    }

    let (repository, installation) = repository_and_installation(job.repository_id).await?;
    let upstream_run_cancelled = match services
        .broker
        .cancel_workflow_run(
            installation.external_id(),
            Some(repository.external_repo_id()),
            &repository.owner,
            &repository.name,
            job.github_run_id,
        )
        .await
    {
        Ok(()) => true,
        Err(GitHubError::ApiStatus { status: 409, .. }) => false,
        Err(err) => return Err(err.into()),
    };

    let mut executor_signalled = services.cancellations.cancel(job.id);
    if !executor_signalled || job.status == WorkflowJobStatus::Queued {
        if let Some(event) = mark_cancelled(job.id).await? {
            services.events.publish(event);
            services.logs.complete_job(job.id, "cancelled", Some("cancelled"));
        }
        // Closes the window where an executor registered between the first signal and the commit...
        executor_signalled |= services.cancellations.cancel(job.id);
    }

    let job = find_job(job_id).await?;
    Ok(cancel_response(
        &job,
        CancelOutcome::Cancelled,
        upstream_run_cancelled,
        executor_signalled,
    ))
}

/// Ask GitHub to re-run the latest attempt of a run (optionally only its failed jobs).
///
/// Active runs report `already_running` and fully green runs asked for `failed_only` report
/// `no_failed_jobs`, both without contacting GitHub.
pub async fn rerun_run(
    run_id: GitHubRunId,
    failed_only: bool,
    broker: &GitHubCredentialBroker,
) -> Result<RunRerunResponse, ControlPlaneError> {
    let jobs = WorkflowJob::query()
        .filter(WorkflowJob::github_run_id.eq(run_id.get()))
        .order_by(WorkflowJob::id.asc())
        .get()
        .await?;
    let Some(repository_id) = jobs.first().map(|job| job.repository_id) else {
        return Err(ControlPlaneError::NotFound(format!("workflow run {run_id} not found")));
    };
    let latest_attempt = jobs.iter().map(|job| job.run_attempt).max().unwrap_or(1);
    let latest_jobs: Vec<WorkflowJob> = jobs
        .into_iter()
        .filter(|job| job.run_attempt == latest_attempt)
        .collect();

    let (repository, installation) = repository_and_installation(repository_id).await?;
    let run = group_runs(latest_jobs)
        .first()
        .map(|jobs| summarize_run(&repository, jobs))
        .ok_or_else(|| ControlPlaneError::NotFound(format!("workflow run {run_id} not found")))?;

    let respond = |outcome| RunRerunResponse {
        run_id: run_id.get(),
        run_attempt: latest_attempt,
        failed_only,
        outcome,
    };

    if run.status != RunStatus::Completed {
        return Ok(respond(RerunOutcome::AlreadyRunning));
    }
    if failed_only && !run.conclusion.is_some_and(|conclusion| conclusion.is_failing()) {
        return Ok(respond(RerunOutcome::NoFailedJobs));
    }

    match broker
        .rerun_workflow(
            installation.external_id(),
            Some(repository.external_repo_id()),
            &repository.owner,
            &repository.name,
            run_id.get(),
            failed_only,
        )
        .await
    {
        Ok(()) => Ok(respond(RerunOutcome::Requested)),
        Err(GitHubError::ApiStatus { status, message }) if is_already_running(status, &message) => {
            Ok(respond(RerunOutcome::AlreadyRunning))
        }
        Err(err) => Err(err.into()),
    }
}

async fn mark_cancelled(job_id: i64) -> laravel::Result<Option<crate::services::JobEventNotification>> {
    write_transaction(async move |_| {
        let Some(mut job) = WorkflowJob::find(job_id).await? else {
            return Ok(None);
        };
        if job.status.is_terminal() {
            return Ok(None);
        }

        let now = laravel::now().timestamp();
        let duration_ms = job
            .started_at
            .map(|started| now.as_millisecond().saturating_sub(started.as_millisecond()).max(0));
        update!(job {
            status: WorkflowJobStatus::Cancelled,
            conclusion: Some(WorkflowJobConclusion::Cancelled),
            completed_at: Some(now),
            duration_ms: duration_ms,
        })
        .await?;
        record_dedup_job_event(
            job.id,
            PendingJobEvent::job_completed(&job, Some("cancelled via control plane")),
        )
        .await
    })
    .await
}

async fn find_job(job_id: WorkflowJobId) -> Result<WorkflowJob, ControlPlaneError> {
    WorkflowJob::find(job_id.get())
        .await?
        .ok_or_else(|| ControlPlaneError::NotFound(format!("workflow job {job_id} not found")))
}

async fn repository_and_installation(
    repository_id: i64,
) -> Result<(Repository, GithubInstallation), ControlPlaneError> {
    let repository = Repository::find(repository_id)
        .await?
        .ok_or_else(|| ControlPlaneError::NotFound(format!("repository {repository_id} not found")))?;
    let installation = GithubInstallation::find(repository.github_installation_id)
        .await?
        .ok_or_else(|| {
            ControlPlaneError::Conflict(format!(
                "GitHub installation for repository {} is missing",
                repository.full_name
            ))
        })?;
    Ok((repository, installation))
}

fn cancel_response(
    job: &WorkflowJob,
    outcome: CancelOutcome,
    upstream_run_cancelled: bool,
    executor_signalled: bool,
) -> JobCancelResponse {
    JobCancelResponse {
        job_id: job.id,
        run_id: job.github_run_id,
        status: job.status.into(),
        conclusion: job.effective_conclusion().map(Into::into),
        outcome,
        upstream_run_cancelled,
        executor_signalled,
    }
}

/// GitHub answers `403`/`409` with "already running" when a rerun races an active attempt...
fn is_already_running(status: u16, message: &str) -> bool {
    status == 409 || (status == 403 && message.to_ascii_lowercase().contains("already running"))
}
