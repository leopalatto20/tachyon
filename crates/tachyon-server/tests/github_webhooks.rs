#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use app::http::middleware::{GITHUB_SIGNATURE_256_HEADER, sign_github_payload};
use app::models::{
    GithubInstallation, JobEvent, Repository, RunnerNode, RunnerNodeStatus, WorkflowJob, WorkflowJobConclusion,
    WorkflowJobStatus,
};
use app::services::JobCancellationRegistry;
use app::services::github::{GitHubCredentialBroker, TokenScope};
use app::support::GitHubInstallationId;
use laravel::db::{self, Json};
use laravel::model::{create, update};
use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::common::mock_github::{MockGitHub, spawn_mock_github};
use crate::common::{TestApp, TestAppOptions, pair_github_app, spawn_app_with, unique_sqlite_url};

const WEBHOOK_SECRET: &str = "webhook-ingest-secret";
const INSTALLATION_ID: i64 = 7001;
const REPO_ID: i64 = 880_001;

struct Harness {
    server: TestApp,
    _mock: MockGitHub,
    db_path: std::path::PathBuf,
    repository_id: i64,
}

impl Harness {
    async fn start(label: &str) -> Self {
        let mock = spawn_mock_github().await;
        let (db_url, db_path) = unique_sqlite_url(label);
        let server = spawn_app_with(TestAppOptions {
            github_api_base_url: Some(mock.base_url.clone()),
            database_url: Some(db_url),
            queue_connection: Some("database".to_owned()),
            ..TestAppOptions::default()
        })
        .await;
        pair_github_app(&server, WEBHOOK_SECRET).await;

        let repository_id = server
            .app
            .scope(async || {
                let mut node = RunnerNode::query()
                    .filter(RunnerNode::is_local.eq(true))
                    .first()
                    .await
                    .unwrap()
                    .expect("bootstrapped local node");
                let labels = ["self-hosted", "tachyon", "linux", "x86_64"]
                    .map(str::to_owned)
                    .to_vec();
                update!(node {
                    labels_json: Json(labels)
                })
                .await
                .unwrap();

                let installation = create!(GithubInstallation::factory() {
                    github_installation_id: INSTALLATION_ID,
                    account_login: "acme-org",
                })
                .await
                .unwrap();
                create!(Repository::factory() {
                    github_installation: &installation,
                    github_repo_id: REPO_ID,
                    owner: "acme-org",
                    name: "tachyon",
                    full_name: "acme-org/tachyon",
                    labels_json: Json(vec!["gpu".to_owned()]),
                })
                .await
                .unwrap()
                .id
            })
            .await;

        Self {
            server,
            _mock: mock,
            db_path,
            repository_id,
        }
    }

    async fn deliver(&self, event: &str, payload: &Value) -> (StatusCode, Value) {
        let body = serde_json::to_vec(payload).unwrap();
        let signature = sign_github_payload(WEBHOOK_SECRET.as_bytes(), &body).unwrap();
        let response = self
            .server
            .client
            .post(self.server.webhook_url("/webhooks/github"))
            .header(GITHUB_SIGNATURE_256_HEADER, signature)
            .header("x-github-event", event)
            .header("x-github-delivery", "test-delivery")
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .expect("webhook request");
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn job(&self, github_job_id: i64) -> Option<WorkflowJob> {
        self.server
            .app
            .scope(async || {
                WorkflowJob::query()
                    .filter(WorkflowJob::github_job_id.eq(github_job_id))
                    .first()
                    .await
                    .unwrap()
            })
            .await
    }

    async fn events(&self, workflow_job_id: i64) -> Vec<JobEvent> {
        self.server
            .app
            .scope(async || {
                JobEvent::query()
                    .filter(JobEvent::workflow_job_id.eq(workflow_job_id))
                    .order_by(JobEvent::sequence.asc())
                    .get()
                    .await
                    .unwrap()
            })
            .await
    }

    async fn enqueued_run_jobs(&self) -> Vec<String> {
        self.server
            .app
            .scope(async || {
                db::query!("SELECT payload FROM jobs ORDER BY id")
                    .select()
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|row| row.try_get::<String>("payload").unwrap())
                    .filter(|payload| payload.contains("tachyon.run_job_workflow"))
                    .collect()
            })
            .await
    }

