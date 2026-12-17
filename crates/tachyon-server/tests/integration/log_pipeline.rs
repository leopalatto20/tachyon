#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::Write;
use std::time::Duration;

use app::http::middleware::{GITHUB_SIGNATURE_256_HEADER, TAILSCALE_USER_LOGIN_HEADER};
use app::http::surfaces::GITHUB_EVENT_HEADER;
use app::models::{
    AccountType, GithubInstallation, JobEvent, JobEventType, Repository, WorkflowJob, WorkflowJobStatus,
};
use app::services::docker::{
    ContainerDriver, ContainerExit, ContainerId, ContainerLabels, ContainerLogChunk, ContainerLogStream,
    ContainerRunOutcome, ContainerSpec, DockerDriverError, FencingToken, ManagedContainer, StopOutcome,
    run_ephemeral_container_with_logs,
};
use app::services::logs::{LogReadQuery, LogService, STEP_ERROR_TAIL_CAPACITY};
use app::services::proxy::{WiretapDirection, WiretapEvent, WiretapKind};
use app::services::{DaemonRuntime, JobEventBroadcaster};
use app::support::{NonEmptyString, RunnerSlotId, WorkflowJobId};
use bytes::Bytes;
use flate2::Compression;
use flate2::write::GzEncoder;
use hmac::{Hmac, KeyInit, Mac};
use http::StatusCode;
use laravel::db::Json;
use laravel::model::create;
use serde_json::json;
use sha2::Sha256;
use tachyon_shared::{JobLogLine, JobLogStreamComplete, JobLogsResponse, LogSource, StepLogStatus};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::common::{self, TestApp, TestAppOptions};

fn sign_webhook(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("hmac");
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

fn gzip_bytes(raw: &[u8]) -> Bytes {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(raw).expect("gzip write");
    Bytes::from(encoder.finish().expect("gzip finish"))
}

async fn seed_tracked_job(server: &TestApp, github_repo_id: i64, github_job_id: i64) -> WorkflowJob {
    server
        .app
        .scope(async || {
            let installation = create!(GithubInstallation {
                github_installation_id: 900_000 + github_repo_id,
                account_login: "tachyon-org".to_owned(),
                account_type: AccountType::Organization,
                target_id: 1000,
                permissions_json: json!({}),
            })
            .await
            .expect("create installation");

            let repo = create!(Repository {
                github_installation_id: installation.id,
                github_repo_id: github_repo_id,
                owner: "tachyon-org".to_owned(),
                name: "demo".to_owned(),
                full_name: "tachyon-org/demo".to_owned(),
                enabled: true,
                labels_json: Json(vec!["self-hosted".to_owned()]),
                max_concurrency: 2,
                timeout_seconds: 1800,
            })
            .await
            .expect("create repo");

            create!(WorkflowJob {
                repository_id: repo.id,
                github_job_id: github_job_id,
                github_run_id: 7000 + github_job_id,
                run_attempt: 1,
                workflow_name: Some("CI".to_owned()),
                job_name: "test-suite".to_owned(),
                status: WorkflowJobStatus::InProgress,
                labels_json: Json(vec!["self-hosted".to_owned()]),
            })
            .await
            .expect("create workflow job")
        })
        .await
}

struct WiretapStreamInput<'a> {
    stream_id: u64,
    job_id: i64,
    method: &'a str,
    path: &'a str,
    content_encoding: Option<&'a str>,
    content_type: Option<&'a str>,
    payload: Bytes,
}

