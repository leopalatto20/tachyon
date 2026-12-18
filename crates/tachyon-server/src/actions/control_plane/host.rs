//! USE-style host telemetry, capability advertisement, and operational cordon/drain.

use std::collections::HashMap;
use std::path::Path;

use laravel::db;
use laravel::model::update;
use serde::Serialize;
use tachyon_shared::{
    HostAdmissionResponse, HostCacheRatio, HostNodeResponse, HostRunnerSlot, HostSaturation, HostStatusResponse,
    HostUtilization, NodeStatus, RunnerSlotState,
};

use super::ControlPlaneError;
use super::runs::format_ts;
use crate::config::runner::RunnerConfig;
use crate::models::{
    Repository, RunnerNode, RunnerNodeStatus, RunnerSlot, RunnerSlotStatus, WorkflowJob, WorkflowJobStatus,
};
use crate::services::cache::CacheLookupCounters;
use crate::services::host_telemetry::percent;
use crate::services::{HostTelemetry, SlotReleaseNotifier};
use crate::support::write_transaction;

/// Lightweight local node summary shared on every Inertia response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SharedNodeStatus {
    pub status: NodeStatus,
    pub bootstrapped: bool,
    pub node_key: Option<String>,
    pub name: Option<String>,
    pub hostname: Option<String>,
    pub max_slots: i32,
    pub slots_busy: u64,
    pub slots_total: u64,
}

impl SharedNodeStatus {
    /// Fallback summary when the database is not migrated or the local node is not bootstrapped.
    #[must_use]
    pub const fn offline() -> Self {
        Self {
            status: NodeStatus::Offline,
            bootstrapped: false,
            node_key: None,
            name: None,
            hostname: None,
            max_slots: 0,
            slots_busy: 0,
            slots_total: 0,
        }
    }
}

/// Inspect the local runner node for Inertia shared props without failing when unbootstrapped or offline.
pub async fn shared_node_status() -> SharedNodeStatus {
    let Ok(connection) = db::default_connection() else {
        return SharedNodeStatus::offline();
    };
    let has_nodes_table = connection.schema().has_table("runner_nodes").await.unwrap_or(false);
    if !has_nodes_table {
        return SharedNodeStatus::offline();
    }

    let node = match local_node().await {
        Ok(Some(node)) => node,
        Ok(None) => return SharedNodeStatus::offline(),
        Err(error) => {
            tracing::warn!(error = %error, "failed to query local runner node for Inertia shared props");
            return SharedNodeStatus::offline();
        }
    };

    let (slots_busy, slots_total) = match RunnerSlot::query()
        .filter(RunnerSlot::runner_node_id.eq(node.id))
        .get()
        .await
    {
        Ok(slots) => {
            let total = u64::try_from(slots.len()).unwrap_or(u64::MAX);
            let busy = u64::try_from(
                slots
                    .iter()
                    .filter(|slot| slot.status == RunnerSlotStatus::Busy)
                    .count(),
            )
            .unwrap_or(u64::MAX);
            (busy, total)
        }
        Err(error) => {
            tracing::warn!(error = %error, "failed to query runner slots for Inertia shared props");
            (0, u64::try_from(node.max_slots).unwrap_or(0))
        }
    };

    SharedNodeStatus {
        status: node.status.into(),
        bootstrapped: true,
        node_key: Some(node.node_key),
        name: Some(node.name),
        hostname: Some(node.hostname),
        max_slots: node.max_slots,
        slots_busy,
        slots_total,
    }
}

/// Report utilization, saturation, cache effectiveness, and labels of the local runner node.
pub async fn host_status(
    telemetry: &HostTelemetry,
    cache_dir: &Path,
    lookups: &CacheLookupCounters,
) -> Result<HostStatusResponse, ControlPlaneError> {
    let node = require_local_node().await?;
    let mut slots = RunnerSlot::query()
        .filter(RunnerSlot::runner_node_id.eq(node.id))
        .order_by(RunnerSlot::slot_index.asc())
        .get()
        .await?;
    slots.sort_by_key(|slot| slot.slot_index);
    let slots_total = u64::try_from(slots.len()).unwrap_or(u64::MAX);
    let slots_busy = u64::try_from(
        slots
            .iter()
            .filter(|slot| slot.status == RunnerSlotStatus::Busy)
            .count(),
    )
    .unwrap_or(u64::MAX);
    let slot_snapshots = build_slot_snapshots(&slots).await?;
    let saturation = HostSaturation {
        queued_jobs: WorkflowJob::query()
            .filter(WorkflowJob::status.eq(WorkflowJobStatus::Queued))
            .count()
            .await?,
        in_progress_jobs: WorkflowJob::query()
            .filter(WorkflowJob::status.eq(WorkflowJobStatus::InProgress))
            .count()
            .await?,
    };

    let sample = telemetry.sample(cache_dir).await;
    let (hits, misses) = (lookups.hits(), lookups.misses());
    let lookups_total = hits.saturating_add(misses);

    Ok(HostStatusResponse {
        node: node_response(node),
        utilization: HostUtilization {
            cpu_percent: (sample.cpu_percent * 100.0).round() / 100.0,
            memory_percent: percent(sample.memory_used_bytes, sample.memory_total_bytes),
            memory_used_bytes: sample.memory_used_bytes,
            memory_total_bytes: sample.memory_total_bytes,
            disk_percent: percent(sample.disk_used_bytes, sample.disk_total_bytes),
            disk_used_bytes: sample.disk_used_bytes,
            disk_total_bytes: sample.disk_total_bytes,
            slots_busy,
            slots_total,
            slot_percent: percent(slots_busy, slots_total),
        },
        saturation,
        cache: HostCacheRatio {
            hits,
            misses,
            hit_ratio: (lookups_total > 0).then(|| percent(hits, lookups_total) / 100.0),
        },
        slots: slot_snapshots,
    })
}

