use std::time::Duration;

use thiserror::Error;

use crate::services::github::jwt::JwtError;
use crate::support::{EnvelopeError, GitHubInstallationId};

/// Typed errors returned by Tachyon's GitHub REST client and credential broker.
#[derive(Debug, Clone, Error)]
pub enum GitHubError {
    #[error("GitHub App is not configured")]
    AppNotConfigured,
    #[error("application encryption key (APP_KEY) is unavailable")]
    EncryptionUnavailable,
    #[error("failed to decrypt or encrypt GitHub App credentials: {0}")]
    Envelope(#[from] EnvelopeError),
    #[error("failed to sign GitHub App JWT: {0}")]
    Jwt(#[from] JwtError),
    #[error("database error while accessing GitHub App state: {0}")]
    Database(String),
    #[error("invalid GitHub API URL: {0}")]
    InvalidApiUrl(String),
    #[error("GitHub HTTP transport error: {0}")]
    HttpTransport(String),
    #[error("GitHub installation {installation_id} is suspended or inaccessible (HTTP {status})")]
    InstallationSuspended {
        installation_id: GitHubInstallationId,
        status: u16,
    },
    #[error("GitHub API rate limit exceeded")]
    RateLimited { retry_after: Option<Duration> },
    #[error("GitHub API returned unexpected status {status}: {message}")]
    ApiStatus { status: u16, message: String },
    #[error("invalid GitHub API response: {0}")]
    InvalidResponse(String),
    #[error("in-flight installation token exchange was interrupted")]
    SingleflightAborted,
}
