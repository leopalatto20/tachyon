use serde::{Deserialize, Serialize};

/// Per-repository `actions/cache` usage summary returned inside [`CacheStatsResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoCacheStatsResponse {
    pub repository_id: i64,
    pub repository: String,
    pub committed_bytes: u64,
    pub committed_entries: u64,
    pub pending_entries: u64,
    pub total_hits: u64,
}

/// Control Plane response for `GET /api/v1/cache` summarizing NVMe cache utilization and entry counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheStatsResponse {
    pub total_bytes: u64,
    pub max_bytes: u64,
    pub target_bytes: u64,
    pub pending_entries: u64,
    pub committed_entries: u64,
    pub evicted_entries: u64,
    pub total_hits: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_entry_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest_entry_at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_repository: Vec<RepoCacheStatsResponse>,
}

/// Optional Control Plane request payload for `POST /api/v1/cache/prune`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachePruneRequest {
    /// Optional temporary `max_bytes` ceiling override for this manual prune pass.
    #[serde(default)]
    pub max_bytes_override: Option<u64>,
}

/// Control Plane response for `POST /api/v1/cache/prune` reporting reclaimed entries and bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachePruneResponse {
    pub expired_pending_entries: u64,
    pub evicted_entries: u64,
    pub evicted_bytes: u64,
    pub orphan_files_removed: u64,
    pub orphan_dirs_removed: u64,
    pub missing_file_entries_cleaned: u64,
    pub remaining_committed_bytes: u64,
    pub remaining_committed_entries: u64,
}

#[cfg(test)]
mod tests {
    use super::{CachePruneRequest, CachePruneResponse, CacheStatsResponse};

    #[test]
    fn cache_stats_round_trips_json() {
        let stats = CacheStatsResponse {
            total_bytes: 1024,
            max_bytes: 4096,
            target_bytes: 3481,
            pending_entries: 1,
            committed_entries: 3,
            evicted_entries: 2,
            total_hits: 9,
            oldest_entry_at: Some("2026-12-17T00:00:00Z".to_owned()),
            newest_entry_at: Some("2026-12-17T01:00:00Z".to_owned()),
            by_repository: vec![super::RepoCacheStatsResponse {
                repository_id: 1,
                repository: "acme/app".to_owned(),
                committed_bytes: 1024,
                committed_entries: 3,
                pending_entries: 1,
                total_hits: 9,
            }],
        };

        let encoded = serde_json::to_string(&stats).expect("serialize stats");
        let decoded: CacheStatsResponse = serde_json::from_str(&encoded).expect("deserialize stats");
        assert_eq!(decoded, stats);
    }

    #[test]
    fn cache_prune_request_defaults_empty_object() {
        let parsed: CachePruneRequest = serde_json::from_str("{}").expect("empty object");
        assert_eq!(
            parsed,
            CachePruneRequest {
                max_bytes_override: None
            }
        );

        let resp = CachePruneResponse {
            expired_pending_entries: 1,
            evicted_entries: 2,
            evicted_bytes: 2048,
            orphan_files_removed: 1,
            orphan_dirs_removed: 1,
            missing_file_entries_cleaned: 0,
            remaining_committed_bytes: 1024,
            remaining_committed_entries: 1,
        };
        let encoded = serde_json::to_string(&resp).expect("serialize prune response");
        let decoded: CachePruneResponse = serde_json::from_str(&encoded).expect("deserialize prune response");
        assert_eq!(decoded, resp);
    }
}
