#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::{Duration, Instant};

use app::actions::job_events::{PendingJobEvent, record_dedup_job_event};
use app::http::middleware::TAILSCALE_USER_LOGIN_HEADER;
use app::jobs::RunJobWorkflow;
use app::models::{
    GithubInstallation, JobEvent, JobEventLevel, JobEventType, Repository, RunnerNode, RunnerNodeStatus, RunnerSlot,
    RunnerSlotStatus, WorkflowJob, WorkflowJobConclusion, WorkflowJobStatus,
};
use app::services::cache::{CacheService, JobScope, ReserveOutcome};
use app::services::{
    DaemonRuntime, JobCancellationRegistry, JobEventBroadcaster, JobEventNotification, SlotReleaseNotifier,
    WorkerPoolConfig, run_embedded_worker_pool,
};
use app::support::write_transaction;
use laravel::db;
use laravel::model::{create, update};
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tachyon_shared::{
    CancelOutcome, HostAdmissionResponse, HostStatusResponse, JobCancelResponse, JobConclusion, JobEventKind,
    JobStatus, NodeStatus, PollOutcome, PollResponse, RerunOutcome, RunListResponse, RunLookupResponse,
    RunRerunResponse, RunStatus,
};
use tokio_util::task::TaskTracker;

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

    async fn reload(&self, job_id: i64) -> WorkflowJob {
        self.server
            .app
            .scope(async || WorkflowJob::find_or_fail(job_id).await.unwrap())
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

    async fn max_event_id(&self) -> i64 {
        self.server
            .app
            .scope(async || {
                JobEvent::query()
                    .order_by(JobEvent::id.desc())
                    .first()
                    .await
                    .unwrap()
                    .map_or(0, |event| event.id)
            })
            .await
    }

    async fn events(&self) -> JobEventBroadcaster {
        (*self.server.app.resolve::<JobEventBroadcaster>().await).clone()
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

    async fn post<T: DeserializeOwned>(&self, path: &str, body: Option<Value>) -> T {
        let (status, text) = self.call(Method::POST, path, body).await;
        assert_eq!(status, StatusCode::OK, "POST {path}: {text}");
        serde_json::from_str(&text)
            .map_err(|err| format!("decode {path}: {err}: {text}"))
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
async fn spawn_poll(server: &TestApp, query: String) -> tokio::task::JoinHandle<(PollResponse, Instant)> {
    let client = server.client.clone();
    let url = server.control_url(&format!("/api/v1/poll?{query}"));
    let handle = tokio::spawn(async move {
        let response = client
            .get(url)
            .header(TAILSCALE_USER_LOGIN_HEADER, LOGIN)
            .send()
            .await
            .expect("poll request");
        assert_eq!(response.status(), StatusCode::OK);
        let body: PollResponse = response.json().await.expect("poll body");
        (body, Instant::now())
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!handle.is_finished(), "poll must block while nothing changed");
    handle
}

fn step_failed(number: i64, tail: &[&str]) -> PendingJobEvent {
    PendingJobEvent::step_failed(
        number,
        "Run tests",
        "failure",
        tail.iter().map(|line| (*line).to_owned()).collect(),
        laravel::time::Timestamp::now(),
    )
}

fn unrelated_notification(sequence: i64) -> JobEventNotification {
    JobEventNotification {
        workflow_job_id: 999_999,
        sequence,
        event_type: JobEventType::LogChunk,
        level: JobEventLevel::Debug,
        message: "noise".to_owned(),
        payload: json!({}),
        occurred_at: laravel::time::Timestamp::now(),
        dedup_key: None,
    }
}

#[tokio::test]
async fn poll_wakes_instantly_on_committed_event_after_subscribing() {
    let harness = Harness::start("poll-wakeup").await;
    let job = harness.job(JobSpec::new(7001, "build").running()).await;
    let since = harness.max_event_id().await;

    let poll = spawn_poll(
        &harness.server,
        format!("repo={REPO}&run_id=7001&since={since}&wait=30"),
    )
    .await;

    let notification = harness.commit_event(job.id, step_failed(1, &["boom"])).await;
    let published_at = Instant::now();
    harness.events().await.publish(notification);

    let (body, returned_at) = tokio::time::timeout(Duration::from_secs(5), poll)
        .await
        .expect("poll must return promptly")
        .unwrap();
    assert!(
        returned_at.duration_since(published_at) < Duration::from_secs(1),
        "poll should wake on the broadcast, not wait out the deadline"
    );
    assert!(!body.timed_out && !body.done && !body.failed);
    assert_eq!(body.events.len(), 1);
    let event = &body.events[0];
    assert_eq!(event.kind, JobEventKind::StepFailed);
    assert_eq!(event.job_id, job.id);
    assert_eq!(event.run_id, 7001);
    assert_eq!(event.step_number, Some(1));
    assert_eq!(event.error_tail, vec!["boom".to_owned()]);
    assert_eq!(body.cursor, event.id);
    assert_eq!(body.summary.jobs.in_progress, 1);
    assert_eq!(body.outcome(), PollOutcome::Pending);

    harness.finish().await;
}

#[tokio::test]
async fn poll_resyncs_from_database_when_subscriber_lags() {
    let harness = Harness::start("poll-lagged").await;
    let job = harness.job(JobSpec::new(7002, "build").running()).await;
    let since = harness.max_event_id().await;

    let poll = spawn_poll(
        &harness.server,
        format!("repo={REPO}&run_id=7002&since={since}&wait=30"),
    )
    .await;

    // The matching event is committed but its notification is lost in a burst that overflows the
    // 1024-slot channel; the current-thread runtime cannot drain it until the loop finishes...
    let lost = harness.commit_event(job.id, step_failed(1, &["lost wakeup"])).await;
    let events = harness.events().await;
    for sequence in 0..1_100 {
        events.publish(unrelated_notification(sequence));
    }

    let (body, _) = tokio::time::timeout(Duration::from_secs(5), poll)
        .await
        .expect("lagged poll must re-sync instead of waiting out the deadline")
        .unwrap();
    assert!(!body.timed_out);
    assert_eq!(body.events.len(), 1);
    assert_eq!(body.events[0].sequence, lost.sequence);
    assert_eq!(body.events[0].error_tail, vec!["lost wakeup".to_owned()]);

    harness.finish().await;
}

#[tokio::test]
async fn poll_times_out_at_server_capped_wait_ignoring_unrelated_traffic() {
    let harness = Harness::start_with(
        "poll-timeout",
        TestAppOptions {
            poll_max_wait_seconds: Some(1),
            ..TestAppOptions::default()
        },
    )
    .await;
    harness.job(JobSpec::new(7003, "build").running()).await;
    let since = harness.max_event_id().await;

    let started = Instant::now();
    let poll = spawn_poll(
        &harness.server,
        format!("repo={REPO}&run_id=7003&since={since}&wait=600"),
    )
    .await;
    let events = harness.events().await;
    for sequence in 0..50 {
        events.publish(unrelated_notification(sequence));
    }

    let (body, returned_at) = tokio::time::timeout(Duration::from_secs(5), poll)
        .await
        .expect("capped poll must return")
        .unwrap();
    let elapsed = returned_at.duration_since(started);
    assert!(
        elapsed >= Duration::from_millis(950),
        "returned early after {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "wait=600 must be capped to 1s, took {elapsed:?}"
    );
    assert!(body.timed_out);
    assert!(!body.done && !body.failed);
    assert!(body.events.is_empty());
    assert_eq!(body.cursor, since);
    assert_eq!(body.outcome().exit_code(), Some(3));

    harness.finish().await;
}

#[tokio::test]
async fn poll_fail_fast_short_circuits_and_done_reports_terminal_runs() {
    let harness = Harness::start("poll-fail-fast").await;
    let failed = harness
        .job(JobSpec::new(7004, "lint").concluded(WorkflowJobConclusion::Failure))
        .await;
    harness.job(JobSpec::new(7004, "test").running()).await;
    harness.commit_event(failed.id, step_failed(2, &["lint error"])).await;
    let cursor = harness.max_event_id().await;

    let started = Instant::now();
    let fast: PollResponse = harness
        .get(&format!(
            "/api/v1/poll?repo={REPO}&run_id=7004&since={cursor}&wait=30&fail_fast=true"
        ))
        .await;
    assert!(started.elapsed() < Duration::from_secs(2), "fail_fast must not block");
    assert!(fast.failed && !fast.done && !fast.timed_out);
    assert_eq!(fast.outcome().exit_code(), Some(1));
    assert_eq!(fast.summary.jobs.failed, 1);
    assert_eq!(fast.summary.jobs.in_progress, 1);

    let green_sha = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let green = harness
        .job(
            JobSpec::new(7005, "build")
                .sha(green_sha)
                .concluded(WorkflowJobConclusion::Success),
        )
        .await;
    harness
        .commit_event(green.id, PendingJobEvent::job_completed(&green, None))
        .await;
    let done: PollResponse = harness
        .get(&format!("/api/v1/poll?repo={REPO}&sha={green_sha}&wait=30"))
        .await;
    assert!(done.done && !done.failed && !done.timed_out);
    assert_eq!(done.events.len(), 1);
    assert_eq!(done.outcome(), PollOutcome::Succeeded);
    assert_eq!(done.summary.runs.len(), 1);
    assert_eq!(done.summary.runs[0].conclusion, Some(JobConclusion::Success));

    let (status, body) = harness
        .call(
            Method::GET,
            &format!("/api/v1/poll?repo={REPO}&sha=abc&branch=main"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, _) = harness
        .call(Method::GET, "/api/v1/poll?repo=acme-org/missing&run_id=1", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    harness.finish().await;
}

#[tokio::test]
async fn poll_ignores_superseded_failed_runs_on_same_sha() {
    let harness = Harness::start("poll-superseded-sha").await;
    let shared_sha = "cccccccccccccccccccccccccccccccccccccccc";

    // Older failed and cancelled runs on the same SHA and workflow.
    harness
        .job(
            JobSpec::new(7101, "test")
                .sha(shared_sha)
                .concluded(WorkflowJobConclusion::Cancelled),
        )
        .await;
    harness
        .job(
            JobSpec::new(7102, "test")
                .sha(shared_sha)
                .concluded(WorkflowJobConclusion::Failure),
        )
        .await;
    // Newest run on the same SHA passed.
    let newest = harness
        .job(
            JobSpec::new(7103, "test")
                .sha(shared_sha)
                .concluded(WorkflowJobConclusion::Success),
        )
        .await;
    harness
        .commit_event(newest.id, PendingJobEvent::job_completed(&newest, None))
        .await;

    let response: PollResponse = harness
        .get(&format!("/api/v1/poll?repo={REPO}&sha={shared_sha}&wait=1"))
        .await;
    assert!(response.done, "expected done=true, got {response:?}");
    assert!(!response.failed, "older failed runs must not poison newer green run");
    assert_eq!(response.outcome(), PollOutcome::Succeeded);
    assert_eq!(response.outcome().exit_code(), Some(0));
    assert_eq!(response.summary.runs.len(), 1);
    assert_eq!(response.summary.runs[0].run_id, 7103);
    assert_eq!(response.summary.jobs.total, 1);
    assert_eq!(response.summary.jobs.succeeded, 1);
    assert_eq!(response.summary.jobs.failed, 0);

    harness.finish().await;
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

#[tokio::test]
async fn cancel_is_idempotent_and_reconciles_local_and_upstream() {
    let harness = Harness::start("cancel").await;
    let queued = harness.job(JobSpec::new(9101, "build")).await;

    let cancelled: JobCancelResponse = harness.post(&format!("/api/v1/jobs/{}/cancel", queued.id), None).await;
    assert_eq!(cancelled.outcome, CancelOutcome::Cancelled);
    assert!(cancelled.upstream_run_cancelled);
    assert_eq!(cancelled.status, JobStatus::Cancelled);
    assert_eq!(cancelled.conclusion, Some(JobConclusion::Cancelled));
    assert_eq!(harness.mock.state.cancelled_runs(), vec![9101]);

    let repeat: JobCancelResponse = harness.post(&format!("/api/v1/jobs/{}/cancel", queued.id), None).await;
    assert_eq!(repeat.outcome, CancelOutcome::AlreadyTerminal);
    assert!(!repeat.upstream_run_cancelled);
    assert_eq!(
        harness.mock.state.cancelled_runs(),
        vec![9101],
        "no second upstream call"
    );

    // A running job with a local executor is signalled and left for the executor to settle.
    let running = harness.job(JobSpec::new(9102, "test").running()).await;
    let registry = harness.server.app.resolve::<JobCancellationRegistry>().await;
    let token = registry.token(running.id);
    let signalled: JobCancelResponse = harness.post(&format!("/api/v1/jobs/{}/cancel", running.id), None).await;
    assert!(signalled.executor_signalled);
    assert!(token.is_cancelled());
    assert_eq!(signalled.status, JobStatus::InProgress);

    // GitHub reports the run already completed (409): still cancel locally.
    let orphan = harness.job(JobSpec::new(9103, "deploy").running()).await;
    harness
        .mock
        .state
        .fail_run_actions(9103, 409, "Cannot cancel a workflow run that is completed.");
    let reconciled: JobCancelResponse = harness.post(&format!("/api/v1/jobs/{}/cancel", orphan.id), None).await;
    assert!(!reconciled.upstream_run_cancelled);
    assert!(!reconciled.executor_signalled);
    assert_eq!(reconciled.status, JobStatus::Cancelled);
    assert!(harness.reload(orphan.id).await.duration_ms.is_some());

    // Other upstream failures leave the job untouched.
    let blocked = harness.job(JobSpec::new(9104, "e2e")).await;
    harness.mock.state.fail_run_actions(9104, 500, "boom");
    let (status, _) = harness
        .call(Method::POST, &format!("/api/v1/jobs/{}/cancel", blocked.id), None)
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(harness.reload(blocked.id).await.status, WorkflowJobStatus::Queued);

    let (status, _) = harness.call(Method::POST, "/api/v1/jobs/424242/cancel", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    harness.finish().await;
}

#[tokio::test]
async fn rerun_is_idempotent_for_active_and_green_runs() {
    let harness = Harness::start("rerun").await;
    harness
        .job(JobSpec::new(9201, "test").concluded(WorkflowJobConclusion::Failure))
        .await;
    harness.job(JobSpec::new(9202, "test").running()).await;
    harness
        .job(JobSpec::new(9203, "test").concluded(WorkflowJobConclusion::Success))
        .await;
    harness
        .job(JobSpec::new(9204, "test").concluded(WorkflowJobConclusion::Failure))
        .await;

    let requested: RunRerunResponse = harness
        .post("/api/v1/runs/9201/rerun", Some(json!({ "failed_only": true })))
        .await;
    assert_eq!(requested.outcome, RerunOutcome::Requested);
    assert!(requested.failed_only);

    let active: RunRerunResponse = harness.post("/api/v1/runs/9202/rerun", None).await;
    assert_eq!(active.outcome, RerunOutcome::AlreadyRunning);

    let green: RunRerunResponse = harness
        .post("/api/v1/runs/9203/rerun", Some(json!({ "failed_only": true })))
        .await;
    assert_eq!(green.outcome, RerunOutcome::NoFailedJobs);

    let full: RunRerunResponse = harness.post("/api/v1/runs/9203/rerun", None).await;
    assert_eq!(full.outcome, RerunOutcome::Requested);

    harness
        .mock
        .state
        .fail_run_actions(9204, 403, "This workflow is already running");
    let raced: RunRerunResponse = harness.post("/api/v1/runs/9204/rerun", None).await;
    assert_eq!(raced.outcome, RerunOutcome::AlreadyRunning);

    assert_eq!(harness.mock.state.rerun_runs(), vec![(9201, true), (9203, false)]);

    let (status, _) = harness.call(Method::POST, "/api/v1/runs/1/rerun", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = harness
        .call(Method::POST, "/api/v1/runs/9201/rerun", Some(json!({ "bogus": 1 })))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    harness.finish().await;
}

#[tokio::test]
async fn host_status_reports_utilization_saturation_labels_and_cache_ratio() {
    let harness = Harness::start("host-status").await;
    for name in ["a", "b", "c"] {
        harness.job(JobSpec::new(9301, name)).await;
    }
    harness.job(JobSpec::new(9302, "running").running()).await;

    let (node, labels) = harness
        .server
        .app
        .scope(async || {
            let node = RunnerNode::query()
                .filter(RunnerNode::is_local.eq(true))
                .first()
                .await
                .unwrap()
                .expect("bootstrapped local node");
            let mut slot = RunnerSlot::query()
                .filter(RunnerSlot::runner_node_id.eq(node.id))
                .first()
                .await
                .unwrap()
                .expect("slot");
            update!(slot {
                status: RunnerSlotStatus::Busy
            })
            .await
            .unwrap();
            let labels = node.labels_json.0.clone();
            (node, labels)
        })
        .await;

    let cache = (*harness.server.app.resolve::<CacheService>().await).clone();
    let repository_id = harness.repository.id;
    harness
        .server
        .app
        .scope(async || {
            let (entry_id, storage_path) = match cache.reserve_entry(repository_id, "deps-v1", "v1").await.unwrap() {
                ReserveOutcome::Reserved {
                    entry_id, storage_path, ..
                } => (entry_id, storage_path),
                ReserveOutcome::Conflict => unreachable!("fresh key cannot conflict"),
            };
            let blob = cache.storage().resolve_blob_path(&storage_path).unwrap();
            std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
            std::fs::write(&blob, b"cached").unwrap();
            let mut entry = app::models::CacheEntry::find_or_fail(entry_id).await.unwrap();
            update!(entry {
                status: app::models::CacheEntryStatus::Committed,
                size_bytes: 6_i64,
            })
            .await
            .unwrap();

            let scope = JobScope {
                job_id: 1,
                repository_id,
                scope_ref: "refs/heads/main".to_owned(),
            };
            for key in ["deps-v1", "deps-v1", "deps-v1", "missing"] {
                cache.lookup_entry(&scope, key, &[], "v1").await.unwrap();
            }
        })
        .await;

    let status: HostStatusResponse = harness.get("/api/v1/host/status").await;
    assert_eq!(status.node.id, node.id);
    assert_eq!(status.node.status, NodeStatus::Online);
    assert_eq!(status.node.labels, labels);
    assert!(status.node.labels.contains(&"self-hosted".to_owned()));
    assert_eq!(status.utilization.slots_total, u64::try_from(node.max_slots).unwrap());
    assert_eq!(status.utilization.slots_busy, 1);
    assert!((status.utilization.slot_percent - 100.0 / status.utilization.slots_total as f64).abs() < 0.01);
    assert!(status.utilization.memory_total_bytes > 0);
    assert!((0.0..=100.0).contains(&status.utilization.memory_percent));
    assert!(status.utilization.disk_total_bytes > 0);
    assert!((0.0..=100.0).contains(&status.utilization.disk_percent));
    assert!((0.0..=100.0).contains(&status.utilization.cpu_percent));
    assert_eq!(status.saturation.queued_jobs, 3);
    assert_eq!(status.saturation.in_progress_jobs, 1);
    assert_eq!(status.cache.hits, 3);
    assert_eq!(status.cache.misses, 1);
    assert_eq!(status.cache.hit_ratio, Some(0.75));
    assert_eq!(status.slots.len(), usize::try_from(node.max_slots).unwrap());
    assert_eq!(
        status
            .slots
            .iter()
            .filter(|s| s.state != tachyon_shared::RunnerSlotState::Idle)
            .count(),
        1
    );
    assert_eq!(
        status
            .slots
            .iter()
            .filter(|s| s.state == tachyon_shared::RunnerSlotState::Idle)
            .count(),
        status.slots.len() - 1
    );

    harness.finish().await;
}

#[tokio::test]
async fn drain_and_resume_are_idempotent_and_resume_wakes_queued_jobs() {
    let harness = Harness::start_with(
        "host-drain",
        TestAppOptions {
            queue_connection: Some("database".to_owned()),
            ..TestAppOptions::default()
        },
    )
    .await;
    let app = harness.server.app.clone();
    let notifier = (*app.resolve::<SlotReleaseNotifier>().await).clone();

    let drained: HostAdmissionResponse = harness.post("/api/v1/host/drain", None).await;
    assert_eq!(drained.status, NodeStatus::Draining);
    assert!(drained.changed);
    let again: HostAdmissionResponse = harness.post("/api/v1/host/drain", None).await;
    assert!(!again.changed);
    let status: HostStatusResponse = harness.get("/api/v1/host/status").await;
    assert_eq!(status.node.status, NodeStatus::Draining);

    // A job parked in backoff while cordoned, and an idle worker pool that would otherwise sleep a minute.
    app.scope(async || {
        use laravel::prelude::*;
        RunJobWorkflow {
            workflow_job_id: 424_242,
        }
        .dispatch()
        .delay(1.hours())
        .await
        .unwrap();
    })
    .await;
    assert_eq!(queued_job_count(&app).await, 1);

    let runtime = (*app.resolve::<DaemonRuntime>().await).clone();
    let tracker = TaskTracker::new();
    let mut pool_config = WorkerPoolConfig::from_app(&app).expect("database queue");
    pool_config.poll_interval = Duration::from_secs(60);
    let pool = tokio::spawn(run_embedded_worker_pool(
        app.clone(),
        runtime.clone(),
        tracker.clone(),
        pool_config,
    ));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(queued_job_count(&app).await, 1, "delayed job must wait while drained");

    let epoch = notifier.epoch();
    let resumed: HostAdmissionResponse = harness.post("/api/v1/host/resume", None).await;
    assert_eq!(resumed.status, NodeStatus::Online);
    assert!(resumed.changed);
    assert!(notifier.epoch() > epoch);

    let deadline = Instant::now() + Duration::from_secs(5);
    while queued_job_count(&app).await > 0 {
        assert!(Instant::now() < deadline, "resume must wake the parked queue job");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let repeat: HostAdmissionResponse = harness.post("/api/v1/host/resume", None).await;
    assert!(!repeat.changed);
    assert_eq!(repeat.status, NodeStatus::Online);

    let node_status = app
        .scope(async || {
            RunnerNode::query()
                .filter(RunnerNode::is_local.eq(true))
                .first()
                .await
                .unwrap()
                .unwrap()
                .status
        })
        .await;
    assert_eq!(node_status, RunnerNodeStatus::Online);

    runtime.begin_drain();
    pool.await.unwrap();
    tracker.close();
    tracker.wait().await;
    harness.finish().await;
}

async fn queued_job_count(app: &laravel::Application) -> u64 {
    app.scope(async || db::table("jobs").count().await.unwrap()).await
}
