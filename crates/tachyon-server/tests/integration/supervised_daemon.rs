#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use app::http::middleware::{GITHUB_SIGNATURE_256_HEADER, TAILSCALE_USER_LOGIN_HEADER, sign_github_payload};
use app::http::surfaces::{BoundListeners, SurfaceAddresses, build_surface_routers};
use app::jobs::{RunJobWorkflow, WorkflowDisposition};
use app::models::{
    GithubInstallation, JobEvent, JobEventType, Repository, RunnerNode, RunnerNodeStatus, RunnerSlot, RunnerSlotStatus,
    WorkflowJob, WorkflowJobConclusion, WorkflowJobStatus,
};
use app::services::docker::{
    BootFencer, ContainerDriver, ContainerExit, ContainerId, ContainerSpec, ContainerState, DockerDriverError,
    FencingToken, JobContainerDriver, ManagedContainer, ParsedContainerLabels, StopOutcome,
};
use app::services::github::GitHubCredentialBroker;
use app::services::{
    DaemonOptions, DaemonRuntime, JobCancellationRegistry, JobEventBroadcaster, run_supervised_daemon,
};
use app::support::{RunnerSlotId, WorkflowJobId};
use laravel::crypt::{Cipher, Encrypter};
use laravel::db::Json;
use laravel::model::{create, update};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

use crate::common::mock_github::{MockGitHub, spawn_mock_github};
use crate::common::{TEST_RSA_PKCS1_PEM, unique_sqlite_url};

const WEBHOOK_SECRET: &str = "daemon-test-webhook-secret";
const INSTALLATION_ID: i64 = 9101;
const REPO_A_ID: i64 = 990_001;
const REPO_B_ID: i64 = 990_002;

#[derive(Clone, Debug)]
struct RecordedCreate {
    env: Vec<String>,
    binds: Vec<String>,
}

#[derive(Default)]
struct FakeDriverState {
    next_seq: AtomicU64,
    created: Mutex<Vec<RecordedCreate>>,
    running: Mutex<HashMap<ContainerId, ManagedContainer>>,
    stopped: Mutex<Vec<ContainerId>>,
    removed: Mutex<Vec<ContainerId>>,
    /// Per-`workflow_jobs.id` gate that blocks `wait()` until notified.
    gates: Mutex<HashMap<i64, Arc<Notify>>>,
    /// Per-`workflow_jobs.id` notification fired when `start()` is invoked.
    started_notifiers: Mutex<HashMap<i64, Arc<Notify>>>,
    /// Set of `workflow_jobs.id` whose `wait()` has started.
    started_jobs: Mutex<HashSet<i64>>,
    /// Optional exit status overrides per `workflow_jobs.id`.
    exit_codes: Mutex<HashMap<i64, i64>>,
}

#[derive(Clone, Default)]
struct FakeContainerDriver {
    state: Arc<FakeDriverState>,
}

impl FakeContainerDriver {
    fn new() -> Self {
        Self::default()
    }

    fn block_job(&self, workflow_job_id: i64) -> (Arc<Notify>, Arc<Notify>) {
        let gate = Arc::new(Notify::new());
        let started = Arc::new(Notify::new());
        self.state
            .gates
            .lock()
            .unwrap()
            .insert(workflow_job_id, Arc::clone(&gate));
        self.state
            .started_notifiers
            .lock()
            .unwrap()
            .insert(workflow_job_id, Arc::clone(&started));
        (started, gate)
    }

    async fn wait_until_started(&self, workflow_job_id: i64, started: &Notify) {
        let notified = started.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.state.started_jobs.lock().unwrap().contains(&workflow_job_id) {
            return;
        }
        tokio::time::timeout(Duration::from_secs(5), notified)
            .await
            .expect("timed out waiting for fake container to start");
    }

    fn seed_orphaned_container(&self, id: &str, slot_id: i64, job_id: i64, token: &str, node_key: &str) {
        let cid = ContainerId::parse(id).unwrap();
        let container = ManagedContainer {
            id: cid.clone(),
            name: Some(format!("tachyon-{id}")),
            state: ContainerState::Running,
            created_at_unix: Some(1_000_000),
            labels: ParsedContainerLabels {
                managed_by_tachyon: true,
                slot_id: Some(RunnerSlotId::new(slot_id)),
                job_id: Some(WorkflowJobId::new(job_id)),
                fencing_token: FencingToken::parse(token),
                node_key: Some(node_key.to_owned()),
            },
        };
        self.state.running.lock().unwrap().insert(cid, container);
    }

    fn created_records(&self) -> Vec<RecordedCreate> {
        self.state.created.lock().unwrap().clone()
    }

    fn removed_ids(&self) -> Vec<ContainerId> {
        self.state.removed.lock().unwrap().clone()
    }

    fn stopped_ids(&self) -> Vec<ContainerId> {
        self.state.stopped.lock().unwrap().clone()
    }

    fn remaining_running_count(&self) -> usize {
        self.state.running.lock().unwrap().len()
    }
}

