//! Supervised all-in-one Tachyon daemon owning HTTP trust-zone surfaces, the embedded queue
//! worker pool, the scheduler, and `OrphanReaper` under a shared `CancellationToken` and
//! `TaskTracker` with graceful drain and boot-time crash recovery.

use std::future::Future;
use std::io;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use laravel::Application;
use laravel::db;
use laravel::model::update;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::config::cache::CacheConfig;
use crate::config::docker::DockerConfig;
use crate::config::logs::LogsConfig;
use crate::config::runner::RunnerConfig;
use crate::http::surfaces::{BoundListeners, SurfaceRouters, serve_surfaces_with_grace};
use crate::models::{RunnerNode, RunnerNodeStatus};
use crate::services::docker::{
    BollardContainerDriver, BootFencer, JobContainerDriver, OrphanReaper, ReaperMode, ReaperOptions,
    SharedContainerDriver, reconcile_abandoned_db_state, run_boot_reconciliation,
};
use crate::services::worker_pool::{WorkerPoolConfig, run_embedded_worker_pool};
use crate::services::{CacheService, DaemonRuntime, LogService};
use crate::support::write_transaction;

/// Options controlling [`run_supervised_daemon`].
#[derive(Clone, Debug)]
pub struct DaemonOptions {
    /// Maximum duration to wait for in-flight jobs to drain naturally after `SIGTERM` before
    /// cooperatively cancelling them.
    pub shutdown_budget: Duration,
    /// Grace window for HTTP keep-alive connections once drain starts.
    pub http_shutdown_grace: Option<Duration>,
    /// Whether the embedded scheduler spawns `schedule:run` subprocesses on minute boundaries.
    /// Enabled in `tachyon-server serve`; disabled in unit/integration tests that don't invoke
    /// the standalone binary.
    pub spawn_schedule_subprocesses: bool,
}

impl DaemonOptions {
    #[must_use]
    pub fn from_app(app: &Application) -> Self {
        let shutdown_timeout = *app.config().server.shutdown_timeout;
        let budget = if shutdown_timeout.is_zero() {
            Duration::from_secs(30)
        } else {
            shutdown_timeout
        };
        Self {
            shutdown_budget: budget,
            http_shutdown_grace: Some(budget),
            spawn_schedule_subprocesses: true,
        }
    }
}

