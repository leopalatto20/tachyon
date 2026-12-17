#![allow(clippy::expect_used, clippy::unwrap_used)]

use crate::common;

use std::collections::HashMap;

use app::models::{
    AccountType, CacheCompression, CacheEntry, CacheEntryStatus, GithubInstallation, JobEvent, JobEventLevel,
    JobEventType, Repository, RunnerNode, RunnerNodeStatus, RunnerSlot, RunnerSlotStatus, WorkflowJob,
    WorkflowJobConclusion, WorkflowJobStatus,
};
use laravel::db::{self, Json};
use laravel::model::{create, update};
use laravel::testing::prelude::*;

#[laravel::test]
async fn sqlite_connection_enforces_wal_foreign_keys_synchronous_and_busy_timeout(
    _app: Application,
) -> laravel::Result<()> {
    let journal_mode: String = db::query!("PRAGMA journal_mode")
        .scalar::<String>()
        .await?
        .expect("journal_mode pragma should return a value");
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

    let foreign_keys: i64 = db::query!("PRAGMA foreign_keys")
        .scalar::<i64>()
        .await?
        .expect("foreign_keys pragma should return a value");
    assert_eq!(foreign_keys, 1);

    let busy_timeout: i64 = db::query!("PRAGMA busy_timeout")
        .scalar::<i64>()
        .await?
        .expect("busy_timeout pragma should return a value");
    assert_eq!(busy_timeout, 5000);

    // SQLite represents synchronous=NORMAL as 1.
    let synchronous: i64 = db::query!("PRAGMA synchronous")
        .scalar::<i64>()
        .await?
        .expect("synchronous pragma should return a value");
    assert_eq!(synchronous, 1);

    Ok(())
}

#[laravel::test]
async fn github_installations_and_repositories_crud_encryption_and_constraints(
    app: Application,
) -> laravel::Result<()> {
    let installation = create!(GithubInstallation::factory() {
        github_installation_id: 42_001_i64,
        account_login: "tachyon-org",
        account_type: AccountType::Organization,
    })
    .await?;

    let mut extra_env = HashMap::new();
    extra_env.insert(
        "CARGO_REGISTRIES_PRIVATE_TOKEN".to_string(),
        "super-secret-token".to_string(),
    );

    let mut repo = create!(Repository {
        github_installation_id: installation.id,
        github_repo_id: 99_001_i64,
        owner: "tachyon-org",
        name: "tachyon",
        full_name: "tachyon-org/tachyon",
        docker_enabled: true,
        timeout_seconds: 1800,
        max_concurrency: 4,
        labels_json: Json(vec!["self-hosted".to_string(), "linux".to_string()]),
        extra_env_enc: extra_env.clone(),
    })
    .await?;

    let loaded_repo = Repository::query()
        .with(Repository::github_installation)
        .find_or_fail(repo.id)
        .await?;
    assert!(loaded_repo.docker_enabled);
    assert_eq!(loaded_repo.timeout_seconds, 1800);
    assert_eq!(loaded_repo.max_concurrency, 4);
    assert_eq!(loaded_repo.labels_json.0, vec!["self-hosted", "linux"]);
    assert_eq!(
        loaded_repo
            .extra_env_enc
            .as_ref()
            .and_then(|env| env.get("CARGO_REGISTRIES_PRIVATE_TOKEN"))
            .map(String::as_str),
        Some("super-secret-token")
    );
    assert_eq!(loaded_repo.github_installation.account_login, "tachyon-org");

    // Verify ciphertext is stored in SQLite, not plaintext.
    let repo_id = repo.id;
    let raw_cipher: String = db::query!("SELECT extra_env_enc FROM repositories WHERE id = {repo_id}")
        .scalar::<String>()
        .await?
        .expect("extra_env_enc should be stored");
    assert!(!raw_cipher.contains("super-secret-token"));

    update!(repo {
        docker_enabled: false,
        max_concurrency: 8,
    })
    .await?;
    assert!(!repo.docker_enabled);
    assert_eq!(repo.max_concurrency, 8);

    // Unique constraint on github_installation_id.
    let dup_inst = create!(GithubInstallation::factory() {
        github_installation_id: 42_001_i64,
    })
    .await;
    assert!(db::is_unique_violation(
        &dup_inst.expect_err("duplicate installation should fail")
    ));

    // Unique constraint on (owner, name).
    let dup_repo = create!(Repository::factory() {
        github_installation_id: installation.id,
        owner: "tachyon-org",
        name: "tachyon",
    })
    .await;
    assert!(db::is_unique_violation(
        &dup_repo.expect_err("duplicate repo owner/name should fail")
    ));

    // Foreign key constraint on github_installation_id.
    let bad_fk = create!(Repository::factory() {
        github_installation_id: 999_999_999_i64,
    })
    .await;
    assert!(db::is_foreign_key_violation(
        &bad_fk.expect_err("missing installation FK should fail")
    ));

    // Cascade delete from installation to repository.
    installation.delete().await?;
    app.assert_model_missing(&repo).await;

    Ok(())
}

