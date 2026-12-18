//! Embedded database queue worker pool supervised by `tachyon-server serve`.
//!
//! Operates directly on `laravel::queue`'s standard `jobs` and `failed_jobs` tables so standalone
//! `queue:work` and the embedded daemon worker pool remain 100% wire-compatible while giving
//! `serve` shared `CancellationToken`, `TaskTracker`, lease-renewal heartbeats, and instant
//! `SlotReleaseNotifier` wake-up.

use std::sync::Arc;
use std::time::Duration;

use laravel::Application;
use laravel::config::queue::{ConnectionConfig, FailedJobs};
use laravel::db::{self, col};
use laravel::queue::{HEARTBEAT, Job, LEASE};
use laravel::time::Timestamp;
use serde::Deserialize;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use uuid::Uuid;

use crate::config::runner::RunnerConfig;
use crate::jobs::{RunJobWorkflow, WorkflowDisposition};
use crate::services::github::GitHubCredentialBroker;
use crate::services::{BootFencer, DaemonRuntime, JobCancellationRegistry, JobContainerDriver};
use crate::support::write_transaction;

/// Maximum per-job execution timeout enforced by the embedded worker pool (70 minutes,
/// covering the 60m job timeout + container stop grace + teardown headroom).
const EMBEDDED_JOB_TIMEOUT: Duration = Duration::from_secs(70 * 60);

/// Retry delay used when a retryable job returns `Err` rather than `Release`.
const DEFAULT_RETRY_DELAY: Duration = Duration::from_secs(5);

/// Resolved settings for [`run_embedded_worker_pool`].
#[derive(Clone, Debug)]
pub struct WorkerPoolConfig {
    pub connection: String,
    pub queue: String,
    pub table: String,
    pub failed_table: Option<String>,
    pub concurrency: usize,
    pub poll_interval: Duration,
    pub lease_duration: Duration,
    pub heartbeat_interval: Duration,
}

impl WorkerPoolConfig {
    /// Resolve worker pool settings from the application's `queue` and `runner` config sections.
    ///
    /// Returns `None` when the default queue connection is not a database-backed queue (e.g., `sync`
    /// or `discard`), in which case no background poller is needed.
    #[must_use]
    pub fn from_app(app: &Application) -> Option<Self> {
        let queue_config = &app.config().queue;
        let connection_name = queue_config.default.clone();
        let ConnectionConfig::Database(db_queue) = queue_config.connections.get(&connection_name)? else {
            return None;
        };

        let failed_table = match &queue_config.failed {
            FailedJobs::Database(failed) => Some(failed.table.clone()),
            _ => None,
        };

        let runner_config = app.config().section::<RunnerConfig>();
        Some(Self {
            connection: connection_name,
            queue: db_queue.queue.clone(),
            table: db_queue.table.clone(),
            failed_table,
            concurrency: runner_config.effective_worker_concurrency(),
            poll_interval: runner_config.worker_poll_interval(),
            lease_duration: LEASE,
            heartbeat_interval: HEARTBEAT,
        })
    }
}