/// Run Tachyon's supervised all-in-one daemon until `shutdown` resolves, then perform graceful
/// admission draining, cooperative cancellation if needed, and join all tasks before returning.
pub async fn run_supervised_daemon(
    app: &Application,
    listeners: BoundListeners,
    routers: SurfaceRouters,
    shutdown: impl Future<Output = ()> + Send + 'static,
    options: DaemonOptions,
) -> io::Result<()> {
    let runtime = (*app.resolve::<DaemonRuntime>().await).clone();
    let fencer = (*app.resolve::<BootFencer>().await).clone();
    let drivers = (*app.resolve::<JobContainerDriver>().await).clone();
    runtime.mark_embedded_daemon();
    if let Ok(container_addr) = listeners.container.local_addr() {
        runtime.set_container_ingress_port(container_addr.port());
    }

    let tracker = TaskTracker::new();

    // 1. Boot-time level-triggered crash reconciliation & periodic OrphanReaper.
    start_reaper_subsystem(app, &runtime, &fencer, &drivers, &tracker).await;

    // 2. Three isolated HTTP trust-zone listeners driven by `runtime.drain_token()`.
    let http_error: Arc<Mutex<Option<io::Error>>> = Arc::new(Mutex::new(None));
    {
        let drain_token = runtime.drain_token();
        let http_grace = options.http_shutdown_grace;
        let http_error = Arc::clone(&http_error);
        let runtime_for_http = runtime.clone();
        tracker.spawn(async move {
            let result = serve_surfaces_with_grace(
                listeners,
                routers,
                async move {
                    drain_token.cancelled().await;
                },
                http_grace,
            )
            .await;

            if let Err(err) = result {
                tracing::error!(error = %err, "HTTP trust-zone listener exited with error; initiating daemon drain");
                if let Ok(mut guard) = http_error.lock() {
                    *guard = Some(err);
                }
                runtime_for_http.begin_drain();
            }
        });
    }

    // 3. Embedded queue worker pool (concurrency >= max_slots).
    if let Some(worker_config) = WorkerPoolConfig::from_app(app) {
        let worker_app = app.clone();
        let worker_runtime = runtime.clone();
        let worker_tracker = tracker.clone();
        tracker.spawn(async move {
            run_embedded_worker_pool(worker_app, worker_runtime, worker_tracker, worker_config).await;
        });
    } else {
        tracing::info!(
            connection = %app.config().queue.default,
            "Queue connection is not database-backed; skipping embedded queue worker pool"
        );
    }

    // 4. Embedded scheduler loop (minute-aligned heartbeat + scheduled tasks).
    {
        let sched_app = app.clone();
        let sched_drain = runtime.drain_token();
        let spawn_subprocesses = options.spawn_schedule_subprocesses;
        tracker.spawn(async move {
            run_embedded_scheduler(sched_app, sched_drain, spawn_subprocesses).await;
        });
    }

    // 4b. Periodic in-process NVMe cache LRU evictor & orphan sweep loop (default every 15m).
    {
        let cache = (*app.resolve::<CacheService>().await).clone();
        cache.attach_app(app.clone());
        let interval = app.config().section::<CacheConfig>().evictor_interval();
        let evictor_drain = runtime.drain_token();
        tracker.spawn(async move {
            run_cache_evictor_loop(cache, interval, evictor_drain).await;
        });
    }

    // 4c. Periodic in-process NVMe job log retention pruning loop (default every 1h).
    {
        let logs = (*app.resolve::<LogService>().await).clone();
        logs.attach_app(app.clone());
        let interval = app.config().section::<LogsConfig>().prune_interval();
        let prune_drain = runtime.drain_token();
        tracker.spawn(async move {
            run_log_retention_loop(logs, interval, prune_drain).await;
        });
    }

    // 5. Wait for OS shutdown signal (SIGTERM / SIGINT) or an internal listener failure.
    let drain_token = runtime.drain_token();
    tokio::select! {
        () = shutdown => {
            tracing::info!("Shutdown signal received; flipping admission to draining");
        }
        () = drain_token.cancelled() => {}
    }

    // 6. Flip admission to draining (in-memory + durable DB row) and stop polling new jobs.
    runtime.begin_drain();
    mark_local_node_draining(app).await;

    // 7. Close the tracker and drain in-flight jobs within the shutdown budget; cooperatively
    //    cancel any remaining in-flight jobs if the budget elapses, then join all tasks.
    tracker.close();
    if tokio::time::timeout(options.shutdown_budget, tracker.wait())
        .await
        .is_err()
    {
        tracing::warn!(
            budget_ms = options.shutdown_budget.as_millis(),
            "Graceful drain budget expired with in-flight jobs still running; cooperatively cancelling jobs"
        );
        runtime.cancel_in_flight_jobs();
        tracker.wait().await;
    }

    let first_err = http_error.lock().ok().and_then(|mut guard| guard.take());
    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

async fn start_reaper_subsystem(
    app: &Application,
    runtime: &DaemonRuntime,
    fencer: &BootFencer,
    drivers: &JobContainerDriver,
    tracker: &TaskTracker,
) {
    let docker_config = app.config().section::<DockerConfig>();
    let runner_config = app.config().section::<RunnerConfig>();
    let reaper_options = ReaperOptions::from_config(runner_config, docker_config);

    // Prefer an already-injected driver (e.g. test double), otherwise probe local Docker daemon.
    let driver: Option<SharedContainerDriver> = if let Some(existing) = drivers.current() {
        Some(existing)
    } else {
        match BollardContainerDriver::connect_from_config(docker_config) {
            Ok(bollard) => match bollard.ping().await {
                Ok(()) => {
                    drivers.set(bollard.clone());
                    Some(SharedContainerDriver::new(bollard))
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "Docker daemon unreachable at startup; running DB-only crash reconciliation"
                    );
                    None
                }
            },
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "Docker client unavailable at startup; running DB-only crash reconciliation"
                );
                None
            }
        }
    };

    let Some(driver) = driver else {
        let fencer = fencer.clone();
        let runtime = runtime.clone();
        let options = reaper_options;
        let result = app
            .scope(async || reconcile_abandoned_db_state(&fencer, &options, Some(&runtime)).await)
            .await;
        if let Err(err) = result {
            tracing::warn!(error = %err, "DB-only boot crash reconciliation failed");
        }
        return;
    };

    let reaper = OrphanReaper::new(driver, fencer.clone(), reaper_options).with_runtime(runtime.clone());
    let boot_result = app.scope(async || run_boot_reconciliation(&reaper).await).await;
    if let Err(err) = boot_result {
        tracing::warn!(error = %err, "Boot-time Orphan Reaper pass failed");
    }

    let interval = docker_config.reaper_interval();
    let drain_token = runtime.drain_token();
    let reaper_app = app.clone();
    tracker.spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume immediate tick since boot reconciliation already ran.
        ticker.tick().await;

        loop {
            tokio::select! {
                () = drain_token.cancelled() => {
                    tracing::debug!("Supervised Orphan Reaper loop shutting down");
                    break;
                }
                _ = ticker.tick() => {
                    let pass = reaper_app
                        .scope(async || reaper.reconcile(ReaperMode::Periodic).await)
                        .await;
                    match pass {
                        Ok(report) => {
                            if !report.removed_containers.is_empty()
                                || !report.reset_slots.is_empty()
                                || !report.reconciled_jobs.is_empty()
                            {
                                tracing::info!(
                                    inspected = report.inspected_containers,
                                    removed_containers = report.removed_containers.len(),
                                    reset_slots = report.reset_slots.len(),
                                    reconciled_jobs = report.reconciled_jobs.len(),
                                    preserved_containers = report.preserved_active_containers,
                                    preserved_busy_slots = report.preserved_busy_slots,
                                    "Orphan Reaper periodic pass cleaned abandoned resources"
                                );
                            }
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "Orphan Reaper periodic pass failed");
                        }
                    }
                }
            }
        }
    });
}

