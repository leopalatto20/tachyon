use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::process::Command;

use laravel::db::{self, Json};
use laravel::model::{create, update};

use crate::config::runner::RunnerConfig;
use crate::models::{RunnerNode, RunnerNodeStatus, RunnerSlot, RunnerSlotStatus};
use crate::support::{canonical_label, trim_non_empty, write_transaction};

/// Ephemeral Docker runner containers always execute Linux workloads regardless of the host OS
/// (e.g., Docker Desktop, OrbStack, or Colima on macOS).
pub const RUNNER_CONTAINER_OS: &str = "linux";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostHardware {
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub cpu_cores: i32,
    pub total_memory_bytes: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BootstrapOptions {
    pub node_key: String,
    pub node_name: Option<String>,
    pub target_slots: u32,
}

impl BootstrapOptions {
    #[must_use]
    pub fn from_config(config: &RunnerConfig) -> Self {
        Self {
            node_key: config.local_node_key.clone(),
            node_name: config.local_node_name.clone(),
            target_slots: config.local_slots,
        }
    }
}

#[derive(Clone, Debug)]
pub struct BootstrapReport {
    pub node: RunnerNode,
    pub slots: Vec<RunnerSlot>,
    pub added_slots: usize,
    pub removed_slots: usize,
    pub preserved_busy_slots: usize,
}

pub async fn bootstrap_local_node_if_ready() -> laravel::Result<()> {
    let connection = db::default_connection()?;
    if !connection.schema().has_table("runner_nodes").await? || !connection.schema().has_table("runner_slots").await? {
        tracing::debug!("Skipping local runner node bootstrap before migrations have run");
        return Ok(());
    }

    let report = bootstrap_local_node().await?;
    tracing::info!(
        node_id = report.node.id,
        node_key = %report.node.node_key,
        slots = report.slots.len(),
        added_slots = report.added_slots,
        removed_slots = report.removed_slots,
        preserved_busy_slots = report.preserved_busy_slots,
        "Bootstrapped local runner node"
    );

    Ok(())
}

pub async fn bootstrap_local_node() -> laravel::Result<BootstrapReport> {
    let app_config = laravel::config();
    let runner_config = app_config.section::<RunnerConfig>();
    let options = BootstrapOptions::from_config(runner_config);

    bootstrap_local_node_with(&options).await
}

pub async fn bootstrap_local_node_with(options: &BootstrapOptions) -> laravel::Result<BootstrapReport> {
    let hardware = detect_host_hardware();
    let target_slots = i32::try_from(options.target_slots).unwrap_or(i32::MAX);
    let node_name = trim_non_empty(options.node_name.as_deref())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| hardware.hostname.clone());
    let runner_os = RUNNER_CONTAINER_OS;
    let runner_arch = canonical_label(&hardware.arch);
    let labels = vec![
        "self-hosted".to_string(),
        "tachyon".to_string(),
        runner_os.to_string(),
        runner_arch,
    ];

    write_transaction(async move |_| {
        let now = laravel::now();
        let existing_node = match RunnerNode::query()
            .filter(RunnerNode::is_local.eq(true))
            .first()
            .await?
        {
            Some(node) => Some(node),
            None => {
                RunnerNode::query()
                    .filter(RunnerNode::node_key.eq(&options.node_key))
                    .first()
                    .await?
            }
        };

        let node = match existing_node {
            Some(mut node) => {
                update!(node {
                    node_key: &options.node_key,
                    name: &node_name,
                    hostname: &hardware.hostname,
                    is_local: true,
                    status: RunnerNodeStatus::Online,
                    os: runner_os,
                    arch: &hardware.arch,
                    cpu_cores: hardware.cpu_cores,
                    total_memory_bytes: hardware.total_memory_bytes,
                    max_slots: target_slots,
                    labels_json: Json(labels.clone()),
                    last_heartbeat_at: Some(now),
                })
                .await?;
                node
            }
            None => {
                create!(RunnerNode {
                    node_key: &options.node_key,
                    name: &node_name,
                    hostname: &hardware.hostname,
                    is_local: true,
                    status: RunnerNodeStatus::Online,
                    os: runner_os,
                    arch: &hardware.arch,
                    cpu_cores: hardware.cpu_cores,
                    total_memory_bytes: hardware.total_memory_bytes,
                    max_slots: target_slots,
                    labels_json: Json(labels.clone()),
                    last_heartbeat_at: Some(now),
                })
                .await?
            }
        };

        let existing_slots = RunnerSlot::query()
            .filter(RunnerSlot::runner_node_id.eq(node.id))
            .order_by(RunnerSlot::slot_index.asc())
            .get()
            .await?;

        let existing_indices: HashSet<i32> = existing_slots.iter().map(|slot| slot.slot_index).collect();

        let mut added_slots = 0usize;
        for slot_index in 0..target_slots {
            if !existing_indices.contains(&slot_index) {
                create!(RunnerSlot {
                    runner_node_id: node.id,
                    slot_index,
                    name: format!("{}-slot-{slot_index}", node.node_key),
                    status: RunnerSlotStatus::Idle,
                })
                .await?;
                added_slots += 1;
            }
        }

        let mut removed_slots = 0usize;
        let mut preserved_busy_slots = 0usize;
        for slot in existing_slots {
            if slot.slot_index >= target_slots {
                if slot.status == RunnerSlotStatus::Busy {
                    preserved_busy_slots += 1;
                } else {
                    slot.delete().await?;
                    removed_slots += 1;
                }
            }
        }

        let slots = RunnerSlot::query()
            .filter(RunnerSlot::runner_node_id.eq(node.id))
            .order_by(RunnerSlot::slot_index.asc())
            .get()
            .await?;

        Ok(BootstrapReport {
            node,
            slots,
            added_slots,
            removed_slots,
            preserved_busy_slots,
        })
    })
    .await
}

#[must_use]
pub fn detect_host_hardware() -> HostHardware {
    let cpu_cores = std::thread::available_parallelism()
        .map(NonZeroUsize::get)
        .unwrap_or(1)
        .min(i32::MAX as usize) as i32;

    HostHardware {
        hostname: detect_hostname(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        cpu_cores,
        total_memory_bytes: detect_total_memory_bytes(),
    }
}

fn detect_hostname() -> String {
    if let Ok(hostname) = std::env::var("HOSTNAME") {
        let trimmed = hostname.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    if let Ok(contents) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = contents.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    if let Ok(output) = Command::new("hostname").output()
        && output.status.success()
        && let Ok(stdout) = String::from_utf8(output.stdout)
    {
        let trimmed = stdout.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    "localhost".to_string()
}

fn detect_total_memory_bytes() -> i64 {
    #[cfg(target_os = "macos")]
    {
        if let Ok(output) = Command::new("sysctl").args(["-n", "hw.memsize"]).output()
            && output.status.success()
            && let Ok(stdout) = String::from_utf8(output.stdout)
            && let Ok(bytes) = stdout.trim().parse::<i64>()
        {
            return bytes;
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(contents) = std::fs::read_to_string("/proc/meminfo") {
            for line in contents.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:")
                    && let Some(kb_str) = rest.split_whitespace().next()
                    && let Ok(kb) = kb_str.parse::<i64>()
                {
                    return kb.saturating_mul(1024);
                }
            }
        }
    }

    0
}
