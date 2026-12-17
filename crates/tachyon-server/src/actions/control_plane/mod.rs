//! Control-Plane Read-and-Act API: List-Watch polling, the synthetic run read model,
//! idempotent run/job/node commands, and USE-style host telemetry.

pub mod commands;
pub mod host;
pub mod poll;
pub mod runs;

use http::StatusCode;
use tachyon_shared::ApiErrorCode;
use thiserror::Error;

use crate::services::github::GitHubError;

/// Domain errors returned by the Control-Plane Read-and-Act endpoints.
#[derive(Debug, Error)]
pub enum ControlPlaneError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("GitHub App is not configured; pair it via /api/v1/github/setup or /api/v1/github/manifest first")]
    AppNotConfigured,
    #[error("GitHub API error: {0}")]
    Upstream(String),
    #[error("internal control plane error: {0}")]
    Internal(String),
}

impl laravel::http::IntoResponse for ControlPlaneError {
    fn into_response(self) -> laravel::http::Response {
        let (status, code) = match &self {
            Self::NotFound(_) => (StatusCode::NOT_FOUND, ApiErrorCode::NotFound),
            Self::Invalid(_) => (StatusCode::BAD_REQUEST, ApiErrorCode::InvalidRequest),
            Self::Conflict(_) | Self::AppNotConfigured => (StatusCode::CONFLICT, ApiErrorCode::Conflict),
            Self::Upstream(_) => (StatusCode::BAD_GATEWAY, ApiErrorCode::Internal),
            Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, ApiErrorCode::Internal),
        };
        crate::http::api::ApiError::new(status, code, self.to_string()).into_response()
    }
}

impl From<laravel::Error> for ControlPlaneError {
    fn from(error: laravel::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

impl From<GitHubError> for ControlPlaneError {
    fn from(error: GitHubError) -> Self {
        match error {
            GitHubError::AppNotConfigured => Self::AppNotConfigured,
            GitHubError::Database(message) => Self::Internal(message),
            other => Self::Upstream(other.to_string()),
        }
    }
}