impl ContainerDriver for FakeContainerDriver {
    async fn create(&self, spec: &ContainerSpec) -> Result<ContainerId, DockerDriverError> {
        let seq = self.state.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let id = ContainerId::parse(&format!("fake-ctr-{seq}")).unwrap();
        let labels = ParsedContainerLabels::from_docker_labels(&spec.labels.to_docker_labels());
        let container = ManagedContainer {
            id: id.clone(),
            name: Some(format!("tachyon-ctr-{seq}")),
            state: ContainerState::Created,
            created_at_unix: Some(laravel::now().timestamp().as_second()),
            labels,
        };
        self.state.running.lock().unwrap().insert(id.clone(), container);
        self.state.created.lock().unwrap().push(RecordedCreate {
            env: spec.effective_env(),
            binds: spec.effective_binds(),
        });
        Ok(id)
    }

    async fn start(&self, id: &ContainerId) -> Result<(), DockerDriverError> {
        let job_id = {
            let mut running = self.state.running.lock().unwrap();
            let entry = running.get_mut(id).expect("created container");
            entry.state = ContainerState::Running;
            entry.labels.job_id.map(WorkflowJobId::get)
        };
        if let Some(job_id) = job_id {
            self.state.started_jobs.lock().unwrap().insert(job_id);
            if let Some(notifier) = self.state.started_notifiers.lock().unwrap().get(&job_id).cloned() {
                notifier.notify_waiters();
            }
        }
        Ok(())
    }

    async fn wait(&self, id: &ContainerId) -> Result<ContainerExit, DockerDriverError> {
        let job_id = {
            let running = self.state.running.lock().unwrap();
            running.get(id).and_then(|c| c.labels.job_id.map(WorkflowJobId::get))
        };
        if let Some(job_id) = job_id {
            let gate = self.state.gates.lock().unwrap().get(&job_id).cloned();
            if let Some(gate) = gate {
                gate.notified().await;
            }
            let status_code = self.state.exit_codes.lock().unwrap().get(&job_id).copied().unwrap_or(0);
            return Ok(ContainerExit {
                status_code,
                error: None,
            });
        }
        Ok(ContainerExit {
            status_code: 0,
            error: None,
        })
    }

    async fn stop(&self, id: &ContainerId, _grace_period: Duration) -> Result<StopOutcome, DockerDriverError> {
        self.state.stopped.lock().unwrap().push(id.clone());
        let job_id = {
            let mut running = self.state.running.lock().unwrap();
            if let Some(c) = running.get_mut(id) {
                c.state = ContainerState::Exited;
                c.labels.job_id.map(WorkflowJobId::get)
            } else {
                None
            }
        };
        if let Some(job_id) = job_id
            && let Some(gate) = self.state.gates.lock().unwrap().get(&job_id).cloned()
        {
            gate.notify_waiters();
        }
        Ok(StopOutcome::Graceful)
    }

    async fn remove(&self, id: &ContainerId) -> Result<(), DockerDriverError> {
        self.state.removed.lock().unwrap().push(id.clone());
        self.state.running.lock().unwrap().remove(id);
        Ok(())
    }

    async fn list_managed(&self) -> Result<Vec<ManagedContainer>, DockerDriverError> {
        Ok(self.state.running.lock().unwrap().values().cloned().collect())
    }
}

struct DaemonHarness {
    app: laravel::Application,
    addrs: SurfaceAddresses,
    client: reqwest::Client,
    driver: FakeContainerDriver,
    mock: MockGitHub,
    db_path: PathBuf,
    shutdown_tx: Option<oneshot::Sender<()>>,
    handle: Option<JoinHandle<std::io::Result<()>>>,
}

impl DaemonHarness {
    async fn start(label: &str, slots: u32, shutdown_budget: Duration) -> Self {
        let mock = spawn_mock_github().await;
        let (db_url, db_path) = unique_sqlite_url(label);
        let driver = FakeContainerDriver::new();
        Self::boot_with(db_url, db_path, mock, driver, slots, shutdown_budget, true).await
    }

    async fn boot_with(
        db_url: String,
        db_path: PathBuf,
        mock: MockGitHub,
        driver: FakeContainerDriver,
        slots: u32,
        shutdown_budget: Duration,
        refresh_db: bool,
    ) -> Self {
        let raw_key = [0x42_u8; 32];
        let app_key = format!(
            "base64:{}",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, raw_key)
        );
        let encrypter = Encrypter::new(raw_key, Cipher::Aes256Cbc).unwrap();
        let encrypted_secret = encrypter.encrypt_string(WEBHOOK_SECRET).unwrap();

