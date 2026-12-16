use axum::Json;
use axum::body::Bytes;
use axum::response::{IntoResponse, Response};
use http::StatusCode;
use laravel::prelude::Inject;
use tachyon_shared::{ApiErrorCode, ApiErrorResponse, GithubAppSetupRequest};

use crate::actions::import_manual_credentials;
use crate::services::github::GitHubCredentialBroker;

/// `POST /api/v1/github/setup` — manually import and envelope-encrypt GitHub App credentials.
pub async fn store(broker: Inject<GitHubCredentialBroker>, body: Bytes) -> Response {
    let input: GithubAppSetupRequest = match serde_json::from_slice(&body) {
        Ok(parsed) => parsed,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(ApiErrorResponse::new(
                    ApiErrorCode::InvalidRequest,
                    format!("invalid setup payload: {err}"),
                )),
            )
                .into_response();
        }
    };

    match import_manual_credentials(&broker, input).await {
        Ok(status) => (StatusCode::OK, Json(status)).into_response(),
        Err(err) => {
            let (code, payload) = err.status_and_payload();
            (code, Json(payload)).into_response()
        }
    }
}
