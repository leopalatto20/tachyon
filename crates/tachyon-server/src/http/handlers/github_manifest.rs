use std::collections::HashMap;

use axum::Json;
use axum::extract::Query;
use http::HeaderMap;
use http::header::HOST;
use laravel::prelude::Inject;
use tachyon_shared::{
    GithubAppStatusResponse, GithubManifestCallbackRequest, GithubManifestStartRequest, GithubManifestStartResponse,
};

use crate::actions::{PairingError, RequestOriginHint, complete_manifest_callback, start_manifest_flow};
use crate::config::github::GitHubConfig;
use crate::http::api::{ApiJson, OptionalApiJson};
use crate::services::github::GitHubCredentialBroker;
use crate::support::trim_non_empty;

/// `POST /api/v1/github/manifest` — initiate GitHub App Manifest dynamic client registration
/// with server-side CSRF `state` binding and auto-populated Tailscale Funnel webhook URL.
pub async fn store(
    headers: HeaderMap,
    OptionalApiJson(input): OptionalApiJson<GithubManifestStartRequest>,
) -> Result<Json<GithubManifestStartResponse>, PairingError> {
    let origin_hint = extract_origin_hint(&headers);
    let app_config = laravel::config();
    let github_config = app_config.section::<GitHubConfig>();

    Ok(Json(start_manifest_flow(github_config, input, &origin_hint).await?))
}

/// `GET /api/v1/github/manifest/callback?code=...&state=...` — GitHub browser redirect target
/// for completing Manifest conversion with CSRF `state` verification and idempotent replay.
pub async fn callback_get(
    broker: Inject<GitHubCredentialBroker>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<GithubAppStatusResponse>, PairingError> {
    let input = GithubManifestCallbackRequest {
        code: params.get("code").cloned().unwrap_or_default(),
        state: params.get("state").cloned().unwrap_or_default(),
    };

    Ok(Json(complete_manifest_callback(&broker, input).await?))
}

/// `POST /api/v1/github/manifest/callback` — JSON endpoint for completing Manifest conversion.
pub async fn callback_post(
    broker: Inject<GitHubCredentialBroker>,
    ApiJson(input): ApiJson<GithubManifestCallbackRequest>,
) -> Result<Json<GithubAppStatusResponse>, PairingError> {
    Ok(Json(complete_manifest_callback(&broker, input).await?))
}

fn extract_origin_hint(headers: &HeaderMap) -> RequestOriginHint {
    let forwarded_host = first_header_token(headers, "x-forwarded-host");
    let host = forwarded_host
        .or_else(|| trim_non_empty(headers.get(HOST).and_then(|value| value.to_str().ok())).map(str::to_owned));
    let proto = first_header_token(headers, "x-forwarded-proto");

    RequestOriginHint { host, proto }
}

fn first_header_token(headers: &HeaderMap, name: &str) -> Option<String> {
    let first = headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| raw.split(',').next());
    trim_non_empty(first).map(str::to_owned)
}
