#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::sync::atomic::Ordering;

use app::http::middleware::TAILSCALE_USER_LOGIN_HEADER;
use app::models::{GithubInstallation, Repository, WorkflowJob, WorkflowJobStatus};
use laravel::db;
use laravel::model::{create, update};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tachyon_shared::{ApiErrorCode, ApiErrorResponse, AvailableRepositoryResponse, RepositoryResponse};

use crate::common::mock_github::{MockGitHub, installation_json, repository_json, spawn_mock_github};
use crate::common::{TestApp, TestAppOptions, pair_github_app, spawn_app_with, unique_sqlite_url};

const LOGIN: &str = "alice@example.com";

async fn spawn_paired(label: &str) -> (TestApp, MockGitHub, std::path::PathBuf) {
    let mock = spawn_mock_github().await;
    mock.state.set_installations(vec![installation_json(1001, "acme-org")]);
    mock.state.set_repositories(
        1001,
        vec![
            repository_json(501, "acme-org", "tachyon", true),
            repository_json(502, "acme-org", "runner-images", false),
        ],
    );

    let (db_url, db_path) = unique_sqlite_url(label);
    let server = spawn_app_with(TestAppOptions {
        github_api_base_url: Some(mock.base_url.clone()),
        database_url: Some(db_url),
        ..TestAppOptions::default()
    })
    .await;
    pair_github_app(&server, "repos-webhook-secret").await;

    (server, mock, db_path)
}

async fn call(server: &TestApp, method: Method, path: &str, body: Option<Value>) -> (StatusCode, String) {
    let mut request = server
        .client
        .request(method, server.control_url(path))
        .header(TAILSCALE_USER_LOGIN_HEADER, LOGIN);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.expect("control plane request");
    let status = response.status();
    (status, response.text().await.expect("response body"))
}

async fn call_raw(server: &TestApp, method: Method, path: &str, raw: &'static str) -> (StatusCode, String) {
    let response = server
        .client
        .request(method, server.control_url(path))
        .header(TAILSCALE_USER_LOGIN_HEADER, LOGIN)
        .header("content-type", "application/merge-patch+json")
        .body(raw)
        .send()
        .await
        .expect("control plane request");
    let status = response.status();
    (status, response.text().await.expect("response body"))
}

fn error_code(body: &str) -> ApiErrorCode {
    serde_json::from_str::<ApiErrorResponse>(body)
        .expect("ApiErrorResponse")
        .code
}