        let envs = vec![
            ("APP_KEY", app_key),
            ("DATABASE_URL", db_url.clone()),
            ("QUEUE_CONNECTION", "database".to_owned()),
            ("TACHYON_LOCAL_NODE_KEY", "local".to_owned()),
            ("TACHYON_LOCAL_SLOTS", slots.to_string()),
            ("TACHYON_WORKER_POLL_INTERVAL_MS", "30".to_owned()),
            ("TACHYON_SLOT_BUSY_BACKOFF_BASE_MS", "60".to_owned()),
            ("TACHYON_SLOT_BUSY_BACKOFF_MAX_MS", "300".to_owned()),
            ("TACHYON_REAPER_LAUNCH_GRACE_SECONDS", "0".to_owned()),
            ("TACHYON_TAILSCALE_ALLOWED_LOGINS", "alice@example.com".to_owned()),
            ("TACHYON_GITHUB_WEBHOOK_SECRET_ENCRYPTED", encrypted_secret),
            ("TACHYON_GITHUB_API_BASE_URL", mock.base_url.clone()),
            (
                "TACHYON_CORS_ALLOWED_ORIGINS",
                "https://tachyon.tailnet.ts.net".to_owned(),
            ),
        ];

        let application = if refresh_db {
            app::testing::configure().with_envs(envs).create()
        } else {
            app::configure()
                .for_testing(env!("CARGO_MANIFEST_DIR"))
                .with_envs([
                    ("APP_ENV", "testing".to_owned()),
                    ("APP_DEBUG", "true".to_owned()),
                    ("BCRYPT_ROUNDS", "4".to_owned()),
                    ("BROADCAST_CONNECTION", "discard".to_owned()),
                    ("CACHE_STORE", "memory".to_owned()),
                    ("DB_CONNECTION", "sqlite".to_owned()),
                    ("FEATURE_STORE", "memory".to_owned()),
                    ("INERTIA_SSR", "false".to_owned()),
                    ("MAIL_MAILER", "log".to_owned()),
                    ("OTEL_SDK_DISABLED", "true".to_owned()),
                    ("SEARCH_ENGINE", "database".to_owned()),
                    ("SESSION_DRIVER", "memory".to_owned()),
                    ("SMS_SENDER", "log".to_owned()),
                    ("WORKFLOW_STORE", "memory".to_owned()),
                ])
                .with_envs(envs)
                .create()
        };
        application.boot().await.expect("daemon app boot");

        // Inject our controllable FakeContainerDriver before starting the daemon.
        application.resolve::<JobContainerDriver>().await.set(driver.clone());

        // Set node labels to match standard self-hosted/linux/x64 webhooks.
        application
            .scope(async || {
                let mut node = RunnerNode::query()
                    .filter(RunnerNode::is_local.eq(true))
                    .first()
                    .await
                    .unwrap()
                    .expect("bootstrapped local node");
                update!(node {
                    labels_json: Json(vec![
                        "self-hosted".to_owned(),
                        "tachyon".to_owned(),
                        "linux".to_owned(),
                        "x86_64".to_owned(),
                    ]),
                })
                .await
                .unwrap();
            })
            .await;

        let listeners = BoundListeners::bind_ephemeral_loopback().await.unwrap();
        let addrs = listeners.local_addrs().unwrap();
        let routers = build_surface_routers(&application).await;
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        let daemon_app = application.clone();
        let options = DaemonOptions {
            shutdown_budget,
            http_shutdown_grace: Some(Duration::from_secs(2)),
            spawn_schedule_subprocesses: false,
        };
        let handle = tokio::spawn(async move {
            run_supervised_daemon(
                &daemon_app,
                listeners,
                routers,
                async move {
                    let _ = shutdown_rx.await;
                },
                options,
            )
            .await
        });

        let client = reqwest::Client::new();
        let response = client
            .post(format!("http://{}/api/v1/github/setup", addrs.control_plane))
            .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
            .json(&tachyon_shared::GithubAppSetupRequest {
                app_id: 424_242,
                slug: "tachyon-test".to_owned(),
                webhook_url: "https://tachyon.tailnet.ts.net/webhooks/github".to_owned(),
                private_key_pem: TEST_RSA_PKCS1_PEM.to_owned(),
                webhook_secret: WEBHOOK_SECRET.to_owned(),
                name: None,
                html_url: None,
            })
            .send()
            .await
            .expect("pair request");
        assert_eq!(response.status(), StatusCode::OK);

