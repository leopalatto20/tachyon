use axum::Json;
use tachyon_shared::GithubAppStatusResponse;

use crate::actions::{PairingError, github_app_status};

/// `GET /api/v1/github/status` — return redacted GitHub App configuration status.
pub async fn show() -> Result<Json<GithubAppStatusResponse>, PairingError> {
    Ok(Json(github_app_status().await?))
}
