use std::sync::Arc;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{FromRequest, Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hmac::{Hmac, KeyInit, Mac};
use http::{HeaderMap, StatusCode};
use laravel::crypt::Encrypter;
use sha2::Sha256;
use subtle::ConstantTimeEq;
use tachyon_shared::{ApiErrorCode, ApiErrorResponse};

use crate::services::github::LiveWebhookSecret;
use crate::support::{AAD_GITHUB_WEBHOOK_SECRET, SecretString, decrypt_envelope};

/// GitHub HMAC-SHA256 signature header.
pub const GITHUB_SIGNATURE_256_HEADER: &str = "x-hub-signature-256";

type HmacSha256 = Hmac<Sha256>;

/// State for the `GitHubHmac` middleware on the Webhook Ingress surface.
#[derive(Clone)]
pub struct GitHubHmacState {
    encrypter: Option<Arc<Encrypter>>,
    live_secret: Option<LiveWebhookSecret>,
    encrypted_secret: Option<String>,
    max_body_bytes: usize,
}

impl GitHubHmacState {
    #[must_use]
    pub fn new(encrypter: Option<Encrypter>, encrypted_secret: Option<String>, max_body_bytes: usize) -> Self {
        Self {
            encrypter: encrypter.map(Arc::new),
            live_secret: None,
            encrypted_secret,
            max_body_bytes,
        }
    }

    /// Attach a hot-reloadable live webhook secret resolver backed by the paired `github_apps` record.
    #[must_use]
    pub fn with_live_secret(mut self, live_secret: LiveWebhookSecret) -> Self {
        self.live_secret = Some(live_secret);
        self
    }

    fn decrypt_secret(&self) -> Result<SecretString, GitHubHmacError> {
        let Some(encrypter) = self.encrypter.as_deref() else {
            return Err(GitHubHmacError::SecretUnavailable);
        };

        // Prefer the live paired GitHub App webhook secret (envelope-encrypted) over static env config.
        if let Some(live_envelope) = self
            .live_secret
            .as_ref()
            .and_then(LiveWebhookSecret::current_envelope)
            .filter(|value| !value.trim().is_empty())
        {
            let secret = decrypt_envelope(encrypter, AAD_GITHUB_WEBHOOK_SECRET, &live_envelope)
                .map_err(|_| GitHubHmacError::SecretUnavailable)?;
            if secret.is_empty() {
                return Err(GitHubHmacError::SecretUnavailable);
            }
            return Ok(secret);
        }

        let Some(ciphertext) = self
            .encrypted_secret
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return Err(GitHubHmacError::SecretUnavailable);
        };

        let secret = encrypter
            .decrypt_string(ciphertext)
            .map_err(|_| GitHubHmacError::SecretUnavailable)?;
        if secret.is_empty() {
            return Err(GitHubHmacError::SecretUnavailable);
        }

        Ok(SecretString::new(secret))
    }
}

/// Failure modes for `GitHubHmac` verification (all fail closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitHubHmacError {
    PayloadTooLarge,
    InvalidBody,
    SecretUnavailable,
    MissingSignature,
    DuplicateSignature,
    MalformedSignature,
    InvalidSignature,
}

impl GitHubHmacError {
    #[must_use]
    pub fn status_and_payload(self) -> (StatusCode, ApiErrorResponse) {
        match self {
            Self::PayloadTooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                ApiErrorResponse::new(
                    ApiErrorCode::InvalidRequest,
                    "webhook payload exceeds maximum allowed size",
                ),
            ),
            Self::InvalidBody => (
                StatusCode::BAD_REQUEST,
                ApiErrorResponse::new(ApiErrorCode::InvalidRequest, "failed to read webhook request body"),
            ),
            Self::SecretUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                ApiErrorResponse::new(ApiErrorCode::Internal, "webhook secret is not configured"),
            ),
            Self::MissingSignature => (
                StatusCode::UNAUTHORIZED,
                ApiErrorResponse::new(ApiErrorCode::Unauthenticated, "missing X-Hub-Signature-256 header"),
            ),
            Self::DuplicateSignature => (
                StatusCode::UNAUTHORIZED,
                ApiErrorResponse::new(
                    ApiErrorCode::Unauthenticated,
                    "multiple X-Hub-Signature-256 headers are not allowed",
                ),
            ),
            Self::MalformedSignature | Self::InvalidSignature => (
                StatusCode::UNAUTHORIZED,
                ApiErrorResponse::new(ApiErrorCode::Unauthenticated, "invalid webhook signature"),
            ),
        }
    }
}

/// Compute `sha256=<hex>` signature for a raw GitHub webhook payload.
#[must_use]
pub fn sign_github_payload(secret: &[u8], body: &[u8]) -> Option<String> {
    let mut mac = HmacSha256::new_from_slice(secret).ok()?;
    mac.update(body);
    let digest = mac.finalize().into_bytes();
    Some(format!("sha256={}", hex::encode(digest)))
}