async fn send_wiretap_stream(logs: &LogService, input: WiretapStreamInput<'_>) {
    let WiretapStreamInput {
        stream_id,
        job_id,
        method,
        path,
        content_encoding,
        content_type,
        payload,
    } = input;
    let mid = payload.len() / 2;
    if mid > 0 {
        logs.ingest_wiretap_event(WiretapEvent {
            stream_id,
            job_id,
            host: "pipelinesghubeus1.actions.githubusercontent.com".to_owned(),
            method: method.to_owned(),
            path: path.to_owned(),
            direction: WiretapDirection::Request,
            content_encoding: content_encoding.map(str::to_owned),
            content_type: content_type.map(str::to_owned),
            kind: WiretapKind::Chunk(payload.slice(..mid)),
        })
        .await;
    }
    if mid < payload.len() {
        logs.ingest_wiretap_event(WiretapEvent {
            stream_id,
            job_id,
            host: "pipelinesghubeus1.actions.githubusercontent.com".to_owned(),
            method: method.to_owned(),
            path: path.to_owned(),
            direction: WiretapDirection::Request,
            content_encoding: content_encoding.map(str::to_owned),
            content_type: content_type.map(str::to_owned),
            kind: WiretapKind::Chunk(payload.slice(mid..)),
        })
        .await;
    }
    logs.ingest_wiretap_event(WiretapEvent {
        stream_id,
        job_id,
        host: "pipelinesghubeus1.actions.githubusercontent.com".to_owned(),
        method: method.to_owned(),
        path: path.to_owned(),
        direction: WiretapDirection::Request,
        content_encoding: content_encoding.map(str::to_owned),
        content_type: content_type.map(str::to_owned),
        kind: WiretapKind::EndOfStream {
            dropped_chunks: 0,
            truncated: false,
        },
    })
    .await;
}

