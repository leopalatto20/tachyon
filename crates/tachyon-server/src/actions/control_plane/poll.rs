//! List-Watch blocking query over `job_events` (`id > since`) for the latest run attempts in scope.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use tachyon_shared::{PollEvent, PollResponse, PollSummary, RunJobCounts};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::time::Instant;

use super::ControlPlaneError;
use super::runs::{RunTarget, any_failed, format_ts, group_runs, string_list, summarize_run};
use crate::models::{JobEvent, JobEventType, WorkflowJob};
use crate::services::JobEventNotification;

/// Maximum events returned per poll; callers keep polling with the returned cursor for more.
pub const POLL_EVENT_LIMIT: u64 = 500;

/// A blocking query against the runs in `target`.
#[derive(Clone, Debug)]
pub struct PollRequest {
    pub target: RunTarget,
    pub since: i64,
    pub wait: Duration,
    pub fail_fast: bool,
}

/// Answer `request`, blocking up to `request.wait` for new events or a terminal state.
///
/// `notifications` must be subscribed *before* this is called so commits racing the first
/// query still wake the watch. Unrelated notifications are filtered without touching
/// `job_events`; a lagged receiver re-syncs from SQLite.
pub async fn poll_job_events(
    request: PollRequest,
    mut notifications: broadcast::Receiver<JobEventNotification>,
) -> Result<PollResponse, ControlPlaneError> {
    let deadline = Instant::now() + request.wait;
    let mut unrelated_jobs: HashSet<i64> = HashSet::new();

    loop {
        let snapshot = Snapshot::load(&request.target, request.since).await?;
        if snapshot.is_ready(request.fail_fast) {
            return Ok(snapshot.into_response(false));
        }
        if Instant::now() >= deadline {
            return Ok(snapshot.into_response(true));
        }

        let wake = wait_for_change(
            &mut notifications,
            &request.target,
            &snapshot.job_ids,
            &mut unrelated_jobs,
            deadline,
        )
        .await?;
        if wake == Wake::Deadline {
            let last = Snapshot::load(&request.target, request.since).await?;
            let timed_out = !last.is_ready(request.fail_fast);
            return Ok(last.into_response(timed_out));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wake {
    Changed,
    Deadline,
}

async fn wait_for_change(
    notifications: &mut broadcast::Receiver<JobEventNotification>,
    target: &RunTarget,
    known_jobs: &HashSet<i64>,
    unrelated_jobs: &mut HashSet<i64>,
    deadline: Instant,
) -> Result<Wake, ControlPlaneError> {
    loop {
        let Ok(received) = tokio::time::timeout_at(deadline, notifications.recv()).await else {
            return Ok(Wake::Deadline);
        };
        match received {
            Ok(notification) => {
                let job_id = notification.workflow_job_id;
                if known_jobs.contains(&job_id) {
                    return Ok(Wake::Changed);
                }
                if unrelated_jobs.contains(&job_id) {
                    continue;
                }
                match WorkflowJob::find(job_id).await? {
                    Some(job) if target.could_include(&job) => return Ok(Wake::Changed),
                    _ => {
                        unrelated_jobs.insert(job_id);
                    }
                }
            }
            Err(RecvError::Lagged(skipped)) => {
                tracing::debug!(
                    skipped,
                    "poll subscriber lagged; re-syncing job events from the database"
                );
                return Ok(Wake::Changed);
            }
            Err(RecvError::Closed) => return Ok(Wake::Deadline),
        }
    }
}

struct Snapshot {
    jobs: Vec<WorkflowJob>,
    job_ids: HashSet<i64>,
    events: Vec<JobEvent>,
    since: i64,
    target: RunTarget,
}

impl Snapshot {
    async fn load(target: &RunTarget, since: i64) -> laravel::Result<Self> {
        let jobs = target.latest_attempt_jobs().await?;
        let job_ids: HashSet<i64> = jobs.iter().map(|job| job.id).collect();
        let events = if job_ids.is_empty() {
            Vec::new()
        } else {
            JobEvent::query()
                .filter(JobEvent::workflow_job_id.is_in(job_ids.iter().copied().collect::<Vec<_>>()))
                .filter(JobEvent::id.gt(since))
                .order_by(JobEvent::id.asc())
                .limit(POLL_EVENT_LIMIT)
                .get()
                .await?
        };

        Ok(Self {
            jobs,
            job_ids,
            events,
            since,
            target: target.clone(),
        })
    }

    fn is_done(&self) -> bool {
        let all_terminal = !self.jobs.is_empty() && self.jobs.iter().all(|job| job.status.is_terminal());
        let drained = u64::try_from(self.events.len()).unwrap_or(u64::MAX) < POLL_EVENT_LIMIT;
        all_terminal && drained
    }

    fn is_ready(&self, fail_fast: bool) -> bool {
        !self.events.is_empty() || self.is_done() || (fail_fast && any_failed(&self.jobs))
    }

    fn into_response(self, timed_out: bool) -> PollResponse {
        let done = self.is_done();
        let failed = any_failed(&self.jobs);
        let cursor = self.events.last().map_or(self.since, |event| event.id);
        let jobs_by_id: HashMap<i64, &WorkflowJob> = self.jobs.iter().map(|job| (job.id, job)).collect();
        let events = self
            .events
            .iter()
            .filter_map(|event| {
                let job = jobs_by_id.get(&event.workflow_job_id)?;
                Some(poll_event(event, job))
            })
            .collect();
        let runs = group_runs(self.jobs)
            .iter()
            .map(|jobs| summarize_run(&self.target.repository, jobs))
            .collect::<Vec<_>>();
        let jobs = runs
            .iter()
            .fold(RunJobCounts::default(), |total, run| add_counts(total, run.jobs));

        PollResponse {
            cursor,
            done,
            failed,
            timed_out: timed_out && !done,
            events,
            summary: PollSummary { jobs, runs },
        }
    }
}

fn poll_event(event: &JobEvent, job: &WorkflowJob) -> PollEvent {
    let payload = event.payload_json.clone().unwrap_or_default();
    let is_step = matches!(
        event.event_type,
        JobEventType::StepStarted | JobEventType::StepCompleted | JobEventType::StepFailed
    );

    PollEvent {
        id: event.id,
        job_id: job.id,
        job_name: job.job_name.clone(),
        run_id: job.github_run_id,
        sequence: event.sequence,
        kind: event.event_type.into(),
        level: event.level.into(),
        message: event.message.clone(),
        occurred_at: format_ts(Some(event.occurred_at)).unwrap_or_default(),
        step_number: is_step.then(|| payload["number"].as_i64()).flatten(),
        step_name: is_step
            .then(|| payload["name"].as_str().map(ToOwned::to_owned))
            .flatten(),
        conclusion: payload["conclusion"].as_str().map(ToOwned::to_owned),
        error_tail: string_list(&payload["error_tail"]),
    }
}

const fn add_counts(total: RunJobCounts, run: RunJobCounts) -> RunJobCounts {
    RunJobCounts {
        total: total.total + run.total,
        queued: total.queued + run.queued,
        in_progress: total.in_progress + run.in_progress,
        succeeded: total.succeeded + run.succeeded,
        failed: total.failed + run.failed,
        cancelled: total.cancelled + run.cancelled,
        skipped: total.skipped + run.skipped,
    }
}