/// Verify `X-Hub-Signature-256` against raw unparsed body bytes using constant-time comparison.
pub fn verify_github_signature(secret: &[u8], headers: &HeaderMap, raw_body: &[u8]) -> Result<(), GitHubHmacError> {
    if secret.is_empty() {
        return Err(GitHubHmacError::SecretUnavailable);
    }

    let mut values = headers.get_all(GITHUB_SIGNATURE_256_HEADER).iter();
    let Some(first) = values.next() else {
        return Err(GitHubHmacError::MissingSignature);
    };
    if values.next().is_some() {
        return Err(GitHubHmacError::DuplicateSignature);
    }

    let raw_header = first.to_str().map_err(|_| GitHubHmacError::MalformedSignature)?;
    let hex_digest = raw_header
        .strip_prefix("sha256=")
        .ok_or(GitHubHmacError::MalformedSignature)?;

    if hex_digest.len() != 64 {
        return Err(GitHubHmacError::MalformedSignature);
    }

    let provided = hex::decode(hex_digest).map_err(|_| GitHubHmacError::MalformedSignature)?;

    let mut mac = HmacSha256::new_from_slice(secret).map_err(|_| GitHubHmacError::SecretUnavailable)?;
    mac.update(raw_body);
    let computed = mac.finalize().into_bytes();

    if bool::from(computed.as_slice().ct_eq(provided.as_slice())) {
        Ok(())
    } else {
        Err(GitHubHmacError::InvalidSignature)
    }
}

/// Fail-closed raw-body HMAC-SHA256 middleware for Webhook Ingress.
///
/// Enforces the pre-authentication body-size cap (`DefaultBodyLimit`) before decrypting the
/// webhook secret or hashing the payload.
pub async fn github_hmac_middleware(State(state): State<GitHubHmacState>, request: Request, next: Next) -> Response {
    // Fast-path reject declared oversized Content-Length before reading any body bytes.
    if let Some(content_length) = request
        .headers()
        .get(http::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<usize>().ok())
        && content_length > state.max_body_bytes
    {
        let (status, payload) = GitHubHmacError::PayloadTooLarge.status_and_payload();
        return (status, Json(payload)).into_response();
    }

    let (parts, body) = request.into_parts();
    let limit_request = Request::from_parts(parts.clone(), body);

    // `Bytes::from_request` honors the router's `DefaultBodyLimit` layer and halts streaming as soon
    // as the byte cap is exceeded, ahead of secret decryption and HMAC hashing.
    let raw_body = match Bytes::from_request(limit_request, &()).await {
        Ok(bytes) if bytes.len() <= state.max_body_bytes => bytes,
        Ok(_) => {
            let (status, payload) = GitHubHmacError::PayloadTooLarge.status_and_payload();
            return (status, Json(payload)).into_response();
        }
        Err(rejection) => {
            let error = if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
                GitHubHmacError::PayloadTooLarge
            } else {
                GitHubHmacError::InvalidBody
            };
            let (status, payload) = error.status_and_payload();
            return (status, Json(payload)).into_response();
        }
    };

    let secret = match state.decrypt_secret() {
        Ok(secret) => secret,
        Err(error) => {
            let (status, payload) = error.status_and_payload();
            return (status, Json(payload)).into_response();
        }
    };

    if let Err(error) = verify_github_signature(secret.as_bytes(), &parts.headers, &raw_body) {
        let (status, payload) = error.status_and_payload();
        return (status, Json(payload)).into_response();
    }

    let reconstructed = Request::from_parts(parts, Body::from(raw_body));
    next.run(reconstructed).await
}

#[cfg(test)]
mod tests {
    use http::{HeaderMap, HeaderValue};

    use super::{GITHUB_SIGNATURE_256_HEADER, GitHubHmacError, sign_github_payload, verify_github_signature};

    #[test]
    fn verifies_valid_hmac_signature_and_rejects_tampered_body() {
        let secret = b"super-secret-webhook-key";
        let body = br#"{"action":"queued","workflow_job":{"id":42}}"#;
        let signature = sign_github_payload(secret, body).expect("sign payload");

        let mut headers = HeaderMap::new();
        headers.insert(
            GITHUB_SIGNATURE_256_HEADER,
            HeaderValue::from_str(&signature).expect("valid header"),
        );

        assert_eq!(verify_github_signature(secret, &headers, body), Ok(()));
        assert_eq!(
            verify_github_signature(secret, &headers, b"tampered"),
            Err(GitHubHmacError::InvalidSignature)
        );
    }

    #[test]
    fn rejects_missing_duplicate_and_malformed_signatures() {
        let secret = b"secret";
        let body = b"{}";

        let empty = HeaderMap::new();
        assert_eq!(
            verify_github_signature(secret, &empty, body),
            Err(GitHubHmacError::MissingSignature)
        );

        let mut bad_prefix = HeaderMap::new();
        bad_prefix.insert(GITHUB_SIGNATURE_256_HEADER, HeaderValue::from_static("sha1=deadbeef"));
        assert_eq!(
            verify_github_signature(secret, &bad_prefix, body),
            Err(GitHubHmacError::MalformedSignature)
        );

        let valid = sign_github_payload(secret, body).expect("sign");
        let mut duplicate = HeaderMap::new();
        duplicate.insert(
            GITHUB_SIGNATURE_256_HEADER,
            HeaderValue::from_str(&valid).expect("header"),
        );
        duplicate.append(
            GITHUB_SIGNATURE_256_HEADER,
            HeaderValue::from_str(&valid).expect("header"),
        );
        assert_eq!(
            verify_github_signature(secret, &duplicate, body),
            Err(GitHubHmacError::DuplicateSignature)
        );
    }

    #[test]
    fn empty_secret_fails_closed() {
        let mut headers = HeaderMap::new();
        headers.insert(
            GITHUB_SIGNATURE_256_HEADER,
            HeaderValue::from_static("sha256=0000000000000000000000000000000000000000000000000000000000000000"),
        );
        assert_eq!(
            verify_github_signature(b"", &headers, b"{}"),
            Err(GitHubHmacError::SecretUnavailable)
        );
    }
}
