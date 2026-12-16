use axum::response::Response;
use http::StatusCode;
use laravel::prelude::*;

use crate::actions::repositories::set_repository_enabled;
use crate::http::handlers::repositories::respond;

/// `POST /api/v1/repos/{id}/pause` — stop admitting new jobs while keeping config and history.
pub async fn store(Params(id): Params<i64>) -> Response {
    respond(StatusCode::OK, set_repository_enabled(id, false).await)
}
