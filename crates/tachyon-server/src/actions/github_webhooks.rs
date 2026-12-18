//! Fast-ACK GitHub webhook ingestion: admission control, monotonic job-state projection, and
//! installation lifecycle handling. Nothing here calls the GitHub REST API.

use std::collections::BTreeMap;

use http::StatusCode;
use laravel::db::{self, Json};
use laravel::model::create;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tachyon_shared::ApiErrorCode;
use thiserror::Error;

use crate::actions::installations::{
    InstallationSnapshot, account_type_from_github, parse_github_timestamp, suspend_installation, upsert_installation,
};
use crate::actions::job_events::{PendingJobEvent, record_dedup_job_event};
use crate::jobs::RunJobWorkflow;
use crate::models::{
    GithubInstallation, JobEventLevel, JobEventType, Repository, RunnerNode, RunnerNodeStatus, WorkflowJob,
    WorkflowJobConclusion, WorkflowJobStatus,
};
use crate::services::github::GitHubCredentialBroker;
use crate::services::{DaemonRuntime, JobCancellationRegistry, JobEventBroadcaster, JobEventNotification, LogService};
use crate::support::{GitHubInstallationId, trim_non_empty, write_transaction_with_attempts};
pub use crate::support::{canonical_label, labels_satisfied};

const PROJECTION_ATTEMPTS: u32 = 3;

/// Acknowledgement body returned for every accepted delivery (always `200 OK`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WebhookAck {
    pub status: AckStatus,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_job_id: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AckStatus {
    Processed,
    Ignored,
}

/// Failures that make GitHub retry or surface the delivery as failed.
#[derive(Debug, Error)]
pub enum WebhookError {
    #[error("missing X-GitHub-Event header")]
    MissingEvent,
    #[error("malformed `{event}` payload: {message}")]
    MalformedPayload { event: String, message: String },
    #[error("failed to process webhook: {0}")]
    Internal(String),
}

impl axum::response::IntoResponse for WebhookError {
    fn into_response(self) -> axum::response::Response {
        let (status, code, message) = match &self {
            Self::MissingEvent | Self::MalformedPayload { .. } => {
                (StatusCode::BAD_REQUEST, ApiErrorCode::InvalidRequest, self.to_string())
            }
            Self::Internal(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                ApiErrorCode::Internal,
                "failed to process webhook".to_owned(),
            ),
        };
        crate::http::api::ApiError::new(status, code, message).into_response()
    }
}