#[tokio::test]
async fn wiretap_pipeline_masks_secrets_projects_60_line_error_tail_dedups_with_webhooks_and_serves_indexed_logs() {
    let (db_url, db_path) = common::unique_sqlite_url("log-pipeline");
    let server = common::spawn_app_with(TestAppOptions {
        database_url: Some(db_url),
        ..Default::default()
    })
    .await;

    let job = seed_tracked_job(&server, 5501, 8801).await;
    let logs = (*server.app.resolve::<LogService>().await).clone();
    let events = (*server.app.resolve::<JobEventBroadcaster>().await).clone();
    let mut event_rx = events.subscribe();

    // Register injected secrets for this job.
    logs.register_job_secrets(job.id, ["jit_secret_token_xyz".to_owned()]);

    // 1. Timeline update: Step 1 starts (gzipped JSON).
    let step1_start = json!({
        "value": [{
            "id": "rec-1",
            "type": "Task",
            "name": "Checkout",
            "order": 1,
            "state": "inProgress",
            "startTime": "2026-12-17T08:00:00Z"
        }]
    });
    send_wiretap_stream(
        &logs,
        WiretapStreamInput {
            stream_id: 1,
            job_id: job.id,
            method: "PATCH",
            path: "/_apis/distributedtask/hubs/Actions/plans/p1/timelines/t1/records",
            content_encoding: Some("gzip"),
            content_type: Some("application/json"),
            payload: gzip_bytes(&serde_json::to_vec(&step1_start).unwrap()),
        },
    )
    .await;

    let notif = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
        .await
        .expect("step_started broadcast timeout")
        .expect("step_started event");
    assert_eq!(notif.event_type, JobEventType::StepStarted);
    assert_eq!(notif.dedup_key.as_deref(), Some("step:1:started"));

    // 2. Step 1 log feed with injected secret + dynamic ::add-mask:: secret (gzipped JSON feed).
    let step1_feed = json!({
        "value": [
            "Using JIT jit_secret_token_xyz",
            "::add-mask::dynamic_secret_999",
            "Deploying with dynamic_secret_999"
        ]
    });
    send_wiretap_stream(
        &logs,
        WiretapStreamInput {
            stream_id: 2,
            job_id: job.id,
            method: "POST",
            path: "/_apis/distributedtask/hubs/Actions/plans/p1/timelines/t1/records/rec-1/feed",
            content_encoding: Some("gzip"),
            content_type: Some("application/json"),
            payload: gzip_bytes(&serde_json::to_vec(&step1_feed).unwrap()),
        },
    )
    .await;

    // 3. Step 1 completes successfully, Step 2 starts.
    let step1_done_step2_start = json!({
        "value": [
            {
                "id": "rec-1",
                "type": "Task",
                "name": "Checkout",
                "order": 1,
                "state": "completed",
                "result": "succeeded",
                "finishTime": "2026-12-17T08:00:05Z"
            },
            {
                "id": "rec-2",
                "type": "Task",
                "name": "Run Cargo Test",
                "order": 2,
                "state": "inProgress",
                "startTime": "2026-12-17T08:00:06Z",
                "log": { "id": 42 }
            }
        ]
    });
    send_wiretap_stream(
        &logs,
        WiretapStreamInput {
            stream_id: 3,
            job_id: job.id,
            method: "PATCH",
            path: "/_apis/distributedtask/hubs/Actions/plans/p1/timelines/t1/records",
            content_encoding: None,
            content_type: Some("application/json"),
            payload: Bytes::from(serde_json::to_vec(&step1_done_step2_start).unwrap()),
        },
    )
    .await;

    // 4. Step 2 emits 75 lines via gzipped text log upload to /logs/42 (exceeding 60-line error-tail cap).
    let mut step2_text = String::new();
    for i in 1..=75 {
        step2_text.push_str(&format!("cargo test failure output line {i}\n"));
    }
    send_wiretap_stream(
        &logs,
        WiretapStreamInput {
            stream_id: 4,
            job_id: job.id,
            method: "POST",
            path: "/_apis/distributedtask/hubs/Actions/plans/p1/logs/42",
            content_encoding: Some("gzip"),
            content_type: Some("text/plain"),
            payload: gzip_bytes(step2_text.as_bytes()),
        },
    )
    .await;

    // 5. Step 2 fails -> commits `step_failed` with 60-line trimmed error_tail.
    let step2_fail = json!({
        "value": [{
            "id": "rec-2",
            "type": "Task",
            "name": "Run Cargo Test",
            "order": 2,
            "state": "completed",
            "result": "failed",
            "finishTime": "2026-12-17T08:00:15Z"
        }]
    });
    send_wiretap_stream(
        &logs,
        WiretapStreamInput {
            stream_id: 5,
            job_id: job.id,
            method: "PATCH",
            path: "/_apis/distributedtask/hubs/Actions/plans/p1/timelines/t1/records",
            content_encoding: None,
            content_type: Some("application/json"),
            payload: Bytes::from(serde_json::to_vec(&step2_fail).unwrap()),
        },
    )
    .await;

    // Verify `step_failed` event was broadcast with 60-line error_tail (lines 16..=75).
    let mut saw_step_failed = None;
    for _ in 0..5 {
        let ev = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
            .await
            .expect("broadcast timeout")
            .expect("event");
        if ev.event_type == JobEventType::StepFailed {
            saw_step_failed = Some(ev);
            break;
        }
    }
    let failed_event = saw_step_failed.expect("expected step_failed broadcast");
    assert_eq!(failed_event.dedup_key.as_deref(), Some("step:2:completed"));
    let tail = failed_event.payload["error_tail"].as_array().expect("error_tail array");
    assert_eq!(tail.len(), STEP_ERROR_TAIL_CAPACITY);
    assert_eq!(tail[0], "cargo test failure output line 16");
    assert_eq!(tail[59], "cargo test failure output line 75");

    // 6. Deliver GitHub `workflow_job` `completed` webhook for the same job & steps -> ZERO duplicate step events!
    let webhook_body = serde_json::to_vec(&json!({
        "action": "completed",
        "workflow_job": {
            "id": 8801,
            "run_id": 15801,
            "name": "test-suite",
            "conclusion": "failure",
            "labels": ["self-hosted"],
            "created_at": "2026-12-17T07:59:55Z",
            "started_at": "2026-12-17T08:00:00Z",
            "completed_at": "2026-12-17T08:00:16Z",
            "steps": [
                {
                    "name": "Checkout",
                    "number": 1,
                    "status": "completed",
                    "conclusion": "success",
                    "started_at": "2026-12-17T08:00:00Z",
                    "completed_at": "2026-12-17T08:00:05Z"
                },
                {
                    "name": "Run Cargo Test",
                    "number": 2,
                    "status": "completed",
                    "conclusion": "failure",
                    "started_at": "2026-12-17T08:00:06Z",
                    "completed_at": "2026-12-17T08:00:15Z"
                }
            ]
        },
        "repository": {
            "id": 5501,
            "name": "demo",
            "full_name": "tachyon-org/demo",
            "owner": { "login": "tachyon-org" }
        }
    }))
    .unwrap();
    let sig = sign_webhook(server.webhook_secret.as_deref().unwrap(), &webhook_body);
    let resp = server
        .client
        .post(server.webhook_url("/webhooks/github"))
        .header(GITHUB_EVENT_HEADER, "workflow_job")
        .header(GITHUB_SIGNATURE_256_HEADER, sig)
        .body(webhook_body)
        .send()
        .await
        .expect("webhook request");
    assert_eq!(resp.status(), StatusCode::OK);

    let db_events = server
        .app
        .scope(async || {
            JobEvent::query()
                .filter(JobEvent::workflow_job_id.eq(job.id))
                .order_by(JobEvent::sequence.asc())
                .get()
                .await
                .expect("query job_events")
        })
        .await;
    let step_keys: Vec<&str> = db_events
        .iter()
        .filter_map(|e| e.dedup_key.as_deref())
        .filter(|k| k.starts_with("step:"))
        .collect();
    assert_eq!(
        step_keys,
        vec![
            "step:1:started",
            "step:1:completed",
            "step:2:started",
            "step:2:completed",
        ],
        "wiretap and webhook step events must deduplicate cleanly"
    );

    // 7. Query `GET /api/v1/jobs/{id}/logs` with --step, --failed-only, and --tail.
    let step1_resp: JobLogsResponse = server
        .client
        .get(server.control_url(&format!("/api/v1/jobs/{}/logs?step=1", job.id)))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .send()
        .await
        .expect("step 1 logs")
        .json()
        .await
        .expect("step 1 json");
    assert_eq!(step1_resp.lines.len(), 3);
    assert_eq!(step1_resp.lines[0].line, "Using JIT ***");
    assert_eq!(step1_resp.lines[1].line, "::add-mask::***");
    assert_eq!(step1_resp.lines[2].line, "Deploying with ***");

    let failed_resp: JobLogsResponse = server
        .client
        .get(server.control_url(&format!("/api/v1/jobs/{}/logs?failed_only=true&tail=5", job.id)))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .send()
        .await
        .expect("failed logs")
        .json()
        .await
        .expect("failed json");
    assert_eq!(failed_resp.lines.len(), 5);
    assert_eq!(failed_resp.lines[0].line, "cargo test failure output line 71");
    assert_eq!(failed_resp.lines[4].line, "cargo test failure output line 75");
    assert!(
        failed_resp
            .steps
            .iter()
            .any(|s| s.step_number == 2 && s.status == StepLogStatus::Failed)
    );

    // Verify raw secrets never touched NVMe disk.
    let on_disk = std::fs::read_to_string(server.logs_dir.join(format!("{}.log", job.id))).expect("read .log");
    assert!(!on_disk.contains("jit_secret_token_xyz"));
    assert!(!on_disk.contains("dynamic_secret_999"));

    server.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_file(db_path);
}