#[derive(Debug, Deserialize)]
struct StoredJobPayload {
    #[serde(default)]
    id: Option<String>,
    job: String,
    data: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct RunJobWorkflowData {
    workflow_job_id: i64,
}

struct ReservedDbJob {
    id: i64,
    queue: String,
    payload: String,
    attempts: u32,
}

struct AbortHeartbeatGuard(tokio::task::JoinHandle<()>);

impl Drop for AbortHeartbeatGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Run the embedded queue worker poll loop until `runtime.drain_token()` is cancelled.
///
/// Each reserved job is spawned into `tracker` with a concurrency permit so graceful drain
/// stops polling immediately while joining every in-flight job before exit.
pub async fn run_embedded_worker_pool(
    app: Application,
    runtime: DaemonRuntime,
    tracker: TaskTracker,
    config: WorkerPoolConfig,
) {
    let drain_token = runtime.drain_token();
    let slot_notifier = runtime.slot_notifier().clone();
    let permits = Arc::new(Semaphore::new(config.concurrency.max(1)));
    let mut last_slot_epoch = slot_notifier.epoch();

    tracing::info!(
        connection = %config.connection,
        queue = %config.queue,
        concurrency = config.concurrency,
        poll_interval_ms = config.poll_interval.as_millis(),
        "Embedded queue worker pool started"
    );

    loop {
        if drain_token.is_cancelled() {
            break;
        }

        // If a slot was released since our last poll, promote delayed jobs immediately so they
        // don't sit idle waiting out their backoff timer.
        let current_epoch = slot_notifier.epoch();
        if current_epoch != last_slot_epoch {
            last_slot_epoch = current_epoch;
            if let Err(err) = promote_delayed_jobs(&app, &config.queue).await {
                tracing::warn!(error = %err, "failed to promote delayed queue jobs after slot release");
            }
        }

        let permit = tokio::select! {
            biased;
            () = drain_token.cancelled() => break,
            acquired = Arc::clone(&permits).acquire_owned() => match acquired {
                Ok(permit) => permit,
                Err(_) => break,
            }
        };

        if drain_token.is_cancelled() {
            drop(permit);
            break;
        }

        let notify_handle = slot_notifier.notifier();
        let notified = notify_handle.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        match reserve_next_job(&app, &config).await {
            Ok(Some(reserved)) => {
                let job_app = app.clone();
                let job_config = config.clone();
                tracker.spawn(async move {
                    let _permit = permit;
                    process_reserved_job(job_app, job_config, reserved).await;
                });
                continue;
            }
            Ok(None) => {
                drop(permit);
            }
            Err(err) => {
                drop(permit);
                tracing::warn!(error = %err, "embedded queue worker failed to reserve next job");
            }
        }

        if slot_notifier.epoch() != last_slot_epoch {
            continue;
        }

        tokio::select! {
            biased;
            () = drain_token.cancelled() => break,
            () = notified => {}
            () = tokio::time::sleep(config.poll_interval) => {}
        }
    }

    tracing::debug!("Embedded queue worker pool stopped polling");
}

async fn promote_delayed_jobs(app: &Application, queue: &str) -> laravel::Result<u64> {
    let queue = queue.to_owned();
    app.scope(async move || {
        let connection = db::default_connection()?;
        if !connection.schema().has_table("jobs").await? {
            return Ok(0);
        }

        write_transaction(async move |_| {
            let now = laravel::now().timestamp();
            db::query!(
                "UPDATE jobs SET available_at = {now} \
                 WHERE queue = {queue} AND reserved_at IS NULL AND available_at > {now}"
            )
            .update()
            .await
        })
        .await
    })
    .await
}

async fn reserve_next_job(app: &Application, config: &WorkerPoolConfig) -> laravel::Result<Option<ReservedDbJob>> {
    let queue = config.queue.clone();
    let table = config.table.clone();
    let lease_duration = config.lease_duration;

    app.scope(async move || {
        let connection = db::default_connection()?;
        if !connection.schema().has_table(&table).await? {
            return Ok(None);
        }

        write_transaction(async move |_| {
            let now = laravel::now().timestamp();
            let lease_cutoff = now.checked_sub(lease_duration).unwrap_or(Timestamp::MIN);

            let available =
                (col("reserved_at").is_null() & col("available_at").le(now)) | col("reserved_at").le(lease_cutoff);
            let row: Option<(i64, String, String, i64)> = db::table(table.as_str())
                .select(["id", "queue", "payload", "attempts"])
                .filter(col("queue").eq(&queue) & available)
                .order_by("id")
                .first()
                .await?;

            let Some((id, job_queue, payload, attempts)) = row else {
                return Ok(None);
            };

            let next_attempts = attempts + 1;
            let updated = db::query!(
                "UPDATE jobs SET attempts = {next_attempts}, reserved_at = {now} \
                 WHERE id = {id} AND attempts = {attempts}"
            )
            .update()
            .await?;

            if updated == 0 {
                return Ok(None);
            }

            Ok(Some(ReservedDbJob {
                id,
                queue: job_queue,
                payload,
                attempts: u32::try_from(next_attempts.max(1)).unwrap_or(u32::MAX),
            }))
        })
        .await
    })
    .await
}

async fn process_reserved_job(app: Application, config: WorkerPoolConfig, reserved: ReservedDbJob) {
    let heartbeat_stop = CancellationToken::new();
    let _heartbeat_guard = spawn_lease_heartbeat(
        app.clone(),
        reserved.id,
        i64::from(reserved.attempts),
        config.heartbeat_interval,
        heartbeat_stop.clone(),
    );

    let stored: StoredJobPayload = match serde_json::from_str(&reserved.payload) {
        Ok(payload) => payload,
        Err(err) => {
            heartbeat_stop.cancel();
            let error_msg = format!("unreadable queued job payload: {err}");
            tracing::error!(job_row_id = reserved.id, error = %error_msg, "failing unreadable queued job");
            let _ = fail_job_row(&app, &config, &reserved, None, &error_msg).await;
            return;
        }
    };

    if stored.job != RunJobWorkflow::NAME {
        heartbeat_stop.cancel();
        let error_msg = format!("unsupported job `{}` for embedded worker pool", stored.job);
        tracing::error!(job_row_id = reserved.id, job = %stored.job, "failing unsupported queued job");
        let _ = fail_job_row(&app, &config, &reserved, stored.id.as_deref(), &error_msg).await;
        return;
    }

    let data: RunJobWorkflowData = match serde_json::from_value(stored.data) {
        Ok(data) => data,
        Err(err) => {
            heartbeat_stop.cancel();
            let error_msg = format!("invalid RunJobWorkflow payload: {err}");
            tracing::error!(job_row_id = reserved.id, error = %error_msg, "failing malformed RunJobWorkflow");
            let _ = fail_job_row(&app, &config, &reserved, stored.id.as_deref(), &error_msg).await;
            return;
        }
    };

    let broker = (*app.resolve::<GitHubCredentialBroker>().await).clone();
    let cancellations = (*app.resolve::<JobCancellationRegistry>().await).clone();
    let fencer = (*app.resolve::<BootFencer>().await).clone();
    let runtime = (*app.resolve::<DaemonRuntime>().await).clone();
    let drivers = (*app.resolve::<JobContainerDriver>().await).clone();
    let logs = (*app.resolve::<crate::services::LogService>().await).clone();

    let run_result = app
        .scope(async || {
            tokio::time::timeout(
                EMBEDDED_JOB_TIMEOUT,
                RunJobWorkflow::execute_with_services(
                    data.workflow_job_id,
                    reserved.attempts,
                    crate::jobs::WorkflowServices {
                        broker: &broker,
                        cancellations: &cancellations,
                        fencer: &fencer,
                        runtime: &runtime,
                        drivers: &drivers,
                        logs: Some(&logs),
                    },
                ),
            )
            .await
        })
        .await;

    heartbeat_stop.cancel();

    match run_result {
        Ok(Ok(WorkflowDisposition::Settled)) => {
            if let Err(err) = delete_job_row(&app, reserved.id, i64::from(reserved.attempts)).await {
                tracing::warn!(job_row_id = reserved.id, error = %err, "failed to delete settled job row");
            }
        }
        Ok(Ok(WorkflowDisposition::Release(delay))) => {
            if let Err(err) = release_job_row(&app, reserved.id, i64::from(reserved.attempts), delay).await {
                tracing::warn!(job_row_id = reserved.id, error = %err, "failed to release job row");
            }
        }
        Ok(Ok(WorkflowDisposition::FailPermanent(error_msg))) => {
            tracing::error!(
                job_row_id = reserved.id,
                attempts = reserved.attempts,
                error = %error_msg,
                "embedded job failed permanently; recording in failed_jobs"
            );
            if let Err(err) = fail_job_row(&app, &config, &reserved, stored.id.as_deref(), &error_msg).await {
                tracing::warn!(job_row_id = reserved.id, error = %err, "failed to record failed job row");
            }
        }
        Ok(Err(err)) => {
            const MAX_ERROR_ATTEMPTS: u32 = 5;
            let error_msg = err.to_string();
            if reserved.attempts >= MAX_ERROR_ATTEMPTS {
                tracing::error!(
                    job_row_id = reserved.id,
                    attempts = reserved.attempts,
                    error = %error_msg,
                    "embedded job exceeded max error attempts; recording in failed_jobs"
                );
                if let Err(fail_err) = fail_job_row(&app, &config, &reserved, stored.id.as_deref(), &error_msg).await {
                    tracing::warn!(job_row_id = reserved.id, error = %fail_err, "failed to record failed job row");
                }
            } else {
                tracing::warn!(
                    job_row_id = reserved.id,
                    attempts = reserved.attempts,
                    error = %error_msg,
                    "embedded job attempt errored; releasing for retry"
                );
                if let Err(release_err) =
                    release_job_row(&app, reserved.id, i64::from(reserved.attempts), DEFAULT_RETRY_DELAY).await
                {
                    tracing::warn!(job_row_id = reserved.id, error = %release_err, "failed to release retrying job row");
                }
            }
        }
        Err(_) => {
            let error_msg = format!(
                "embedded job exceeded worker timeout ({}s)",
                EMBEDDED_JOB_TIMEOUT.as_secs()
            );
            tracing::error!(job_row_id = reserved.id, error = %error_msg, "embedded job timed out");
            let _ = fail_job_row(&app, &config, &reserved, stored.id.as_deref(), &error_msg).await;
        }
    }
}

fn spawn_lease_heartbeat(
    app: Application,
    job_row_id: i64,
    attempts: i64,
    interval: Duration,
    stop: CancellationToken,
) -> AbortHeartbeatGuard {
    let handle = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume immediate tick; lease was just acquired.
        ticker.tick().await;

        loop {
            tokio::select! {
                () = stop.cancelled() => break,
                _ = ticker.tick() => {
                    let renewed = app
                        .scope(async || {
                            write_transaction(async |_| {
                                let now = laravel::now().timestamp();
                                db::query!(
                                    "UPDATE jobs SET reserved_at = {now} \
                                     WHERE id = {job_row_id} AND attempts = {attempts} AND reserved_at IS NOT NULL"
                                )
                                .update()
                                .await
                            })
                            .await
                        })
                        .await;

                    match renewed {
                        Ok(0) => {
                            tracing::warn!(job_row_id, "embedded job lease was lost during heartbeat renewal");
                            break;
                        }
                        Ok(_) => {}
                        Err(err) => {
                            tracing::warn!(job_row_id, error = %err, "failed to renew embedded job lease");
                        }
                    }
                }
            }
        }
    });

    AbortHeartbeatGuard(handle)
}

