use serde::{Deserialize, Serialize};

/// Lifecycle status of a single workflow job as tracked by Tachyon.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    InProgress,
    Completed,
    Cancelled,
    Failed,
}

impl JobStatus {
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Failed)
    }
}

/// GitHub Actions conclusion of a job or a rolled-up run.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobConclusion {
    Success,
    Failure,
    Cancelled,
    TimedOut,
    Skipped,
    Neutral,
    ActionRequired,
    Stale,
}

impl JobConclusion {
    /// Whether this conclusion should fail a CI gate (anything other than success, skipped, or neutral).
    #[must_use]
    pub const fn is_failing(self) -> bool {
        !matches!(self, Self::Success | Self::Skipped | Self::Neutral)
    }
}

/// Rolled-up status of a workflow run attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Queued,
    InProgress,
    Completed,
}

/// Per-state job counts for a run attempt (or the union of polled runs).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RunJobCounts {
    pub total: u64,
    pub queued: u64,
    pub in_progress: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub cancelled: u64,
    pub skipped: u64,
}

/// Synthetic workflow run read model projected from `workflow_jobs` grouped by
/// `(repository_id, run_id, run_attempt)`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RunResponse {
    pub run_id: i64,
    pub run_attempt: i32,
    pub repository_id: i64,
    pub repository: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_branch: Option<String>,
    pub status: RunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<JobConclusion>,
    pub jobs: RunJobCounts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
}

/// Keyset-paginated page of runs for `GET /api/v1/runs`, newest first.
///
/// Pass `next_cursor` back as `?cursor=` to fetch the next (older) page; `None` means no more pages.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RunListResponse {
    pub runs: Vec<RunResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// Failed step excerpt projected from `step_failed` job events.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FailedStepResponse {
    pub number: i64,
    pub name: String,
    pub conclusion: String,
    #[serde(default)]
    pub error_tail: Vec<String>,
}

/// One job inside a run returned by `GET /api/v1/runs/lookup`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RunJobResponse {
    pub id: i64,
    pub github_job_id: i64,
    pub name: String,
    pub status: JobStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<JobConclusion>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(default)]
    pub failed_steps: Vec<FailedStepResponse>,
}

/// Latest run attempt resolved by `GET /api/v1/runs/lookup` with its jobs and failed-step excerpts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RunLookupResponse {
    pub run: RunResponse,
    pub jobs: Vec<RunJobResponse>,
}

/// Kind of a persisted `job_events` row.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobEventKind {
    JobQueued,
    JobStarted,
    JobCompleted,
    StatusChanged,
    SlotAssigned,
    LogChunk,
    StepStarted,
    StepCompleted,
    StepFailed,
    Error,
    Metric,
}

/// Severity of a persisted `job_events` row.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobEventLevel {
    Debug,
    Info,
    Warn,
    Error,
}

/// One `job_events` row delivered by `GET /api/v1/poll`, ordered by the global `id` cursor.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PollEvent {
    pub id: i64,
    pub job_id: i64,
    pub job_name: String,
    pub run_id: i64,
    pub sequence: i64,
    pub kind: JobEventKind,
    pub level: JobEventLevel,
    pub message: String,
    pub occurred_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub error_tail: Vec<String>,
}

/// State of the polled runs at the moment the poll returned.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PollSummary {
    pub jobs: RunJobCounts,
    pub runs: Vec<RunResponse>,
}

/// Response of the `GET /api/v1/poll` blocking query.
///
/// - `cursor`: pass back as `?since=` on the next poll.
/// - `done`: every polled job is terminal and all events up to `cursor` were delivered.
/// - `failed`: at least one polled job concluded with a failing conclusion.
/// - `timed_out`: the server-capped `wait` elapsed without new events or a terminal state.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PollResponse {
    pub cursor: i64,
    pub done: bool,
    pub failed: bool,
    pub timed_out: bool,
    pub events: Vec<PollEvent>,
    pub summary: PollSummary,
}

/// Client-side interpretation of a [`PollResponse`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PollOutcome {
    /// Keep polling with the returned cursor.
    Pending,
    Succeeded,
    Failed,
    TimedOut,
}