#[tokio::test]
async fn available_sync_reconciles_installations_with_etag_revalidation() {
    let (server, mock, db_path) = spawn_paired("repos-available").await;

    // A previously known installation that GitHub no longer lists, with a registered repo and history.
    let stale_repo_id = server
        .app
        .scope(async || {
            let stale = create!(GithubInstallation::factory() {
                github_installation_id: 3003_i64,
                account_login: "gone-org",
            })
            .await
            .unwrap();
            let repo = create!(Repository::factory() {
                github_installation: &stale,
                github_repo_id: 9_001_i64,
            })
            .await
            .unwrap();
            WorkflowJob::factory()
                .completed()
                .create()
                .repository(&repo)
                .await
                .unwrap();
            repo.id
        })
        .await;

    let (status, body) = call(&server, Method::GET, "/api/v1/repos?available=true", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let available: Vec<AvailableRepositoryResponse> = serde_json::from_str(&body).unwrap();
    let names: Vec<&str> = available.iter().map(|repo| repo.full_name.as_str()).collect();
    assert_eq!(names, vec!["acme-org/runner-images", "acme-org/tachyon"]);
    assert!(
        available
            .iter()
            .all(|repo| !repo.registered && repo.github_installation_id == 1001)
    );
    assert!(
        available
            .iter()
            .any(|repo| repo.github_repo_id == 501 && repo.is_private)
    );

    server
        .app
        .scope(async || {
            let synced = GithubInstallation::query()
                .filter(GithubInstallation::github_installation_id.eq(1001_i64))
                .first()
                .await
                .unwrap()
                .expect("installation 1001 upserted");
            assert_eq!(synced.account_login, "acme-org");
            assert!(synced.suspended_at.is_none());

            let stale = GithubInstallation::query()
                .filter(GithubInstallation::github_installation_id.eq(3003_i64))
                .first()
                .await
                .unwrap()
                .expect("stale installation kept");
            assert!(
                stale.suspended_at.is_some(),
                "vanished installation must be soft-suspended"
            );

            let stale_repo = Repository::find_or_fail(stale_repo_id).await.unwrap();
            assert!(
                !stale_repo.enabled,
                "repositories of a vanished installation are disabled"
            );
            let history = WorkflowJob::query()
                .filter(WorkflowJob::repository_id.eq(stale_repo_id))
                .count()
                .await
                .unwrap();
            assert_eq!(history, 1, "job history survives soft-suspension");
        })
        .await;

    // Second sync revalidates with If-None-Match and replays the cached snapshots.
    let (status, body) = call(&server, Method::GET, "/api/v1/repos?available=true", None).await;
    assert_eq!(status, StatusCode::OK);
    let again: Vec<AvailableRepositoryResponse> = serde_json::from_str(&body).unwrap();
    assert_eq!(again, available);
    assert_eq!(mock.state.installation_not_modified.load(Ordering::SeqCst), 1);
    assert_eq!(mock.state.repository_not_modified.load(Ordering::SeqCst), 1);

    // A rename on GitHub refreshes the registered repository's metadata on the next sync.
    let (status, _) = call(
        &server,
        Method::POST,
        "/api/v1/repos",
        Some(json!({ "github_repo_id": 502 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    mock.state.set_repositories(
        1001,
        vec![
            repository_json(501, "acme-org", "tachyon", true),
            repository_json(502, "acme-org", "runner-images-v2", false),
        ],
    );
    let (_, body) = call(&server, Method::GET, "/api/v1/repos?available=true", None).await;
    let renamed: Vec<AvailableRepositoryResponse> = serde_json::from_str(&body).unwrap();
    let entry = renamed.iter().find(|repo| repo.github_repo_id == 502).unwrap();
    assert_eq!(entry.full_name, "acme-org/runner-images-v2");
    assert!(entry.registered);
    assert_eq!(entry.enabled, Some(true));

    let (_, body) = call(&server, Method::GET, "/api/v1/repos", None).await;
    let registered: Vec<RepositoryResponse> = serde_json::from_str(&body).unwrap();
    let refreshed = registered.iter().find(|repo| repo.github_repo_id == 502).unwrap();
    assert_eq!(refreshed.full_name, "acme-org/runner-images-v2");
    assert_eq!(refreshed.name, "runner-images-v2");

    // A registered repo no longer reachable through its installation is disabled on the next sync.
    mock.state
        .set_repositories(1001, vec![repository_json(501, "acme-org", "tachyon", true)]);
    let (status, body) = call(&server, Method::GET, "/api/v1/repos?available=true", None).await;
    assert_eq!(status, StatusCode::OK);
    let remaining: Vec<AvailableRepositoryResponse> = serde_json::from_str(&body).unwrap();
    assert!(remaining.iter().all(|repo| repo.github_repo_id != 502));
    let (_, body) = call(&server, Method::GET, "/api/v1/repos", None).await;
    let registered: Vec<RepositoryResponse> = serde_json::from_str(&body).unwrap();
    let dropped = registered.iter().find(|repo| repo.github_repo_id == 502).unwrap();
    assert!(!dropped.enabled, "repo removed from the installation must be disabled");

    server.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_file(&db_path);
}

#[tokio::test]
async fn available_sync_without_paired_app_is_a_conflict() {
    let (db_url, db_path) = unique_sqlite_url("repos-unpaired");
    let server = spawn_app_with(TestAppOptions {
        database_url: Some(db_url),
        ..TestAppOptions::default()
    })
    .await;

    let (status, body) = call(&server, Method::GET, "/api/v1/repos?available=true", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(error_code(&body), ApiErrorCode::Conflict);

    let (status, body) = call(&server, Method::GET, "/api/v1/repos", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "[]");

    server.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_file(&db_path);
}

#[tokio::test]
async fn register_patch_pause_resume_and_remove_repository() {
    let (server, _mock, db_path) = spawn_paired("repos-lifecycle").await;

    // Validation errors.
    for (payload, expected) in [
        (json!({}), StatusCode::UNPROCESSABLE_ENTITY),
        (
            json!({ "full_name": "acme-org/tachyon", "max_concurrency": 0 }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "full_name": "acme-org/tachyon", "timeout_seconds": 5 }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "full_name": "acme-org/tachyon", "labels": ["  "] }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "full_name": "acme-org/tachyon", "extra_env": { "GITHUB_TOKEN": "x" } }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "full_name": "acme-org/tachyon", "extra_env": { "1BAD": "x" } }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "full_name": "someone-else/private" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "full_name": "acme-org/tachyon", "enabled": false }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, body) = call(&server, Method::POST, "/api/v1/repos", Some(payload.clone())).await;
        assert_eq!(status, expected, "payload {payload} -> {body}");
        assert_eq!(error_code(&body), ApiErrorCode::InvalidRequest);
    }
    let (status, _) = call_raw(&server, Method::POST, "/api/v1/repos", "{not json").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Register by case-insensitive full_name with validated defaults and write-only extra_env.
    let (status, body) = call(
        &server,
        Method::POST,
        "/api/v1/repos",
        Some(json!({
            "full_name": "ACME-ORG/Tachyon",
            "labels": ["gpu", " GPU ", "linux"],
            "max_concurrency": 3,
            "docker_enabled": true,
            "timeout_seconds": 7200,
            "extra_env": { "API_TOKEN": "s3cr3t-value", "REGION": "eu-west-1" }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(
        !body.contains("s3cr3t-value"),
        "extra_env values must never be returned"
    );
    let repo: RepositoryResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(repo.full_name, "acme-org/tachyon");
    assert_eq!(repo.github_repo_id, 501);
    assert_eq!(
        repo.github_installation_id, 1001,
        "GitHub's installation id, not the local row id"
    );
    assert_eq!(repo.labels, vec!["gpu", "linux"]);
    assert_eq!(repo.max_concurrency, 3);
    assert_eq!(repo.timeout_seconds, 7200);
    assert!(repo.docker_enabled && repo.enabled && repo.is_private);
    assert_eq!(repo.extra_env_keys, vec!["API_TOKEN", "REGION"]);

    let raw_env: String = server
        .app
        .scope(async || {
            let id = repo.id;
            db::query!("SELECT extra_env_enc FROM repositories WHERE id = {id}")
                .scalar::<String>()
                .await
                .unwrap()
                .unwrap()
        })
        .await;
    assert!(!raw_env.contains("s3cr3t-value"), "extra_env must be encrypted at rest");

    // Registering again (by id this time) conflicts.
    let (status, body) = call(
        &server,
        Method::POST,
        "/api/v1/repos",
        Some(json!({ "github_repo_id": 501 })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error_code(&body), ApiErrorCode::Conflict);

    // Defaults apply when only the identity is given.
    let (status, body) = call(
        &server,
        Method::POST,
        "/api/v1/repos",
        Some(json!({ "github_repo_id": 502 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let defaults: RepositoryResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(defaults.max_concurrency, 2);
    assert_eq!(defaults.timeout_seconds, 3600);
    assert!(defaults.labels.is_empty() && defaults.extra_env_keys.is_empty() && !defaults.docker_enabled);

    let (status, body) = call(&server, Method::GET, "/api/v1/repos", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.contains("s3cr3t-value"));
    let listed: Vec<RepositoryResponse> = serde_json::from_str(&body).unwrap();
    assert_eq!(listed.len(), 2);

    // RFC 7396 merge patch: omitted keys preserved, string sets, null deletes.
    let path = format!("/api/v1/repos/{}", repo.id);
    let (status, body) = call(
        &server,
        Method::PATCH,
        &path,
        Some(json!({ "max_concurrency": 5, "extra_env": { "REGION": null, "NEW_KEY": "fresh" } })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let patched: RepositoryResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(patched.max_concurrency, 5);
    assert_eq!(patched.labels, vec!["gpu", "linux"], "omitted fields are preserved");
    assert_eq!(patched.extra_env_keys, vec!["API_TOKEN", "NEW_KEY"]);
    assert!(!body.contains("fresh"));

    let decrypted = server
        .app
        .scope(async || {
            let model = Repository::find_or_fail(repo.id).await.unwrap();
            model.extra_env_enc.map(|env| (*env).clone()).unwrap_or_default()
        })
        .await;
    assert_eq!(decrypted.get("API_TOKEN").map(String::as_str), Some("s3cr3t-value"));
    assert_eq!(decrypted.get("NEW_KEY").map(String::as_str), Some("fresh"));
    assert!(!decrypted.contains_key("REGION"));

    let (status, body) = call(
        &server,
        Method::PATCH,
        &path,
        Some(json!({ "extra_env": null, "labels": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cleared: RepositoryResponse = serde_json::from_str(&body).unwrap();
    assert!(cleared.extra_env_keys.is_empty() && cleared.labels.is_empty());

    for (patch, expected) in [
        (json!({ "max_concurrency": 0 }), StatusCode::UNPROCESSABLE_ENTITY),
        (json!({ "max_concurrency": null }), StatusCode::UNPROCESSABLE_ENTITY),
        (json!({ "enabled": false }), StatusCode::UNPROCESSABLE_ENTITY),
        (json!({ "github_repo_id": 1 }), StatusCode::UNPROCESSABLE_ENTITY),
        (
            json!({ "extra_env": { "OK_KEY": 42 } }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (json!(["not", "an", "object"]), StatusCode::BAD_REQUEST),
    ] {
        let (status, body) = call(&server, Method::PATCH, &path, Some(patch.clone())).await;
        assert_eq!(status, expected, "patch {patch} -> {body}");
    }
    let (status, _) = call(&server, Method::PATCH, "/api/v1/repos/999999", Some(json!({}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Pause and resume keep configuration.
    let (status, body) = call(&server, Method::POST, &format!("{path}/pause"), None).await;
    assert_eq!(status, StatusCode::OK);
    let paused: RepositoryResponse = serde_json::from_str(&body).unwrap();
    assert!(!paused.enabled);
    assert_eq!(paused.max_concurrency, 5);

    let (status, body) = call(&server, Method::POST, &format!("{path}/resume"), None).await;
    assert_eq!(status, StatusCode::OK);
    let resumed: RepositoryResponse = serde_json::from_str(&body).unwrap();
    assert!(resumed.enabled);

    // Removal refuses while a job is active, then cascades once it has finished.
    let job_id = server
        .app
        .scope(async || {
            let model = Repository::find_or_fail(repo.id).await.unwrap();
            create!(WorkflowJob::factory() { repository: &model }).await.unwrap().id
        })
        .await;
    let (status, body) = call(&server, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(error_code(&body), ApiErrorCode::Conflict);

    server
        .app
        .scope(async || {
            let mut job = WorkflowJob::find_or_fail(job_id).await.unwrap();
            update!(job {
                status: WorkflowJobStatus::Completed
            })
            .await
            .unwrap();
        })
        .await;
    let (status, _) = call(&server, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(&server, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (_, body) = call(&server, Method::GET, "/api/v1/repos", None).await;
    let remaining: Vec<RepositoryResponse> = serde_json::from_str(&body).unwrap();
    assert_eq!(
        remaining.iter().map(|r| r.github_repo_id).collect::<Vec<_>>(),
        vec![502]
    );

    server.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_file(&db_path);
}
