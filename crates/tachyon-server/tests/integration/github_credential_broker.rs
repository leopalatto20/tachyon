#![allow(clippy::expect_used, clippy::unwrap_used)]

use crate::common;

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use app::actions::import_manual_credentials;
use app::http::middleware::{GITHUB_SIGNATURE_256_HEADER, TAILSCALE_USER_LOGIN_HEADER, sign_github_payload};
use app::models::{AccountType, GithubInstallation};
use app::services::github::{
    ConditionalResponse, GenerateJitConfigRequest, GitHubClient, GitHubCredentialBroker, GitHubError,
    LiveWebhookSecret, TokenScope,
};
use app::support::{GitHubInstallationId, GitHubRepoId};
use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use http::{HeaderMap, HeaderValue, StatusCode};
use laravel::crypt::{Cipher, Encrypter};
use laravel::db;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use tachyon_shared::{
    ApiErrorCode, ApiErrorResponse, GithubAppConfiguredVia, GithubAppSetupRequest, GithubAppStatusResponse,
    GithubManifestCallbackRequest, GithubManifestStartRequest, GithubManifestStartResponse,
};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

use crate::common::{TEST_RSA_PKCS1_PEM, TestAppOptions, unique_sqlite_url};

#[derive(Default)]
struct MockGitHubState {
    manifest_conversions: AtomicUsize,
    token_exchanges: AtomicUsize,
    token_delay_ms: u64,
    next_token_status: Mutex<Option<StatusCode>>,
    last_token_body: Mutex<Option<Value>>,
    last_token_api_version: Mutex<Option<String>>,
    cancel_calls: AtomicUsize,
    rerun_calls: AtomicUsize,
    rerun_failed_calls: AtomicUsize,
    last_jit_body: Mutex<Option<Value>>,
    token_expiry_iso: Mutex<String>,
}

