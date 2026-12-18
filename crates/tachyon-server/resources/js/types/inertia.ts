import type { NodeStatus } from './host';

export interface TailscaleUser {
    login: string;
    bypassed: boolean;
}

export interface SharedNodeStatus {
    status: NodeStatus;
    bootstrapped: boolean;
    node_key: string | null;
    name: string | null;
    hostname: string | null;
    max_slots: number;
    slots_busy: number;
    slots_total: number;
}

export interface SharedPageProps {
    name: string;
    status: string | null;
    tailscaleUser: TailscaleUser | null;
    nodeStatus: SharedNodeStatus;
    [key: string]: unknown;
}
