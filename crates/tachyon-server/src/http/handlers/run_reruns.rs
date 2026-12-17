use axum::Json;
use laravel::prelude::*;
use tachyon_shared::{RunRerunRequest, RunRerunResponse};

use crate::actions::control_plane::ControlPlaneError;
use crate::actions::control_plane::commands::rerun_run;
use crate::http::api::OptionalApiJson;
use crate::services::github::GitHubCredentialBroker;
use crate::support::GitHubRunId;

/// `POST /api/v1/runs/{id}/rerun` — idempotently re-run a GitHub workflow run (`{ "failed_only": true }` optional).
pub async fn store(
    Params(run_id): Params<i64>,
    broker: Inject<GitHubCredentialBroker>,
    OptionalApiJson(input): OptionalApiJson<RunRerunRequest>,
) -> Result<Json<RunRerunResponse>, ControlPlaneError> {
    Ok(Json(
        rerun_run(GitHubRunId::new(run_id), input.failed_only, &broker).await?,
    ))
}