    async fn workflow_job_count(&self) -> u64 {
        self.server
            .app
            .scope(async || WorkflowJob::query().count().await.unwrap())
            .await
    }

    async fn finish(self) {
        self.server.shutdown().await.expect("shutdown");
        let _ = std::fs::remove_file(&self.db_path);
    }
}

fn workflow_job(action: &str, job_id: i64, labels: &[&str]) -> Value {
    json!({
        "action": action,
        "workflow_job": {
            "id": job_id,
            "run_id": 55_000 + job_id,
            "run_attempt": 1,
            "workflow_name": "CI",
            "name": "build",
            "head_sha": "0123456789abcdef0123456789abcdef01234567",
            "head_branch": "main",
            "status": action,
            "conclusion": null,
            "labels": labels,
            "runner_name": null,
            "created_at": "2026-12-15T10:00:00Z",
            "started_at": "2026-12-15T10:00:00Z",
            "completed_at": null,
            "steps": []
        },
        "repository": {
            "id": REPO_ID,
            "name": "tachyon",
            "full_name": "acme-org/tachyon",
            "owner": { "login": "acme-org" }
        },
        "installation": { "id": INSTALLATION_ID }
    })
}

fn in_progress(job_id: i64, steps: Value) -> Value {
    let mut payload = workflow_job("in_progress", job_id, &["self-hosted"]);
    payload["workflow_job"]["started_at"] = json!("2026-12-15T10:01:00Z");
    payload["workflow_job"]["runner_name"] = json!("tachyon-slot-0");
    payload["workflow_job"]["steps"] = steps;
    payload
}

fn completed(job_id: i64, conclusion: &str, steps: Value) -> Value {
    let mut payload = in_progress(job_id, steps);
    payload["action"] = json!("completed");
    payload["workflow_job"]["status"] = json!("completed");
    payload["workflow_job"]["conclusion"] = json!(conclusion);
    payload["workflow_job"]["completed_at"] = json!("2026-12-15T10:05:00Z");
    payload
}

fn step(number: i64, status: &str, conclusion: Option<&str>) -> Value {
    json!({
        "name": format!("step-{number}"),
        "number": number,
        "status": status,
        "conclusion": conclusion,
        "started_at": format!("2026-12-15T10:0{number}:10Z"),
        "completed_at": if status == "completed" { json!(format!("2026-12-15T10:0{number}:50Z")) } else { Value::Null },
    })
}

fn installation(action: &str, suspended_at: Option<&str>) -> Value {
    json!({
        "action": action,
        "installation": {
            "id": INSTALLATION_ID,
            "account": { "id": 70_010, "login": "acme-org", "type": "Organization" },
            "app_slug": "tachyon-test",
            "access_tokens_url": format!("https://api.github.com/app/installations/{INSTALLATION_ID}/access_tokens"),
            "permissions": { "actions": "write" },
            "suspended_at": suspended_at
        }
    })
}

