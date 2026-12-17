use axum::Json;
use laravel::prelude::*;
use tachyon_shared::RepositoryResponse;

use crate::actions::repositories::{RepositoryError, set_repository_enabled};

/// `POST /api/v1/repos/{id}/pause` — stop admitting new jobs while keeping config and history.
pub async fn store(Params(id): Params<i64>) -> Result<Json<RepositoryResponse>, RepositoryError> {
    Ok(Json(set_repository_enabled(id, false).await?))
}
