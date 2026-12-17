use axum::Json;
use laravel::prelude::Inject;
use tachyon_shared::{GithubAppSetupRequest, GithubAppStatusResponse};

use crate::actions::{PairingError, import_manual_credentials};
use crate::http::api::ApiJson;
use crate::services::github::GitHubCredentialBroker;

/// `POST /api/v1/github/setup` — manually import and envelope-encrypt GitHub App credentials.
pub async fn store(
    broker: Inject<GitHubCredentialBroker>,
    ApiJson(input): ApiJson<GithubAppSetupRequest>,
) -> Result<Json<GithubAppStatusResponse>, PairingError> {
    Ok(Json(import_manual_credentials(&broker, input).await?))
}