async fn delete_job_row(app: &Application, id: i64, attempts: i64) -> laravel::Result<()> {
    app.scope(async move || {
        write_transaction(async move |_| {
            db::query!("DELETE FROM jobs WHERE id = {id} AND attempts = {attempts}")
                .delete()
                .await?;
            Ok(())
        })
        .await
    })
    .await
}

async fn release_job_row(app: &Application, id: i64, attempts: i64, delay: Duration) -> laravel::Result<()> {
    app.scope(async move || {
        write_transaction(async move |_| {
            let available_at = laravel::now().timestamp().checked_add(delay).unwrap_or(Timestamp::MAX);
            db::query!(
                "UPDATE jobs SET reserved_at = NULL, available_at = {available_at} \
                 WHERE id = {id} AND attempts = {attempts}"
            )
            .update()
            .await?;
            Ok(())
        })
        .await
    })
    .await
}

async fn fail_job_row(
    app: &Application,
    config: &WorkerPoolConfig,
    reserved: &ReservedDbJob,
    payload_job_id: Option<&str>,
    error_message: &str,
) -> laravel::Result<()> {
    let id = reserved.id;
    let attempts = i64::from(reserved.attempts);
    let connection = config.connection.clone();
    let queue = reserved.queue.clone();
    let payload = reserved.payload.clone();
    let job_id = payload_job_id
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let error_message = error_message.to_owned();
    let record_failed = config.failed_table.is_some();

    app.scope(async move || {
        write_transaction(async move |_| {
            let deleted = db::query!("DELETE FROM jobs WHERE id = {id} AND attempts = {attempts}")
                .delete()
                .await?;
            if deleted > 0 && record_failed {
                let conn = db::default_connection()?;
                if conn.schema().has_table("failed_jobs").await? {
                    let failed_at = laravel::now().timestamp();
                    db::query!(
                        "INSERT INTO failed_jobs (job_id, connection, queue, payload, error, failed_at) \
                         VALUES ({job_id}, {connection}, {queue}, {payload}, {error_message}, {failed_at})"
                    )
                    .insert()
                    .await?;
                }
            }
            Ok(())
        })
        .await
    })
    .await
}
