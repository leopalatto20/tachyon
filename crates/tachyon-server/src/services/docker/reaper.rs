use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use laravel::db;
use laravel::model::update;
use thiserror::Error;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::actions::job_events::{PendingJobEvent, record_dedup_job_event};
use crate::config::docker::DockerConfig;
use crate::config::runner::RunnerConfig;
use crate::models::{RunnerNode, RunnerSlot, RunnerSlotStatus, WorkflowJob, WorkflowJobConclusion, WorkflowJobStatus};
use crate::services::DaemonRuntime;
use crate::services::docker::driver::{ContainerDriver, DockerDriverError};
use crate::services::docker::fencing::BootFencer;
use crate::services::docker::spec::{ContainerId, ManagedContainer};
use crate::support::{RunnerSlotId, WorkflowJobId, write_transaction};

/// Whether reconciliation is running at server startup or on the periodic timer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReaperMode {
    /// Initial pass run immediately after migrations and `bootstrap_local_node`.
    Boot,
    /// Recurring 60-second pass run while the server is serving requests.
    Periodic,
}

/// Configuration for [`OrphanReaper`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReaperOptions {
    /// Local node key (`RunnerConfig::local_node_key`) used to scope Docker containers and DB slots.
    pub node_key: String,
    /// Launch grace window protecting newly created current-boot containers and newly leased slots.
    pub launch_grace: Duration,
}

impl ReaperOptions {
    #[must_use]
    pub fn from_config(runner: &RunnerConfig, docker: &DockerConfig) -> Self {
        Self {
            node_key: runner.local_node_key.clone(),
            launch_grace: docker.reaper_launch_grace(),
        }
    }
}

/// Summary of actions taken during one [`OrphanReaper::reconcile`] pass.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ReapReport {
    pub inspected_containers: usize,
    pub removed_containers: Vec<ContainerId>,
    pub skipped_other_node_containers: usize,
    pub preserved_active_containers: usize,
    pub reset_slots: Vec<RunnerSlotId>,
    pub preserved_busy_slots: usize,
    pub reconciled_jobs: Vec<WorkflowJobId>,
}

/// Errors returned by [`OrphanReaper::reconcile`].
#[derive(Debug, Error)]
pub enum OrphanReaperError {
    #[error("Docker driver error during reconciliation: {0}")]
    Docker(#[from] DockerDriverError),

    #[error("database error during reconciliation: {0}")]
    Database(String),
}

impl From<laravel::Error> for OrphanReaperError {
    fn from(err: laravel::Error) -> Self {
        Self::Database(err.to_string())
    }
}

/// Crash-safe reconciliation loop that reaps abandoned `managed-by=tachyon` containers,
/// resets stuck `Busy` `runner_slots` back to `Idle`, and fails abandoned `in_progress`
/// `workflow_jobs` without clobbering active fenced leases.
#[derive(Clone, Debug)]
pub struct OrphanReaper<D> {
    driver: D,
    fencer: BootFencer,
    options: ReaperOptions,
    runtime: Option<DaemonRuntime>,
}

impl<D: ContainerDriver> OrphanReaper<D> {
    #[must_use]
    pub const fn new(driver: D, fencer: BootFencer, options: ReaperOptions) -> Self {
        Self {
            driver,
            fencer,
            options,
            runtime: None,
        }
    }

    /// Attach the shared [`DaemonRuntime`] so post-commit SSE broadcasts and slot-release
    /// notifications fire when reconciliation cleans up abandoned jobs or slots.
    #[must_use]
    pub fn with_runtime(mut self, runtime: DaemonRuntime) -> Self {
        self.runtime = Some(runtime);
        self
    }

    /// Run one reconciliation pass against Docker and the local database.
    pub async fn reconcile(&self, mode: ReaperMode) -> Result<ReapReport, OrphanReaperError> {
        self.reconcile_at(mode, current_unix_timestamp()).await
    }

