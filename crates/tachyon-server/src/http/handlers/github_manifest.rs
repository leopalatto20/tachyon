use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query};
use axum::response::{IntoResponse, Response};
use http::header::{
    ACCEPT, CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HOST, HeaderValue, X_CONTENT_TYPE_OPTIONS,
};
use http::{HeaderMap, StatusCode};
use laravel::prelude::Inject;
use tachyon_shared::{
    GithubAppStatusResponse, GithubManifestCallbackRequest, GithubManifestStartRequest, GithubManifestStartResponse,
};

use crate::actions::{
    PairingError, RequestOriginHint, complete_manifest_callback, load_pending_manifest_form, start_manifest_flow,
};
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

/// `GET /api/v1/github/manifest/{state}/form` — render an auto-submitting HTML form that POSTs
/// the server-stored GitHub App Manifest payload to GitHub's manifest registration endpoint.
pub async fn form(Path(state): Path<String>) -> Result<Response, PairingError> {
    let pending = load_pending_manifest_form(&state).await?;
    let app_config = laravel::config();
    let github_config = app_config.section::<GitHubConfig>();
    let form_action_origin = github_config.normalized_web_base_url();

    let escaped_action = escape_html(&pending.action_url);
    let escaped_manifest = escape_html(&pending.manifest_json);

    let body = format!(
        "<!doctype html>\
<html lang=\"en\">\
<head>\
<meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>Connect GitHub App — Tachyon</title>\
<style>\
body{{font-family:-apple-system,BlinkMacSystemFont,Segoe UI,Roboto,sans-serif;max-width:520px;margin:64px auto;padding:0 20px;color:#111;line-height:1.5}}\
button{{background:#111;color:#fff;border:0;border-radius:6px;padding:10px 18px;font-size:15px;cursor:pointer}}\
p{{color:#444}}\
</style>\
</head>\
<body>\
<h1>Redirecting to GitHub&hellip;</h1>\
<p>Submitting your Tachyon GitHub App manifest to GitHub. If you are not redirected automatically, click below.</p>\
<form id=\"tachyon-manifest-form\" method=\"post\" action=\"{escaped_action}\">\
<input type=\"hidden\" name=\"manifest\" value=\"{escaped_manifest}\">\
<button type=\"submit\">Continue to GitHub</button>\
</form>\
<script>document.getElementById('tachyon-manifest-form').submit();</script>\
</body>\
</html>"
    );

    let csp = format!(
        "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; form-action {form_action_origin}"
    );
    Ok(html_response(body, Some(&csp)))
}

/// `GET /api/v1/github/manifest/callback?code=...&state=...` — GitHub browser redirect target
/// for completing Manifest conversion with CSRF `state` verification and idempotent replay.
pub async fn callback_get(
    headers: HeaderMap,
    broker: Inject<GitHubCredentialBroker>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, PairingError> {
    let input = GithubManifestCallbackRequest {
        code: params.get("code").cloned().unwrap_or_default(),
        state: params.get("state").cloned().unwrap_or_default(),
    };

    let status = complete_manifest_callback(&broker, input).await?;
    if prefers_html(&headers) {
        return Ok(render_callback_html(&status));
    }

    Ok(Json(status).into_response())
}

/// `POST /api/v1/github/manifest/callback` — JSON endpoint for completing Manifest conversion.
pub async fn callback_post(
    broker: Inject<GitHubCredentialBroker>,
    ApiJson(input): ApiJson<GithubManifestCallbackRequest>,
) -> Result<Json<GithubAppStatusResponse>, PairingError> {
    Ok(Json(complete_manifest_callback(&broker, input).await?))
}

fn render_callback_html(status: &GithubAppStatusResponse) -> Response {
    let app_label = status
        .name
        .as_deref()
        .or(status.slug.as_deref())
        .unwrap_or("Tachyon GitHub App");
    let escaped_name = escape_html(app_label);

    let install_section = status
        .html_url
        .as_deref()
        .map(|url| {
            let install_url = format!("{}/installations/new", url.trim_end_matches('/'));
            let escaped_install_url = escape_html(&install_url);
            format!(
                "<p>Next, install the GitHub App on the repositories you want Tachyon to run workflows for:</p>\
<p><a class=\"btn\" href=\"{escaped_install_url}\">Install App on GitHub</a></p>"
            )
        })
        .unwrap_or_default();

    let body = format!(
        "<!doctype html>\
<html lang=\"en\">\
<head>\
<meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>GitHub App Paired — Tachyon</title>\
<style>\
body{{font-family:-apple-system,BlinkMacSystemFont,Segoe UI,Roboto,sans-serif;max-width:560px;margin:64px auto;padding:0 20px;color:#111;line-height:1.5}}\
.btn{{display:inline-block;background:#111;color:#fff;text-decoration:none;border-radius:6px;padding:10px 18px;font-size:15px}}\
p{{color:#444}}\
code{{background:#f3f4f6;padding:2px 6px;border-radius:4px}}\
</style>\
</head>\
<body>\
<h1>GitHub App paired</h1>\
<p><strong>{escaped_name}</strong> is now connected to Tachyon with encrypted credentials stored on the server.</p>\
{install_section}\
<p>You can return to your terminal and run <code>tachyon repo list --available</code>.</p>\
</body>\
</html>"
    );

    html_response(body, Some("default-src 'none'; style-src 'unsafe-inline'"))
}

fn html_response(body: String, csp: Option<&str>) -> Response {
    let mut response = (StatusCode::OK, body).into_response();
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if let Some(policy) = csp.and_then(|raw| HeaderValue::from_str(raw).ok()) {
        headers.insert(CONTENT_SECURITY_POLICY, policy);
    }
    response
}

fn prefers_html(headers: &HeaderMap) -> bool {
    let Some(accept) = headers.get(ACCEPT).and_then(|value| value.to_str().ok()) else {
        return false;
    };
    let lower = accept.to_ascii_lowercase();
    let Some(html_pos) = lower.find("text/html") else {
        return false;
    };
    match lower.find("application/json") {
        Some(json_pos) => html_pos < json_pos,
        None => true,
    }
}

fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            other => out.push(other),
        }
    }
    out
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