#[tokio::test]
async fn queued_job_is_admitted_projected_and_enqueued_exactly_once() {
    let harness = Harness::start("webhook-queued").await;

    let (status, ack) = harness
        .deliver(
            "workflow_job",
            &workflow_job("queued", 1, &["self-hosted", "Linux", "X64", "GPU"]),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{ack}");
    assert_eq!(ack["status"], "processed");

    let job = harness.job(1).await.expect("workflow_jobs row");
    assert_eq!(job.status, WorkflowJobStatus::Queued);
    assert_eq!(job.repository_id, harness.repository_id);
    assert_eq!(ack["workflow_job_id"], job.id);
    assert!(job.queued_at.is_some() && job.started_at.is_none());

    let events = harness.events(job.id).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].dedup_key.as_deref(), Some("job_queued"));
    assert_eq!(events[0].sequence, 1);

    let enqueued = harness.enqueued_run_jobs().await;
    assert_eq!(enqueued.len(), 1, "RunJobWorkflow must be enqueued once");
    assert!(
        enqueued[0].contains(&format!("\"workflow_job_id\":{}", job.id)),
        "{}",
        enqueued[0]
    );

    // Duplicate delivery is a no-op: no second row, event, or job.
    let (status, _) = harness
        .deliver(
            "workflow_job",
            &workflow_job("queued", 1, &["self-hosted", "Linux", "X64", "GPU"]),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(harness.workflow_job_count().await, 1);
    assert_eq!(harness.events(job.id).await.len(), 1);
    assert_eq!(harness.enqueued_run_jobs().await.len(), 1);

    // A rename on GitHub refreshes the repository by its immutable id.
    let mut renamed = workflow_job("queued", 2, &["self-hosted"]);
    renamed["repository"]["name"] = json!("photon");
    renamed["repository"]["full_name"] = json!("acme-labs/photon");
    renamed["repository"]["owner"]["login"] = json!("acme-labs");
    let (status, ack) = harness.deliver("workflow_job", &renamed).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ack["status"], "processed");
    let repo = harness
        .server
        .app
        .scope(async || Repository::find_or_fail(harness.repository_id).await.unwrap())
        .await;
    assert_eq!(repo.full_name, "acme-labs/photon");
    assert_eq!((repo.owner.as_str(), repo.name.as_str()), ("acme-labs", "photon"));
    assert_eq!(harness.enqueued_run_jobs().await.len(), 2);

    harness.finish().await;
}