    /// Run one reconciliation pass using an explicit Unix timestamp (seconds) for deterministic testing.
    pub async fn reconcile_at(&self, mode: ReaperMode, now_unix: i64) -> Result<ReapReport, OrphanReaperError> {
        let containers = self.driver.list_managed().await?;
        let db_snapshot = load_db_lease_snapshot(&self.options.node_key).await?;

        let mut report = ReapReport {
            inspected_containers: containers.len(),
            ..ReapReport::default()
        };
        let mut slots_with_surviving_containers: HashSet<RunnerSlotId> = HashSet::new();

        for container in containers {
            if let Some(node_key) = &container.labels.node_key
                && node_key != &self.options.node_key
            {
                report.skipped_other_node_containers += 1;
                continue;
            }

            if self.should_preserve_container(&container, &db_snapshot, now_unix) {
                report.preserved_active_containers += 1;
                if let Some(slot_id) = container.labels.slot_id {
                    slots_with_surviving_containers.insert(slot_id);
                }
                continue;
            }

            self.driver.remove(&container.id).await?;
            report.removed_containers.push(container.id);
        }

        if db_snapshot.tables_ready {
            reconcile_db_state(
                ReconcileContext {
                    mode,
                    now_unix,
                    fencer: &self.fencer,
                    options: &self.options,
                    runtime: self.runtime.as_ref(),
                },
                &db_snapshot,
                &slots_with_surviving_containers,
                &mut report,
            )
            .await?;
        }

        Ok(report)
    }

    fn should_preserve_container(
        &self,
        container: &ManagedContainer,
        db_snapshot: &DbLeaseSnapshot,
        now_unix: i64,
    ) -> bool {
        if container.state.is_terminal() {
            return false;
        }

        let Some(token) = &container.labels.fencing_token else {
            return false;
        };

        if !self.fencer.belongs_to_current_boot(token) {
            return false;
        }

        if let Some(slot_id) = container.labels.slot_id
            && self.fencer.has_conflicting_lease(slot_id, token)
        {
            return false;
        }

        if let (Some(slot_id), Some(job_id)) = (container.labels.slot_id, container.labels.job_id)
            && db_snapshot.has_active_lease(slot_id, job_id)
        {
            return true;
        }

        within_launch_grace(container.created_at_unix, now_unix, self.options.launch_grace)
    }
}

/// Run a DB-only boot reconciliation pass when Docker is unavailable at startup so stuck `Busy`
/// slots and abandoned `in_progress` jobs from a prior crash still recover cleanly.
pub async fn reconcile_abandoned_db_state(
    fencer: &BootFencer,
    options: &ReaperOptions,
    runtime: Option<&DaemonRuntime>,
) -> Result<ReapReport, OrphanReaperError> {
    let now_unix = current_unix_timestamp();
    let db_snapshot = load_db_lease_snapshot(&options.node_key).await?;
    let mut report = ReapReport::default();
    if db_snapshot.tables_ready {
        let empty_containers = HashSet::new();
        reconcile_db_state(
            ReconcileContext {
                mode: ReaperMode::Boot,
                now_unix,
                fencer,
                options,
                runtime,
            },
            &db_snapshot,
            &empty_containers,
            &mut report,
        )
        .await?;
    }
    Ok(report)
}

struct ReconcileContext<'a> {
    mode: ReaperMode,
    now_unix: i64,
    fencer: &'a BootFencer,
    options: &'a ReaperOptions,
    runtime: Option<&'a DaemonRuntime>,
}

