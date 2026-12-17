//! USE-style host telemetry, capability advertisement, and operational cordon/drain.

use std::path::Path;

use laravel::model::update;
use tachyon_shared::{
    HostAdmissionResponse, HostCacheRatio, HostNodeResponse, HostSaturation, HostStatusResponse, HostUtilization,
};

use super::ControlPlaneError;
use super::runs::format_ts;
use crate::config::runner::RunnerConfig;
use crate::models::{RunnerNode, RunnerNodeStatus, RunnerSlot, RunnerSlotStatus, WorkflowJob, WorkflowJobStatus};
use crate::services::cache::CacheLookupCounters;
use crate::services::host_telemetry::percent;
use crate::services::{HostTelemetry, SlotReleaseNotifier};
use crate::support::write_transaction;

/// Report utilization, saturation, cache effectiveness, and labels of the local runner node.
pub async fn host_status(
    telemetry: &HostTelemetry,
    cache_dir: &Path,
    lookups: &CacheLookupCounters,
) -> Result<HostStatusResponse, ControlPlaneError> {
    let node = require_local_node().await?;
    let slots = RunnerSlot::query()
        .filter(RunnerSlot::runner_node_id.eq(node.id))
        .get()
        .await?;
    let slots_total = u64::try_from(slots.len()).unwrap_or(u64::MAX);
    let slots_busy = u64::try_from(
        slots
            .iter()
            .filter(|slot| slot.status == RunnerSlotStatus::Busy)
            .count(),
    )
    .unwrap_or(u64::MAX);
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
