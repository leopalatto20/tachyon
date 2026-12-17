#![allow(clippy::expect_used, clippy::unwrap_used)]

use app::actions::job_events::{PendingJobEvent, record_dedup_job_event};
use app::http::middleware::TAILSCALE_USER_LOGIN_HEADER;
use app::models::{GithubInstallation, Repository, WorkflowJob, WorkflowJobConclusion, WorkflowJobStatus};
use app::services::JobEventNotification;
use app::support::write_transaction;
use laravel::model::{create, update};
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tachyon_shared::{JobConclusion, RunListResponse, RunLookupResponse, RunStatus};

use crate::common::mock_github::{MockGitHub, installation_json, repository_json, spawn_mock_github};
use crate::common::{TestApp, TestAppOptions, pair_github_app, spawn_app_with, unique_sqlite_url};

const LOGIN: &str = "alice@example.com";
const REPO: &str = "acme-org/tachyon";

struct Harness {
    server: TestApp,
    mock: MockGitHub,
    repository: Repository,
    db_path: std::path::PathBuf,
}

impl Harness {
    async fn start(label: &str) -> Self {
        Self::start_with(label, TestAppOptions::default()).await
    }

    async fn start_with(label: &str, options: TestAppOptions) -> Self {
        let mock = spawn_mock_github().await;
        mock.state.set_installations(vec![installation_json(1001, "acme-org")]);
        mock.state
            .set_repositories(1001, vec![repository_json(501, "acme-org", "tachyon", true)]);

        let (db_url, db_path) = unique_sqlite_url(label);
        let server = spawn_app_with(TestAppOptions {
            github_api_base_url: Some(mock.base_url.clone()),
            database_url: Some(db_url),
            ..options
        })
        .await;
        pair_github_app(&server, "control-plane-webhook-secret").await;

        let repository = server
            .app
            .scope(async || {
                let installation = create!(GithubInstallation::factory() {
                    github_installation_id: 1001_i64,
                    account_login: "acme-org",
                })
                .await
                .unwrap();
                create!(Repository::factory() {
                    github_installation: &installation,
                    github_repo_id: 501_i64,
                    owner: "acme-org",
                    name: "tachyon",
                    full_name: REPO,
                })
                .await
                .unwrap()
            })
            .await;

        Self {
            server,
            mock,
            repository,
            db_path,
        }
    }

    async fn job(&self, spec: JobSpec<'_>) -> WorkflowJob {
        let repository = self.repository.clone();
        self.server
            .app
            .scope(async move || {
                let mut job = create!(WorkflowJob::factory() {
                    repository: &repository,
                    github_run_id: spec.run_id,
                    run_attempt: spec.attempt,
                    job_name: spec.name,
                    head_sha: Some(spec.sha.to_owned()),
                    head_branch: Some(spec.branch.to_owned()),
                })
                .await
                .unwrap();
                update!(job {
                    status: spec.status,
                    conclusion: spec.conclusion,
                    started_at: (spec.status != WorkflowJobStatus::Queued).then(|| laravel::now().timestamp()),
                    completed_at: spec.status.is_terminal().then(|| laravel::now().timestamp()),
                })
                .await
                .unwrap();
                job
            })
            .await
    }

    /// Commit one projected event without broadcasting it.
    async fn commit_event(&self, job_id: i64, event: PendingJobEvent) -> JobEventNotification {
        self.server
            .app
            .scope(async move || {
                write_transaction(async move |_| record_dedup_job_event(job_id, event).await)
                    .await
                    .unwrap()
                    .expect("event inserted")
            })
            .await
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, String) {
        call(&self.server, method, path, body).await
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> T {
        let (status, body) = self.call(Method::GET, path, None).await;
        assert_eq!(status, StatusCode::OK, "GET {path}: {body}");
        serde_json::from_str(&body)
            .map_err(|err| format!("decode {path}: {err}: {body}"))
            .unwrap()
    }

    async fn finish(self) {
        self.server.shutdown().await.expect("shutdown");
        drop(self.mock);
        let _ = std::fs::remove_file(self.db_path);
    }
}

#[derive(Clone, Copy)]
struct JobSpec<'a> {
    run_id: i64,
    attempt: i32,
    name: &'a str,
    sha: &'a str,
    branch: &'a str,
    status: WorkflowJobStatus,
    conclusion: Option<WorkflowJobConclusion>,
}

impl<'a> JobSpec<'a> {
    const fn new(run_id: i64, name: &'a str) -> Self {
        Self {
            run_id,
            attempt: 1,
            name,
            sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            branch: "main",
            status: WorkflowJobStatus::Queued,
            conclusion: None,
        }
    }

    const fn sha(mut self, sha: &'a str) -> Self {
        self.sha = sha;
        self
    }

    const fn branch(mut self, branch: &'a str) -> Self {
        self.branch = branch;
        self
    }

    const fn attempt(mut self, attempt: i32) -> Self {
        self.attempt = attempt;
        self
    }

    const fn running(mut self) -> Self {
        self.status = WorkflowJobStatus::InProgress;
        self
    }

