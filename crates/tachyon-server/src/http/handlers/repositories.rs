use axum::Json;
use axum::body::Bytes;
use axum::response::{IntoResponse, Response};
use http::StatusCode;
use laravel::prelude::*;
use tachyon_shared::RegisterRepositoryRequest;

use crate::actions::repositories::{
    RepositoryError, list_repositories, patch_repository, register_repository, remove_repository,
    sync_available_repositories,
};
use crate::services::github::GitHubCredentialBroker;

#[laravel::query]
pub struct RepositoryFilters {
    #[default]
    pub available: bool,
}

/// `GET /api/v1/repos` — registered repositories; `?available=true` reconciles with GitHub and lists opt-in candidates.
pub async fn index(broker: Inject<GitHubCredentialBroker>, Query(filters): Query<RepositoryFilters>) -> Response {
    if filters.available {
        respond(StatusCode::OK, sync_available_repositories(&broker).await)
    } else {
        respond(StatusCode::OK, list_repositories().await)
    }
}

/// `POST /api/v1/repos` — opt a repository from an active installation in to Tachyon.
pub async fn store(broker: Inject<GitHubCredentialBroker>, body: Bytes) -> Response {
    let input: RegisterRepositoryRequest = match serde_json::from_slice(&body) {
        Ok(input) => input,
        Err(err) => {
            return error_response(&RepositoryError::MalformedBody(format!(
                "invalid repository payload: {err}"
            )));
        }
    };

    respond(StatusCode::CREATED, register_repository(&broker, input).await)
}

/// `PATCH /api/v1/repos/{id}` — RFC 7396 merge-patch of repository configuration.
pub async fn update(Params(id): Params<i64>, body: Bytes) -> Response {
    let patch: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(patch) => patch,
        Err(err) => return error_response(&RepositoryError::MalformedBody(format!("invalid merge patch: {err}"))),
    };

    respond(StatusCode::OK, patch_repository(id, patch).await)
}

/// `DELETE /api/v1/repos/{id}` — remove a repository with no queued or in-progress jobs.
pub async fn destroy(Params(id): Params<i64>) -> Response {
    match remove_repository(id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => error_response(&err),
    }
}

pub(crate) fn respond<T: serde::Serialize>(status: StatusCode, result: Result<T, RepositoryError>) -> Response {
    match result {
        Ok(body) => (status, Json(body)).into_response(),
        Err(err) => error_response(&err),
    }
}

pub(crate) fn error_response(err: &RepositoryError) -> Response {
    let (status, payload) = err.status_and_payload();
    (status, Json(payload)).into_response()
}