#[laravel::test]
async fn runner_nodes_and_runner_slots_crud_and_constraints(app: Application) -> laravel::Result<()> {
    let mut node = create!(RunnerNode::factory() {
        node_key: "remote-arm64-1",
        name: "Remote ARM64",
        status: RunnerNodeStatus::Online,
        max_slots: 2,
    })
    .await?;

    let mut slot0 = create!(RunnerSlot {
        runner_node_id: node.id,
        slot_index: 0,
        name: "remote-arm64-1-slot-0",
        status: RunnerSlotStatus::Idle,
    })
    .await?;

    let slot1 = create!(RunnerSlot {
        runner_node_id: node.id,
        slot_index: 1,
        name: "remote-arm64-1-slot-1",
        status: RunnerSlotStatus::Idle,
    })
    .await?;

    update!(slot0 {
        status: RunnerSlotStatus::Busy
    })
    .await?;
    update!(node {
        status: RunnerNodeStatus::Draining
    })
    .await?;

    let loaded_node = RunnerNode::query()
        .with(RunnerNode::runner_slots)
        .find_or_fail(node.id)
        .await?;
    assert_eq!(loaded_node.status, RunnerNodeStatus::Draining);
    assert_eq!(loaded_node.runner_slots.len(), 2);

    // Unique constraint on node_key.
    let dup_node = create!(RunnerNode::factory() {
        node_key: "remote-arm64-1",
    })
    .await;
    assert!(db::is_unique_violation(
        &dup_node.expect_err("duplicate node_key should fail")
    ));

    // Unique constraint on (runner_node_id, slot_index).
    let dup_slot = create!(RunnerSlot {
        runner_node_id: node.id,
        slot_index: 0,
        name: "duplicate-slot",
        status: RunnerSlotStatus::Idle,
    })
    .await;
    assert!(db::is_unique_violation(
        &dup_slot.expect_err("duplicate (runner_node_id, slot_index) should fail")
    ));

    // Foreign key constraint on runner_node_id.
    let bad_slot = create!(RunnerSlot {
        runner_node_id: 999_999_999_i64,
        slot_index: 0,
        name: "orphan-slot",
        status: RunnerSlotStatus::Idle,
    })
    .await;
    assert!(db::is_foreign_key_violation(
        &bad_slot.expect_err("missing runner_node FK should fail")
    ));

    // Cascade delete from runner_node to runner_slots.
    node.delete().await?;
    app.assert_model_missing(&slot0).await;
    app.assert_model_missing(&slot1).await;

    Ok(())
}