async fn reconcile_db_state(
    ctx: ReconcileContext<'_>,
    db_snapshot: &DbLeaseSnapshot,
    slots_with_surviving_containers: &HashSet<RunnerSlotId>,
    report: &mut ReapReport,
) -> Result<(), OrphanReaperError> {
    let ReconcileContext {
        mode,
        now_unix,
        fencer,
        options,
        runtime,
    } = ctx;
    let mut candidate_slot_ids = Vec::new();
    let mut preserved_slots: HashSet<RunnerSlotId> = slots_with_surviving_containers.clone();

    for (slot_id, slot) in &db_snapshot.busy_slots {
        if slots_with_surviving_containers.contains(slot_id) {
            report.preserved_busy_slots += 1;
            continue;
        }

        if mode == ReaperMode::Periodic && slot_in_launch_grace(fencer, options, *slot_id, slot, db_snapshot, now_unix)
        {
            report.preserved_busy_slots += 1;
            preserved_slots.insert(*slot_id);
            continue;
        }

        candidate_slot_ids.push(*slot_id);
    }

    let mut candidate_jobs: Vec<(WorkflowJobId, Option<RunnerSlotId>)> = Vec::new();
    for job in &db_snapshot.in_progress_jobs {
        let job_id = WorkflowJobId::new(job.id);
        let slot_id = job.runner_slot_id.map(RunnerSlotId::new);

        if let Some(slot_id) = slot_id {
            if preserved_slots.contains(&slot_id) {
                continue;
            }
            if fencer.active_lease(slot_id).is_some_and(|lease| lease.job_id == job_id) {
                continue;
            }
        }

        if mode == ReaperMode::Periodic {
            let started_unix = job.started_at.map(|ts| ts.as_second());
            if within_launch_grace(started_unix, now_unix, options.launch_grace) {
                continue;
            }
        }

        candidate_jobs.push((job_id, slot_id));
    }

    if candidate_slot_ids.is_empty() && candidate_jobs.is_empty() {
        return Ok(());
    }

    let fencer = fencer.clone();
    let reason = match mode {
        ReaperMode::Boot => "reconciled abandoned in-progress job after daemon restart",
        ReaperMode::Periodic => "reconciled abandoned in-progress job with no running container",
    };

    let (reset_ids, reconciled_job_ids, committed_events) = write_transaction(async move |_| {
        let now = laravel::now().timestamp();
        let mut reset = Vec::new();
        let mut reconciled_jobs = Vec::new();
        let mut events = Vec::new();

        for (job_id, expected_slot) in candidate_jobs {
            if let Some(slot_id) = expected_slot
                && fencer.active_lease(slot_id).is_some_and(|lease| lease.job_id == job_id)
            {
                continue;
            }

            let Some(mut job) = WorkflowJob::find(job_id.get()).await? else {
                continue;
            };
            if job.status != WorkflowJobStatus::InProgress {
                continue;
            }
            if let Some(actual_slot) = job.runner_slot_id.map(RunnerSlotId::new)
                && fencer
                    .active_lease(actual_slot)
                    .is_some_and(|lease| lease.job_id == job_id)
            {
                continue;
            }

            let duration_ms = job
                .started_at
                .map(|started| now.as_millisecond().saturating_sub(started.as_millisecond()).max(0))
                .unwrap_or(0);

            update!(job {
                status: WorkflowJobStatus::Failed,
                conclusion: Some(WorkflowJobConclusion::Failure),
                completed_at: Some(now),
                duration_ms: Some(duration_ms),
            })
            .await?;

            if let Some(event) =
                record_dedup_job_event(job.id, PendingJobEvent::job_completed(&job, Some(reason))).await?
            {
                events.push(event);
            }
            reconciled_jobs.push(job_id);
        }

        for slot_id in candidate_slot_ids {
            // Never clobber a slot that acquired a fresh in-process fenced lease while we were listing Docker.
            if fencer.active_lease(slot_id).is_some() {
                continue;
            }

            let Some(mut slot) = RunnerSlot::find(slot_id.get()).await? else {
                continue;
            };
            if slot.status != RunnerSlotStatus::Busy {
                continue;
            }

            update!(slot {
                status: RunnerSlotStatus::Idle,
                fencing_token: None::<String>,
            })
            .await?;
            reset.push(slot_id);
        }

        Ok((reset, reconciled_jobs, events))
    })
    .await?;

    // Only after commit: publish reconciled completion events and wake slot waiters.
    if let Some(runtime) = runtime {
        runtime.events().publish_all(committed_events);
        if !reset_ids.is_empty() {
            runtime.slot_notifier().notify_slot_released();
        }
    }

    report.reset_slots = reset_ids;
    report.reconciled_jobs = reconciled_job_ids;
    Ok(())
}

fn slot_in_launch_grace(
    fencer: &BootFencer,
    options: &ReaperOptions,
    slot_id: RunnerSlotId,
    slot: &RunnerSlot,
    db_snapshot: &DbLeaseSnapshot,
    now_unix: i64,
) -> bool {
    if !db_snapshot.slot_has_active_job(slot_id) {
        return false;
    }

    if fencer.active_lease(slot_id).is_some() {
        return true;
    }

    let slot_unix = slot.last_active_at.map(|ts| ts.as_second());
    within_launch_grace(slot_unix, now_unix, options.launch_grace)
}

