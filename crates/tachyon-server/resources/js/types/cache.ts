export interface RepoCacheStatsResponse {
    repository_id: number;
    repository: string;
    committed_bytes: number;
    committed_entries: number;
    pending_entries: number;
    total_hits: number;
}

export interface CacheStatsResponse {
    total_bytes: number;
    max_bytes: number;
    target_bytes: number;
    pending_entries: number;
    committed_entries: number;
    evicted_entries: number;
    total_hits: number;
    oldest_entry_at?: string;
    newest_entry_at?: string;
    by_repository?: RepoCacheStatsResponse[];
}

export interface CachePruneRequest {
    max_bytes_override?: number | null;
}

export interface CachePruneResponse {
    expired_pending_entries: number;
    evicted_entries: number;
    evicted_bytes: number;
    orphan_files_removed: number;
    orphan_dirs_removed: number;
    missing_file_entries_cleaned: number;
    remaining_committed_bytes: number;
    remaining_committed_entries: number;
}