/// Cordon the local node (`online -> draining`) without stopping the process or in-flight jobs.
pub async fn drain_host() -> Result<HostAdmissionResponse, ControlPlaneError> {
    set_admission(RunnerNodeStatus::Draining).await
}

/// Uncordon the local node (`draining -> online`) and wake queue workers holding released jobs.
pub async fn resume_host(slot_notifier: &SlotReleaseNotifier) -> Result<HostAdmissionResponse, ControlPlaneError> {
    let response = set_admission(RunnerNodeStatus::Online).await?;
    // Always wake: a repeated resume must still recover jobs parked in backoff by an earlier drain...
    slot_notifier.notify_slot_released();
    Ok(response)
}

async fn set_admission(target: RunnerNodeStatus) -> Result<HostAdmissionResponse, ControlPlaneError> {
    write_transaction(async move |_| {
        let Some(mut node) = local_node().await? else {
            return Ok(Err(ControlPlaneError::NotFound(
                "local runner node is not bootstrapped".to_owned(),
            )));
        };
        if node.status == RunnerNodeStatus::Offline {
            return Ok(Err(ControlPlaneError::Conflict(
                "local runner node is offline".to_owned(),
            )));
        }

        let changed = node.status != target;
        if changed {
            update!(node { status: target }).await?;
        }
        Ok(Ok(HostAdmissionResponse {
            node_id: node.id,
            status: target.into(),
            changed,
        }))
    })
    .await?
}

async fn require_local_node() -> Result<RunnerNode, ControlPlaneError> {
    local_node()
        .await?
        .ok_or_else(|| ControlPlaneError::NotFound("local runner node is not bootstrapped".to_owned()))
}

/// The configured local node (by `TACHYON_LOCAL_NODE_KEY`), falling back to any `is_local` row.
async fn local_node() -> laravel::Result<Option<RunnerNode>> {
    let node_key = laravel::config().section::<RunnerConfig>().local_node_key.clone();
    if let Some(node) = RunnerNode::query()
        .filter(RunnerNode::node_key.eq(&node_key))
        .first()
        .await?
    {
        return Ok(Some(node));
    }
    RunnerNode::query().filter(RunnerNode::is_local.eq(true)).first().await
}

fn node_response(node: RunnerNode) -> HostNodeResponse {
    HostNodeResponse {
        id: node.id,
        node_key: node.node_key,
        name: node.name,
        hostname: node.hostname,
        status: node.status.into(),
        os: node.os,
        arch: node.arch,
        cpu_cores: node.cpu_cores,
        total_memory_bytes: node.total_memory_bytes,
        max_slots: node.max_slots,
        labels: node.labels_json.0,
        last_heartbeat_at: format_ts(node.last_heartbeat_at),
    }
}

async fn build_slot_snapshots(slots: &[RunnerSlot]) -> laravel::Result<Vec<HostRunnerSlot>> {
    let active_jobs = WorkflowJob::query()
        .filter(WorkflowJob::status.is_in([WorkflowJobStatus::Queued, WorkflowJobStatus::InProgress]))
        .order_by(WorkflowJob::id.desc())
        .get()
        .await?;

    let mut job_by_slot: HashMap<i64, WorkflowJob> = HashMap::new();
    for job in active_jobs {
        if let Some(slot_id) = job.runner_slot_id {
            job_by_slot.entry(slot_id).or_insert(job);
        }
    }

    let repo_ids: Vec<i64> = job_by_slot.values().map(|job| job.repository_id).collect();
    let repo_names: HashMap<i64, String> = if repo_ids.is_empty() {
        HashMap::new()
    } else {
        Repository::query()
            .filter(Repository::id.is_in(repo_ids))
            .get()
            .await?
            .into_iter()
            .map(|repo| (repo.id, repo.full_name))
            .collect()
    };

    Ok(slots
        .iter()
        .map(|slot| {
            let active_job = job_by_slot.get(&slot.id);
            let state = match slot.status {
                RunnerSlotStatus::Idle | RunnerSlotStatus::Offline => RunnerSlotState::Idle,
                RunnerSlotStatus::Draining => RunnerSlotState::Cleaning,
                RunnerSlotStatus::Busy => match active_job {
                    Some(job) if job.status == WorkflowJobStatus::InProgress && job.started_at.is_some() => {
                        RunnerSlotState::Running
                    }
                    Some(_) => RunnerSlotState::Provisioning,
                    None => RunnerSlotState::Cleaning,
                },
            };

            HostRunnerSlot {
                id: slot.id,
                slot_index: slot.slot_index,
                name: slot.name.clone(),
                state,
                job_id: active_job.map(|job| job.id),
                run_id: active_job.map(|job| job.github_run_id),
                repository: active_job.and_then(|job| repo_names.get(&job.repository_id).cloned()),
                job_name: active_job.map(|job| job.job_name.clone()),
                started_at: active_job
                    .and_then(|job| format_ts(job.started_at.or(job.queued_at)))
                    .or_else(|| {
                        (state != RunnerSlotState::Idle)
                            .then(|| format_ts(slot.last_active_at))
                            .flatten()
                    }),
            }
        })
        .collect())
}
