use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use tachyon_shared::{ApiErrorCode, ApiErrorResponse};

type HmacSha256 = Hmac<Sha256>;

const TOKEN_DOMAIN_SEPARATOR: &[u8] = b"tachyon-cache-job-token-v1:";
const KEY_DERIVATION_CONTEXT: &[u8] = b"tachyon-cache-job-token-key-v1";
const MAX_FUTURE_CLOCK_SKEW_SECS: i64 = 30;

/// Verified short-lived, job-scoped capability claims.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheJobClaims {
    pub job_id: i64,
    pub issued_at_unix: i64,
    pub expires_at_unix: i64,
}

/// Auth challenge mode for `CacheJobToken` header extraction & HTTP status mapping.
///
/// Decoupled so Container Ingress origin endpoints use `Origin` (`Authorization: Bearer` -> `401`)
/// and future proxy endpoints (`T-09`) can reuse the exact same verifier with `Proxy`
/// (`Proxy-Authorization: Bearer` -> `407`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheTokenAuthMode {
    Origin,
    Proxy,
}

impl CacheTokenAuthMode {
    #[must_use]
    pub const fn request_header(self) -> HeaderName {
        match self {
            Self::Origin => header::AUTHORIZATION,
            Self::Proxy => header::PROXY_AUTHORIZATION,
        }
    }

    #[must_use]
    pub const fn challenge_header(self) -> HeaderName {
        match self {
            Self::Origin => header::WWW_AUTHENTICATE,
            Self::Proxy => header::PROXY_AUTHENTICATE,
        }
    }

    #[must_use]
    pub const fn unauthenticated_status(self) -> StatusCode {
        match self {
            Self::Origin => StatusCode::UNAUTHORIZED,
            Self::Proxy => StatusCode::PROXY_AUTHENTICATION_REQUIRED,
        }
    }
}

/// Failure modes for `CacheJobToken` extraction and verification (all fail closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheJobTokenError {
    MissingCredentials,
    MalformedHeader,
    InvalidToken,
    Expired,
    SigningKeyUnavailable,
}

impl CacheJobTokenError {
    #[must_use]
    pub fn into_http_response(self, mode: CacheTokenAuthMode) -> Response {
        let message = match self {
            Self::SigningKeyUnavailable => {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(ApiErrorResponse::new(
                        ApiErrorCode::Internal,
                        "cache job token verifier is not configured",
                    )),
                )
                    .into_response();
            }
            Self::MissingCredentials => "missing cache job token",
            Self::MalformedHeader => "malformed bearer authorization header",
            Self::InvalidToken => "invalid cache job token",
            Self::Expired => "cache job token has expired",
        };

        let status = mode.unauthenticated_status();
        let mut response = (
            status,
            Json(ApiErrorResponse::new(ApiErrorCode::Unauthenticated, message)),
        )
            .into_response();
        response.headers_mut().insert(
            mode.challenge_header(),
            HeaderValue::from_static("Bearer realm=\"tachyon-cache\""),
        );
        response
    }
}

/// Transport-agnostic issuer and verifier for short-lived, job-scoped cache tokens.
#[derive(Clone)]
pub struct CacheJobTokenVerifier {
    signing_key: Option<Arc<[u8; 32]>>,
}

impl CacheJobTokenVerifier {
    /// Build a verifier from explicit raw secret material (e.g. `TACHYON_CACHE_TOKEN_SECRET` or `APP_KEY`).
    ///
    /// Returns a fail-closed verifier when `secret` is `None` or empty.
    #[must_use]
    pub fn from_secret_material(secret: Option<&[u8]>) -> Self {
        let signing_key = secret
            .filter(|bytes| !bytes.is_empty())
            .and_then(derive_signing_key)
            .map(Arc::new);
        Self { signing_key }
    }

    /// Issue a signed token for `job_id` valid for `ttl` from now.
    pub fn issue(&self, job_id: i64, ttl: Duration) -> Result<String, CacheJobTokenError> {
        self.issue_at(job_id, SystemTime::now(), ttl)
    }

    /// Issue a signed token for `job_id` at an explicit timestamp `now`.
    pub fn issue_at(&self, job_id: i64, now: SystemTime, ttl: Duration) -> Result<String, CacheJobTokenError> {
        if job_id <= 0 || ttl.is_zero() {
            return Err(CacheJobTokenError::InvalidToken);
        }

        let key = self
            .signing_key
            .as_deref()
            .ok_or(CacheJobTokenError::SigningKeyUnavailable)?;
        let issued_at_unix = system_time_to_unix(now)?;
        let ttl_secs = i64::try_from(ttl.as_secs()).map_err(|_| CacheJobTokenError::InvalidToken)?;
        let expires_at_unix = issued_at_unix
            .checked_add(ttl_secs)
            .ok_or(CacheJobTokenError::InvalidToken)?;

        let claims = CacheJobClaims {
            job_id,
            issued_at_unix,
            expires_at_unix,
        };

        let payload_json = serde_json::to_vec(&claims).map_err(|_| CacheJobTokenError::InvalidToken)?;
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload_json);
        let mac = compute_token_mac(key, payload_b64.as_bytes())?;
        let sig_b64 = URL_SAFE_NO_PAD.encode(mac);