async fn run_embedded_scheduler(app: Application, drain_token: CancellationToken, spawn_subprocesses: bool) {
    let mut last_minute: Option<i64> = None;
    let timer = tokio::time::sleep(until_next_minute());
    tokio::pin!(timer);

    loop {
        tokio::select! {
            biased;
            () = drain_token.cancelled() => {
                tracing::debug!("Embedded scheduler shutting down");
                break;
            }
            () = &mut timer => {
                let minute = current_unix_minute();
                if last_minute != Some(minute) {
                    last_minute = Some(minute);
                    touch_local_node_heartbeat(&app).await;

                    if spawn_subprocesses {
                        run_schedule_tick(&app, &drain_token).await;
                    }
                }
                timer.as_mut().reset(tokio::time::Instant::now() + until_next_minute());
            }
        }
    }
}

async fn run_schedule_tick(app: &Application, drain_token: &CancellationToken) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = tokio::process::Command::new(exe);
    command
        .arg("schedule:run")
        .arg("--no-interaction")
        .arg("--silent-when-idle")
        .current_dir(&app.config().app.base_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);

    let Ok(mut child) = command.spawn() else {
        tracing::warn!("embedded scheduler failed to spawn `schedule:run`");
        return;
    };

    tokio::select! {
        () = drain_token.cancelled() => {
            let _ = child.kill().await;
        }
        status = child.wait() => {
            if let Err(err) = status {
                tracing::warn!(error = %err, "embedded `schedule:run` process wait failed");
            }
        }
    }
}

async fn touch_local_node_heartbeat(app: &Application) {
    let node_key = app.config().section::<RunnerConfig>().local_node_key.clone();
    let result = app
        .scope(async move || {
            let connection = db::default_connection()?;
            if !connection.schema().has_table("runner_nodes").await? {
                return Ok(());
            }
            write_transaction(async move |_| {
                let node = match RunnerNode::query()
                    .filter(RunnerNode::node_key.eq(&node_key))
                    .first()
                    .await?
                {
                    Some(node) => Some(node),
                    None => {
                        RunnerNode::query()
                            .filter(RunnerNode::is_local.eq(true))
                            .first()
                            .await?
                    }
                };
                if let Some(mut node) = node
                    && node.status == RunnerNodeStatus::Online
                {
                    update!(node {
                        last_heartbeat_at: Some(laravel::now()),
                    })
                    .await?;
                }
                Ok(())
            })
            .await
        })
        .await;

    if let Err(err) = result {
        tracing::debug!(error = %err, "failed to update local runner node heartbeat");
    }
}