        Self {
            app: application,
            addrs,
            client,
            driver,
            mock,
            db_path,
            shutdown_tx: Some(shutdown_tx),
            handle: Some(handle),
        }
    }

    async fn seed_repo(&self, github_repo_id: i64, name: &str, max_concurrency: i32, timeout_seconds: i32) -> i64 {
        self.app
            .scope(async || {
                let installation = match GithubInstallation::query()
                    .filter(GithubInstallation::github_installation_id.eq(INSTALLATION_ID))
                    .first()
                    .await
                    .unwrap()
                {
                    Some(existing) => existing,
                    None => create!(GithubInstallation::factory() {
                        github_installation_id: INSTALLATION_ID,
                        account_login: "acme-org",
                    })
                    .await
                    .unwrap(),
                };
                create!(Repository::factory() {
                    github_installation: &installation,
                    github_repo_id,
                    owner: "acme-org",
                    name: name.to_owned(),
                    full_name: format!("acme-org/{name}"),
                    max_concurrency,
                    timeout_seconds,
                })
                .await
                .unwrap()
                .id
            })
            .await
    }

    async fn deliver_webhook(&self, payload: &Value) -> (StatusCode, Value) {
        let body = serde_json::to_vec(payload).unwrap();
        let signature = sign_github_payload(WEBHOOK_SECRET.as_bytes(), &body).unwrap();
        let response = self
            .client
            .post(format!("http://{}/webhooks/github", self.addrs.webhook))
            .header(GITHUB_SIGNATURE_256_HEADER, signature)
            .header("x-github-event", "workflow_job")
            .header("x-github-delivery", "test-delivery")
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .expect("webhook delivery");
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn wait_for_job_terminal(&self, github_job_id: i64, timeout: Duration) -> WorkflowJob {
        let deadline = Instant::now() + timeout;
        loop {
            let job = self
                .app
                .scope(async || {
                    WorkflowJob::query()
                        .filter(WorkflowJob::github_job_id.eq(github_job_id))
                        .first()
                        .await
                        .unwrap()
                })
                .await;
            if let Some(job) = job
                && job.status.is_terminal()
            {
                return job;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for github_job_id={github_job_id} to reach terminal state"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.handle.take() {
            handle.await.expect("daemon task panicked").expect("daemon clean exit");
        }
    }
}

impl Drop for DaemonHarness {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
        let _ = std::fs::remove_file(&self.db_path);
        let _ = std::fs::remove_file(format!("{}-wal", self.db_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", self.db_path.display()));
    }
}

fn workflow_job_payload(
    action: &str,
    github_job_id: i64,
    repo_id: i64,
    repo_name: &str,
    conclusion: Option<&str>,
) -> Value {
    json!({
        "action": action,
        "workflow_job": {
            "id": github_job_id,
            "run_id": 5000 + github_job_id,
            "run_attempt": 1,
            "workflow_name": "CI",
            "name": format!("build-{github_job_id}"),
            "head_sha": "abcdef1234567890abcdef1234567890abcdef12",
            "head_branch": "main",
            "conclusion": conclusion,
            "labels": ["self-hosted", "linux", "x64"],
            "created_at": "2026-12-16T10:00:00Z"
        },
        "repository": {
            "id": repo_id,
            "name": repo_name,
            "full_name": format!("acme-org/{repo_name}"),
            "owner": { "login": "acme-org" }
        }
    })
}

#[tokio::test]
async fn queued_webhook_leases_slot_executes_container_and_commits_terminal_stats_and_dedup_event() {
    let harness = DaemonHarness::start("daemon-happy", 2, Duration::from_secs(5)).await;
    harness.seed_repo(REPO_A_ID, "repo-a", 2, 600).await;

    let mut sse_rx = harness.app.resolve::<JobEventBroadcaster>().await.subscribe();

    let (status, ack) = harness
        .deliver_webhook(&workflow_job_payload("queued", 101, REPO_A_ID, "repo-a", None))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ack["status"], "processed");

    let job = harness.wait_for_job_terminal(101, Duration::from_secs(5)).await;
    assert_eq!(job.status, WorkflowJobStatus::Completed);
    assert_eq!(job.conclusion, Some(WorkflowJobConclusion::Success));
    assert!(job.runner_slot_id.is_some());
    assert!(job.completed_at.is_some());
    assert!(job.duration_ms.is_some());

    // Deliver a late `completed` webhook too and verify `job_completed` stays deduplicated.
    let (status, _) = harness
        .deliver_webhook(&workflow_job_payload(
            "completed",
            101,
            REPO_A_ID,
            "repo-a",
            Some("success"),
        ))
        .await;
    assert_eq!(status, StatusCode::OK);

    // Verify JIT minting, container creation + removal, slot reset, and deduplicated job_completed.
    assert_eq!(harness.mock.state.jit_configs_minted.load(Ordering::SeqCst), 1);
    let created = harness.driver.created_records();
    assert_eq!(created.len(), 1);
    assert!(
        created[0]
            .env
            .iter()
            .any(|e| e.starts_with("ACTIONS_RUNNER_INPUT_JITCONFIG=jit-acme-org-repo-a-")),
        "expected JIT config env var in container spec"
    );
    assert!(
        created[0].binds.iter().any(|b| b.ends_with(":/run/tachyon/ca.crt:ro")),
        "expected read-only CA cert bind mount at /run/tachyon/ca.crt, got {:?}",
        created[0].binds
    );
    let expected_suffix = format!("@host.docker.internal:{}", harness.addrs.container.port());
    let https_proxy = created[0]
        .env
        .iter()
        .find_map(|e| e.strip_prefix("HTTPS_PROXY="))
        .expect("expected HTTPS_PROXY env var");
    assert!(
        https_proxy.starts_with("http://tachyon:") && https_proxy.ends_with(&expected_suffix),
        "unexpected HTTPS_PROXY value: {https_proxy}"
    );
    let token = https_proxy
        .strip_prefix("http://tachyon:")
        .and_then(|s| s.strip_suffix(&expected_suffix))
        .expect("extract proxy token");
    let verifier = app::http::surfaces::cache_job_token_verifier(&harness.app);
    let claims = verifier.verify(token).expect("injected proxy token must verify");
    assert_eq!(claims.job_id, job.id);
    assert!(
        created[0].env.contains(&format!("https_proxy={https_proxy}")),
        "expected lowercase https_proxy env var"
    );
    assert!(
        created[0]
            .env
            .contains(&"NO_PROXY=localhost,127.0.0.1,host.docker.internal".to_owned()),
        "expected NO_PROXY env var"
    );
    assert!(
        created[0]
            .env
            .contains(&"no_proxy=localhost,127.0.0.1,host.docker.internal".to_owned()),
        "expected lowercase no_proxy env var"
    );
    assert_eq!(harness.driver.removed_ids().len(), 1);
    assert_eq!(harness.driver.remaining_running_count(), 0);

    let (events, slot) = harness
        .app
        .scope(async || {
            let events = JobEvent::query()
                .filter(JobEvent::workflow_job_id.eq(job.id))
                .get()
                .await
                .unwrap();
            let slot = RunnerSlot::find(job.runner_slot_id.unwrap()).await.unwrap().unwrap();
            (events, slot)
        })
        .await;

    let completed_events: Vec<_> = events
        .iter()
        .filter(|e| e.event_type == JobEventType::JobCompleted)
        .collect();
    assert_eq!(completed_events.len(), 1, "job_completed must be deduplicated");
    assert_eq!(slot.status, RunnerSlotStatus::Idle);
    assert_eq!(slot.fencing_token, None);

    // Verify SSE broadcast received committed events after commit.
    let mut seen_types = Vec::new();
    while let Ok(ev) = sse_rx.try_recv() {
        if ev.workflow_job_id == job.id {
            seen_types.push(ev.event_type);
        }
    }
    assert!(seen_types.contains(&JobEventType::SlotAssigned));
    assert!(seen_types.contains(&JobEventType::JobCompleted));

    harness.shutdown().await;
}

#[tokio::test]
async fn per_repo_max_concurrency_enforced_without_head_of_line_blocking_other_repos() {
    let harness = DaemonHarness::start("daemon-fairness", 2, Duration::from_secs(5)).await;
    harness.seed_repo(REPO_A_ID, "repo-a", 1, 600).await;
    harness.seed_repo(REPO_B_ID, "repo-b", 1, 600).await;

    // Deliver Repo A job 1 and hold its container open.
    let (_, ack_a1) = harness
        .deliver_webhook(&workflow_job_payload("queued", 201, REPO_A_ID, "repo-a", None))
        .await;
    let a1_id = ack_a1["workflow_job_id"].as_i64().unwrap();
    let (a1_started, a1_gate) = harness.driver.block_job(a1_id);
    harness.driver.wait_until_started(a1_id, &a1_started).await;

    // Queue Repo A job 2 (must wait because repo-a max_concurrency=1) AND Repo B job 1 (must run immediately!).
    let (_, ack_a2) = harness
        .deliver_webhook(&workflow_job_payload("queued", 202, REPO_A_ID, "repo-a", None))
        .await;
    let a2_id = ack_a2["workflow_job_id"].as_i64().unwrap();
    let (_, _) = harness
        .deliver_webhook(&workflow_job_payload("queued", 203, REPO_B_ID, "repo-b", None))
        .await;

    // Repo B job 1 must finish while Repo A job 1 is still running (no head-of-line blocking!).
    let b1 = harness.wait_for_job_terminal(203, Duration::from_secs(5)).await;
    assert_eq!(b1.status, WorkflowJobStatus::Completed);
    assert_eq!(b1.conclusion, Some(WorkflowJobConclusion::Success));

    // Confirm Repo A job 2 has NOT started while Repo A job 1 is still active.
    let a2_mid = harness
        .app
        .scope(async || WorkflowJob::find(a2_id).await.unwrap().unwrap())
        .await;
    assert_eq!(a2_mid.status, WorkflowJobStatus::Queued);

    // Release Repo A job 1 -> SlotReleaseNotifier wakes Repo A job 2 immediately!
    a1_gate.notify_waiters();
    let a1 = harness.wait_for_job_terminal(201, Duration::from_secs(5)).await;
    let a2 = harness.wait_for_job_terminal(202, Duration::from_secs(5)).await;
    assert_eq!(a1.status, WorkflowJobStatus::Completed);
    assert_eq!(a2.status, WorkflowJobStatus::Completed);

    harness.shutdown().await;
}

#[tokio::test]
async fn cooperative_cancellation_aborts_running_container_and_cleans_up_atomically() {
    let harness = DaemonHarness::start("daemon-cancel", 2, Duration::from_secs(5)).await;
    harness.seed_repo(REPO_A_ID, "repo-a", 2, 600).await;

    let (_, ack) = harness
        .deliver_webhook(&workflow_job_payload("queued", 301, REPO_A_ID, "repo-a", None))
        .await;
    let job_id = ack["workflow_job_id"].as_i64().unwrap();
    let (started, _gate) = harness.driver.block_job(job_id);
    harness.driver.wait_until_started(job_id, &started).await;

    // Deliver `workflow_job` `completed` (`cancelled`) webhook to Webhook Ingress.
    let (status, _) = harness
        .deliver_webhook(&workflow_job_payload(
            "completed",
            301,
            REPO_A_ID,
            "repo-a",
            Some("cancelled"),
        ))
        .await;
    assert_eq!(status, StatusCode::OK);

    // Wait for container stop + removal and slot reset to idle.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if !harness.driver.removed_ids().is_empty() {
            let slot_idle = harness
                .app
                .scope(async || {
                    RunnerSlot::query()
                        .filter(RunnerSlot::status.eq(RunnerSlotStatus::Busy))
                        .count()
                        .await
                        .unwrap()
                        == 0
                })
                .await;
            if slot_idle {
                break;
            }
        }
        assert!(Instant::now() < deadline, "timed out waiting for cancelled job cleanup");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    assert_eq!(harness.driver.stopped_ids().len(), 1);
    assert_eq!(harness.driver.removed_ids().len(), 1);
    let job = harness
        .app
        .scope(async || WorkflowJob::find(job_id).await.unwrap().unwrap())
        .await;
    assert_eq!(job.status, WorkflowJobStatus::Cancelled);
    assert_eq!(job.conclusion, Some(WorkflowJobConclusion::Cancelled));
    assert!(job.duration_ms.is_some());

    harness.shutdown().await;
}