#[laravel::test]
async fn workflow_jobs_job_events_and_cache_entries_crud_and_constraints(app: Application) -> laravel::Result<()> {
    let repo = Repository::factory().create().await?;
    let slot = RunnerSlot::factory().create().await?;

    let mut job = create!(WorkflowJob {
        repository_id: repo.id,
        runner_slot_id: Some(slot.id),
        github_job_id: 777_001_i64,
        github_run_id: 555_001_i64,
        job_name: "cargo-test",
        status: WorkflowJobStatus::Queued,
    })
    .await?;

    let event = create!(JobEvent {
        workflow_job_id: job.id,
        sequence: 1,
        event_type: JobEventType::SlotAssigned,
        level: JobEventLevel::Info,
        message: "Assigned to runner slot",
        payload_json: Some(json!({ "slot_id": slot.id })),
        occurred_at: laravel::now(),
    })
    .await?;

    let mut cache = create!(CacheEntry {
        repository_id: repo.id,
        cache_key: "cargo-target-main",
        cache_version: "v1-sha256",
        storage_path: "caches/cargo-target-main/v1.tar.zst",
        size_bytes: 1_048_576_i64,
        compression: CacheCompression::Zstd,
        status: CacheEntryStatus::Pending,
    })
    .await?;

    update!(job {
        status: WorkflowJobStatus::Completed,
        conclusion: Some(WorkflowJobConclusion::Success),
        completed_at: Some(laravel::now()),
    })
    .await?;
    update!(cache {
        status: CacheEntryStatus::Committed,
        last_accessed_at: Some(laravel::now()),
    })
    .await?;

    let loaded_job = WorkflowJob::query()
        .with((
            WorkflowJob::repository,
            WorkflowJob::runner_slot,
            WorkflowJob::job_events,
        ))
        .find_or_fail(job.id)
        .await?;
    assert_eq!(loaded_job.status, WorkflowJobStatus::Completed);
    assert_eq!(loaded_job.conclusion, Some(WorkflowJobConclusion::Success));
    assert_eq!(loaded_job.repository.id, repo.id);
    assert_eq!(loaded_job.runner_slot.as_ref().map(|s| s.id), Some(slot.id));
    assert_eq!(loaded_job.job_events.len(), 1);
    assert_eq!(loaded_job.job_events[0].id, event.id);

    // Unique constraints.
    let dup_job = create!(WorkflowJob::factory() {
        repository_id: repo.id,
        github_job_id: 777_001_i64,
    })
    .await;
    assert!(db::is_unique_violation(
        &dup_job.expect_err("duplicate github_job_id should fail")
    ));

    let dup_event = create!(JobEvent {
        workflow_job_id: job.id,
        sequence: 1,
        event_type: JobEventType::LogChunk,
        message: "duplicate sequence",
        occurred_at: laravel::now(),
    })
    .await;
    assert!(db::is_unique_violation(
        &dup_event.expect_err("duplicate (workflow_job_id, sequence) should fail")
    ));

    let dup_cache = create!(CacheEntry {
        repository_id: repo.id,
        cache_key: "cargo-target-main",
        cache_version: "v1-sha256",
        storage_path: "caches/duplicate.tar.zst",
    })
    .await;
    assert!(db::is_unique_violation(
        &dup_cache.expect_err("duplicate cache key+version should fail")
    ));

    // Foreign key constraints.
    let bad_event = create!(JobEvent {
        workflow_job_id: 999_999_999_i64,
        sequence: 1,
        event_type: JobEventType::Error,
        message: "orphan",
        occurred_at: laravel::now(),
    })
    .await;
    assert!(db::is_foreign_key_violation(
        &bad_event.expect_err("missing workflow_job FK should fail")
    ));

    let bad_cache = create!(CacheEntry {
        repository_id: 999_999_999_i64,
        cache_key: "orphan",
        cache_version: "v1",
        storage_path: "caches/orphan.tar.zst",
    })
    .await;
    assert!(db::is_foreign_key_violation(
        &bad_cache.expect_err("missing repository FK should fail")
    ));

    // Deleting runner_slot sets workflow_jobs.runner_slot_id to NULL.
    slot.delete().await?;
    let reloaded_job = WorkflowJob::find_or_fail(job.id).await?;
    assert_eq!(reloaded_job.runner_slot_id, None);

    // Deleting repository cascades to workflow_jobs, job_events, and cache_entries.
    repo.delete().await?;
    app.assert_model_missing(&job).await;
    app.assert_model_missing(&event).await;
    app.assert_model_missing(&cache).await;

    Ok(())
}

#[tokio::test]
async fn write_transaction_serializes_concurrent_sqlite_read_then_write_transactions() {
    let (db_url, db_path) = common::unique_sqlite_url("write-tx-regression");
    let application = app::testing::configure().with_envs([("DATABASE_URL", db_url)]).create();
    application.boot().await.expect("boot app");

    let repo_id = application
        .scope(async || {
            let repo = Repository::factory().create().await.expect("create repo");
            repo.id
        })
        .await;

    let app_a = application.clone();
    let app_b = application.clone();
    let task_a = tokio::spawn(async move {
        app_a
            .scope(async || {
                app::support::write_transaction(async |_| {
                    let count = WorkflowJob::query()
                        .filter(WorkflowJob::repository_id.eq(repo_id))
                        .count()
                        .await?;
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    create!(WorkflowJob {
                        repository_id: repo_id,
                        github_job_id: 900_001_i64,
                        github_run_id: 900_001_i64,
                        job_name: format!("job-a-{count}"),
                        status: WorkflowJobStatus::Queued,
                    })
                    .await?;
                    Ok(())
                })
                .await
            })
            .await
    });
    let task_b = tokio::spawn(async move {
        app_b
            .scope(async || {
                app::support::write_transaction(async |_| {
                    let count = WorkflowJob::query()
                        .filter(WorkflowJob::repository_id.eq(repo_id))
                        .count()
                        .await?;
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    create!(WorkflowJob {
                        repository_id: repo_id,
                        github_job_id: 900_002_i64,
                        github_run_id: 900_002_i64,
                        job_name: format!("job-b-{count}"),
                        status: WorkflowJobStatus::Queued,
                    })
                    .await?;
                    Ok(())
                })
                .await
            })
            .await
    });

    let (res_a, res_b) = tokio::join!(task_a, task_b);
    res_a
        .expect("task_a join")
        .expect("concurrent write_transaction A must not fail with SQLITE_BUSY");
    res_b
        .expect("task_b join")
        .expect("concurrent write_transaction B must not fail with SQLITE_BUSY");

    let total = application
        .scope(async || {
            WorkflowJob::query()
                .filter(WorkflowJob::repository_id.eq(repo_id))
                .count()
                .await
                .expect("count jobs")
        })
        .await;
    assert_eq!(total, 2);

    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("sqlite-shm"));
}
