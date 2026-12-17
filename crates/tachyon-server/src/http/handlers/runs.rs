use axum::Json;
use laravel::prelude::*;
use tachyon_shared::RunListResponse;

use crate::actions::control_plane::ControlPlaneError;
use crate::actions::control_plane::runs::{RepoSelector, RunListFilters, list_runs};
use crate::support::NonEmptyString;

/// Query parameters for `GET /api/v1/runs`.
#[laravel::query]
pub struct RunFilters {
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub sha: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u64>,
}

/// `GET /api/v1/runs` — keyset-paginated workflow runs, newest first.
pub async fn index(Query(filters): Query<RunFilters>) -> Result<Json<RunListResponse>, ControlPlaneError> {
    let repository = match NonEmptyString::parse_optional(filters.repo.as_deref()) {
        Some(repo) => Some(RepoSelector::parse(repo.as_str())?.resolve().await?),
        None => None,
    };

    Ok(Json(
        list_runs(RunListFilters {
            repository,
            branch: NonEmptyString::parse_optional(filters.branch.as_deref()),
            sha: NonEmptyString::parse_optional(filters.sha.as_deref()),
            cursor: filters.cursor,
            limit: filters.limit,
        })
        .await?,
    ))
}