/// Spawn the background periodic Orphan Reaper loop (default 60s) until `shutdown` is cancelled.
pub fn spawn_periodic_reaper<D>(
    reaper: OrphanReaper<D>,
    interval: Duration,
    shutdown: CancellationToken,
) -> JoinHandle<()>
where
    D: ContainerDriver + 'static,
{
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume the immediate first tick because boot-time reconciliation already ran.
        ticker.tick().await;

        loop {
            tokio::select! {
                () = shutdown.cancelled() => {
                    tracing::debug!("Orphan Reaper periodic loop shutting down");
                    break;
                }
                _ = ticker.tick() => {
                    match reaper.reconcile(ReaperMode::Periodic).await {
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
    })
}

/// Helper to run any async future while ensuring a spawned periodic reaper shuts down cleanly.
pub async fn stop_reaper_task(shutdown: CancellationToken, handle: JoinHandle<()>) {
    shutdown.cancel();
    let _ = handle.await;
}

/// Run a single boot-time reconciliation pass with a custom driver, logging outcomes cleanly.
pub async fn run_boot_reconciliation<D: ContainerDriver>(
    reaper: &OrphanReaper<D>,
) -> Result<ReapReport, OrphanReaperError> {
    let report = reaper.reconcile(ReaperMode::Boot).await?;
    tracing::info!(
        inspected = report.inspected_containers,
        removed_containers = report.removed_containers.len(),
        reset_slots = report.reset_slots.len(),
        reconciled_jobs = report.reconciled_jobs.len(),
        preserved_containers = report.preserved_active_containers,
        preserved_busy_slots = report.preserved_busy_slots,
        "Completed boot-time Orphan Reaper reconciliation"
    );
    Ok(report)
}

struct DbLeaseSnapshot {
    tables_ready: bool,
    busy_slots: HashMap<RunnerSlotId, RunnerSlot>,
    active_jobs_by_slot: HashMap<RunnerSlotId, HashSet<WorkflowJobId>>,
    in_progress_jobs: Vec<WorkflowJob>,
}

impl DbLeaseSnapshot {
    fn has_active_lease(&self, slot_id: RunnerSlotId, job_id: WorkflowJobId) -> bool {
        self.busy_slots.contains_key(&slot_id)
            && self
                .active_jobs_by_slot
                .get(&slot_id)
                .is_some_and(|jobs| jobs.contains(&job_id))
    }

    fn slot_has_active_job(&self, slot_id: RunnerSlotId) -> bool {
        self.active_jobs_by_slot
            .get(&slot_id)
            .is_some_and(|jobs| !jobs.is_empty())
    }
}

async fn load_db_lease_snapshot(node_key: &str) -> laravel::Result<DbLeaseSnapshot> {
    let connection = db::default_connection()?;
    if !connection.schema().has_table("runner_nodes").await?
        || !connection.schema().has_table("runner_slots").await?
        || !connection.schema().has_table("workflow_jobs").await?
    {
        return Ok(DbLeaseSnapshot {
            tables_ready: false,
            busy_slots: HashMap::new(),
            active_jobs_by_slot: HashMap::new(),
            in_progress_jobs: Vec::new(),
        });
    }

    let node = match RunnerNode::query()
        .filter(RunnerNode::node_key.eq(node_key))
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

    let mut busy_slots = HashMap::new();
    let mut local_slot_ids = HashSet::new();

    if let Some(node) = node {
        let slots = RunnerSlot::query()
            .filter(RunnerSlot::runner_node_id.eq(node.id))
            .get()
            .await?;
        for slot in slots {
            let slot_id = RunnerSlotId::new(slot.id);
            local_slot_ids.insert(slot_id);
            if slot.status == RunnerSlotStatus::Busy {
                busy_slots.insert(slot_id, slot);
            }
        }
    }

    let mut active_jobs_by_slot: HashMap<RunnerSlotId, HashSet<WorkflowJobId>> = HashMap::new();
    let mut in_progress_jobs = Vec::new();
    if !local_slot_ids.is_empty() {
        let active_jobs = WorkflowJob::query()
            .filter(
                WorkflowJob::status.eq(WorkflowJobStatus::Queued)
                    | WorkflowJob::status.eq(WorkflowJobStatus::InProgress),
            )
            .get()
            .await?;

        for job in active_jobs {
            let belongs_to_local_slot = job
                .runner_slot_id
                .map(RunnerSlotId::new)
                .is_some_and(|slot_id| local_slot_ids.contains(&slot_id));
            if let Some(raw_slot_id) = job.runner_slot_id
                && belongs_to_local_slot
            {
                active_jobs_by_slot
                    .entry(RunnerSlotId::new(raw_slot_id))
                    .or_default()
                    .insert(WorkflowJobId::new(job.id));
            }
            if job.status == WorkflowJobStatus::InProgress && (belongs_to_local_slot || job.runner_slot_id.is_none()) {
                in_progress_jobs.push(job);
            }
        }
    }

    Ok(DbLeaseSnapshot {
        tables_ready: true,
        busy_slots,
        active_jobs_by_slot,
        in_progress_jobs,
    })
}

fn within_launch_grace(created_at_unix: Option<i64>, now_unix: i64, launch_grace: Duration) -> bool {
    if launch_grace.is_zero() {
        return false;
    }
    let Some(created_at) = created_at_unix else {
        return false;
    };
    let grace_secs = i64::try_from(launch_grace.as_secs()).unwrap_or(i64::MAX);
    now_unix.saturating_sub(created_at) < grace_secs
}

fn current_unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|dur| i64::try_from(dur.as_secs()).ok())
        .unwrap_or(0)
}