        Ok(format!("{payload_b64}.{sig_b64}"))
    }

    /// Verify a raw token string against the current wall-clock time.
    pub fn verify(&self, raw_token: &str) -> Result<CacheJobClaims, CacheJobTokenError> {
        self.verify_at(raw_token, SystemTime::now())
    }

    /// Verify a raw token string against an explicit timestamp `now`.
    pub fn verify_at(&self, raw_token: &str, now: SystemTime) -> Result<CacheJobClaims, CacheJobTokenError> {
        let key = self
            .signing_key
            .as_deref()
            .ok_or(CacheJobTokenError::SigningKeyUnavailable)?;

        let (payload_b64, sig_b64) = raw_token.split_once('.').ok_or(CacheJobTokenError::InvalidToken)?;
        if payload_b64.is_empty() || sig_b64.is_empty() || sig_b64.contains('.') {
            return Err(CacheJobTokenError::InvalidToken);
        }

        let provided_sig = URL_SAFE_NO_PAD
            .decode(sig_b64.as_bytes())
            .map_err(|_| CacheJobTokenError::InvalidToken)?;
        let expected_sig = compute_token_mac(key, payload_b64.as_bytes())?;

        if !bool::from(expected_sig.as_slice().ct_eq(provided_sig.as_slice())) {
            return Err(CacheJobTokenError::InvalidToken);
        }

        let payload_bytes = URL_SAFE_NO_PAD
            .decode(payload_b64.as_bytes())
            .map_err(|_| CacheJobTokenError::InvalidToken)?;
        let claims: CacheJobClaims =
            serde_json::from_slice(&payload_bytes).map_err(|_| CacheJobTokenError::InvalidToken)?;

        if claims.job_id <= 0 || claims.expires_at_unix <= claims.issued_at_unix {
            return Err(CacheJobTokenError::InvalidToken);
        }

        let now_unix = system_time_to_unix(now)?;
        if claims.issued_at_unix > now_unix.saturating_add(MAX_FUTURE_CLOCK_SKEW_SECS) {
            return Err(CacheJobTokenError::InvalidToken);
        }
        if now_unix >= claims.expires_at_unix {
            return Err(CacheJobTokenError::Expired);
        }

        Ok(claims)
    }
}

/// Extract a single `Bearer <token>` credential from the specified header (`Authorization` or `Proxy-Authorization`).
pub fn extract_bearer_token<'a>(
    headers: &'a HeaderMap,
    header_name: &HeaderName,
) -> Result<&'a str, CacheJobTokenError> {
    let mut values = headers.get_all(header_name).iter();
    let Some(first) = values.next() else {
        return Err(CacheJobTokenError::MissingCredentials);
    };
    if values.next().is_some() {
        return Err(CacheJobTokenError::MalformedHeader);
    }

    let raw = first.to_str().map_err(|_| CacheJobTokenError::MalformedHeader)?;
    let (scheme, rest) = raw.split_once(' ').ok_or(CacheJobTokenError::MalformedHeader)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return Err(CacheJobTokenError::MalformedHeader);
    }

    let token = rest.trim();
    if token.is_empty() || token.bytes().any(|byte| byte.is_ascii_whitespace()) {
        return Err(CacheJobTokenError::MalformedHeader);
    }

    Ok(token)
}

/// Middleware state binding a `CacheJobTokenVerifier` to either origin (`401`) or proxy (`407`) header mode.
#[derive(Clone)]
pub struct CacheJobTokenState {
    pub verifier: CacheJobTokenVerifier,
    pub mode: CacheTokenAuthMode,
}

impl CacheJobTokenState {
    #[must_use]
    pub fn origin(verifier: CacheJobTokenVerifier) -> Self {
        Self {
            verifier,
            mode: CacheTokenAuthMode::Origin,
        }
    }

    #[must_use]
    pub fn proxy(verifier: CacheJobTokenVerifier) -> Self {
        Self {
            verifier,
            mode: CacheTokenAuthMode::Proxy,
        }
    }
}

/// Fail-closed `CacheJobToken` middleware for Container Ingress (origin or proxy mode).
pub async fn cache_job_token_middleware(
    State(state): State<CacheJobTokenState>,
    mut request: Request,
    next: Next,
) -> Response {
    let header_name = state.mode.request_header();
    let raw_token = match extract_bearer_token(request.headers(), &header_name) {
        Ok(token) => token,
        Err(error) => return error.into_http_response(state.mode),
    };

    match state.verifier.verify(raw_token) {
        Ok(claims) => {
            request.extensions_mut().insert(claims);
            next.run(request).await
        }
        Err(error) => error.into_http_response(state.mode),
    }
}