#[tokio::test]
async fn per_repo_timeout_aborts_container_and_commits_timed_out_state() {
    let harness = DaemonHarness::start("daemon-timeout", 2, Duration::from_secs(5)).await;
    harness.seed_repo(REPO_A_ID, "repo-a", 2, 1).await;

    let (_, ack) = harness
        .deliver_webhook(&workflow_job_payload("queued", 401, REPO_A_ID, "repo-a", None))
        .await;
    let job_id = ack["workflow_job_id"].as_i64().unwrap();
    let (_started, _gate) = harness.driver.block_job(job_id);

    let job = harness.wait_for_job_terminal(401, Duration::from_secs(5)).await;
    assert_eq!(job.status, WorkflowJobStatus::Completed);
    assert_eq!(job.conclusion, Some(WorkflowJobConclusion::TimedOut));
    assert!(job.duration_ms.is_some());
    assert_eq!(harness.driver.stopped_ids().len(), 1);
    assert_eq!(harness.driver.removed_ids().len(), 1);

    let busy_slots = harness
        .app
        .scope(async || {
            RunnerSlot::query()
                .filter(RunnerSlot::status.eq(RunnerSlotStatus::Busy))
                .count()
                .await
                .unwrap()
        })
        .await;
    assert_eq!(busy_slots, 0);

    harness.shutdown().await;
}