#[tokio::test]
async fn sse_stream_supports_last_event_id_resumption_lagged_nvme_resync_and_terminal_complete_eviction() {
    let (db_url, db_path) = common::unique_sqlite_url("log-sse");
    let server = common::spawn_app_with(TestAppOptions {
        database_url: Some(db_url),
        ..Default::default()
    })
    .await;

    let job = seed_tracked_job(&server, 5502, 8802).await;
    let logs = (*server.app.resolve::<LogService>().await).clone();

    // Persist initial lines 1..=3 before SSE client connects.
    logs.ingest_container_chunk(
        job.id,
        ContainerLogChunk {
            stream: ContainerLogStream::Stdout,
            bytes: Bytes::from_static(b"boot line 1\nboot line 2\nboot line 3\n"),
        },
    );

    // Connect to SSE stream with Last-Event-ID: 1 -> must replay 2, 3, then receive live 4, then complete!
    let mut sse_resp = server
        .client
        .get(server.control_url(&format!("/api/v1/jobs/{}/logs/stream", job.id)))
        .header(TAILSCALE_USER_LOGIN_HEADER, "alice@example.com")
        .header("Last-Event-ID", "1")
        .send()
        .await
        .expect("sse connect");
    assert_eq!(sse_resp.status(), StatusCode::OK);

    // Give the handler a moment to register its subscription, then publish live line 4 and settle job.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(logs.hub().has_job(job.id), "hub should track active SSE subscriber");

    logs.ingest_container_chunk(
        job.id,
        ContainerLogChunk {
            stream: ContainerLogStream::Stderr,
            bytes: Bytes::from_static(b"live stderr line 4\n"),
        },
    );
    logs.complete_job(job.id, "completed", Some("success"));
    assert!(!logs.hub().has_job(job.id), "hub must be evicted once job settles");

    let mut body = String::new();
    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(3), sse_resp.chunk())
        .await
        .expect("sse chunk timeout")
        .expect("sse chunk err")
    {
        body.push_str(&String::from_utf8_lossy(&chunk));
    }

    let mut seen_seqs = Vec::new();
    let mut saw_complete = None;
    for block in body.split("\n\n") {
        let mut event_name = None;
        let mut data = None;
        for line in block.lines() {
            if let Some(ev) = line.strip_prefix("event:") {
                event_name = Some(ev.trim());
            } else if let Some(d) = line.strip_prefix("data:") {
                data = Some(d.trim());
            }
        }
        match (event_name, data) {
            (Some("log"), Some(json_str)) => {
                let entry: JobLogLine = serde_json::from_str(json_str).expect("parse log event");
                seen_seqs.push(entry.seq);
            }
            (Some("complete"), Some(json_str)) => {
                let done: JobLogStreamComplete = serde_json::from_str(json_str).expect("parse complete");
                saw_complete = Some(done);
            }
            _ => {}
        }
    }

    assert_eq!(seen_seqs, vec![2, 3, 4], "expected resumed replay [2, 3] + live [4]");
    let done = saw_complete.expect("expected terminal complete SSE event");
    assert_eq!(done.job_id, job.id);
    assert_eq!(done.status, "completed");
    assert_eq!(done.conclusion.as_deref(), Some("success"));
    assert_eq!(done.last_seq, 4);

    // Also prove RecvError::Lagged recovery on a small-capacity hub (capacity 8, burst 30 lines).
    let lag_dir = std::env::temp_dir().join(format!("tachyon-lag-test-{}", Uuid::new_v4()));
    let small_logs = LogService::new(
        lag_dir.clone(),
        1024 * 1024,
        Duration::from_secs(3600),
        DaemonRuntime::new(),
        8,
    );
    let mut rx = small_logs.subscribe(500);
    for i in 1..=30 {
        small_logs.ingest_container_chunk(
            500,
            ContainerLogChunk {
                stream: ContainerLogStream::Stdout,
                bytes: Bytes::from(format!("burst line {i}\n")),
            },
        );
    }
    assert!(
        matches!(
            rx.recv().await,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_))
        ),
        "small hub must trigger Lagged on burst"
    );
    // NVMe re-sync recovers every line 1..=30 with zero gaps.
    let resynced = small_logs.read_logs_after_seq(500, 0).expect("resync from NVMe");
    assert_eq!(resynced.len(), 30);
    assert_eq!(resynced.first().unwrap().seq, 1);
    assert_eq!(resynced.last().unwrap().seq, 30);

    let _ = std::fs::remove_dir_all(&lag_dir);
    server.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_file(db_path);
}