fn derive_signing_key(material: &[u8]) -> Option<[u8; 32]> {
    let mut mac = HmacSha256::new_from_slice(KEY_DERIVATION_CONTEXT).ok()?;
    mac.update(material);
    let output = mac.finalize().into_bytes();
    let mut key = [0_u8; 32];
    key.copy_from_slice(output.as_slice());
    Some(key)
}

fn compute_token_mac(key: &[u8; 32], payload_b64: &[u8]) -> Result<[u8; 32], CacheJobTokenError> {
    let mut mac = HmacSha256::new_from_slice(key).map_err(|_| CacheJobTokenError::SigningKeyUnavailable)?;
    mac.update(TOKEN_DOMAIN_SEPARATOR);
    mac.update(payload_b64);
    let output = mac.finalize().into_bytes();
    let mut tag = [0_u8; 32];
    tag.copy_from_slice(output.as_slice());
    Ok(tag)
}

fn system_time_to_unix(time: SystemTime) -> Result<i64, CacheJobTokenError> {
    let duration = time
        .duration_since(UNIX_EPOCH)
        .map_err(|_| CacheJobTokenError::InvalidToken)?;
    i64::try_from(duration.as_secs()).map_err(|_| CacheJobTokenError::InvalidToken)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use http::{HeaderMap, HeaderValue, StatusCode, header};

    use super::{CacheJobTokenError, CacheJobTokenVerifier, CacheTokenAuthMode, extract_bearer_token};

    #[test]
    fn issues_verifies_and_expires_job_scoped_tokens() {
        let verifier = CacheJobTokenVerifier::from_secret_material(Some(b"test-signing-material"));
        let issued_at = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let token = verifier
            .issue_at(42, issued_at, Duration::from_secs(60))
            .expect("issue token");

        let claims = verifier
            .verify_at(&token, issued_at + Duration::from_secs(30))
            .expect("verify before expiry");
        assert_eq!(claims.job_id, 42);
        assert_eq!(claims.issued_at_unix, 1_700_000_000);
        assert_eq!(claims.expires_at_unix, 1_700_000_060);

        assert_eq!(
            verifier.verify_at(&token, issued_at + Duration::from_secs(60)),
            Err(CacheJobTokenError::Expired)
        );
    }

    #[test]
    fn rejects_tampered_tokens_and_missing_signing_key() {
        let verifier = CacheJobTokenVerifier::from_secret_material(Some(b"secret-a"));
        let other = CacheJobTokenVerifier::from_secret_material(Some(b"secret-b"));
        let unconfigured = CacheJobTokenVerifier::from_secret_material(None);

        let now = SystemTime::now();
        let token = verifier.issue_at(7, now, Duration::from_secs(120)).expect("issue");

        assert_eq!(other.verify_at(&token, now), Err(CacheJobTokenError::InvalidToken));
        assert_eq!(
            unconfigured.verify_at(&token, now),
            Err(CacheJobTokenError::SigningKeyUnavailable)
        );
        assert_eq!(
            verifier.verify_at(&format!("{token}x"), now),
            Err(CacheJobTokenError::InvalidToken)
        );
    }

    #[test]
    fn decoupled_extraction_supports_origin_and_proxy_authorization_headers() {
        let mut origin_headers = HeaderMap::new();
        origin_headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer tok.sig"));
        assert_eq!(
            extract_bearer_token(&origin_headers, &CacheTokenAuthMode::Origin.request_header()),
            Ok("tok.sig")
        );

        let mut proxy_headers = HeaderMap::new();
        proxy_headers.insert(
            header::PROXY_AUTHORIZATION,
            HeaderValue::from_static("Bearer proxy.sig"),
        );
        assert_eq!(
            extract_bearer_token(&proxy_headers, &CacheTokenAuthMode::Proxy.request_header()),
            Ok("proxy.sig")
        );

        let origin_resp = CacheJobTokenError::MissingCredentials.into_http_response(CacheTokenAuthMode::Origin);
        assert_eq!(origin_resp.status(), StatusCode::UNAUTHORIZED);
        assert!(origin_resp.headers().contains_key(header::WWW_AUTHENTICATE));

        let proxy_resp = CacheJobTokenError::MissingCredentials.into_http_response(CacheTokenAuthMode::Proxy);
        assert_eq!(proxy_resp.status(), StatusCode::PROXY_AUTHENTICATION_REQUIRED);
        assert!(proxy_resp.headers().contains_key(header::PROXY_AUTHENTICATE));
    }
}