#[tokio::test]
async fn draining_state_refuses_new_admissions_and_cooperatively_cancels_in_flight_job_after_budget() {
    let mut harness = DaemonHarness::start("daemon-drain", 2, Duration::from_millis(250)).await;
    harness.seed_repo(REPO_A_ID, "repo-a", 2, 600).await;

    let (_, ack) = harness
        .deliver_webhook(&workflow_job_payload("queued", 501, REPO_A_ID, "repo-a", None))
        .await;
    let job_id = ack["workflow_job_id"].as_i64().unwrap();
    let (started, _gate) = harness.driver.block_job(job_id);
    harness.driver.wait_until_started(job_id, &started).await;

    // Mark the local node draining in DB while HTTP listeners are still up to verify webhook admission refusal.
    harness
        .app
        .scope(async || {
            let mut node = RunnerNode::query()
                .filter(RunnerNode::is_local.eq(true))
                .first()
                .await
                .unwrap()
                .unwrap();
            update!(node {
                status: RunnerNodeStatus::Draining,
            })
            .await
            .unwrap();
        })
        .await;
    let (status, ack2) = harness
        .deliver_webhook(&workflow_job_payload("queued", 502, REPO_A_ID, "repo-a", None))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ack2["status"], "ignored");
    assert_eq!(ack2["reason"], "runner_node_unavailable");

    // Trigger daemon shutdown (250ms drain budget expires -> cooperatively cancels job 501 -> joins cleanly).
    if let Some(tx) = harness.shutdown_tx.take() {
        let _ = tx.send(());
    }
    if let Some(handle) = harness.handle.take() {
        handle.await.expect("daemon task panicked").expect("clean exit");
    }

    let (job, node, busy_slots) = harness
        .app
        .scope(async || {
            let job = WorkflowJob::find(job_id).await.unwrap().unwrap();
            let node = RunnerNode::query()
                .filter(RunnerNode::is_local.eq(true))
                .first()
                .await
                .unwrap()
                .unwrap();
            let busy_slots = RunnerSlot::query()
                .filter(RunnerSlot::status.eq(RunnerSlotStatus::Busy))
                .count()
                .await
                .unwrap();
            (job, node, busy_slots)
        })
        .await;

    assert_eq!(node.status, RunnerNodeStatus::Draining);
    assert_eq!(job.status, WorkflowJobStatus::Cancelled);
    assert_eq!(busy_slots, 0);
    assert_eq!(harness.driver.removed_ids().len(), 1);
}