async fn mark_local_node_draining(app: &Application) {
    let node_key = app.config().section::<RunnerConfig>().local_node_key.clone();
    let result = app
        .scope(async move || {
            let connection = db::default_connection()?;
            if !connection.schema().has_table("runner_nodes").await? {
                return Ok(());
            }
            write_transaction(async move |_| {
                let node = match RunnerNode::query()
                    .filter(RunnerNode::node_key.eq(&node_key))
                    .first()
                    .await?
                {
                    Some(node) => Some(node),
                    None => {
                        RunnerNode::query()
                            .filter(RunnerNode::is_local.eq(true))
                            .first()
                            .await?
                    }
                };
                if let Some(mut node) = node
                    && node.status == RunnerNodeStatus::Online
                {
                    update!(node {
                        status: RunnerNodeStatus::Draining,
                    })
                    .await?;
                }
                Ok(())
            })
            .await
        })
        .await;

    if let Err(err) = result {
        tracing::warn!(error = %err, "failed to persist runner_nodes.status = draining");
    }
}

async fn run_cache_evictor_loop(cache: CacheService, interval: Duration, drain_token: CancellationToken) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Skip immediate tick at startup; periodic ticks run on `interval`.
    ticker.tick().await;

    loop {
        tokio::select! {
            biased;
            () = drain_token.cancelled() => {
                if let Err(err) = cache.flush_hits().await {
                    tracing::debug!(error = %err, "failed to flush coalesced cache hits on daemon drain");
                }
                break;
            }
            _ = ticker.tick() => {
                match cache
                    .run_eviction_and_sweep(tachyon_shared::CachePruneRequest::default())
                    .await
                {
                    Ok(report) => {
                        if report.expired_pending_entries > 0
                            || report.evicted_entries > 0
                            || report.orphan_files_removed > 0
                            || report.orphan_dirs_removed > 0
                            || report.missing_file_entries_cleaned > 0
                        {
                            tracing::info!(
                                expired_pending = report.expired_pending_entries,
                                evicted_entries = report.evicted_entries,
                                evicted_bytes = report.evicted_bytes,
                                orphan_files = report.orphan_files_removed,
                                orphan_dirs = report.orphan_dirs_removed,
                                missing_cleaned = report.missing_file_entries_cleaned,
                                remaining_bytes = report.remaining_committed_bytes,
                                "Periodic NVMe cache evictor pass reclaimed resources"
                            );
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "Periodic NVMe cache evictor pass failed");
                    }
                }
            }
        }
    }
}

async fn run_log_retention_loop(logs: LogService, interval: Duration, drain_token: CancellationToken) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Skip immediate tick at startup; periodic ticks run on `interval`.
    ticker.tick().await;

    loop {
        tokio::select! {
            biased;
            () = drain_token.cancelled() => break,
            _ = ticker.tick() => {
                match logs.prune_expired(None) {
                    Ok(report) => {
                        if report.removed_files > 0 {
                            tracing::info!(
                                removed_files = report.removed_files,
                                reclaimed_bytes = report.reclaimed_bytes,
                                retained_files = report.retained_files,
                                "Periodic NVMe job log retention prune removed expired logs"
                            );
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "Periodic NVMe job log retention prune failed");
                    }
                }
            }
        }
    }
}

fn current_unix_minute() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.as_secs())
        .unwrap_or(0);
    i64::try_from(secs / 60).unwrap_or(0)
}

fn until_next_minute() -> Duration {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.as_nanos() % 60_000_000_000)
        .unwrap_or(0);
    let remaining = (60_000_000_000_u128.saturating_sub(nanos)).max(1);
    Duration::from_nanos(u64::try_from(remaining).unwrap_or(1_000_000_000))
}
