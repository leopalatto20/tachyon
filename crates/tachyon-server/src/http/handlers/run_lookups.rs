use axum::Json;
use laravel::prelude::*;
use tachyon_shared::RunLookupResponse;

use crate::actions::control_plane::ControlPlaneError;
use crate::actions::control_plane::runs::{RepoSelector, RunScope, RunTarget, lookup_run};

/// Query parameters for `GET /api/v1/runs/lookup`.
#[laravel::query]
pub struct RunLookupFilters {
    pub repo: String,
    pub sha: Option<String>,
    pub branch: Option<String>,
    pub run_id: Option<i64>,
}

/// `GET /api/v1/runs/lookup` — the latest run attempt for a `repo` + `sha` / `branch` / `run_id`,
/// with its jobs and failed-step `error_tail` excerpts.
pub async fn show(Query(filters): Query<RunLookupFilters>) -> Result<Json<RunLookupResponse>, ControlPlaneError> {
    let scope = RunScope::parse(filters.sha.as_deref(), filters.branch.as_deref(), filters.run_id)?;
    let repository = RepoSelector::parse(&filters.repo)?.resolve().await?;
    Ok(Json(lookup_run(&RunTarget { repository, scope }).await?))
}
