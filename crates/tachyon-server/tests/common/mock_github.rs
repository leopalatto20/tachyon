//! Minimal stateful GitHub REST mock: installation tokens plus `ETag`-revalidated installation and
//! repository listings.
#![allow(clippy::expect_used, clippy::unwrap_used, dead_code)]

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use http::{HeaderMap, HeaderValue, StatusCode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

#[derive(Default)]
pub struct MockGitHubState {
    pub installations: Mutex<Vec<Value>>,
    pub repositories: Mutex<HashMap<i64, Vec<Value>>>,
    pub token_exchanges: AtomicUsize,
    pub installation_lists: AtomicUsize,
    pub installation_not_modified: AtomicUsize,
    pub repository_lists: AtomicUsize,
    pub repository_not_modified: AtomicUsize,
    pub jit_configs_minted: AtomicUsize,
}

impl MockGitHubState {
    pub fn set_installations(&self, installations: Vec<Value>) {
        *self.installations.lock().unwrap() = installations;
    }

    pub fn set_repositories(&self, installation_id: i64, repositories: Vec<Value>) {
        self.repositories.lock().unwrap().insert(installation_id, repositories);
    }
}

pub struct MockGitHub {
    pub base_url: String,
    pub state: Arc<MockGitHubState>,
    handle: JoinHandle<()>,
}

impl Drop for MockGitHub {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[must_use]
pub fn installation_json(id: i64, login: &str) -> Value {
    json!({
        "id": id,
        "account": { "id": id * 10, "login": login, "type": "Organization" },
        "app_slug": "tachyon-test",
        "access_tokens_url": format!("https://api.github.com/app/installations/{id}/access_tokens"),
        "permissions": { "actions": "write", "administration": "write" },
        "suspended_at": null
    })
}

#[must_use]
pub fn repository_json(id: i64, owner: &str, name: &str, private: bool) -> Value {
    json!({
        "id": id,
        "name": name,
        "full_name": format!("{owner}/{name}"),
        "owner": { "login": owner },
        "private": private,
        "default_branch": "main"
    })
}

pub async fn spawn_mock_github() -> MockGitHub {
    let state = Arc::new(MockGitHubState::default());
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .expect("bind mock github");
    let base_url = format!("http://{}", listener.local_addr().expect("mock addr"));

    let router = Router::new()
        .route("/app/installations/{installation_id}/access_tokens", post(issue_token))
        .route("/app/installations", get(list_installations))
        .route("/installation/repositories", get(list_repositories))
        .route(
            "/repos/{owner}/{repo}/actions/runners/generate-jitconfig",
            post(generate_jit_config),
        )
        .with_state(Arc::clone(&state));

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    MockGitHub {
        base_url,
        state,
        handle,
    }
}

async fn issue_token(State(state): State<Arc<MockGitHubState>>, Path(installation_id): Path<i64>) -> Response {
    let seq = state.token_exchanges.fetch_add(1, Ordering::SeqCst) + 1;
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let expires_at = laravel::time::Timestamp::from_second(i64::try_from(now_secs).unwrap() + 3600)
        .expect("expiry")
        .to_string();
    (
        StatusCode::CREATED,
        Json(json!({
            "token": format!("ghs_inst_{installation_id}_seq_{seq}"),
            "expires_at": expires_at,
            "permissions": { "actions": "write" },
            "repository_selection": "selected"
        })),
    )
        .into_response()
}

async fn list_installations(State(state): State<Arc<MockGitHubState>>, headers: HeaderMap) -> Response {
    state.installation_lists.fetch_add(1, Ordering::SeqCst);
    let body = Value::Array(state.installations.lock().unwrap().clone());
    conditional(&headers, body, &state.installation_not_modified)
}

async fn list_repositories(State(state): State<Arc<MockGitHubState>>, headers: HeaderMap) -> Response {
    state.repository_lists.fetch_add(1, Ordering::SeqCst);
    let installation_id = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer ghs_inst_"))
        .and_then(|rest| rest.split('_').next())
        .and_then(|id| id.parse::<i64>().ok())
        .expect("installation token bearer");
    let repositories = state
        .repositories
        .lock()
        .unwrap()
        .get(&installation_id)
        .cloned()
        .unwrap_or_default();
    let body = json!({ "total_count": repositories.len(), "repositories": repositories });
    conditional(&headers, body, &state.repository_not_modified)
}

fn conditional(headers: &HeaderMap, body: Value, not_modified: &AtomicUsize) -> Response {
    let etag = format!("\"{}\"", hex::encode(Sha256::digest(body.to_string().as_bytes())));
    if headers.get("if-none-match").and_then(|value| value.to_str().ok()) == Some(etag.as_str()) {
        not_modified.fetch_add(1, Ordering::SeqCst);
        return StatusCode::NOT_MODIFIED.into_response();
    }

    let mut response_headers = HeaderMap::new();
    response_headers.insert("etag", HeaderValue::from_str(&etag).expect("etag header"));
    (StatusCode::OK, response_headers, Json(body)).into_response()
}

async fn generate_jit_config(
    State(state): State<Arc<MockGitHubState>>,
    Path((owner, repo)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    let seq = state.jit_configs_minted.fetch_add(1, Ordering::SeqCst) + 1;
    let runner_name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("tachyon-runner")
        .to_owned();
    (
        StatusCode::CREATED,
        Json(json!({
            "runner": {
                "id": 9000 + seq as i64,
                "name": runner_name,
                "os": "linux",
                "status": "offline",
                "busy": false
            },
            "encoded_jit_config": format!("jit-{owner}-{repo}-{seq}")
        })),
    )
        .into_response()
}
