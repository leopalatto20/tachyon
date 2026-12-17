use axum::Json;
use http::StatusCode;
use laravel::prelude::*;
use tachyon_shared::{RegisterRepositoryRequest, RepositoryResponse};

use crate::actions::repositories::{
    RepositoryError, list_repositories, patch_repository, register_repository, remove_repository,
    sync_available_repositories,
};
use crate::http::api::ApiJson;
use crate::services::github::GitHubCredentialBroker;

#[laravel::query]
pub struct RepositoryFilters {
    #[default]
    pub available: bool,
}

/// `GET /api/v1/repos` — registered repositories; `?available=true` reconciles with GitHub and lists opt-in candidates.
pub async fn index(
    broker: Inject<GitHubCredentialBroker>,
    Query(filters): Query<RepositoryFilters>,
) -> Result<Response, RepositoryError> {
    if filters.available {
        Ok(Json(sync_available_repositories(&broker).await?).into_response())
    } else {
        Ok(Json(list_repositories().await?).into_response())
    }
}

/// `POST /api/v1/repos` — opt a repository from an active installation in to Tachyon.
pub async fn store(
    broker: Inject<GitHubCredentialBroker>,
    ApiJson(input): ApiJson<RegisterRepositoryRequest>,
) -> Result<(StatusCode, Json<RepositoryResponse>), RepositoryError> {
    Ok((StatusCode::CREATED, Json(register_repository(&broker, input).await?)))
}

/// `PATCH /api/v1/repos/{id}` — RFC 7396 merge-patch of repository configuration.
pub async fn update(
    Params(id): Params<i64>,
    ApiJson(patch): ApiJson<serde_json::Value>,
) -> Result<Json<RepositoryResponse>, RepositoryError> {
    Ok(Json(patch_repository(id, patch).await?))
}

/// `DELETE /api/v1/repos/{id}` — remove a repository with no queued or in-progress jobs.
pub async fn destroy(Params(id): Params<i64>) -> Result<StatusCode, RepositoryError> {
    remove_repository(id).await?;
    Ok(StatusCode::NO_CONTENT)
}
