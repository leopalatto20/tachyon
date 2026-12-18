use serde::{Deserialize, Serialize};

/// Admission state of a runner node (`online` accepts work, `draining` is cordoned).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Online,
    Draining,
    Offline,
}

/// Visual occupancy state of a runner slot on the live telemetry strip.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunnerSlotState {
    Idle,
    Provisioning,
    Running,
    Cleaning,
}

/// Live occupancy snapshot of a single runner slot on the local node.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HostRunnerSlot {
    pub id: i64,
    pub slot_index: i32,
    pub name: String,
    pub state: RunnerSlotState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
}

/// Identity and capability advertisement of the local runner node.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HostNodeResponse {
    pub id: i64,
    pub node_key: String,
    pub name: String,
    pub hostname: String,
    pub status: NodeStatus,
    pub os: String,
    pub arch: String,
    pub cpu_cores: i32,
    pub total_memory_bytes: i64,
    pub max_slots: i32,
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_heartbeat_at: Option<String>,
}

/// Point-in-time utilization (the "U" in USE) of the host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostUtilization {
    pub cpu_percent: f64,
    pub memory_percent: f64,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    /// Usage of the filesystem holding the NVMe cache directory.
    pub disk_percent: f64,
    pub disk_used_bytes: u64,
    pub disk_total_bytes: u64,
    pub slots_busy: u64,
    pub slots_total: u64,
    pub slot_percent: f64,
}

/// Saturation (the "S" in USE): work waiting for capacity.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct HostSaturation {
    pub queued_jobs: u64,
    pub in_progress_jobs: u64,
}

/// Cache lookup effectiveness since the server process started.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostCacheRatio {
    pub hits: u64,
    pub misses: u64,
    /// `hits / (hits + misses)`, or `None` before the first lookup.
    #[serde(default)]
    pub hit_ratio: Option<f64>,
}

/// Response of `GET /api/v1/host/status`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostStatusResponse {
    pub node: HostNodeResponse,
    pub utilization: HostUtilization,
    pub saturation: HostSaturation,
    pub cache: HostCacheRatio,
    #[serde(default)]
    pub slots: Vec<HostRunnerSlot>,
}

/// Response of `POST /api/v1/host/drain` and `POST /api/v1/host/resume`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HostAdmissionResponse {
    pub node_id: i64,
    pub status: NodeStatus,
    /// `false` when the node was already in the requested state.
    pub changed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_status_round_trips_json() {
        let status = HostStatusResponse {
            node: HostNodeResponse {
                id: 1,
                node_key: "local".to_owned(),
                name: "mac-mini".to_owned(),
                hostname: "mac-mini.local".to_owned(),
                status: NodeStatus::Draining,
                os: "macos".to_owned(),
                arch: "aarch64".to_owned(),
                cpu_cores: 10,
                total_memory_bytes: 17_179_869_184,
                max_slots: 2,
                labels: vec!["self-hosted".to_owned(), "tachyon".to_owned()],
                last_heartbeat_at: None,
            },
            utilization: HostUtilization {
                cpu_percent: 12.5,
                memory_percent: 50.0,
                memory_used_bytes: 8,
                memory_total_bytes: 16,
                disk_percent: 25.0,
                disk_used_bytes: 1,
                disk_total_bytes: 4,
                slots_busy: 1,
                slots_total: 2,
                slot_percent: 50.0,
            },
            saturation: HostSaturation {
                queued_jobs: 3,
                in_progress_jobs: 1,
            },
            cache: HostCacheRatio {
                hits: 3,
                misses: 1,
                hit_ratio: Some(0.75),
            },
            slots: vec![
                HostRunnerSlot {
                    id: 10,
                    slot_index: 0,
                    name: "slot-0".to_owned(),
                    state: RunnerSlotState::Running,
                    job_id: Some(42),
                    run_id: Some(9001),
                    repository: Some("acme/api".to_owned()),
                    job_name: Some("test".to_owned()),
                    started_at: Some("2026-12-18T00:00:00Z".to_owned()),
                },
                HostRunnerSlot {
                    id: 11,
                    slot_index: 1,
                    name: "slot-1".to_owned(),
                    state: RunnerSlotState::Idle,
                    job_id: None,
                    run_id: None,
                    repository: None,
                    job_name: None,
                    started_at: None,
                },
            ],
        };

        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["node"]["status"], "draining");
        assert_eq!(json["slots"][0]["state"], "running");
        assert_eq!(json["slots"][1]["state"], "idle");
        let decoded: HostStatusResponse = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, status);
    }
}