#[tokio::test]
async fn container_driver_fallback_streams_demultiplexed_stdout_stderr_and_wiretap_dropped_chunks_marker() {
    struct FakeLogDriver;

    impl ContainerDriver for FakeLogDriver {
        async fn create(&self, _spec: &ContainerSpec) -> Result<ContainerId, DockerDriverError> {
            Ok(ContainerId::parse("fake-log-ctr").expect("valid id"))
        }
        async fn start(&self, _id: &ContainerId) -> Result<(), DockerDriverError> {
            Ok(())
        }
        async fn wait(&self, _id: &ContainerId) -> Result<ContainerExit, DockerDriverError> {
            tokio::time::sleep(Duration::from_millis(60)).await;
            Ok(ContainerExit {
                status_code: 1,
                error: Some("runner crashed".to_owned()),
            })
        }
        async fn stop(&self, _id: &ContainerId, _grace: Duration) -> Result<StopOutcome, DockerDriverError> {
            Ok(StopOutcome::Graceful)
        }
        async fn remove(&self, _id: &ContainerId) -> Result<(), DockerDriverError> {
            Ok(())
        }
        async fn list_managed(&self) -> Result<Vec<ManagedContainer>, DockerDriverError> {
            Ok(Vec::new())
        }
        async fn stream_logs(
            &self,
            _id: &ContainerId,
            tx: mpsc::Sender<ContainerLogChunk>,
            _cancel: CancellationToken,
        ) -> Result<(), DockerDriverError> {
            let _ = tx
                .send(ContainerLogChunk {
                    stream: ContainerLogStream::Stdout,
                    bytes: Bytes::from_static(b"Runner starting with secret_abc"),
                })
                .await;
            let _ = tx
                .send(ContainerLogChunk {
                    stream: ContainerLogStream::Stdout,
                    bytes: Bytes::from_static(b"\nConnected to GitHub\n"),
                })
                .await;
            let _ = tx
                .send(ContainerLogChunk {
                    stream: ContainerLogStream::Stderr,
                    bytes: Bytes::from_static(b"fatal: runner process crashed"),
                })
                .await;
            Ok(())
        }
    }

    let dir = std::env::temp_dir().join(format!("tachyon-ctr-fallback-{}", Uuid::new_v4()));
    let logs = LogService::new(
        dir.clone(),
        1024 * 1024,
        Duration::from_secs(3600),
        DaemonRuntime::new(),
        64,
    );
    logs.register_job_secrets(777, ["secret_abc".to_owned()]);

    let labels = ContainerLabels::new(
        RunnerSlotId::new(1),
        WorkflowJobId::new(777),
        FencingToken::new("boot-test", 1),
    );
    let spec = ContainerSpec::new(NonEmptyString::parse("tachyon-runner:local").unwrap(), labels);

    let sink = logs.container_log_sink(777);
    let outcome = run_ephemeral_container_with_logs(&FakeLogDriver, &spec, CancellationToken::new(), Some(sink))
        .await
        .expect("run container");
    assert!(matches!(outcome, ContainerRunOutcome::Exited(exit) if exit.status_code == 1));

    // Also inject a wiretap EndOfStream with dropped_chunks > 0 to prove truncation markers surface.
    logs.ingest_wiretap_event(WiretapEvent {
        stream_id: 99,
        job_id: 777,
        host: "pipelines.actions.githubusercontent.com".to_owned(),
        method: "POST".to_owned(),
        path: "/_apis/logs/steps/1".to_owned(),
        direction: WiretapDirection::Request,
        content_encoding: None,
        content_type: Some("text/plain".to_owned()),
        kind: WiretapKind::EndOfStream {
            dropped_chunks: 3,
            truncated: true,
        },
    })
    .await;

    // Wait briefly for container log sink task to drain its channel.
    tokio::time::sleep(Duration::from_millis(50)).await;
    logs.flush_container_partials(777);

    let persisted = logs.read_logs(777, LogReadQuery::default()).expect("read logs");
    assert!(
        persisted
            .lines
            .iter()
            .any(|l| { l.source == LogSource::ContainerStdout && l.line == "Runner starting with ***" })
    );
    assert!(
        persisted
            .lines
            .iter()
            .any(|l| { l.source == LogSource::ContainerStderr && l.line == "fatal: runner process crashed" })
    );
    assert!(
        persisted
            .lines
            .iter()
            .any(|l| { l.source == LogSource::System && l.line.contains("dropped 3 chunk(s)") })
    );

    let _ = std::fs::remove_dir_all(&dir);
}
