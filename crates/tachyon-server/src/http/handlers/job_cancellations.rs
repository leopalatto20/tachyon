use axum::Json;
use laravel::prelude::*;
use tachyon_shared::JobCancelResponse;

use crate::actions::control_plane::ControlPlaneError;
use crate::actions::control_plane::commands::{CancelServices, cancel_job};
use crate::services::github::GitHubCredentialBroker;
use crate::services::{JobCancellationRegistry, JobEventBroadcaster, LogService};
use crate::support::WorkflowJobId;

/// `POST /api/v1/jobs/{id}/cancel` — cancel the job's run on GitHub and stop it locally; idempotent.
pub async fn store(
    Params(job_id): Params<i64>,
    broker: Inject<GitHubCredentialBroker>,
    cancellations: Inject<JobCancellationRegistry>,
    events: Inject<JobEventBroadcaster>,
    logs: Inject<LogService>,
) -> Result<Json<JobCancelResponse>, ControlPlaneError> {
    Ok(Json(
        cancel_job(
            WorkflowJobId::new(job_id),
            CancelServices {
                broker: &broker,
                cancellations: &cancellations,
                events: &events,
                logs: &logs,
            },
        )
        .await?,
    ))
}
