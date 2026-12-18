export type NodeStatus = 'online' | 'draining' | 'offline';

export type RunnerSlotState = 'running' | 'provisioning' | 'cleaning' | 'idle';

export interface HostRunnerSlot {
    id: number;
    slot_index: number;
    name: string;
    state: RunnerSlotState;
    job_id?: number;
    run_id?: number;
    repository?: string;
    job_name?: string;
    started_at?: string;
}

export interface HostNodeResponse {
    id: number;
    node_key: string;
    name: string;
    hostname: string;
    status: NodeStatus;
    os: string;
    arch: string;
    cpu_cores: number;
    total_memory_bytes: number;
    max_slots: number;
    labels: string[];
    last_heartbeat_at?: string;
}

export interface HostUtilization {
    cpu_percent: number;
    memory_percent: number;
    memory_used_bytes: number;
    memory_total_bytes: number;
    disk_percent: number;
    disk_used_bytes: number;
    disk_total_bytes: number;
    slots_busy: number;
    slots_total: number;
    slot_percent: number;
}

export interface HostSaturation {
    queued_jobs: number;
    in_progress_jobs: number;
}

export interface HostCacheRatio {
    hits: number;
    misses: number;
    hit_ratio: number | null;
}

export interface HostStatusResponse {
    node: HostNodeResponse;
    utilization: HostUtilization;
    saturation: HostSaturation;
    cache: HostCacheRatio;
    slots?: HostRunnerSlot[];
}

export interface HostAdmissionResponse {
    node_id: number;
    status: NodeStatus;
    changed: boolean;
}
