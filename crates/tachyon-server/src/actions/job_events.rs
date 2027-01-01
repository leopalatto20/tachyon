//! Shared deduplicated `job_events` outbox writer used by Webhook Ingress, `RunJobWorkflow`,
//! and `OrphanReaper` inside `write_transaction` boundaries.

use laravel::db::{self, Json};
use laravel::time::Timestamp;
use serde_json::json;

use crate::models::{JobEvent, JobEventLevel, JobEventType, WorkflowJob, WorkflowJobConclusion};
use crate::services::JobEventNotification;

/// Unified idempotency key for `step_started` events shared between Webhook Ingress and the Wire Tap pipeline.
#[must_use]
pub fn step_started_dedup_key(step_number: i64) -> String {
    format!("step:{step_number}:started")
}

/// Unified idempotency key for terminal step events (`step_completed` / `step_failed`) shared
/// between Webhook Ingress and the Wire Tap pipeline.
#[must_use]
pub fn step_terminal_dedup_key(step_number: i64) -> String {
    format!("step:{step_number}:completed")
}

/// Event ready to be inserted into `job_events` inside an active write transaction.
#[derive(Clone, Debug)]
pub struct PendingJobEvent {
    pub event_type: JobEventType,
    pub level: JobEventLevel,
    pub message: String,
    pub payload: serde_json::Value,
    pub occurred_at: Timestamp,
    pub dedup_key: String,
}

impl PendingJobEvent {
    #[must_use]
    pub fn slot_assigned(job: &WorkflowJob, slot_id: i64, slot_name: &str, fencing_token: &str) -> Self {
        Self {
            event_type: JobEventType::SlotAssigned,
            level: JobEventLevel::Info,
            message: format!("Job `{}` assigned to slot `{slot_name}`", job.job_name),
            payload: json!({
                "github_job_id": job.github_job_id,
                "runner_slot_id": slot_id,
                "slot_name": slot_name,
                "fencing_token": fencing_token,
            }),
            occurred_at: laravel::now().timestamp(),
            dedup_key: "slot_assigned".to_owned(),
        }
    }

    #[must_use]
    pub fn step_started(step_number: i64, step_name: &str, occurred_at: Timestamp) -> Self {
        Self {
            event_type: JobEventType::StepStarted,
            level: JobEventLevel::Info,
            message: format!("Step {step_number} `{step_name}` started"),
            payload: json!({
                "number": step_number,
                "name": step_name,
                "status": "in_progress",
                "conclusion": serde_json::Value::Null,
            }),
            occurred_at,
            dedup_key: step_started_dedup_key(step_number),
        }
    }

    #[must_use]
    pub fn step_completed(step_number: i64, step_name: &str, conclusion: &str, occurred_at: Timestamp) -> Self {
        let level = match conclusion {
            "cancelled" => JobEventLevel::Warn,
            _ => JobEventLevel::Info,
        };
        Self {
            event_type: JobEventType::StepCompleted,
            level,
            message: format!("Step {step_number} `{step_name}` completed ({conclusion})"),
            payload: json!({
                "number": step_number,
                "name": step_name,
                "status": "completed",
                "conclusion": conclusion,
            }),
            occurred_at,
            dedup_key: step_terminal_dedup_key(step_number),
        }
    }

    #[must_use]
    pub fn step_failed(
        step_number: i64,
        step_name: &str,
        conclusion: &str,
        error_tail: Vec<String>,
        occurred_at: Timestamp,
    ) -> Self {
        Self {
            event_type: JobEventType::StepFailed,
            level: JobEventLevel::Error,
            message: format!("Step {step_number} `{step_name}` failed ({conclusion})"),
            payload: json!({
                "number": step_number,
                "name": step_name,
                "status": "completed",
                "conclusion": conclusion,
                "error_tail": error_tail,
            }),
            occurred_at,
            dedup_key: step_terminal_dedup_key(step_number),
        }
    }

