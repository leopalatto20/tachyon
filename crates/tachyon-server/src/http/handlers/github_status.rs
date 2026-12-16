use axum::Json;
use axum::response::{IntoResponse, Response};
use http::StatusCode;

use crate::actions::github_app_status;

/// `GET /api/v1/github/status` — return redacted GitHub App configuration status.
pub async fn show() -> Response {
    match github_app_status().await {
        Ok(status) => (StatusCode::OK, Json(status)).into_response(),
        Err(err) => {
            let (code, payload) = err.status_and_payload();
            (code, Json(payload)).into_response()
        }
    }
}