impl PollOutcome {
    /// Process exit code for CLI gates: success `0`, failure `1`, timeout `3`; `None` while pending.
    #[must_use]
    pub const fn exit_code(self) -> Option<u8> {
        match self {
            Self::Pending => None,
            Self::Succeeded => Some(0),
            Self::Failed => Some(1),
            Self::TimedOut => Some(3),
        }
    }
}

impl PollResponse {
    /// Failure wins over timeout, which wins over success, so a gate never reports green early.
    #[must_use]
    pub const fn outcome(&self) -> PollOutcome {
        if self.failed {
            PollOutcome::Failed
        } else if self.timed_out {
            PollOutcome::TimedOut
        } else if self.done {
            PollOutcome::Succeeded
        } else {
            PollOutcome::Pending
        }
    }
}

/// What `POST /api/v1/jobs/{id}/cancel` did.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelOutcome {
    Cancelled,
    AlreadyTerminal,
}

/// Response of `POST /api/v1/jobs/{id}/cancel`.
///
/// GitHub only cancels whole runs, so `upstream_run_cancelled` refers to `run_id`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JobCancelResponse {
    pub job_id: i64,
    pub run_id: i64,
    pub status: JobStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<JobConclusion>,
    pub outcome: CancelOutcome,
    pub upstream_run_cancelled: bool,
    pub executor_signalled: bool,
}

/// Optional body for `POST /api/v1/runs/{id}/rerun`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunRerunRequest {
    #[serde(default)]
    pub failed_only: bool,
}

/// What `POST /api/v1/runs/{id}/rerun` did.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RerunOutcome {
    Requested,
    AlreadyRunning,
    NoFailedJobs,
}

/// Response of `POST /api/v1/runs/{id}/rerun`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RunRerunResponse {
    pub run_id: i64,
    pub run_attempt: i32,
    pub failed_only: bool,
    pub outcome: RerunOutcome,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_outcome_maps_exit_codes_with_failure_precedence() {
        let mut response = PollResponse::default();
        assert_eq!(response.outcome(), PollOutcome::Pending);
        assert_eq!(response.outcome().exit_code(), None);

        response.done = true;
        assert_eq!(response.outcome().exit_code(), Some(0));

        response.timed_out = true;
        assert_eq!(response.outcome().exit_code(), Some(3));

        response.failed = true;
        assert_eq!(response.outcome().exit_code(), Some(1));
    }

    #[test]
    fn failing_conclusions_exclude_success_skipped_and_neutral() {
        assert!(!JobConclusion::Success.is_failing());
        assert!(!JobConclusion::Skipped.is_failing());
        assert!(!JobConclusion::Neutral.is_failing());
        assert!(JobConclusion::Failure.is_failing());
        assert!(JobConclusion::Cancelled.is_failing());
        assert!(JobConclusion::TimedOut.is_failing());
    }

    #[test]
    fn poll_response_round_trips_and_omits_empty_step_fields() {
        let response = PollResponse {
            cursor: 42,
            done: false,
            failed: true,
            timed_out: false,
            events: vec![PollEvent {
                id: 42,
                job_id: 7,
                job_name: "test".to_owned(),
                run_id: 9001,
                sequence: 3,
                kind: JobEventKind::JobQueued,
                level: JobEventLevel::Info,
                message: "queued".to_owned(),
                occurred_at: "2026-12-18T00:00:00Z".to_owned(),
                step_number: None,
                step_name: None,
                conclusion: None,
                error_tail: Vec::new(),
            }],
            summary: PollSummary::default(),
        };

        let json = serde_json::to_value(&response).unwrap();
        assert!(json["events"][0].get("error_tail").is_none());
        assert_eq!(json["events"][0]["kind"], "job_queued");
        let decoded: PollResponse = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, response);
    }

    #[test]
    fn rerun_request_defaults_and_rejects_unknown_fields() {
        let parsed: RunRerunRequest = serde_json::from_str("{}").unwrap();
        assert!(!parsed.failed_only);
        assert!(serde_json::from_str::<RunRerunRequest>(r#"{"failedOnly":true}"#).is_err());
    }
}