#[tokio::test]
async fn admission_control_ignores_without_writes() {
    let harness = Harness::start("webhook-admission").await;

    // Non-actionable deliveries.
    let (status, ack) = harness
        .deliver("ping", &json!({ "zen": "Keep it logically awesome." }))
        .await;
    assert_eq!((status, ack["status"].as_str()), (StatusCode::OK, Some("ignored")));
    let (status, ack) = harness.deliver("workflow_job", &workflow_job("waiting", 10, &[])).await;
    assert_eq!(
        (status, ack["reason"].as_str()),
        (StatusCode::OK, Some("action_unhandled"))
    );
    let (status, ack) = harness.deliver("workflow_run", &json!({ "action": "requested" })).await;
    assert_eq!(
        (status, ack["reason"].as_str()),
        (StatusCode::OK, Some("event_unhandled"))
    );

    // Malformed workflow_job payloads are rejected so GitHub records a failed delivery.
    let (status, _) = harness.deliver("workflow_job", &json!({ "action": "queued" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Unregistered repository.
    let mut unregistered = workflow_job("queued", 11, &["self-hosted"]);
    unregistered["repository"]["id"] = json!(123_456_789);
    let (_, ack) = harness.deliver("workflow_job", &unregistered).await;
    assert_eq!(ack["reason"], "repository_not_registered");

    // Label mismatch, including canonical architecture aliases (node is x86_64, so ARM64 fails).
    let (_, ack) = harness
        .deliver("workflow_job", &workflow_job("queued", 12, &["self-hosted", "ARM64"]))
        .await;
    assert_eq!(ack["reason"], "labels_unmatched");
    let (_, ack) = harness
        .deliver("workflow_job", &workflow_job("queued", 13, &["self-hosted", "windows"]))
        .await;
    assert_eq!(ack["reason"], "labels_unmatched");

    // Paused repository.
    harness
        .server
        .app
        .scope(async || {
            let mut repo = Repository::find_or_fail(harness.repository_id).await.unwrap();
            update!(repo { enabled: false }).await.unwrap();
        })
        .await;
    let (_, ack) = harness
        .deliver("workflow_job", &workflow_job("queued", 14, &["self-hosted"]))
        .await;
    assert_eq!(ack["reason"], "repository_paused");

    // Suspended installation.
    harness
        .server
        .app
        .scope(async || {
            let mut repo = Repository::find_or_fail(harness.repository_id).await.unwrap();
            update!(repo { enabled: true }).await.unwrap();
            let mut installation = GithubInstallation::find_or_fail(repo.github_installation_id)
                .await
                .unwrap();
            update!(installation {
                suspended_at: Some(laravel::now().timestamp())
            })
            .await
            .unwrap();
        })
        .await;
    let (_, ack) = harness
        .deliver("workflow_job", &workflow_job("queued", 15, &["self-hosted"]))
        .await;
    assert_eq!(ack["reason"], "installation_suspended");

    // Local runner node not online.
    harness
        .server
        .app
        .scope(async || {
            let repo = Repository::find_or_fail(harness.repository_id).await.unwrap();
            let mut installation = GithubInstallation::find_or_fail(repo.github_installation_id)
                .await
                .unwrap();
            update!(installation {
                suspended_at: None::<laravel::time::Timestamp>
            })
            .await
            .unwrap();
            let mut node = RunnerNode::query()
                .filter(RunnerNode::is_local.eq(true))
                .first()
                .await
                .unwrap()
                .unwrap();
            update!(node {
                status: RunnerNodeStatus::Draining
            })
            .await
            .unwrap();
        })
        .await;
    let (_, ack) = harness
        .deliver("workflow_job", &workflow_job("queued", 16, &["self-hosted"]))
        .await;
    assert_eq!(ack["reason"], "runner_node_unavailable");

    assert_eq!(
        harness.workflow_job_count().await,
        0,
        "ignored deliveries must not write jobs"
    );
    assert!(harness.enqueued_run_jobs().await.is_empty());
    let repo = harness
        .server
        .app
        .scope(async || Repository::find_or_fail(harness.repository_id).await.unwrap())
        .await;
    assert_eq!(repo.full_name, "acme-org/tachyon");

    harness.finish().await;
}

#[tokio::test]
async fn out_of_order_deliveries_never_regress_state_or_reenqueue() {
    let harness = Harness::start("webhook-out-of-order").await;

    // `completed` arrives before `queued`: upsert a terminal row without enqueueing work.
    let (status, ack) = harness
        .deliver("workflow_job", &completed(20, "success", json!([])))
        .await;
    assert_eq!(status, StatusCode::OK, "{ack}");
    let job = harness.job(20).await.expect("terminal row upserted");
    assert_eq!(job.status, WorkflowJobStatus::Completed);
    assert_eq!(job.conclusion, Some(WorkflowJobConclusion::Success));
    assert!(job.completed_at.is_some());
    assert!(harness.enqueued_run_jobs().await.is_empty());

    // Late `queued` and `in_progress` never move the job backwards or enqueue it.
    harness
        .deliver("workflow_job", &workflow_job("queued", 20, &["self-hosted"]))
        .await;
    harness.deliver("workflow_job", &in_progress(20, json!([]))).await;
    let after = harness.job(20).await.unwrap();
    assert_eq!(after.status, WorkflowJobStatus::Completed);
    assert_eq!(after.conclusion, Some(WorkflowJobConclusion::Success));
    assert_eq!(after.completed_at, job.completed_at);
    assert!(
        harness.enqueued_run_jobs().await.is_empty(),
        "no re-enqueue after terminal"
    );
    let kinds: Vec<_> = harness
        .events(job.id)
        .await
        .into_iter()
        .filter_map(|event| event.dedup_key)
        .collect();
    assert!(!kinds.contains(&"job_queued".to_owned()));
    assert_eq!(kinds.iter().filter(|key| *key == "job_completed").count(), 1);

    // `in_progress` then a stale `queued`: status stays in_progress and timestamps merge.
    harness
        .deliver("workflow_job", &workflow_job("queued", 21, &["self-hosted"]))
        .await;
    harness.deliver("workflow_job", &in_progress(21, json!([]))).await;
    harness
        .deliver("workflow_job", &workflow_job("queued", 21, &["self-hosted"]))
        .await;
    let running = harness.job(21).await.unwrap();
    assert_eq!(running.status, WorkflowJobStatus::InProgress);
    assert!(running.queued_at.is_some() && running.started_at.is_some());
    assert_eq!(harness.enqueued_run_jobs().await.len(), 1);

    // A paused repository still lets tracked jobs finish.
    harness
        .server
        .app
        .scope(async || {
            let mut repo = Repository::find_or_fail(harness.repository_id).await.unwrap();
            update!(repo { enabled: false }).await.unwrap();
        })
        .await;
    let (_, ack) = harness
        .deliver("workflow_job", &completed(21, "failure", json!([])))
        .await;
    assert_eq!(ack["status"], "processed");
    let finished = harness.job(21).await.unwrap();
    assert_eq!(finished.status, WorkflowJobStatus::Completed);
    assert_eq!(finished.conclusion, Some(WorkflowJobConclusion::Failure));

    harness.finish().await;
}

#[tokio::test]
async fn step_events_are_idempotent_across_repeated_payloads() {
    let harness = Harness::start("webhook-steps").await;

    harness
        .deliver("workflow_job", &workflow_job("queued", 30, &["self-hosted"]))
        .await;
    let running_steps = json!([step(1, "completed", Some("success")), step(2, "in_progress", None)]);
    let done_steps = json!([
        step(1, "completed", Some("success")),
        step(2, "completed", Some("success")),
        step(3, "completed", Some("skipped"))
    ]);
    for payload in [
        in_progress(30, running_steps.clone()),
        in_progress(30, running_steps),
        completed(30, "success", done_steps.clone()),
        completed(30, "success", done_steps),
    ] {
        let (status, ack) = harness.deliver("workflow_job", &payload).await;
        assert_eq!(status, StatusCode::OK, "{ack}");
    }

    let job = harness.job(30).await.unwrap();
    let events = harness.events(job.id).await;
    let keys: Vec<String> = events.iter().filter_map(|event| event.dedup_key.clone()).collect();
    assert_eq!(
        keys,
        vec![
            "job_queued",
            "job_started",
            "step:1:started",
            "step:1:completed",
            "step:2:started",
            "step:2:completed",
            "step:3:started",
            "step:3:completed",
            "job_completed",
        ]
    );
    let sequences: Vec<i64> = events.iter().map(|event| event.sequence).collect();
    assert_eq!(sequences, (1..=9).collect::<Vec<_>>(), "sequences stay gap-free");
    assert_eq!(harness.enqueued_run_jobs().await.len(), 1);

    harness.finish().await;
}

#[tokio::test]
async fn completed_cancelled_fires_cooperative_cancellation() {
    let harness = Harness::start("webhook-cancel").await;

    harness
        .deliver("workflow_job", &workflow_job("queued", 40, &["self-hosted"]))
        .await;
    let job = harness.job(40).await.unwrap();

    let registry = harness.server.app.resolve::<JobCancellationRegistry>().await;
    let token = registry.token(job.id);
    assert!(!token.is_cancelled());

    harness.deliver("workflow_job", &in_progress(40, json!([]))).await;
    assert!(!token.is_cancelled(), "progress must not cancel");

    let (status, ack) = harness
        .deliver("workflow_job", &completed(40, "cancelled", json!([])))
        .await;
    assert_eq!(status, StatusCode::OK, "{ack}");
    assert!(token.is_cancelled(), "cancelled conclusion must fire the token");
    assert!(!registry.is_registered(job.id));

    let cancelled = harness.job(40).await.unwrap();
    assert_eq!(cancelled.status, WorkflowJobStatus::Cancelled);
    assert_eq!(cancelled.conclusion, Some(WorkflowJobConclusion::Cancelled));

    // A failure conclusion does not cancel a separately tracked job.
    harness
        .deliver("workflow_job", &workflow_job("queued", 41, &["self-hosted"]))
        .await;
    let other = harness.job(41).await.unwrap();
    let other_token = registry.token(other.id);
    harness
        .deliver("workflow_job", &completed(41, "failure", json!([])))
        .await;
    assert!(!other_token.is_cancelled());

    harness.finish().await;
}

#[tokio::test]
async fn installation_lifecycle_soft_suspends_and_preserves_history() {
    let harness = Harness::start("webhook-installation").await;
    let broker = harness.server.app.resolve::<GitHubCredentialBroker>().await;

    harness
        .deliver("workflow_job", &workflow_job("queued", 50, &["self-hosted"]))
        .await;
    harness
        .deliver("workflow_job", &completed(50, "success", json!([])))
        .await;

    let installation_id = GitHubInstallationId::new(INSTALLATION_ID);
    let cache_token = async || {
        harness
            .server
            .app
            .scope(async || {
                broker
                    .installation_token(installation_id, TokenScope::default())
                    .await
                    .expect("mint installation token");
            })
            .await;
        assert!(broker.has_cached_tokens(installation_id));
    };
    let snapshot = async || {
        harness
            .server
            .app
            .scope(async || {
                let repo = Repository::find_or_fail(harness.repository_id).await.unwrap();
                let installation = GithubInstallation::find_or_fail(repo.github_installation_id)
                    .await
                    .unwrap();
                let jobs = WorkflowJob::query()
                    .filter(WorkflowJob::repository_id.eq(repo.id))
                    .count()
                    .await
                    .unwrap();
                (repo.enabled, installation.suspended_at.is_some(), jobs)
            })
            .await
    };

    // suspend: soft-suspend, disable repositories, keep history, evict cached tokens.
    cache_token().await;
    let (status, ack) = harness
        .deliver("installation", &installation("suspend", Some("2026-12-15T11:00:00Z")))
        .await;
    assert_eq!(status, StatusCode::OK, "{ack}");
    assert_eq!(ack["status"], "processed");
    assert_eq!(snapshot().await, (false, true, 1));
    assert!(
        !broker.has_cached_tokens(installation_id),
        "suspend must evict cached tokens"
    );

    // unsuspend clears suspended_at but leaves opt-in explicit.
    let (_, ack) = harness.deliver("installation", &installation("unsuspend", None)).await;
    assert_eq!(ack["status"], "processed");
    assert_eq!(snapshot().await, (false, false, 1));

    // deleted: same soft-suspension; the row and job history survive.
    harness
        .server
        .app
        .scope(async || {
            let mut repo = Repository::find_or_fail(harness.repository_id).await.unwrap();
            update!(repo { enabled: true }).await.unwrap();
        })
        .await;
    cache_token().await;
    let (_, ack) = harness.deliver("installation", &installation("deleted", None)).await;
    assert_eq!(ack["status"], "processed");
    assert_eq!(snapshot().await, (false, true, 1));
    assert!(
        !broker.has_cached_tokens(installation_id),
        "delete must evict cached tokens"
    );

    // created / new_permissions_accepted upsert installation rows.
    let mut fresh = installation("created", None);
    fresh["installation"]["id"] = json!(7002);
    fresh["installation"]["account"]["login"] = json!("new-org");
    let (_, ack) = harness.deliver("installation", &fresh).await;
    assert_eq!(ack["status"], "processed");
    fresh["action"] = json!("new_permissions_accepted");
    fresh["installation"]["permissions"] = json!({ "actions": "write", "checks": "write" });
    harness.deliver("installation", &fresh).await;
    let created = harness
        .server
        .app
        .scope(async || {
            GithubInstallation::query()
                .filter(GithubInstallation::github_installation_id.eq(7002_i64))
                .first()
                .await
                .unwrap()
                .expect("created installation")
        })
        .await;
    assert_eq!(created.account_login, "new-org");
    assert!(created.suspended_at.is_none());
    assert_eq!(created.permissions_json["checks"], "write");

    // installation_repositories: removed disables, added stays opt-in.
    harness.deliver("installation", &installation("unsuspend", None)).await;
    harness
        .server
        .app
        .scope(async || {
            let mut repo = Repository::find_or_fail(harness.repository_id).await.unwrap();
            update!(repo { enabled: true }).await.unwrap();
        })
        .await;
    let (_, ack) = harness
        .deliver(
            "installation_repositories",
            &json!({
                "action": "added",
                "installation": { "id": INSTALLATION_ID },
                "repositories_added": [{ "id": 990_001, "full_name": "acme-org/new" }],
                "repositories_removed": []
            }),
        )
        .await;
    assert_eq!(ack["reason"], "opt_in_required");
    let (_, ack) = harness
        .deliver(
            "installation_repositories",
            &json!({
                "action": "removed",
                "installation": { "id": INSTALLATION_ID },
                "repositories_added": [],
                "repositories_removed": [{ "id": REPO_ID, "full_name": "acme-org/tachyon" }]
            }),
        )
        .await;
    assert_eq!(ack["status"], "processed");
    assert_eq!(snapshot().await, (false, false, 1));

    harness.finish().await;
}