async fn spawn_mock_github(state: Arc<MockGitHubState>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .expect("bind mock github");
    let addr = listener.local_addr().expect("mock addr");
    let base_url = format!("http://{addr}");

    // Clone state with base_url filled in via a wrapper struct for Link headers.
    #[derive(Clone)]
    struct RouterState {
        inner: Arc<MockGitHubState>,
        base_url: String,
    }

    let router_state = RouterState {
        inner: state,
        base_url: base_url.clone(),
    };

    let router = Router::new()
        .route(
            "/app-manifests/{code}/conversions",
            post(
                |State(st): State<RouterState>, Path(code): Path<String>, headers: HeaderMap| async move {
                    assert_eq!(
                        headers.get("x-github-api-version").and_then(|v| v.to_str().ok()),
                        Some("2022-11-28")
                    );
                    st.inner.manifest_conversions.fetch_add(1, Ordering::SeqCst);
                    if code == "bad-code" {
                        return (StatusCode::NOT_FOUND, Json(json!({ "message": "Not Found" }))).into_response();
                    }
                    (
                        StatusCode::CREATED,
                        Json(json!({
                            "id": 778899,
                            "slug": "tachyon-manifest-app",
                            "name": "Tachyon Manifest CI",
                            "html_url": "https://github.com/apps/tachyon-manifest-app",
                            "client_id": "Iv1.manifestclient",
                            "pem": TEST_RSA_PKCS1_PEM,
                            "webhook_secret": "manifest-live-webhook-secret"
                        })),
                    )
                        .into_response()
                },
            ),
        )
        .route(
            "/app/installations/{installation_id}/access_tokens",
            post(
                |State(st): State<RouterState>,
                 Path(installation_id): Path<i64>,
                 headers: HeaderMap,
                 body: axum::body::Bytes| async move {
                    let api_ver = headers
                        .get("x-github-api-version")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    *st.inner.last_token_api_version.lock().await = api_ver;

                    // Verify Bearer JWT format (3 base64url segments).
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    assert!(auth.starts_with("Bearer "), "expected Bearer JWT");
                    assert_eq!(auth.trim_start_matches("Bearer ").split('.').count(), 3);

                    if !body.is_empty() {
                        let parsed: Value = serde_json::from_slice(&body).expect("json body");
                        *st.inner.last_token_body.lock().await = Some(parsed);
                    }

                    if st.inner.token_delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(st.inner.token_delay_ms)).await;
                    }

                    let seq = st.inner.token_exchanges.fetch_add(1, Ordering::SeqCst) + 1;

                    if let Some(status) = *st.inner.next_token_status.lock().await {
                        return (status, Json(json!({ "message": "Installation suspended" }))).into_response();
                    }

                    let expires_at = st.inner.token_expiry_iso.lock().await.clone();
                    (
                        StatusCode::CREATED,
                        Json(json!({
                            "token": format!("ghs_inst_{installation_id}_seq_{seq}"),
                            "expires_at": expires_at,
                            "permissions": { "administration": "write", "actions": "write" },
                            "repository_selection": "selected"
                        })),
                    )
                        .into_response()
                },
            ),
        )
        .route(
            "/app/installations",
            get(
                |State(st): State<RouterState>,
                 Query(params): Query<std::collections::HashMap<String, String>>,
                 headers: HeaderMap| async move {
                    assert_eq!(
                        headers.get("x-github-api-version").and_then(|v| v.to_str().ok()),
                        Some("2022-11-28")
                    );
                    if headers.get("if-none-match").and_then(|v| v.to_str().ok()) == Some("\"inst-v1\"") {
                        return StatusCode::NOT_MODIFIED.into_response();
                    }

                    let page = params.get("page").map(String::as_str).unwrap_or("1");
                    let mut resp_headers = HeaderMap::new();
                    if page == "1" {
                        resp_headers.insert("etag", HeaderValue::from_static("\"inst-v1\""));
                        let link = format!("<{}/app/installations?page=2&per_page=100>; rel=\"next\"", st.base_url);
                        resp_headers.insert("link", HeaderValue::from_str(&link).expect("link header"));
                        (
                            StatusCode::OK,
                            resp_headers,
                            Json(json!([
                                {
                                    "id": 1001,
                                    "account": { "id": 10, "login": "acme-org", "type": "Organization" },
                                    "app_slug": "tachyon-ci",
                                    "access_tokens_url": null,
                                    "permissions": { "actions": "write" },
                                    "suspended_at": null
                                }
                            ])),
                        )
                            .into_response()
                    } else {
                        (
                            StatusCode::OK,
                            resp_headers,
                            Json(json!([
                                {
                                    "id": 1002,
                                    "account": { "id": 11, "login": "alice", "type": "User" },
                                    "app_slug": "tachyon-ci",
                                    "access_tokens_url": null,
                                    "permissions": { "actions": "write" },
                                    "suspended_at": null
                                }
                            ])),
                        )
                            .into_response()
                    }
                },
            ),
        )
        .route(
            "/installation/repositories",
            get(
                |State(st): State<RouterState>,
                 Query(params): Query<std::collections::HashMap<String, String>>,
                 headers: HeaderMap| async move {
                    if headers.get("if-none-match").and_then(|v| v.to_str().ok()) == Some("\"repos-v1\"") {
                        return StatusCode::NOT_MODIFIED.into_response();
                    }
                    let page = params.get("page").map(String::as_str).unwrap_or("1");
                    let mut resp_headers = HeaderMap::new();
                    if page == "1" {
                        resp_headers.insert("etag", HeaderValue::from_static("\"repos-v1\""));
                        let link = format!(
                            "<{}/installation/repositories?page=2&per_page=100>; rel=\"next\"",
                            st.base_url
                        );
                        resp_headers.insert("link", HeaderValue::from_str(&link).expect("link header"));
                        (
                            StatusCode::OK,
                            resp_headers,
                            Json(json!({
                                "total_count": 2,
                                "repositories": [
                                    {
                                        "id": 501,
                                        "name": "tachyon",
                                        "full_name": "acme-org/tachyon",
                                        "owner": { "login": "acme-org" },
                                        "private": true,
                                        "default_branch": "main"
                                    }
                                ]
                            })),
                        )
                            .into_response()
                    } else {
                        (
                            StatusCode::OK,
                            resp_headers,
                            Json(json!({
                                "total_count": 2,
                                "repositories": [
                                    {
                                        "id": 502,
                                        "name": "runner-images",
                                        "full_name": "acme-org/runner-images",
                                        "owner": { "login": "acme-org" },
                                        "private": false,
                                        "default_branch": "main"
                                    }
                                ]
                            })),
                        )
                            .into_response()
                    }
                },
            ),
        )
        .route(
            "/repos/{owner}/{repo}/actions/runners/generate-jitconfig",
            post(
                |State(st): State<RouterState>, headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers.get("x-github-api-version").and_then(|v| v.to_str().ok()),
                        Some("2022-11-28")
                    );
                    *st.inner.last_jit_body.lock().await = Some(body.clone());
                    (
                        StatusCode::CREATED,
                        Json(json!({
                            "runner": {
                                "id": 4242,
                                "name": body["name"],
                                "os": "linux",
                                "status": "offline",
                                "busy": false
                            },
                            "encoded_jit_config": "ZXBoZW1lcmFsLWppdC1jb25maWctc2VjcmV0"
                        })),
                    )
                        .into_response()
                },
            ),
        )
        .route(
            "/repos/{owner}/{repo}/actions/runs/{run_id}/cancel",
            post(|State(st): State<RouterState>| async move {
                let n = st.inner.cancel_calls.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    let mut headers = HeaderMap::new();
                    headers.insert("retry-after", HeaderValue::from_static("0"));
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        headers,
                        Json(json!({ "message": "secondary rate limit" })),
                    )
                        .into_response();
                }
                StatusCode::ACCEPTED.into_response()
            }),
        )
        .route(
            "/repos/{owner}/{repo}/actions/runs/{run_id}/rerun",
            post(|State(st): State<RouterState>| async move {
                st.inner.rerun_calls.fetch_add(1, Ordering::SeqCst);
                StatusCode::CREATED.into_response()
            }),
        )
        .route(
            "/repos/{owner}/{repo}/actions/runs/{run_id}/rerun-failed-jobs",
            post(|State(st): State<RouterState>| async move {
                st.inner.rerun_failed_calls.fetch_add(1, Ordering::SeqCst);
                StatusCode::CREATED.into_response()
            }),
        )
        .with_state(router_state);

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    (base_url, handle)
}

