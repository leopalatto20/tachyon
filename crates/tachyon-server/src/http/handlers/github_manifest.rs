use std::collections::HashMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::Query;
use axum::response::{IntoResponse, Response};
use http::header::HOST;
use http::{HeaderMap, StatusCode};
use laravel::prelude::Inject;
use tachyon_shared::{ApiErrorCode, ApiErrorResponse, GithubManifestCallbackRequest, GithubManifestStartRequest};

use crate::actions::{RequestOriginHint, complete_manifest_callback, start_manifest_flow};
use crate::config::github::GitHubConfig;
use crate::services::github::GitHubCredentialBroker;

/// `POST /api/v1/github/manifest` — initiate GitHub App Manifest dynamic client registration
/// with server-side CSRF `state` binding and auto-populated Tailscale Funnel webhook URL.
pub async fn store(headers: HeaderMap, body: Bytes) -> Response {
    let input: GithubManifestStartRequest = if body.iter().all(u8::is_ascii_whitespace) {
        GithubManifestStartRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(parsed) => parsed,
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(ApiErrorResponse::new(
                        ApiErrorCode::InvalidRequest,
                        format!("invalid manifest start payload: {err}"),
                    )),
                )
                    .into_response();
            }
        }
    };

    let origin_hint = extract_origin_hint(&headers);
    let app_config = laravel::config();
    let github_config = app_config.section::<GitHubConfig>();

    match start_manifest_flow(github_config, input, &origin_hint).await {
        Ok(response) => (StatusCode::OK, Json(response)).into_response(),
        Err(err) => {
            let (code, payload) = err.status_and_payload();
            (code, Json(payload)).into_response()
        }
    }
}

/// `GET /api/v1/github/manifest/callback?code=...&state=...` — GitHub browser redirect target
/// for completing Manifest conversion with CSRF `state` verification and idempotent replay.
pub async fn callback_get(
    broker: Inject<GitHubCredentialBroker>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let code = params.get("code").cloned().unwrap_or_default();
    let state = params.get("state").cloned().unwrap_or_default();
    let input = GithubManifestCallbackRequest { code, state };

    match complete_manifest_callback(&broker, input).await {
        Ok(status) => (StatusCode::OK, Json(status)).into_response(),
        Err(err) => {
            let (code, payload) = err.status_and_payload();
            (code, Json(payload)).into_response()
        }
    }
}

/// `POST /api/v1/github/manifest/callback` — JSON endpoint for completing Manifest conversion.
pub async fn callback_post(broker: Inject<GitHubCredentialBroker>, body: Bytes) -> Response {
    let input: GithubManifestCallbackRequest = match serde_json::from_slice(&body) {
        Ok(parsed) => parsed,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(ApiErrorResponse::new(
                    ApiErrorCode::InvalidRequest,
                    format!("invalid manifest callback payload: {err}"),
                )),
            )
                .into_response();
        }
    };

    match complete_manifest_callback(&broker, input).await {
        Ok(status) => (StatusCode::OK, Json(status)).into_response(),
        Err(err) => {
            let (code, payload) = err.status_and_payload();
            (code, Json(payload)).into_response()
        }
    }
}

fn extract_origin_hint(headers: &HeaderMap) -> RequestOriginHint {
    let forwarded_host = headers
        .get("x-forwarded-host")
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| raw.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);

    let host = forwarded_host.or_else(|| {
        headers
            .get(HOST)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    });

    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| raw.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);

    RequestOriginHint { host, proto }
}
