//! Golden Path HTTP extractors and error responses for Tachyon JSON APIs.
//!
//! Every JSON API handler should:
//! - Extract request bodies with [`ApiJson<T>`] or [`OptionalApiJson<T>`] (never raw `Bytes` + `serde_json::from_slice`).
//! - Return `Result<impl IntoResponse, DomainError>` where `DomainError: IntoResponse` delegates to [`ApiError`].

use axum::Json;
use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use http::StatusCode;
use serde::de::DeserializeOwned;
use tachyon_shared::{ApiErrorCode, ApiErrorResponse};

/// Wire-level HTTP error response pairing an HTTP [`StatusCode`] with a shared [`ApiErrorResponse`].
#[derive(Debug, Clone)]
pub struct ApiError {
    status: StatusCode,
    payload: ApiErrorResponse,
}

impl ApiError {
    #[must_use]
    pub fn new(status: StatusCode, code: ApiErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            payload: ApiErrorResponse::new(code, message),
        }
    }

    #[must_use]
    pub const fn status(&self) -> StatusCode {
        self.status
    }

    #[must_use]
    pub const fn payload(&self) -> &ApiErrorResponse {
        &self.payload
    }
}

impl axum::response::IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        (self.status, Json(self.payload)).into_response()
    }
}

impl laravel::http::IntoResponse for ApiError {
    fn into_response(self) -> laravel::http::Response {
        (self.status, laravel::http::Json(self.payload)).into_response()
    }
}

/// JSON request-body extractor that accepts any JSON media type (including `application/json` and
/// `application/merge-patch+json`) and rejects malformed bodies with a structured [`ApiErrorResponse`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = read_body_bytes(req, state).await?;
        let parsed = serde_json::from_slice(&bytes).map_err(|err| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                ApiErrorCode::InvalidRequest,
                format!("invalid JSON payload: {err}"),
            )
        })?;
        Ok(Self(parsed))
    }
}

/// JSON request-body extractor that treats an empty or whitespace-only body as `T::default()`.
#[derive(Debug, Clone, Copy, Default)]
pub struct OptionalApiJson<T>(pub T);

impl<S, T> FromRequest<S> for OptionalApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Default,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = read_body_bytes(req, state).await?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(Self(T::default()));
        }
        let parsed = serde_json::from_slice(&bytes).map_err(|err| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                ApiErrorCode::InvalidRequest,
                format!("invalid JSON payload: {err}"),
            )
        })?;
        Ok(Self(parsed))
    }
}

async fn read_body_bytes<S: Send + Sync>(req: Request, state: &S) -> Result<Bytes, ApiError> {
    Bytes::from_request(req, state).await.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ApiErrorCode::InvalidRequest,
                "request payload exceeds maximum allowed size",
            )
        } else {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                ApiErrorCode::InvalidRequest,
                format!("failed to read request body: {rejection}"),
            )
        }
    })
}