    const fn concluded(mut self, conclusion: WorkflowJobConclusion) -> Self {
        self.status = WorkflowJobStatus::Completed;
        self.conclusion = Some(conclusion);
        self
    }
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

/// Start a poll in the background and give it time to subscribe and block on the broadcast channel.
fn step_failed(number: i64, tail: &[&str]) -> PendingJobEvent {
    PendingJobEvent::step_failed(
        number,
        "Run tests",
        "failure",
        tail.iter().map(|line| (*line).to_owned()).collect(),
        laravel::time::Timestamp::now(),
    )
}

#[tokio::test]
async fn runs_list_is_keyset_paginated_and_stable_under_inserts() {
    let harness = Harness::start("runs-keyset").await;
    for run_id in 8001..=8005 {
        harness
            .job(JobSpec::new(run_id, "build").concluded(WorkflowJobConclusion::Success))
            .await;
        harness.job(JobSpec::new(run_id, "test").running()).await;
    }

    let first: RunListResponse = harness.get(&format!("/api/v1/runs?repo={REPO}&limit=2")).await;
    let ids: Vec<i64> = first.runs.iter().map(|run| run.run_id).collect();
    assert_eq!(ids, vec![8005, 8004]);
    assert!(first.runs.iter().all(|run| run.status == RunStatus::InProgress));
    assert_eq!(first.runs[0].jobs.total, 2);
    let cursor = first.next_cursor.clone().expect("more pages");

    // A newer run arriving between page requests must not shift older pages.
    harness.job(JobSpec::new(8006, "build")).await;

    let second: RunListResponse = harness
        .get(&format!("/api/v1/runs?repo={REPO}&limit=2&cursor={cursor}"))
        .await;
    let ids: Vec<i64> = second.runs.iter().map(|run| run.run_id).collect();
    assert_eq!(ids, vec![8003, 8002]);

    let third: RunListResponse = harness
        .get(&format!(
            "/api/v1/runs?repo={REPO}&limit=2&cursor={}",
            second.next_cursor.expect("third page")
        ))
        .await;
    let ids: Vec<i64> = third.runs.iter().map(|run| run.run_id).collect();
    assert_eq!(ids, vec![8001]);
    assert!(third.next_cursor.is_none());

    let latest: RunListResponse = harness.get("/api/v1/runs?limit=1").await;
    assert_eq!(latest.runs[0].run_id, 8006);
    assert_eq!(latest.runs[0].status, RunStatus::Queued);

    let (status, _) = harness.call(Method::GET, "/api/v1/runs?cursor=bogus", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    harness.finish().await;
}

#[tokio::test]
async fn run_lookup_resolves_latest_attempt_with_error_tails() {
    let harness = Harness::start("runs-lookup").await;
    let sha = "cccccccccccccccccccccccccccccccccccccccc";
    harness
        .job(
            JobSpec::new(9001, "test")
                .sha(sha)
                .branch("feature")
                .concluded(WorkflowJobConclusion::Failure),
        )
        .await;
    let retried = harness
        .job(
            JobSpec::new(9001, "test")
                .sha(sha)
                .branch("feature")
                .attempt(2)
                .concluded(WorkflowJobConclusion::Failure),
        )
        .await;
    harness
        .job(
            JobSpec::new(9001, "lint")
                .sha(sha)
                .branch("feature")
                .attempt(2)
                .concluded(WorkflowJobConclusion::Success),
        )
        .await;
    harness
        .commit_event(retried.id, step_failed(3, &["assertion failed", "left: 1"]))
        .await;

    let by_sha: RunLookupResponse = harness.get(&format!("/api/v1/runs/lookup?repo={REPO}&sha={sha}")).await;
    assert_eq!(by_sha.run.run_id, 9001);
    assert_eq!(by_sha.run.run_attempt, 2);
    assert_eq!(by_sha.run.status, RunStatus::Completed);
    assert_eq!(by_sha.run.conclusion, Some(JobConclusion::Failure));
    assert_eq!(by_sha.run.jobs.total, 2);
    let failed_job = by_sha
        .jobs
        .iter()
        .find(|job| job.id == retried.id)
        .expect("retried job");
    assert_eq!(failed_job.failed_steps.len(), 1);
    assert_eq!(failed_job.failed_steps[0].number, 3);
    assert_eq!(
        failed_job.failed_steps[0].error_tail,
        vec!["assertion failed".to_owned(), "left: 1".to_owned()]
    );

    let by_branch: RunLookupResponse = harness
        .get(&format!(
            "/api/v1/runs/lookup?repo={}&branch=feature",
            harness.repository.id
        ))
        .await;
    assert_eq!(by_branch.run.run_attempt, 2);

    let by_run: RunLookupResponse = harness
        .get(&format!("/api/v1/runs/lookup?repo={REPO}&run_id=9001"))
        .await;
    assert_eq!(by_run.run, by_sha.run);

    let (status, _) = harness
        .call(Method::GET, &format!("/api/v1/runs/lookup?repo={REPO}&run_id=1"), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    harness.finish().await;
}