impl From<laravel::Error> for WebhookError {
    fn from(error: laravel::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

/// Route a verified delivery by its `X-GitHub-Event` type.
pub async fn ingest_github_webhook(
    event: Option<&str>,
    body: &[u8],
    broker: &GitHubCredentialBroker,
    cancellations: &JobCancellationRegistry,
    runtime: &DaemonRuntime,
    events: &JobEventBroadcaster,
    logs: &LogService,
) -> Result<WebhookAck, WebhookError> {
    let event = trim_non_empty(event).ok_or(WebhookError::MissingEvent)?;

    match event {
        "workflow_job" => {
            let payload: WorkflowJobEvent = parse_payload(event, body)?;
            ingest_workflow_job(payload, cancellations, runtime, events, logs).await
        }
        "installation" => {
            let payload: InstallationEvent = parse_payload(event, body)?;
            ingest_installation(payload, broker).await
        }
        "installation_repositories" => {
            let payload: InstallationRepositoriesEvent = parse_payload(event, body)?;
            ingest_installation_repositories(payload).await
        }
        other => Ok(WebhookAck::ignored(other, None, "event_unhandled")),
    }
}

impl WebhookAck {
    fn processed(event: &str, action: &str, workflow_job_id: Option<i64>) -> Self {
        Self {
            status: AckStatus::Processed,
            event: event.to_owned(),
            action: Some(action.to_owned()),
            reason: None,
            workflow_job_id,
        }
    }

    fn ignored(event: &str, action: Option<&str>, reason: &'static str) -> Self {
        Self {
            status: AckStatus::Ignored,
            event: event.to_owned(),
            action: action.map(str::to_owned),
            reason: Some(reason),
            workflow_job_id: None,
        }
    }
}

fn parse_payload<T: for<'de> Deserialize<'de>>(event: &str, body: &[u8]) -> Result<T, WebhookError> {
    serde_json::from_slice(body).map_err(|err| WebhookError::MalformedPayload {
        event: event.to_owned(),
        message: err.to_string(),
    })
}

// ---------------------------------------------------------------------------------------------
// workflow_job
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct WorkflowJobEvent {
    action: String,
    workflow_job: WorkflowJobPayload,
    repository: RepositoryPayload,
}

#[derive(Debug, Clone, Deserialize)]
struct WorkflowJobPayload {
    id: i64,
    run_id: i64,
    #[serde(default)]
    run_attempt: Option<i32>,
    #[serde(default)]
    workflow_name: Option<String>,
    name: String,
    #[serde(default)]
    head_sha: Option<String>,
    #[serde(default)]
    head_branch: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    runner_name: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    started_at: Option<String>,
    #[serde(default)]
    completed_at: Option<String>,
    #[serde(default)]
    steps: Vec<StepPayload>,
}

#[derive(Debug, Clone, Deserialize)]
struct StepPayload {
    name: String,
    number: i64,
    status: String,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    started_at: Option<String>,
    #[serde(default)]
    completed_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct RepositoryPayload {
    id: i64,
    name: String,
    full_name: String,
    owner: OwnerPayload,
}

#[derive(Debug, Clone, Deserialize)]
struct OwnerPayload {
    login: String,
}

/// State change described by one `workflow_job` delivery.
#[derive(Debug, Clone)]
struct Observation {
    status: WorkflowJobStatus,
    conclusion: Option<WorkflowJobConclusion>,
    queued_at: Timestamp,
    started_at: Option<Timestamp>,
    completed_at: Option<Timestamp>,
}

#[derive(Debug, Clone)]
enum Projection {
    Ignored(&'static str),
    Projected {
        workflow_job_id: i64,
        cancelled: bool,
        terminal_status: Option<(&'static str, Option<&'static str>)>,
        events: Vec<JobEventNotification>,
    },
}

async fn ingest_workflow_job(
    payload: WorkflowJobEvent,
    cancellations: &JobCancellationRegistry,
    runtime: &DaemonRuntime,
    events: &JobEventBroadcaster,
    logs: &LogService,
) -> Result<WebhookAck, WebhookError> {
    const EVENT: &str = "workflow_job";
    let action = payload.action.as_str();

    let Some(observation) = observe(&payload) else {
        return Ok(WebhookAck::ignored(EVENT, Some(action), "action_unhandled"));
    };

    let Some(repository) = Repository::query()
        .filter(Repository::github_repo_id.eq(payload.repository.id))
        .first()
        .await?
    else {
        return Ok(WebhookAck::ignored(EVENT, Some(action), "repository_not_registered"));
    };

    // Jobs we already track keep projecting so pausing a repository or draining the node never strands them mid-flight.
    let tracked = WorkflowJob::query()
        .filter(WorkflowJob::github_job_id.eq(payload.workflow_job.id))
        .exists()
        .await?;
    if !tracked {
        if runtime.is_draining() {
            return Ok(WebhookAck::ignored(EVENT, Some(action), "runner_node_unavailable"));
        }
        if let Some(reason) = admission_refusal(&repository, &payload.workflow_job.labels).await? {
            return Ok(WebhookAck::ignored(EVENT, Some(action), reason));
        }
    }

    let projection = write_transaction_with_attempts(PROJECTION_ATTEMPTS, async |_| {
        project_workflow_job(&repository, &payload, &observation, !tracked).await
    })
    .await?;

    match projection {
        Projection::Ignored(reason) => Ok(WebhookAck::ignored(EVENT, Some(action), reason)),
        Projection::Projected {
            workflow_job_id,
            cancelled,
            terminal_status,
            events: committed_events,
        } => {
            events.publish_all(committed_events);
            if let Some((status, conclusion)) = terminal_status {
                logs.complete_job(workflow_job_id, status, conclusion);
            }
            if cancelled && cancellations.cancel(workflow_job_id) {
                tracing::info!(workflow_job_id, "signalled cooperative cancellation for workflow job");
            }
            Ok(WebhookAck::processed(EVENT, action, Some(workflow_job_id)))
        }
    }
}

fn observe(payload: &WorkflowJobEvent) -> Option<Observation> {
    let job = &payload.workflow_job;
    let now = laravel::now().timestamp();
    let queued_at = job
        .created_at
        .as_deref()
        .and_then(parse_github_timestamp)
        .unwrap_or(now);
    let started_at = job.started_at.as_deref().and_then(parse_github_timestamp);
    let completed_at = job.completed_at.as_deref().and_then(parse_github_timestamp);

    match payload.action.as_str() {
        "queued" => Some(Observation {
            status: WorkflowJobStatus::Queued,
            conclusion: None,
            queued_at,
            started_at: None,
            completed_at: None,
        }),
        "in_progress" => Some(Observation {
            status: WorkflowJobStatus::InProgress,
            conclusion: None,
            queued_at,
            started_at: Some(started_at.unwrap_or(now)),
            completed_at: None,
        }),
        "completed" => {
            let conclusion = job.conclusion.as_deref().and_then(parse_conclusion);
            let status = if conclusion == Some(WorkflowJobConclusion::Cancelled) {
                WorkflowJobStatus::Cancelled
            } else {
                WorkflowJobStatus::Completed
            };
            Some(Observation {
                status,
                conclusion,
                queued_at,
                started_at,
                completed_at: Some(completed_at.unwrap_or(now)),
            })
        }
        _ => None,
    }
}

/// Admission checks that need no writes. Returns the refusal reason, if any.
async fn admission_refusal(repository: &Repository, job_labels: &[String]) -> laravel::Result<Option<&'static str>> {
    if !repository.enabled {
        return Ok(Some("repository_paused"));
    }

    let installation = GithubInstallation::find(repository.github_installation_id).await?;
    if installation.is_none_or(|installation| installation.suspended_at.is_some()) {
        return Ok(Some("installation_suspended"));
    }

    let Some(node) = RunnerNode::query()
        .filter(RunnerNode::is_local.eq(true))
        .first()
        .await?
    else {
        return Ok(Some("runner_node_unavailable"));
    };
    if node.status != RunnerNodeStatus::Online {
        return Ok(Some("runner_node_unavailable"));
    }

    if !labels_satisfied(job_labels, &node.labels_json.0, &repository.labels_json.0) {
        return Ok(Some("labels_unmatched"));
    }

    Ok(None)
}

/// Project one delivery inside a single write transaction.
async fn project_workflow_job(
    repository: &Repository,
    payload: &WorkflowJobEvent,
    observation: &Observation,
    admitting: bool,
) -> laravel::Result<Projection> {
    if !claim_repository(repository.id, &payload.repository, admitting).await? {
        return Ok(Projection::Ignored("repository_paused"));
    }

    let job = &payload.workflow_job;
    let existing = WorkflowJob::query()
        .filter(WorkflowJob::github_job_id.eq(job.id))
        .first()
        .await?;

    let mut committed_events = Vec::new();
    let workflow_job = match existing {
        Some(existing) => advance_workflow_job(existing, job, observation).await?,
        None => {
            let created = insert_workflow_job(repository.id, job, observation).await?;
            if created.status == WorkflowJobStatus::Queued {
                if let Some(event) = record_event(&created, NewEvent::job_queued(&created)).await? {
                    committed_events.push(event);
                }
                RunJobWorkflow {
                    workflow_job_id: created.id,
                }
                .dispatch()
                .await?;
            }
            created
        }
    };

    if observation.status.rank() >= WorkflowJobStatus::InProgress.rank() {
        if let Some(started_at) = workflow_job.started_at
            && let Some(event) =
                record_event(&workflow_job, NewEvent::job_started(&workflow_job, job, started_at)).await?
        {
            committed_events.push(event);
        }
        for step in &job.steps {
            for event in NewEvent::for_step(step) {
                if let Some(committed) = record_dedup_job_event(workflow_job.id, event).await? {
                    committed_events.push(committed);
                }
            }
        }
    }

    if observation.status.is_terminal()
        && let Some(event) = record_event(&workflow_job, NewEvent::job_completed(&workflow_job)).await?
    {
        committed_events.push(event);
    }

    let terminal_status = workflow_job.status.is_terminal().then(|| {
        let status = match workflow_job.status {
            WorkflowJobStatus::Cancelled => "cancelled",
            WorkflowJobStatus::Failed => "failed",
            _ => "completed",
        };
        (status, workflow_job.conclusion.map(conclusion_label))
    });

    Ok(Projection::Projected {
        workflow_job_id: workflow_job.id,
        cancelled: observation.status == WorkflowJobStatus::Cancelled
            && workflow_job.status == WorkflowJobStatus::Cancelled,
        terminal_status,
        events: committed_events,
    })
}

/// Refresh rename-sensitive metadata keyed by the immutable `github_repo_id`, re-checking `enabled`
/// under the write lock when admitting a new job. Returns `false` if the repository was paused meanwhile.
async fn claim_repository(repository_id: i64, observed: &RepositoryPayload, admitting: bool) -> laravel::Result<bool> {
    let owner = &observed.owner.login;
    let name = &observed.name;
    let full_name = &observed.full_name;
    let now = laravel::now().timestamp();

    let updated = if admitting {
        let enabled = true;
        db::query!(
            "UPDATE repositories SET owner = {owner}, name = {name}, full_name = {full_name}, \
             updated_at = CASE WHEN owner = {owner} AND name = {name} AND full_name = {full_name} THEN updated_at ELSE {now} END \
             WHERE id = {repository_id} AND enabled = {enabled}"
        )
        .update()
        .await?
    } else {
        db::query!(
            "UPDATE repositories SET owner = {owner}, name = {name}, full_name = {full_name}, \
             updated_at = CASE WHEN owner = {owner} AND name = {name} AND full_name = {full_name} THEN updated_at ELSE {now} END \
             WHERE id = {repository_id}"
        )
        .update()
        .await?
    };

    Ok(updated > 0)
}

async fn insert_workflow_job(
    repository_id: i64,
    job: &WorkflowJobPayload,
    observation: &Observation,
) -> laravel::Result<WorkflowJob> {
    create!(WorkflowJob {
        repository_id: repository_id,
        github_job_id: job.id,
        github_run_id: job.run_id,
        run_attempt: job.run_attempt.unwrap_or(1),
        workflow_name: job.workflow_name.clone(),
        job_name: job.name.clone(),
        head_sha: job.head_sha.clone(),
        head_branch: job.head_branch.clone(),
        status: observation.status,
        conclusion: observation.conclusion,
        labels_json: Json(job.labels.clone()),
        queued_at: Some(observation.queued_at),
        started_at: observation.started_at,
        completed_at: observation.completed_at,
    })
    .await
}

/// Merge an observation into a tracked job: status only moves forward and timestamps coalesce.
async fn advance_workflow_job(
    mut existing: WorkflowJob,
    job: &WorkflowJobPayload,
    observation: &Observation,
) -> laravel::Result<WorkflowJob> {
    let advances = observation.status.rank() > existing.status.rank();
    let status = if advances { observation.status } else { existing.status };
    let conclusion = existing.conclusion.or(if status.is_terminal() {
        observation.conclusion
    } else {
        None
    });
    let queued_at = existing.queued_at.or(Some(observation.queued_at));
    let started_at = existing.started_at.or(observation.started_at);
    let completed_at = existing.completed_at.or(observation.completed_at);
    let duration_ms = existing.duration_ms.or_else(|| {
        started_at
            .zip(completed_at)
            .map(|(start, end)| end.as_millisecond().saturating_sub(start.as_millisecond()).max(0))
    });
    let workflow_name = existing.workflow_name.clone().or_else(|| job.workflow_name.clone());
    let head_sha = existing.head_sha.clone().or_else(|| job.head_sha.clone());
    let head_branch = existing.head_branch.clone().or_else(|| job.head_branch.clone());

    let unchanged = status == existing.status
        && conclusion == existing.conclusion
        && queued_at == existing.queued_at
        && started_at == existing.started_at
        && completed_at == existing.completed_at
        && duration_ms == existing.duration_ms
        && workflow_name == existing.workflow_name
        && head_sha == existing.head_sha
        && head_branch == existing.head_branch;
    if unchanged {
        return Ok(existing);
    }

    existing
        .update()
        .status(status)
        .conclusion(conclusion)
        .queued_at(queued_at)
        .started_at(started_at)
        .completed_at(completed_at)
        .duration_ms(duration_ms)
        .workflow_name(workflow_name)
        .head_sha(head_sha)
        .head_branch(head_branch)
        .await?;
    Ok(existing)
}

struct NewEvent {
    event_type: JobEventType,
    level: JobEventLevel,
    message: String,
    payload: serde_json::Value,
    occurred_at: Timestamp,
    dedup_key: String,
}

impl NewEvent {
    fn job_queued(job: &WorkflowJob) -> Self {
        Self {
            event_type: JobEventType::JobQueued,
            level: JobEventLevel::Info,
            message: format!("Job `{}` queued", job.job_name),
            payload: json!({ "github_job_id": job.github_job_id, "labels": job.labels_json.0 }),
            occurred_at: job.queued_at.unwrap_or_else(|| laravel::now().timestamp()),
            dedup_key: "job_queued".to_owned(),
        }
    }

    fn job_started(job: &WorkflowJob, payload: &WorkflowJobPayload, started_at: Timestamp) -> Self {
        Self {
            event_type: JobEventType::JobStarted,
            level: JobEventLevel::Info,
            message: format!("Job `{}` started", job.job_name),
            payload: json!({ "github_job_id": job.github_job_id, "runner_name": payload.runner_name }),
            occurred_at: started_at,
            dedup_key: "job_started".to_owned(),
        }
    }

    fn job_completed(job: &WorkflowJob) -> Self {
        let conclusion = job.conclusion.map(conclusion_label).unwrap_or("unknown");
        let level = match job.conclusion {
            Some(WorkflowJobConclusion::Failure | WorkflowJobConclusion::TimedOut) => JobEventLevel::Error,
            Some(WorkflowJobConclusion::Cancelled) => JobEventLevel::Warn,
            _ => JobEventLevel::Info,
        };
        Self {
            event_type: JobEventType::JobCompleted,
            level,
            message: format!("Job `{}` completed ({conclusion})", job.job_name),
            payload: json!({ "github_job_id": job.github_job_id, "status": job.status, "conclusion": job.conclusion }),
            occurred_at: job.completed_at.unwrap_or_else(|| laravel::now().timestamp()),
            dedup_key: "job_completed".to_owned(),
        }
    }

    fn for_step(step: &StepPayload) -> Vec<PendingJobEvent> {
        let mut events = Vec::new();
        let started_at = step.started_at.as_deref().and_then(parse_github_timestamp);
        let completed_at = step.completed_at.as_deref().and_then(parse_github_timestamp);
        let is_completed = step.status == "completed";

        if let Some(started_at) = started_at.filter(|_| step.status == "in_progress" || is_completed) {
            events.push(PendingJobEvent::step_started(step.number, &step.name, started_at));
        }

        if is_completed {
            let conclusion = step.conclusion.as_deref().unwrap_or("unknown");
            let occurred_at = completed_at
                .or(started_at)
                .unwrap_or_else(|| laravel::now().timestamp());
            if matches!(conclusion, "failure" | "timed_out") {
                events.push(PendingJobEvent::step_failed(
                    step.number,
                    &step.name,
                    conclusion,
                    Vec::new(),
                    occurred_at,
                ));
            } else {
                events.push(PendingJobEvent::step_completed(
                    step.number,
                    &step.name,
                    conclusion,
                    occurred_at,
                ));
            }
        }

        events
    }
}

async fn record_event(job: &WorkflowJob, event: NewEvent) -> laravel::Result<Option<JobEventNotification>> {
    record_dedup_job_event(
        job.id,
        PendingJobEvent {
            event_type: event.event_type,
            level: event.level,
            message: event.message,
            payload: event.payload,
            occurred_at: event.occurred_at,
            dedup_key: event.dedup_key,
        },
    )
    .await
}

fn parse_conclusion(raw: &str) -> Option<WorkflowJobConclusion> {
    match raw {
        "success" => Some(WorkflowJobConclusion::Success),
        "failure" => Some(WorkflowJobConclusion::Failure),
        "cancelled" => Some(WorkflowJobConclusion::Cancelled),
        "timed_out" => Some(WorkflowJobConclusion::TimedOut),
        "skipped" => Some(WorkflowJobConclusion::Skipped),
        "neutral" => Some(WorkflowJobConclusion::Neutral),
        "action_required" => Some(WorkflowJobConclusion::ActionRequired),
        "stale" => Some(WorkflowJobConclusion::Stale),
        _ => None,
    }
}

const fn conclusion_label(conclusion: WorkflowJobConclusion) -> &'static str {
    match conclusion {
        WorkflowJobConclusion::Success => "success",
        WorkflowJobConclusion::Failure => "failure",
        WorkflowJobConclusion::Cancelled => "cancelled",
        WorkflowJobConclusion::TimedOut => "timed_out",
        WorkflowJobConclusion::Skipped => "skipped",
        WorkflowJobConclusion::Neutral => "neutral",
        WorkflowJobConclusion::ActionRequired => "action_required",
        WorkflowJobConclusion::Stale => "stale",
    }
}

// ---------------------------------------------------------------------------------------------
// installation & installation_repositories
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct InstallationEvent {
    action: String,
    installation: InstallationPayload,
}

#[derive(Debug, Clone, Deserialize)]
struct InstallationPayload {
    id: i64,
    account: AccountPayload,
    #[serde(default)]
    app_slug: Option<String>,
    #[serde(default)]
    access_tokens_url: Option<String>,
    #[serde(default)]
    permissions: BTreeMap<String, String>,
    #[serde(default)]
    suspended_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct AccountPayload {
    id: i64,
    login: String,
    #[serde(rename = "type", default)]
    account_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct InstallationRepositoriesEvent {
    action: String,
    installation: InstallationRef,
    #[serde(default)]
    repositories_removed: Vec<RepositoryRef>,
}

#[derive(Debug, Deserialize)]
struct InstallationRef {
    id: i64,
}

#[derive(Debug, Deserialize)]
struct RepositoryRef {
    id: i64,
}

impl InstallationPayload {
    fn snapshot(&self, suspended_at: Option<Timestamp>) -> InstallationSnapshot {
        InstallationSnapshot {
            github_installation_id: GitHubInstallationId::new(self.id),
            account_login: self.account.login.clone(),
            account_type: account_type_from_github(self.account.account_type.as_deref().unwrap_or("Organization")),
            target_id: self.account.id,
            app_slug: self.app_slug.clone(),
            access_tokens_url: self.access_tokens_url.clone(),
            permissions: serde_json::to_value(&self.permissions).unwrap_or_else(|_| json!({})),
            suspended_at,
        }
    }
}

async fn ingest_installation(
    payload: InstallationEvent,
    broker: &GitHubCredentialBroker,
) -> Result<WebhookAck, WebhookError> {
    const EVENT: &str = "installation";
    let action = payload.action.as_str();
    let installation = &payload.installation;

    match action {
        "created" | "unsuspend" => {
            upsert_installation(installation.snapshot(None), broker).await?;
        }
        "new_permissions_accepted" => {
            let suspended_at = installation.suspended_at.as_deref().and_then(parse_github_timestamp);
            upsert_installation(installation.snapshot(suspended_at), broker).await?;
        }
        "suspend" => {
            let suspended_at = installation
                .suspended_at
                .as_deref()
                .and_then(parse_github_timestamp)
                .unwrap_or_else(|| laravel::now().timestamp());
            upsert_installation(installation.snapshot(Some(suspended_at)), broker).await?;
            suspend_installation(GitHubInstallationId::new(installation.id), broker).await?;
        }
        "deleted" => {
            suspend_installation(GitHubInstallationId::new(installation.id), broker).await?;
        }
        _ => return Ok(WebhookAck::ignored(EVENT, Some(action), "action_unhandled")),
    }

    Ok(WebhookAck::processed(EVENT, action, None))
}

async fn ingest_installation_repositories(payload: InstallationRepositoriesEvent) -> Result<WebhookAck, WebhookError> {
    const EVENT: &str = "installation_repositories";
    let action = payload.action.as_str();

    if action != "removed" {
        // Newly added repositories stay unregistered until an operator opts them in...
        return Ok(WebhookAck::ignored(EVENT, Some(action), "opt_in_required"));
    }

    let Some(installation) = GithubInstallation::query()
        .filter(GithubInstallation::github_installation_id.eq(payload.installation.id))
        .first()
        .await?
    else {
        return Ok(WebhookAck::ignored(EVENT, Some(action), "installation_unknown"));
    };

    let removed_ids: Vec<i64> = payload.repositories_removed.iter().map(|repo| repo.id).collect();
    if !removed_ids.is_empty() {
        laravel::model::update!(
            Repository::query()
                .filter(Repository::github_installation_id.eq(installation.id))
                .filter(Repository::github_repo_id.is_in(removed_ids))
            { enabled: false }
        )
        .await?;
    }

    Ok(WebhookAck::processed(EVENT, action, None))
}

#[cfg(test)]
mod tests {
    use super::{canonical_label, labels_satisfied};

    fn labels(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn canonicalizes_architecture_aliases_case_insensitively() {
        assert_eq!(canonical_label("X64"), "x64");
        assert_eq!(canonical_label("x86_64"), "x64");
        assert_eq!(canonical_label("ARM64"), "arm64");
        assert_eq!(canonical_label("aarch64"), "arm64");
        assert_eq!(canonical_label(" Self-Hosted "), "self-hosted");
    }

    #[test]
    fn job_labels_must_be_subset_of_node_and_repo_labels() {
        let node = labels(&["self-hosted", "tachyon", "linux", "x86_64"]);
        let repo = labels(&["gpu"]);

        assert!(labels_satisfied(
            &labels(&["self-hosted", "Linux", "X64"]),
            &node,
            &repo
        ));
        assert!(labels_satisfied(&labels(&["self-hosted", "GPU"]), &node, &repo));
        assert!(labels_satisfied(&[], &node, &repo));
        assert!(!labels_satisfied(&labels(&["self-hosted", "ARM64"]), &node, &repo));
        assert!(!labels_satisfied(&labels(&["ubuntu-latest"]), &node, &repo));
    }
}