#[tokio::test]
async fn simulated_daemon_restart_recovers_full_state_and_runs_new_job() {
    let (db_url, db_path) = unique_sqlite_url("daemon-restart-full");
    let shared_driver = FakeContainerDriver::new();

    // Phase 1: bootstrap DB, pair app, seed crash artifacts using a bare Application (simulating killed daemon).
    let mock1 = spawn_mock_github().await;
    let raw_key = [0x42_u8; 32];
    let app_key = format!(
        "base64:{}",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, raw_key)
    );
    let encrypter = Encrypter::new(raw_key, Cipher::Aes256Cbc).unwrap();
    let encrypted_secret = encrypter.encrypt_string(WEBHOOK_SECRET).unwrap();

    let crash_app = app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_ENV", "testing".to_owned()),
            ("APP_DEBUG", "true".to_owned()),
            ("APP_KEY", app_key),
            ("DB_CONNECTION", "sqlite".to_owned()),
            ("DATABASE_URL", db_url.clone()),
            ("QUEUE_CONNECTION", "database".to_owned()),
            ("TACHYON_LOCAL_NODE_KEY", "local".to_owned()),
            ("TACHYON_LOCAL_SLOTS", "1".to_owned()),
            ("TACHYON_GITHUB_WEBHOOK_SECRET_ENCRYPTED", encrypted_secret),
            ("TACHYON_GITHUB_API_BASE_URL", mock1.base_url.clone()),
        ])
        .create();
    {
        use laravel::testing::MakesConsoleRequests;
        crash_app.command("migrate").await.assert_successful();
    }
    crash_app.boot().await.unwrap();

    let (slot_id, abandoned_job_id) = crash_app
        .scope(async || {
            app::actions::bootstrap_local_node().await.unwrap();
            let installation = create!(GithubInstallation::factory() {
                github_installation_id: INSTALLATION_ID,
                account_login: "acme-org",
            })
            .await
            .unwrap();
            let repo = create!(Repository::factory() {
                github_installation: &installation,
                github_repo_id: REPO_A_ID,
                owner: "acme-org",
                name: "repo-a",
                full_name: "acme-org/repo-a",
                max_concurrency: 1,
                timeout_seconds: 600,
            })
            .await
            .unwrap();
            let mut slot = RunnerSlot::query().first().await.unwrap().unwrap();
            update!(slot {
                status: RunnerSlotStatus::Busy,
                fencing_token: Some("dead-boot-xyz:9".to_owned()),
            })
            .await
            .unwrap();
            let job = create!(WorkflowJob::factory() {
                repository_id: repo.id,
                runner_slot_id: Some(slot.id),
                github_job_id: 601_i64,
                status: WorkflowJobStatus::InProgress,
                started_at: Some(laravel::now()),
            })
            .await
            .unwrap();
            (slot.id, job.id)
        })
        .await;
    drop(crash_app);
    drop(mock1);

    shared_driver.seed_orphaned_container(
        "orphan-from-crash",
        slot_id,
        abandoned_job_id,
        "dead-boot-xyz:9",
        "local",
    );

    // Phase 2: Boot a fresh supervised daemon against the same SQLite DB & Docker driver.
    let mock2 = spawn_mock_github().await;
    let restarted = DaemonHarness::boot_with(
        db_url,
        db_path,
        mock2,
        shared_driver.clone(),
        1,
        Duration::from_secs(5),
        false,
    )
    .await;

    // Wait for boot reconciliation to finish reconciling the abandoned job.
    let reconciled_job = restarted.wait_for_job_terminal(601, Duration::from_secs(5)).await;
    let (recovered_slot, completed_events) = restarted
        .app
        .scope(async || {
            let slot = RunnerSlot::find(slot_id).await.unwrap().unwrap();
            let events = JobEvent::query()
                .filter(JobEvent::workflow_job_id.eq(abandoned_job_id))
                .filter(JobEvent::event_type.eq(JobEventType::JobCompleted))
                .count()
                .await
                .unwrap();
            (slot, events)
        })
        .await;

    assert_eq!(reconciled_job.status, WorkflowJobStatus::Failed);
    assert_eq!(reconciled_job.conclusion, Some(WorkflowJobConclusion::Failure));
    assert!(reconciled_job.duration_ms.is_some());
    assert_eq!(completed_events, 1);
    assert_eq!(recovered_slot.status, RunnerSlotStatus::Idle);
    assert_eq!(recovered_slot.fencing_token, None);
    assert!(
        shared_driver
            .removed_ids()
            .iter()
            .any(|id| id.as_str() == "orphan-from-crash")
    );

    // Verify a brand-new job immediately leases the recovered slot and succeeds.
    let (status, _) = restarted
        .deliver_webhook(&workflow_job_payload("queued", 602, REPO_A_ID, "repo-a", None))
        .await;
    assert_eq!(status, StatusCode::OK);
    let fresh_job = restarted.wait_for_job_terminal(602, Duration::from_secs(5)).await;
    assert_eq!(fresh_job.status, WorkflowJobStatus::Completed);
    assert_eq!(fresh_job.conclusion, Some(WorkflowJobConclusion::Success));

    restarted.shutdown().await;
}