    #[must_use]
    pub fn job_queued(job: &WorkflowJob) -> Self {
        Self {
            event_type: JobEventType::JobQueued,
            level: JobEventLevel::Info,
            message: format!("Job `{}` queued", job.job_name),
            payload: json!({ "github_job_id": job.github_job_id, "labels": job.labels_json.0 }),
            occurred_at: job.queued_at.unwrap_or_else(|| laravel::now().timestamp()),
            dedup_key: "job_queued".to_owned(),
        }
    }

    #[must_use]
    pub fn job_started(job: &WorkflowJob, runner_name: Option<&str>, started_at: Timestamp) -> Self {
        Self {
            event_type: JobEventType::JobStarted,
            level: JobEventLevel::Info,
            message: format!("Job `{}` started", job.job_name),
            payload: json!({ "github_job_id": job.github_job_id, "runner_name": runner_name }),
            occurred_at: started_at,
            dedup_key: "job_started".to_owned(),
        }
    }

    #[must_use]
    pub fn job_completed(job: &WorkflowJob, reason: Option<&str>) -> Self {
        let conclusion = job.conclusion.map(conclusion_label).unwrap_or("unknown");
        let level = match job.conclusion {
            Some(WorkflowJobConclusion::Failure | WorkflowJobConclusion::TimedOut) => JobEventLevel::Error,
            Some(WorkflowJobConclusion::Cancelled) => JobEventLevel::Warn,
            _ => JobEventLevel::Info,
        };
        let message = match reason {
            Some(reason) => format!("Job `{}` completed ({conclusion}): {reason}", job.job_name),
            None => format!("Job `{}` completed ({conclusion})", job.job_name),
        };
        Self {
            event_type: JobEventType::JobCompleted,
            level,
            message,
            payload: json!({
                "github_job_id": job.github_job_id,
                "status": job.status,
                "conclusion": job.conclusion,
                "duration_ms": job.duration_ms,
                "reason": reason,
            }),
            occurred_at: job.completed_at.unwrap_or_else(|| laravel::now().timestamp()),
            dedup_key: "job_completed".to_owned(),
        }
    }
}

/// Append a projected event once per `(workflow_job_id, dedup_key)`; repeats are silently skipped.
///
/// Must be called inside a `write_transaction` so `sequence` allocation stays gap-free. Returns
/// `Some(JobEventNotification)` when the row was inserted so the caller can broadcast it *after*
/// the transaction commits.
pub async fn record_dedup_job_event(
    workflow_job_id: i64,
    event: PendingJobEvent,
) -> laravel::Result<Option<JobEventNotification>> {
    let PendingJobEvent {
        event_type,
        level,
        message,
        payload,
        occurred_at,
        dedup_key,
    } = event;
    let payload_json = Json(payload.clone());
    let now = laravel::now().timestamp();

    let inserted = db::query!(
        "INSERT INTO job_events \
         (workflow_job_id, sequence, event_type, level, message, payload_json, occurred_at, dedup_key, created_at, updated_at) \
         SELECT {workflow_job_id}, COALESCE(MAX(sequence), 0) + 1, {event_type}, {level}, {message}, {payload_json}, {occurred_at}, {dedup_key}, {now}, {now} \
         FROM job_events WHERE workflow_job_id = {workflow_job_id} \
         ON CONFLICT (workflow_job_id, dedup_key) WHERE dedup_key IS NOT NULL DO NOTHING"
    )
    .insert()
    .await?;

    if inserted.rows_affected() == 0 {
        return Ok(None);
    }

    let sequence = JobEvent::query()
        .filter(JobEvent::workflow_job_id.eq(workflow_job_id))
        .filter(JobEvent::dedup_key.eq(&dedup_key))
        .first()
        .await?
        .map_or(1, |event| event.sequence);

    Ok(Some(JobEventNotification {
        workflow_job_id,
        sequence,
        event_type,
        level,
        message,
        payload,
        occurred_at,
        dedup_key: Some(dedup_key),
    }))
}

#[must_use]
pub const fn conclusion_label(conclusion: WorkflowJobConclusion) -> &'static str {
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