#[tokio::test]
async fn manual_setup_envelope_encrypts_credentials_redacts_status_and_hot_reloads_webhook_hmac() {
    let (db_url, db_path) = unique_sqlite_url("manual-setup");
    let server = common::spawn_app_with(TestAppOptions {
        webhook_secret_plaintext: None,
        database_url: Some(db_url),
        ..TestAppOptions::default()
    })
    .await;

    // Before pairing: status is unconfigured and Webhook Ingress fails closed with 503.
    let status_resp = server
        .client
        .get(server.control_url("/api/v1/github/status"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .send()
        .await
        .expect("status request");
    assert_eq!(status_resp.status(), StatusCode::OK);
    let initial_status: GithubAppStatusResponse = status_resp.json().await.expect("decode status");
    assert!(!initial_status.configured);
    assert!(!initial_status.has_private_key);
    assert!(!initial_status.has_webhook_secret);

    let payload = br#"{"action":"queued"}"#;
    let sig_before = sign_github_payload(b"live-manual-secret", payload).expect("sign");
    let pre_hook = server
        .client
        .post(server.webhook_url("/webhooks/github"))
        .header(GITHUB_SIGNATURE_256_HEADER, &sig_before)
        .body(payload.to_vec())
        .send()
        .await
        .expect("webhook request");
    assert_eq!(pre_hook.status(), StatusCode::SERVICE_UNAVAILABLE);

    // Invalid PEM is rejected with 400.
    let bad_setup = server
        .client
        .post(server.control_url("/api/v1/github/setup"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .json(&GithubAppSetupRequest {
            app_id: 123_456,
            slug: "tachyon-ci".to_owned(),
            webhook_url: "https://tachyon.tailnet.ts.net/webhooks/github".to_owned(),
            private_key_pem: "not-a-valid-pem".to_owned(),
            webhook_secret: "live-manual-secret".to_owned(),
            name: Some("Tachyon CI".to_owned()),
            html_url: None,
        })
        .send()
        .await
        .expect("bad setup request");
    assert_eq!(bad_setup.status(), StatusCode::BAD_REQUEST);
    let bad_err: ApiErrorResponse = bad_setup.json().await.expect("decode error");
    assert_eq!(bad_err.code, ApiErrorCode::InvalidRequest);

    // Valid manual credential import succeeds and returns strictly redacted status.
    let setup_resp = server
        .client
        .post(server.control_url("/api/v1/github/setup"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .json(&GithubAppSetupRequest {
            app_id: 123_456,
            slug: "tachyon-ci".to_owned(),
            webhook_url: "https://tachyon.tailnet.ts.net/webhooks/github".to_owned(),
            private_key_pem: TEST_RSA_PKCS1_PEM.to_owned(),
            webhook_secret: "live-manual-secret".to_owned(),
            name: Some("Tachyon CI".to_owned()),
            html_url: Some("https://github.com/apps/tachyon-ci".to_owned()),
        })
        .send()
        .await
        .expect("setup request");
    assert_eq!(setup_resp.status(), StatusCode::OK);
    let raw_setup_body = setup_resp.text().await.expect("raw body");
    assert!(!raw_setup_body.contains("BEGIN RSA PRIVATE KEY"));
    assert!(!raw_setup_body.contains("live-manual-secret"));

    let status: GithubAppStatusResponse = serde_json::from_str(&raw_setup_body).expect("decode status");
    assert!(status.configured);
    assert_eq!(status.app_id, Some(123_456));
    assert_eq!(status.slug.as_deref(), Some("tachyon-ci"));
    assert_eq!(status.configured_via, Some(GithubAppConfiguredVia::Manual));
    assert!(status.has_private_key);
    assert!(status.has_webhook_secret);

    // Verify envelope encryption in SQLite directly: no plaintext secrets stored.
    let (raw_db_secret, raw_db_pem) = server
        .app
        .scope(async || {
            let secret: String = db::query!("SELECT webhook_secret_enc FROM github_apps WHERE singleton_key = 1")
                .scalar::<String>()
                .await
                .expect("query webhook_secret_enc")
                .expect("row exists");
            let pem: String = db::query!("SELECT private_key_pem_enc FROM github_apps WHERE singleton_key = 1")
                .scalar::<String>()
                .await
                .expect("query private_key_pem_enc")
                .expect("row exists");
            (secret, pem)
        })
        .await;
    assert!(!raw_db_secret.contains("live-manual-secret"));
    assert!(!raw_db_pem.contains("BEGIN RSA PRIVATE KEY"));
    assert!(raw_db_secret.contains("\"alg\":\"aes-256-gcm\""));
    assert!(raw_db_secret.contains("\"wrapped_dek\""));
    assert!(raw_db_pem.contains("\"alg\":\"aes-256-gcm\""));

    // Without restarting, Webhook Ingress immediately accepts payloads signed with the new secret.
    let post_hook = server
        .client
        .post(server.webhook_url("/webhooks/github"))
        .header(GITHUB_SIGNATURE_256_HEADER, &sig_before)
        .header("x-github-event", "ping")
        .body(payload.to_vec())
        .send()
        .await
        .expect("post-pairing webhook");
    assert_eq!(post_hook.status(), StatusCode::OK);

    // Wrong signature is rejected with 401.
    let wrong_sig = sign_github_payload(b"wrong-secret", payload).expect("sign");
    let bad_hook = server
        .client
        .post(server.webhook_url("/webhooks/github"))
        .header(GITHUB_SIGNATURE_256_HEADER, &wrong_sig)
        .body(payload.to_vec())
        .send()
        .await
        .expect("wrong sig webhook");
    assert_eq!(bad_hook.status(), StatusCode::UNAUTHORIZED);

    server.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_file(&db_path);
}

#[tokio::test]
async fn manifest_flow_enforces_csrf_state_populates_funnel_webhook_is_idempotent_and_reloads_hmac() {
    let mock_state = Arc::new(MockGitHubState::default());
    let (mock_url, mock_handle) = spawn_mock_github(Arc::clone(&mock_state)).await;

    let (db_url, db_path) = unique_sqlite_url("manifest-flow");
    let server = common::spawn_app_with(TestAppOptions {
        webhook_secret_plaintext: None,
        github_api_base_url: Some(mock_url),
        tailscale_funnel_host: Some("tachyon.tailnet.ts.net".to_owned()),
        database_url: Some(db_url),
        ..TestAppOptions::default()
    })
    .await;

    // Start Manifest flow; Tailscale Funnel webhook URL is auto-populated.
    let start_resp = server
        .client
        .post(server.control_url("/api/v1/github/manifest"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .json(&GithubManifestStartRequest {
            app_name: Some("Tachyon Prod".to_owned()),
            organization: Some("acme-org".to_owned()),
            webhook_url: None,
            redirect_url: None,
        })
        .send()
        .await
        .expect("manifest start");
    assert_eq!(start_resp.status(), StatusCode::OK);
    let started: GithubManifestStartResponse = start_resp.json().await.expect("decode start");
    assert_eq!(started.webhook_url, "https://tachyon.tailnet.ts.net/webhooks/github");
    assert_eq!(
        started.manifest.hook_attributes.url,
        "https://tachyon.tailnet.ts.net/webhooks/github"
    );
    assert_eq!(
        started.manifest.default_events,
        vec!["workflow_job".to_owned(), "workflow_run".to_owned()],
        "GitHub rejects `installation` and `installation_repositories` in manifest default_events"
    );
    assert!(started.action_url.contains(&format!(
        "/organizations/acme-org/settings/apps/new?state={}",
        started.state
    )));
    let expected_form_path = format!("/api/v1/github/manifest/{}/form", started.state);
    assert!(
        started
            .launch_url
            .as_deref()
            .is_some_and(|url| url.ends_with(&expected_form_path)),
        "expected launch_url to end with {expected_form_path}, got {:?}",
        started.launch_url
    );

    // Server-side auto-submitting form renders escaped action_url and manifest JSON with no-store + CSP.
    let form_resp = server
        .client
        .get(server.control_url(&expected_form_path))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .send()
        .await
        .expect("manifest form");
    assert_eq!(form_resp.status(), StatusCode::OK);
    assert_eq!(
        form_resp.headers().get("content-type").and_then(|v| v.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(
        form_resp.headers().get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert!(
        form_resp
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("form-action"))
    );
    let form_html = form_resp.text().await.expect("form html");
    assert!(form_html.contains("id=\"tachyon-manifest-form\""));
    assert!(form_html.contains("method=\"post\""));
    assert!(form_html.contains(&started.action_url));
    assert!(form_html.contains("Tachyon Prod"));

    // Forged state is rejected by the form endpoint as well.
    let bad_form = server
        .client
        .get(server.control_url("/api/v1/github/manifest/forged-state/form"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .send()
        .await
        .expect("bad state form");
    assert_eq!(bad_form.status(), StatusCode::BAD_REQUEST);

    // Tampered/unknown CSRF state is rejected before calling GitHub.
    let bad_state = server
        .client
        .get(server.control_url("/api/v1/github/manifest/callback?code=manifest-code-1&state=forged-state"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .send()
        .await
        .expect("bad state callback");
    assert_eq!(bad_state.status(), StatusCode::BAD_REQUEST);
    assert_eq!(mock_state.manifest_conversions.load(Ordering::SeqCst), 0);

    // Valid callback converts the code once and persists the paired App.
    let cb_url = server.control_url(&format!(
        "/api/v1/github/manifest/callback?code=manifest-code-1&state={}",
        started.state
    ));
    let cb_resp = server
        .client
        .get(&cb_url)
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .send()
        .await
        .expect("manifest callback");
    assert_eq!(cb_resp.status(), StatusCode::OK);
    let paired: GithubAppStatusResponse = cb_resp.json().await.expect("decode paired status");
    assert!(paired.configured);
    assert_eq!(paired.app_id, Some(778_899));
    assert_eq!(paired.slug.as_deref(), Some("tachyon-manifest-app"));
    assert_eq!(paired.configured_via, Some(GithubAppConfiguredVia::Manifest));
    assert_eq!(mock_state.manifest_conversions.load(Ordering::SeqCst), 1);

    // Idempotent replay with the same (code, state) succeeds without calling GitHub again.
    let replay_resp = server
        .client
        .post(server.control_url("/api/v1/github/manifest/callback"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .json(&GithubManifestCallbackRequest {
            code: "manifest-code-1".to_owned(),
            state: started.state.clone(),
        })
        .send()
        .await
        .expect("replay callback");
    assert_eq!(replay_resp.status(), StatusCode::OK);
    assert_eq!(mock_state.manifest_conversions.load(Ordering::SeqCst), 1);

    // Browser Accept: text/html callback replay renders an HTML confirmation page with Install App link.
    let html_cb_resp = server
        .client
        .get(&cb_url)
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .header(
            "accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .send()
        .await
        .expect("html callback");
    assert_eq!(html_cb_resp.status(), StatusCode::OK);
    assert_eq!(
        html_cb_resp.headers().get("content-type").and_then(|v| v.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    let html_cb_body = html_cb_resp.text().await.expect("html callback body");
    assert!(html_cb_body.contains("GitHub App paired"));
    assert!(html_cb_body.contains("https://github.com/apps/tachyon-manifest-app/installations/new"));
    assert_eq!(mock_state.manifest_conversions.load(Ordering::SeqCst), 1);

    // Once consumed, the form helper endpoint refuses to re-render the form (409 Conflict).
    let consumed_form = server
        .client
        .get(server.control_url(&expected_form_path))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .send()
        .await
        .expect("consumed form");
    assert_eq!(consumed_form.status(), StatusCode::CONFLICT);

    // Reusing the consumed state with a different code fails with 409 Conflict.
    let conflict_resp = server
        .client
        .post(server.control_url("/api/v1/github/manifest/callback"))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .json(&GithubManifestCallbackRequest {
            code: "different-code".to_owned(),
            state: started.state.clone(),
        })
        .send()
        .await
        .expect("conflict callback");
    assert_eq!(conflict_resp.status(), StatusCode::CONFLICT);
    assert_eq!(mock_state.manifest_conversions.load(Ordering::SeqCst), 1);

    // Webhook Ingress immediately verifies payloads with the manifest-issued webhook secret.
    let body = br#"{"action":"in_progress"}"#;
    let sig = sign_github_payload(b"manifest-live-webhook-secret", body).expect("sign");
    let hook = server
        .client
        .post(server.webhook_url("/webhooks/github"))
        .header(GITHUB_SIGNATURE_256_HEADER, &sig)
        .header("x-github-event", "ping")
        .body(body.to_vec())
        .send()
        .await
        .expect("webhook");
    assert_eq!(hook.status(), StatusCode::OK);

    server.shutdown().await.expect("shutdown");
    mock_handle.abort();
    let _ = std::fs::remove_file(&db_path);
}

#[laravel::test]
async fn broker_singleflight_attenuation_refresh_ahead_suspension_and_rest_client(
    app: Application,
) -> laravel::Result<()> {
    let expiry = laravel::now().plus(60.minutes()).timestamp().to_string();
    let mock_state = Arc::new(MockGitHubState {
        token_delay_ms: 40,
        token_expiry_iso: Mutex::new(expiry),
        ..MockGitHubState::default()
    });
    let (mock_url, mock_handle) = spawn_mock_github(Arc::clone(&mock_state)).await;

    let encrypter = Encrypter::new([0x55_u8; 32], Cipher::Aes256Cbc).expect("encrypter");
    let client = GitHubClient::new(&mock_url, 2, Duration::from_secs(5)).expect("client");
    let broker = GitHubCredentialBroker::new(
        client,
        Some(encrypter),
        LiveWebhookSecret::new(),
        Duration::from_secs(300),
    );

    // Persist paired App credentials through the manual import action.
    import_manual_credentials(
        &broker,
        GithubAppSetupRequest {
            app_id: 555_001,
            slug: "tachyon-broker-test".to_owned(),
            webhook_url: "https://tachyon.tailnet.ts.net/webhooks/github".to_owned(),
            private_key_pem: TEST_RSA_PKCS1_PEM.to_owned(),
            webhook_secret: "broker-test-secret".to_owned(),
            name: None,
            html_url: None,
        },
    )
    .await
    .expect("import credentials");

    // 1. Singleflight coalescing + least-privilege attenuation.
    let inst_1001 = GitHubInstallationId::new(1001);
    let inst_2002 = GitHubInstallationId::new(2002);
    let repo_501 = GitHubRepoId::new(501);
    let scope = TokenScope::for_repository_permissions(Some(repo_501), [("administration", "write")]);
    let mut handles = Vec::new();
    for _ in 0..8 {
        let b = broker.clone();
        let s = scope.clone();
        handles.push(laravel::task::spawn(
            async move { b.installation_token(inst_1001, s).await },
        ));
    }
    let mut tokens = Vec::new();
    for h in handles {
        tokens.push(h.await.expect("join").expect("token").expose_secret().to_owned());
    }
    assert_eq!(mock_state.token_exchanges.load(Ordering::SeqCst), 1);
    assert!(tokens.iter().all(|t| t == "ghs_inst_1001_seq_1"));

    assert_eq!(
        mock_state.last_token_api_version.lock().await.as_deref(),
        Some("2022-11-28")
    );
    assert_eq!(
        *mock_state.last_token_body.lock().await,
        Some(json!({
            "repository_ids": [501],
            "permissions": { "administration": "write" }
        }))
    );

    // Cache hit before refresh-ahead window does not call GitHub again.
    let cached = broker
        .installation_token(inst_1001, scope.clone())
        .await
        .expect("cached token");
    assert_eq!(cached.expose_secret(), "ghs_inst_1001_seq_1");
    assert_eq!(mock_state.token_exchanges.load(Ordering::SeqCst), 1);

    // 2. Refresh-ahead before expiry (56m elapsed on a 60m token with 5m refresh-ahead).
    app.travel(56.minutes());
    *mock_state.token_expiry_iso.lock().await = laravel::now().plus(60.minutes()).timestamp().to_string();
    let refreshed = broker
        .installation_token(inst_1001, scope.clone())
        .await
        .expect("refreshed token");
    assert_eq!(refreshed.expose_secret(), "ghs_inst_1001_seq_2");
    assert_eq!(mock_state.token_exchanges.load(Ordering::SeqCst), 2);

    // 3. Link-paginated installation listing (suppresses unsafe page-1-only ETag across multiple pages)
    //    plus explicit conditional ETag (304 Not Modified) check.
    let installations = broker.list_installations(None).await.expect("list installations");
    let (inst_list, inst_etag) = match installations {
        ConditionalResponse::Modified { data, etag } => (data, etag),
        ConditionalResponse::NotModified => panic!("expected Modified on first request"),
    };
    assert_eq!(inst_list.len(), 2);
    assert_eq!(inst_list[0].account.login, "acme-org");
    assert_eq!(inst_list[1].account.login, "alice");
    assert_eq!(inst_etag, None);

    let not_modified = broker
        .list_installations(Some("\"inst-v1\""))
        .await
        .expect("conditional installations");
    assert_eq!(not_modified, ConditionalResponse::NotModified);

    // 4. Link-paginated repository listing + conditional ETag.
    let repos = broker
        .list_installation_repositories(inst_1001, None)
        .await
        .expect("list repos");
    let (repo_list, repo_etag) = match repos {
        ConditionalResponse::Modified { data, etag } => (data, etag),
        ConditionalResponse::NotModified => panic!("expected Modified"),
    };
    assert_eq!(repo_list.len(), 2);
    assert_eq!(repo_list[0].full_name, "acme-org/tachyon");
    assert_eq!(repo_list[1].full_name, "acme-org/runner-images");
    assert_eq!(repo_etag, None);

    let repos_not_mod = broker
        .list_installation_repositories(inst_1001, Some("\"repos-v1\""))
        .await
        .expect("conditional repos");
    assert_eq!(repos_not_mod, ConditionalResponse::NotModified);

    // 5. Repo-level JIT ephemeral runner config (`generate-jitconfig`).
    let jit = broker
        .generate_repo_jit_config(
            inst_1001,
            Some(repo_501),
            "acme-org",
            "tachyon",
            &GenerateJitConfigRequest {
                name: "tachyon-slot-0".to_owned(),
                runner_group_id: 1,
                labels: vec!["self-hosted".to_owned(), "linux".to_owned(), "tachyon".to_owned()],
                work_folder: Some("_work".to_owned()),
            },
        )
        .await
        .expect("generate jitconfig");
    assert_eq!(jit.runner.id, 4242);
    assert_eq!(jit.runner.name, "tachyon-slot-0");
    assert_eq!(format!("{:?}", jit.encoded_jit_config), "[REDACTED]");
    assert_eq!(
        jit.encoded_jit_config.expose_secret(),
        "ZXBoZW1lcmFsLWppdC1jb25maWctc2VjcmV0"
    );
    assert_eq!(
        *mock_state.last_jit_body.lock().await,
        Some(json!({
            "name": "tachyon-slot-0",
            "runner_group_id": 1,
            "labels": ["self-hosted", "linux", "tachyon"],
            "work_folder": "_work"
        }))
    );

    // 6. Cancel workflow run (retries 429 Retry-After) + rerun (--failed-only and full).
    broker
        .cancel_workflow_run(inst_1001, Some(repo_501), "acme-org", "tachyon", 9001)
        .await
        .expect("cancel with retry-after backoff");
    assert_eq!(mock_state.cancel_calls.load(Ordering::SeqCst), 2);

    broker
        .rerun_workflow(inst_1001, Some(repo_501), "acme-org", "tachyon", 9001, false)
        .await
        .expect("rerun all");
    broker
        .rerun_workflow(inst_1001, Some(repo_501), "acme-org", "tachyon", 9001, true)
        .await
        .expect("rerun failed only");
    assert_eq!(mock_state.rerun_calls.load(Ordering::SeqCst), 1);
    assert_eq!(mock_state.rerun_failed_calls.load(Ordering::SeqCst), 1);

    // 7. Evict & flag `suspended_at` on 403/404.
    let inst_row = create!(GithubInstallation::factory() {
        github_installation_id: 1001_i64,
        account_login: "acme-org",
        account_type: AccountType::Organization,
    })
    .await?;
    assert!(inst_row.suspended_at.is_none());

    app.travel(60.minutes());
    *mock_state.next_token_status.lock().await = Some(StatusCode::FORBIDDEN);
    let suspended_err = broker
        .installation_token(inst_1001, scope)
        .await
        .expect_err("403 must fail as suspended");
    assert!(matches!(
        suspended_err,
        GitHubError::InstallationSuspended {
            installation_id,
            status: 403
        } if installation_id == inst_1001
    ));

    let reloaded = GithubInstallation::find_or_fail(inst_row.id).await?;
    assert!(reloaded.suspended_at.is_some(), "suspended_at must be flagged on 403");

    // Also verify 404 flags suspended_at on another installation.
    let inst_row_404 = create!(GithubInstallation::factory() {
        github_installation_id: 2002_i64,
        account_login: "removed-org",
        account_type: AccountType::Organization,
    })
    .await?;
    *mock_state.next_token_status.lock().await = Some(StatusCode::NOT_FOUND);
    let err_404 = broker
        .installation_token(inst_2002, TokenScope::default())
        .await
        .expect_err("404 must fail as suspended");
    assert!(matches!(
        err_404,
        GitHubError::InstallationSuspended {
            installation_id,
            status: 404
        } if installation_id == inst_2002
    ));
    let reloaded_404 = GithubInstallation::find_or_fail(inst_row_404.id).await?;
    assert!(
        reloaded_404.suspended_at.is_some(),
        "suspended_at must be flagged on 404"
    );

    // Recovering installation clears suspended_at on a subsequent successful exchange.
    *mock_state.next_token_status.lock().await = None;
    *mock_state.token_expiry_iso.lock().await = laravel::now().plus(60.minutes()).timestamp().to_string();
    let recovered = broker
        .installation_token(inst_2002, TokenScope::default())
        .await
        .expect("recovered installation token");
    assert!(recovered.expose_secret().starts_with("ghs_inst_2002_"));
    let reloaded_recovered = GithubInstallation::find_or_fail(inst_row_404.id).await?;
    assert!(
        reloaded_recovered.suspended_at.is_none(),
        "suspended_at must clear when token exchange recovers"
    );

    mock_handle.abort();
    Ok(())
}