#[tokio::test]
async fn standalone_mode_db_cancellation_fallback_aborts_job_without_in_process_signal() {
    let mock = spawn_mock_github().await;
    let (db_url, db_path) = unique_sqlite_url("standalone-fallback");
    let driver = FakeContainerDriver::new();

    let raw_key = [0x42_u8; 32];
    let app_key = format!(
        "base64:{}",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, raw_key)
    );
    let encrypter = Encrypter::new(raw_key, Cipher::Aes256Cbc).unwrap();
    let encrypted_secret = encrypter.encrypt_string(WEBHOOK_SECRET).unwrap();

    let application = app::testing::configure()
        .with_envs([
            ("APP_KEY", app_key),
            ("DATABASE_URL", db_url),
            ("QUEUE_CONNECTION", "database".to_owned()),
            ("TACHYON_LOCAL_NODE_KEY", "local".to_owned()),
            ("TACHYON_LOCAL_SLOTS", "1".to_owned()),
            ("TACHYON_STANDALONE_CANCEL_POLL_MS", "50".to_owned()),
            ("TACHYON_GITHUB_WEBHOOK_SECRET_ENCRYPTED", encrypted_secret),
            ("TACHYON_GITHUB_API_BASE_URL", mock.base_url.clone()),
        ])
        .create();
    application.boot().await.unwrap();
    application.resolve::<JobContainerDriver>().await.set(driver.clone());

    // Pair GitHub App credentials directly via broker + seed repo & queued job.
    let broker = (*application.resolve::<GitHubCredentialBroker>().await).clone();
    let cancellations = (*application.resolve::<JobCancellationRegistry>().await).clone();
    let fencer = (*application.resolve::<BootFencer>().await).clone();
    let runtime = (*application.resolve::<DaemonRuntime>().await).clone();
    let drivers = (*application.resolve::<JobContainerDriver>().await).clone();
    assert!(
        !runtime.is_embedded_daemon(),
        "standalone mode must not be marked embedded"
    );

    let job_id = application
        .scope(async || {
            let session = broker.begin_pairing().await;
            let creds = app::services::github::AppPairingCredentials {
                app_id: app::support::GitHubAppId::parse(424_242).unwrap(),
                slug: app::support::NonEmptyString::parse("tachyon-test").unwrap(),
                name: None,
                html_url: None,
                webhook_url: app::support::HttpUrl::parse("https://tachyon.tailnet.ts.net/webhooks/github").unwrap(),
                private_key_pem: app::services::github::ValidatedRsaPrivateKeyPem::parse(
                    app::support::SecretString::new(TEST_RSA_PKCS1_PEM),
                )
                .unwrap(),
                webhook_secret: app::support::SecretString::new(WEBHOOK_SECRET),
                client_id: None,
                configured_via: app::models::ConfiguredVia::Manual,
            };
            session.commit_credentials(creds, async |_, _| Ok(())).await.unwrap();

            let installation = create!(GithubInstallation::factory() {
                github_installation_id: INSTALLATION_ID,
                account_login: "acme-org",
            })
            .await
            .unwrap();
            let repo = create!(Repository::factory() {
                github_installation: &installation,
                github_repo_id: REPO_A_ID,
                owner: "acme-org",
                name: "repo-a",
                full_name: "acme-org/repo-a",
                max_concurrency: 1,
                timeout_seconds: 600,
            })
            .await
            .unwrap();
            create!(WorkflowJob::factory() {
                repository_id: repo.id,
                github_job_id: 701_i64,
                status: WorkflowJobStatus::Queued,
            })
            .await
            .unwrap()
            .id
        })
        .await;

    let (started, _gate) = driver.block_job(job_id);
    let exec_app = application.clone();
    let exec_handle = tokio::spawn(async move {
        exec_app
            .scope(async || {
                RunJobWorkflow::execute(job_id, 1, &broker, &cancellations, &fencer, &runtime, &drivers).await
            })
            .await
    });

    driver.wait_until_started(job_id, &started).await;

    // Simulate another process (Webhook Ingress) marking the job Cancelled in DB without calling local JobCancellationRegistry.
    application
        .scope(async || {
            let mut job = WorkflowJob::find(job_id).await.unwrap().unwrap();
            update!(job {
                status: WorkflowJobStatus::Cancelled,
                conclusion: Some(WorkflowJobConclusion::Cancelled),
            })
            .await
            .unwrap();
        })
        .await;

    let disposition = tokio::time::timeout(Duration::from_secs(5), exec_handle)
        .await
        .expect("standalone fallback did not abort in time")
        .expect("task join")
        .expect("execute ok");
    assert_eq!(disposition, WorkflowDisposition::Settled);
    assert_eq!(driver.stopped_ids().len(), 1);
    assert_eq!(driver.removed_ids().len(), 1);

    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));
}
