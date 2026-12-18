import { Head, usePage } from '@inertiajs/react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { type CommandAction, useCommandActions } from '@/components/CommandPalette';
import { CachePruneDialog } from '@/components/host';
import { MonoChip, StatusBadge, StatusGlyph } from '@/components/tachyon';
import {
    AlertDialog,
    AlertDialogBackdrop,
    AlertDialogClose,
    AlertDialogContent,
    AlertDialogDescription,
    AlertDialogTitle,
    AlertDialogTrigger,
    Button,
    getUtilizationTone,
    Meter,
    MeterIndicator,
    MeterLabel,
    MeterTrack,
    MeterValue,
    toast,
} from '@/components/ui';
import { drainHost, fetchCacheStats, fetchHostStatus, resumeHost } from '@/lib/api';
import { cn } from '@/lib/cn';
import { formatBytes, formatElapsed, formatPercent, formatRelativeTime, formatShortTimestamp } from '@/lib/format';
import type {
    CachePruneResponse,
    CacheStatsResponse,
    HostRunnerSlot,
    HostStatusResponse,
    NodeStatus,
    RunnerSlotState,
    SemanticTone,
    SharedPageProps,
} from '@/types';

const POLL_INTERVAL_MS = 5000;

const SLOT_TONE: Record<RunnerSlotState, SemanticTone> = {
    running: 'ok',
    provisioning: 'info',
    cleaning: 'drain',
    idle: 'muted',
};

const SLOT_LABEL: Record<RunnerSlotState, string> = {
    running: 'Running',
    provisioning: 'Provisioning',
    cleaning: 'Cleaning',
    idle: 'Idle',
};

function SlotGlyph({ state }: { state: RunnerSlotState }) {
    if (state === 'running') {
        return (
            <svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true" className="shrink-0">
                <path
                    d="M9.2 1.8L3.8 9h4l-1 5.2L12.2 7h-4l1-5.2Z"
                    stroke="currentColor"
                    strokeWidth="1.4"
                    strokeLinejoin="round"
                />
            </svg>
        );
    }
    if (state === 'provisioning') {
        return <StatusGlyph kind="spinner" size={12} spin />;
    }
    if (state === 'cleaning') {
        return (
            <svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true" className="shrink-0">
                <path
                    d="M11.8 2.2L7.5 6.5M5 6.2L9.8 11M4.2 7.2L2.2 12.2l1.6 1.6 5-2"
                    stroke="currentColor"
                    strokeWidth="1.35"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                />
            </svg>
        );
    }
    return <StatusGlyph kind="dashed-dot" size={12} />;
}

function buildFallbackSlots(total: number, busy: number): HostRunnerSlot[] {
    const count = Math.max(0, Math.min(total, 32));
    return Array.from({ length: count }, (_, idx) => ({
        id: -(idx + 1),
        slot_index: idx,
        name: `slot-${idx}`,
        state: idx < busy ? 'running' : 'idle',
    }));
}

export default function Host() {
    const { nodeStatus: fallbackNode } = usePage<SharedPageProps>().props;

    const [hostStatus, setHostStatus] = useState<HostStatusResponse | null>(null);
    const [cacheStats, setCacheStats] = useState<CacheStatsResponse | null>(null);
    const [loading, setLoading] = useState(true);
    const [refreshing, setRefreshing] = useState(false);
    const [hostError, setHostError] = useState<string | null>(null);
    const [cacheError, setCacheError] = useState<string | null>(null);

    const [drainDialogOpen, setDrainDialogOpen] = useState(false);
    const [pruneDialogOpen, setPruneDialogOpen] = useState(false);
    const [admissionBusy, setAdmissionBusy] = useState(false);
    const [lastPruneResult, setLastPruneResult] = useState<CachePruneResponse | null>(null);
    const [nowMs, setNowMs] = useState(() => Date.now());

    const activeRequestRef = useRef<AbortController | null>(null);

    const loadAll = useCallback(async (options?: { silent?: boolean; signal?: AbortSignal }) => {
        const silent = options?.silent ?? false;
        if (!silent) {
            setRefreshing(true);
        }

        const [hostResult, cacheResult] = await Promise.allSettled([
            fetchHostStatus(options?.signal),
            fetchCacheStats(options?.signal),
        ]);

        if (options?.signal?.aborted) {
            return;
        }

        if (hostResult.status === 'fulfilled') {
            setHostStatus(hostResult.value);
            setHostError(null);
        } else {
            setHostError(hostResult.reason instanceof Error ? hostResult.reason.message : 'Failed to load host status');
        }

        if (cacheResult.status === 'fulfilled') {
            setCacheStats(cacheResult.value);
            setCacheError(null);
        } else {
            setCacheError(
                cacheResult.reason instanceof Error ? cacheResult.reason.message : 'Failed to load cache statistics',
            );
        }

        setLoading(false);
        setRefreshing(false);
    }, []);

    const handleManualRefresh = useCallback(() => {
        activeRequestRef.current?.abort();
        const controller = new AbortController();
        activeRequestRef.current = controller;
        void loadAll({ silent: false, signal: controller.signal });
    }, [loadAll]);

    useEffect(() => {
        const controller = new AbortController();
        activeRequestRef.current = controller;
        void loadAll({ silent: true, signal: controller.signal });
        return () => {
            controller.abort();
        };
    }, [loadAll]);

    const startSilentReload = useCallback(() => {
        activeRequestRef.current?.abort();
        const controller = new AbortController();
        activeRequestRef.current = controller;
        void loadAll({ silent: true, signal: controller.signal });
    }, [loadAll]);

    useEffect(() => {
        const intervalId = window.setInterval(() => {
            if (typeof document !== 'undefined' && document.hidden) {
                return;
            }
            startSilentReload();
        }, POLL_INTERVAL_MS);

        const handleVisibility = () => {
            if (typeof document !== 'undefined' && !document.hidden) {
                setNowMs(Date.now());
                startSilentReload();
            }
        };

        document.addEventListener('visibilitychange', handleVisibility);
        return () => {
            window.clearInterval(intervalId);
            document.removeEventListener('visibilitychange', handleVisibility);
            activeRequestRef.current?.abort();
            activeRequestRef.current = null;
        };
    }, [startSilentReload]);

    const hasActiveSlots = useMemo(
        () => (hostStatus?.slots ?? []).some((slot) => slot.state !== 'idle'),
        [hostStatus?.slots],
    );

    useEffect(() => {
        if (!hasActiveSlots && !hostStatus?.node.last_heartbeat_at) {
            return;
        }
        const tickMs = hasActiveSlots ? 1000 : 15000;
        const timer = window.setInterval(() => setNowMs(Date.now()), tickMs);
        return () => window.clearInterval(timer);
    }, [hasActiveSlots, hostStatus?.node.last_heartbeat_at]);

    const effectiveNodeStatus: NodeStatus = hostStatus?.node.status ?? fallbackNode.status;
    const isDraining = effectiveNodeStatus === 'draining';
    const isOffline = effectiveNodeStatus === 'offline';

    const handleDrain = useCallback(async () => {
        if (admissionBusy) {
            return;
        }
        setAdmissionBusy(true);
        try {
            const response = await drainHost();
            setHostStatus((prev) => (prev ? { ...prev, node: { ...prev.node, status: response.status } } : prev));
            if (response.changed) {
                toast.success('Node is now draining — new job admission paused');
            } else {
                toast.info('Node is already draining');
            }
            startSilentReload();
        } catch (err) {
            toast.error(err instanceof Error ? err.message : 'Failed to drain node');
        } finally {
            setAdmissionBusy(false);
        }
    }, [admissionBusy, startSilentReload]);

    const handleResume = useCallback(async () => {
        if (admissionBusy) {
            return;
        }
        setAdmissionBusy(true);
        try {
            const response = await resumeHost();
            setHostStatus((prev) => (prev ? { ...prev, node: { ...prev.node, status: response.status } } : prev));
            if (response.changed) {
                toast.success('Node admission resumed — accepting new jobs');
            } else {
                toast.info('Node is already accepting jobs');
            }
            startSilentReload();
        } catch (err) {
            toast.error(err instanceof Error ? err.message : 'Failed to resume node admission');
        } finally {
            setAdmissionBusy(false);
        }
    }, [admissionBusy, startSilentReload]);

    const handlePruned = useCallback(
        (result: CachePruneResponse) => {
            setLastPruneResult(result);
            startSilentReload();
        },
        [startSilentReload],
    );

    const commandActions = useMemo<CommandAction[]>(() => {
        const admissionAction: CommandAction =
            effectiveNodeStatus === 'draining'
                ? {
                      id: 'host:resume',
                      label: 'Resume node admission',
                      group: 'Host & Cache',
                      keywords: ['host', 'node', 'resume', 'online', 'admission'],
                      disabled: admissionBusy,
                      run: () => void handleResume(),
                  }
                : {
                      id: 'host:drain',
                      label: effectiveNodeStatus === 'offline' ? 'Drain node (offline)' : 'Drain node',
                      group: 'Host & Cache',
                      keywords: ['host', 'node', 'drain', 'pause', 'maintenance'],
                      disabled: admissionBusy || effectiveNodeStatus === 'offline',
                      run: () => setDrainDialogOpen(true),
                  };

        return [
            {
                id: 'host:refresh',
                label: 'Refresh host telemetry',
                group: 'Host & Cache',
                keywords: ['reload', 'poll', 'host', 'cache', 'telemetry'],
                run: handleManualRefresh,
            },
            {
                id: 'host:prune',
                label: 'Prune NVMe cache',
                group: 'Host & Cache',
                keywords: ['cache', 'prune', 'evict', 'nvme', 'disk', 'clear'],
                disabled: !cacheStats,
                run: () => setPruneDialogOpen(true),
            },
            admissionAction,
        ];
    }, [effectiveNodeStatus, admissionBusy, handleResume, handleManualRefresh, cacheStats]);

    useCommandActions(commandActions);

    const cpuPercent = hostStatus?.utilization.cpu_percent ?? 0;
    const memPercent = hostStatus?.utilization.memory_percent ?? 0;
    const diskPercent = hostStatus?.utilization.disk_percent ?? 0;
    const slotPercent = hostStatus?.utilization.slot_percent ?? 0;

    const slots: HostRunnerSlot[] = useMemo(() => {
        if (hostStatus?.slots && hostStatus.slots.length > 0) {
            return hostStatus.slots;
        }
        return buildFallbackSlots(
            hostStatus?.utilization.slots_total ?? fallbackNode.slots_total,
            hostStatus?.utilization.slots_busy ?? fallbackNode.slots_busy,
        );
    }, [hostStatus, fallbackNode.slots_total, fallbackNode.slots_busy]);

    const slotsBusy = hostStatus?.utilization.slots_busy ?? fallbackNode.slots_busy;
    const slotsTotal = hostStatus?.utilization.slots_total ?? fallbackNode.slots_total;
    const queuedJobs = hostStatus?.saturation.queued_jobs ?? 0;
    const inProgressJobs = hostStatus?.saturation.in_progress_jobs ?? 0;

    const cacheUsedPercent = useMemo(() => {
        if (!cacheStats || cacheStats.max_bytes <= 0) {
            return 0;
        }
        return Math.max(0, Math.min(100, (cacheStats.total_bytes / cacheStats.max_bytes) * 100));
    }, [cacheStats]);

    const cacheTargetPercent = useMemo(() => {
        if (!cacheStats || cacheStats.max_bytes <= 0 || cacheStats.target_bytes <= 0) {
            return null;
        }
        const pct = (cacheStats.target_bytes / cacheStats.max_bytes) * 100;
        if (pct <= 0 || pct >= 100) {
            return null;
        }
        return pct;
    }, [cacheStats]);

    const sortedRepositories = useMemo(() => {
        const list = cacheStats?.by_repository ?? [];
        return [...list].sort((a, b) => b.committed_bytes - a.committed_bytes);
    }, [cacheStats?.by_repository]);

    const liveHitRatio = hostStatus?.cache.hit_ratio ?? null;

    return (
        <>
            <Head title="Host & Cache — Tachyon" />
            <div className="flex flex-1 flex-col gap-4 p-4 sm:p-5">
                <section className="flex flex-wrap items-center justify-between gap-3 border-b border-border-subtle pb-3">
                    <div className="min-w-0">
                        <h1 className="text-[18px] leading-6 font-semibold tracking-[-0.02em] text-ink">
                            Host &amp; Cache
                        </h1>
                        <p className="mt-0.5 text-[11.5px] leading-4 text-ink-soft">
                            Local node telemetry, runner slot occupancy, NVMe cache storage, and admission controls.
                        </p>
                    </div>
                    <div className="flex shrink-0 flex-wrap items-center gap-2">
                        <Button
                            size="sm"
                            variant="default"
                            disabled={refreshing}
                            onClick={handleManualRefresh}
                            aria-label="Refresh host telemetry"
                        >
                            {refreshing ? 'Refreshing…' : 'Refresh'}
                        </Button>

                        {effectiveNodeStatus === 'draining' ? (
                            <Button
                                size="sm"
                                variant="primary"
                                disabled={admissionBusy}
                                onClick={() => void handleResume()}
                            >
                                {admissionBusy ? 'Resuming…' : 'Resume Admission'}
                            </Button>
                        ) : effectiveNodeStatus === 'online' ? (
                            <AlertDialog open={drainDialogOpen} onOpenChange={setDrainDialogOpen}>
                                <AlertDialogTrigger
                                    disabled={admissionBusy}
                                    className="h-7 border-drain-border bg-drain-bg px-2.5 text-[12px] text-drain hover:brightness-110"
                                >
                                    {admissionBusy ? 'Draining…' : 'Drain Node'}
                                </AlertDialogTrigger>
                                <AlertDialogBackdrop />
                                <AlertDialogContent>
                                    <AlertDialogTitle>Drain local node?</AlertDialogTitle>
                                    <AlertDialogDescription>
                                        New job admission will pause while in-progress jobs finish running on{' '}
                                        <span className="font-mono text-ink">
                                            {hostStatus?.node.name ?? 'this node'}
                                        </span>
                                        . You can resume admission at any time.
                                    </AlertDialogDescription>
                                    <div className="mt-4 flex items-center justify-end gap-2">
                                        <AlertDialogClose value="cancel" disabled={admissionBusy}>
                                            Cancel
                                        </AlertDialogClose>
                                        <AlertDialogClose
                                            value="confirm"
                                            tone="danger"
                                            disabled={admissionBusy}
                                            onClick={() => void handleDrain()}
                                        >
                                            Drain Node
                                        </AlertDialogClose>
                                    </div>
                                </AlertDialogContent>
                            </AlertDialog>
                        ) : (
                            <Button size="sm" variant="default" disabled aria-label="Node offline">
                                Node Offline
                            </Button>
                        )}
                    </div>
                </section>

                {loading && !hostStatus && !cacheStats ? (
                    <section
                        aria-label="Loading host telemetry"
                        className="rounded-panel border border-border bg-surface p-6 text-center"
                    >
                        <p className="font-mono text-[12px] text-ink-soft">Loading host telemetry and cache stats…</p>
                    </section>
                ) : null}

                {hostError && !hostStatus ? (
                    <section
                        role="alert"
                        className="flex flex-wrap items-center justify-between gap-3 rounded-panel border border-err-border bg-err-bg px-4 py-3"
                    >
                        <div className="min-w-0">
                            <p className="text-[13px] font-semibold text-err">Host telemetry unavailable</p>
                            <p className="mt-0.5 text-[12px] text-ink-soft">{hostError}</p>
                        </div>
                        <Button size="sm" variant="default" onClick={handleManualRefresh}>
                            Retry
                        </Button>
                    </section>
                ) : null}

                {hostStatus ? (
                    <>
                        <section
                            aria-label="Node overview"
                            data-slot="node-overview"
                            data-node-status={effectiveNodeStatus}
                            className={cn(
                                'rounded-panel border border-border bg-surface p-4',
                                isDraining && 't-hatch-draining border-drain-border',
                                isOffline && 'border-err-border',
                            )}
                        >
                            <div className="flex flex-wrap items-start justify-between gap-3">
                                <div className="min-w-0 flex-1">
                                    <div className="flex flex-wrap items-center gap-2">
                                        <h2
                                            className="min-w-0 truncate text-[15px] leading-5 font-semibold tracking-[-0.015em] text-ink"
                                            title={hostStatus.node.name}
                                        >
                                            {hostStatus.node.name}
                                        </h2>
                                        <StatusBadge status={hostStatus.node.status} />
                                        <MonoChip title={`Node key: ${hostStatus.node.node_key}`}>
                                            {hostStatus.node.node_key}
                                        </MonoChip>
                                    </div>
                                    <div className="mt-2 flex flex-wrap items-center gap-x-4 gap-y-1 text-[11.5px] leading-4 text-ink-soft">
                                        <span
                                            className="min-w-0 truncate font-mono text-ink"
                                            title={hostStatus.node.hostname}
                                        >
                                            {hostStatus.node.hostname}
                                        </span>
                                        <span className="font-mono t-tabular">
                                            {hostStatus.node.os}/{hostStatus.node.arch}
                                        </span>
                                        <span className="font-mono t-tabular">{hostStatus.node.cpu_cores} cores</span>
                                        <span className="font-mono t-tabular">
                                            {formatBytes(hostStatus.node.total_memory_bytes)} RAM
                                        </span>
                                        <span
                                            className="font-mono t-tabular"
                                            title={hostStatus.node.last_heartbeat_at ?? undefined}
                                        >
                                            Heartbeat {formatRelativeTime(hostStatus.node.last_heartbeat_at, nowMs)}
                                        </span>
                                    </div>
                                </div>

                                <div className="flex flex-wrap items-center gap-1.5">
                                    {hostStatus.node.labels.length > 0 ? (
                                        hostStatus.node.labels.map((label) => (
                                            <MonoChip key={label} title={`Runner label: ${label}`}>
                                                {label}
                                            </MonoChip>
                                        ))
                                    ) : (
                                        <span className="font-mono text-[11px] text-ink-faint">No labels</span>
                                    )}
                                </div>
                            </div>

                            {hostError ? (
                                <div className="mt-3 flex items-center justify-between gap-2 rounded-control border border-err-border bg-err-bg px-3 py-1.5 text-[11.5px] text-err">
                                    <span className="truncate">Telemetry refresh failed: {hostError}</span>
                                    <Button size="sm" variant="ghost" onClick={handleManualRefresh}>
                                        Retry
                                    </Button>
                                </div>
                            ) : null}
                        </section>

                        <section
                            aria-label="Host utilization gauges"
                            className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4"
                        >
                            <div
                                className={cn(
                                    'rounded-panel border border-border bg-surface p-3.5',
                                    isOffline && 'opacity-65',
                                )}
                            >
                                <Meter
                                    value={cpuPercent}
                                    min={0}
                                    max={100}
                                    tone={isOffline ? 'muted' : getUtilizationTone(cpuPercent)}
                                    aria-label="CPU utilization"
                                >
                                    <div className="flex items-baseline justify-between gap-2">
                                        <MeterLabel>CPU</MeterLabel>
                                        <MeterValue className="text-[16px] leading-5">
                                            {formatPercent(cpuPercent)}
                                        </MeterValue>
                                    </div>
                                    <MeterTrack>
                                        <MeterIndicator />
                                    </MeterTrack>
                                    <p className="font-mono text-[11px] leading-4 text-ink-faint t-tabular">
                                        {hostStatus.node.cpu_cores} cores available
                                    </p>
                                </Meter>
                            </div>

                            <div
                                className={cn(
                                    'rounded-panel border border-border bg-surface p-3.5',
                                    isOffline && 'opacity-65',
                                )}
                            >
                                <Meter
                                    value={memPercent}
                                    min={0}
                                    max={100}
                                    tone={isOffline ? 'muted' : getUtilizationTone(memPercent)}
                                    aria-label="Memory utilization"
                                >
                                    <div className="flex items-baseline justify-between gap-2">
                                        <MeterLabel>Memory</MeterLabel>
                                        <MeterValue className="text-[16px] leading-5">
                                            {formatPercent(memPercent)}
                                        </MeterValue>
                                    </div>
                                    <MeterTrack>
                                        <MeterIndicator />
                                    </MeterTrack>
                                    <p className="truncate font-mono text-[11px] leading-4 text-ink-faint t-tabular">
                                        {formatBytes(hostStatus.utilization.memory_used_bytes)} /{' '}
                                        {formatBytes(hostStatus.utilization.memory_total_bytes)}
                                    </p>
                                </Meter>
                            </div>

                            <div
                                className={cn(
                                    'rounded-panel border border-border bg-surface p-3.5',
                                    isOffline && 'opacity-65',
                                )}
                            >
                                <Meter
                                    value={diskPercent}
                                    min={0}
                                    max={100}
                                    tone={isOffline ? 'muted' : getUtilizationTone(diskPercent)}
                                    aria-label="NVMe Disk utilization"
                                >
                                    <div className="flex items-baseline justify-between gap-2">
                                        <MeterLabel>NVMe Disk</MeterLabel>
                                        <MeterValue className="text-[16px] leading-5">
                                            {formatPercent(diskPercent)}
                                        </MeterValue>
                                    </div>
                                    <MeterTrack>
                                        <MeterIndicator />
                                    </MeterTrack>
                                    <p className="truncate font-mono text-[11px] leading-4 text-ink-faint t-tabular">
                                        {formatBytes(hostStatus.utilization.disk_used_bytes)} /{' '}
                                        {formatBytes(hostStatus.utilization.disk_total_bytes)}
                                    </p>
                                </Meter>
                            </div>

                            <div
                                className={cn(
                                    'rounded-panel border border-border bg-surface p-3.5',
                                    isOffline && 'opacity-65',
                                )}
                            >
                                <Meter
                                    value={slotPercent}
                                    min={0}
                                    max={100}
                                    tone={isOffline ? 'muted' : getUtilizationTone(slotPercent)}
                                    aria-label="Runner Slots utilization"
                                >
                                    <div className="flex items-baseline justify-between gap-2">
                                        <MeterLabel>Runner Slots</MeterLabel>
                                        <MeterValue className="text-[16px] leading-5">
                                            {formatPercent(slotPercent)}
                                        </MeterValue>
                                    </div>
                                    <MeterTrack>
                                        <MeterIndicator />
                                    </MeterTrack>
                                    <p className="font-mono text-[11px] leading-4 text-ink-faint t-tabular">
                                        {slotsBusy} / {slotsTotal} busy
                                    </p>
                                </Meter>
                            </div>
                        </section>

                        <section
                            aria-label="Runner slot occupancy"
                            className="rounded-panel border border-border bg-surface p-4"
                        >
                            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border-subtle pb-3">
                                <div className="flex flex-wrap items-center gap-2">
                                    <h2 className="text-[13px] leading-[18px] font-semibold tracking-[-0.01em] text-ink">
                                        Runner Slots
                                    </h2>
                                    <MonoChip>
                                        {slotsBusy}/{slotsTotal} busy
                                    </MonoChip>
                                </div>
                                <div className="flex flex-wrap items-center gap-2">
                                    <MonoChip
                                        className={
                                            queuedJobs > 0
                                                ? 'border-warn-border bg-warn-bg text-warn'
                                                : 'text-ink-faint'
                                        }
                                    >
                                        {queuedJobs} queued
                                    </MonoChip>
                                    <MonoChip
                                        className={
                                            inProgressJobs > 0 ? 'border-ok-border bg-ok-bg text-ok' : 'text-ink-faint'
                                        }
                                    >
                                        {inProgressJobs} in progress
                                    </MonoChip>
                                </div>
                            </div>

                            {slots.length === 0 ? (
                                <p className="mt-3 font-mono text-[12px] text-ink-faint">
                                    No runner slots provisioned on this node.
                                </p>
                            ) : (
                                <div
                                    data-slot="runner-slot-grid"
                                    className="mt-3 grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-4"
                                >
                                    {slots.map((slot) => {
                                        const tone = SLOT_TONE[slot.state];
                                        const slotCode = `S${slot.slot_index + 1}`;
                                        const isBusy = slot.state !== 'idle';
                                        const elapsed =
                                            isBusy && slot.started_at ? formatElapsed(slot.started_at, nowMs) : null;

                                        return (
                                            <div
                                                key={slot.id}
                                                data-slot-state={slot.state}
                                                data-tone={tone}
                                                className={cn(
                                                    'flex min-w-0 flex-col gap-1.5 rounded-control border p-3 transition-colors duration-120',
                                                    slot.state === 'running' && 'border-ok-border bg-ok-bg text-ok',
                                                    slot.state === 'provisioning' && 't-hatch-provisioning text-info',
                                                    slot.state === 'cleaning' && 't-hatch-cleaning text-drain',
                                                    slot.state === 'idle' && 'border-border bg-surface text-muted',
                                                )}
                                            >
                                                <div className="flex items-center justify-between gap-2 font-mono text-[11.5px] leading-4 t-tabular">
                                                    <span className="flex items-center gap-1.5 font-semibold">
                                                        <SlotGlyph state={slot.state} />
                                                        <span>{slotCode}</span>
                                                        <span className="font-normal opacity-90">
                                                            {SLOT_LABEL[slot.state]}
                                                        </span>
                                                    </span>
                                                    {elapsed ? (
                                                        <span className="shrink-0 font-semibold">{elapsed}</span>
                                                    ) : (
                                                        <span className="shrink-0 text-[10.5px] opacity-75">—</span>
                                                    )}
                                                </div>

                                                {isBusy ? (
                                                    <div className="flex min-w-0 flex-col gap-0.5 text-[11.5px] leading-4">
                                                        <span
                                                            className="min-w-0 truncate font-medium text-ink"
                                                            title={slot.job_name ?? slot.name}
                                                        >
                                                            {slot.job_name ?? slot.name}
                                                        </span>
                                                        {slot.repository ? (
                                                            <span
                                                                className="min-w-0 truncate font-mono text-[10.5px] text-ink-soft"
                                                                title={slot.repository}
                                                            >
                                                                {slot.repository}
                                                            </span>
                                                        ) : null}
                                                    </div>
                                                ) : (
                                                    <p className="text-[11px] leading-4 text-ink-faint">
                                                        Waiting for job assignment
                                                    </p>
                                                )}
                                            </div>
                                        );
                                    })}
                                </div>
                            )}
                        </section>
                    </>
                ) : null}

                {cacheError && !cacheStats ? (
                    <section
                        role="alert"
                        className="flex flex-wrap items-center justify-between gap-3 rounded-panel border border-err-border bg-err-bg px-4 py-3"
                    >
                        <div className="min-w-0">
                            <p className="text-[13px] font-semibold text-err">Cache statistics unavailable</p>
                            <p className="mt-0.5 text-[12px] text-ink-soft">{cacheError}</p>
                        </div>
                        <Button size="sm" variant="default" onClick={handleManualRefresh}>
                            Retry
                        </Button>
                    </section>
                ) : null}

                {cacheStats ? (
                    <section
                        aria-label="NVMe cache storage and per-repository breakdown"
                        className="flex flex-col gap-4 rounded-panel border border-border bg-surface p-4"
                    >
                        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-border-subtle pb-3">
                            <div className="min-w-0">
                                <h2 className="text-[13px] leading-[18px] font-semibold tracking-[-0.01em] text-ink">
                                    NVMe Cache Storage
                                </h2>
                                <p className="mt-0.5 text-[11.5px] leading-4 text-ink-soft">
                                    Content-addressed <span className="font-mono">actions/cache</span> storage, hit-rate
                                    telemetry, and manual LRU pruning.
                                </p>
                            </div>
                            <CachePruneDialog
                                open={pruneDialogOpen}
                                onOpenChange={setPruneDialogOpen}
                                totalBytes={cacheStats.total_bytes}
                                targetBytes={cacheStats.target_bytes}
                                maxBytes={cacheStats.max_bytes}
                                onPruned={handlePruned}
                            />
                        </div>

                        {cacheError ? (
                            <div className="flex items-center justify-between gap-2 rounded-control border border-err-border bg-err-bg px-3 py-1.5 text-[11.5px] text-err">
                                <span className="truncate">Cache stats refresh failed: {cacheError}</span>
                                <Button size="sm" variant="ghost" onClick={handleManualRefresh}>
                                    Retry
                                </Button>
                            </div>
                        ) : null}

                        {lastPruneResult ? (
                            <div
                                role="status"
                                aria-label="Last prune summary"
                                data-slot="last-prune-summary"
                                className="flex flex-wrap items-center justify-between gap-3 rounded-control border border-ok-border bg-ok-bg px-3.5 py-2.5 text-[12px] leading-4 text-ink"
                            >
                                <div className="flex flex-wrap items-center gap-x-4 gap-y-1 font-mono text-[11.5px] t-tabular">
                                    <span className="font-sans font-semibold text-ok">Last prune complete</span>
                                    <span>
                                        {lastPruneResult.evicted_entries} evicted (
                                        {formatBytes(lastPruneResult.evicted_bytes)})
                                    </span>
                                    <span>{lastPruneResult.expired_pending_entries} pending expired</span>
                                    <span>{lastPruneResult.orphan_files_removed} orphan files removed</span>
                                    <span>{formatBytes(lastPruneResult.remaining_committed_bytes)} remaining</span>
                                </div>
                                <Button
                                    size="sm"
                                    variant="ghost"
                                    onClick={() => setLastPruneResult(null)}
                                    aria-label="Dismiss prune summary"
                                >
                                    Dismiss
                                </Button>
                            </div>
                        ) : null}

                        <div className="rounded-control border border-border-subtle bg-ground/70 p-3.5">
                            <Meter
                                value={cacheUsedPercent}
                                min={0}
                                max={100}
                                tone={isOffline ? 'muted' : getUtilizationTone(cacheUsedPercent)}
                                aria-label="NVMe cache storage utilization"
                            >
                                <div className="flex flex-wrap items-baseline justify-between gap-2">
                                    <MeterLabel>Committed Cache Usage</MeterLabel>
                                    <div className="flex flex-wrap items-baseline gap-3 font-mono text-[12px] t-tabular">
                                        <MeterValue className="text-[15px] leading-5">
                                            {formatBytes(cacheStats.total_bytes)} / {formatBytes(cacheStats.max_bytes)}
                                        </MeterValue>
                                        <span className="text-ink-soft">{formatPercent(cacheUsedPercent)}</span>
                                    </div>
                                </div>
                                <div className="relative">
                                    <MeterTrack className="h-2">
                                        <MeterIndicator />
                                    </MeterTrack>
                                    {cacheTargetPercent !== null ? (
                                        <span
                                            aria-hidden="true"
                                            title={`Low-water target: ${formatBytes(cacheStats.target_bytes)}`}
                                            style={{ left: `${cacheTargetPercent}%` }}
                                            className="pointer-events-none absolute top-[-2px] bottom-[-2px] w-[2px] -translate-x-1/2 rounded-full bg-ink-soft"
                                        />
                                    ) : null}
                                </div>
                                <div className="flex flex-wrap items-center justify-between gap-2 font-mono text-[11px] leading-4 text-ink-faint t-tabular">
                                    <span>Low-water target: {formatBytes(cacheStats.target_bytes)}</span>
                                    <span>
                                        Window: {formatShortTimestamp(cacheStats.oldest_entry_at)} →{' '}
                                        {formatShortTimestamp(cacheStats.newest_entry_at)}
                                    </span>
                                </div>
                            </Meter>
                        </div>

                        <dl className="grid grid-cols-2 gap-2.5 sm:grid-cols-3 lg:grid-cols-6">
                            <div className="rounded-control border border-border-subtle bg-ground/70 px-3 py-2.5">
                                <dt className="text-[11px] leading-4 text-ink-soft">Live Hit Rate</dt>
                                <dd className="mt-1 font-mono text-[15px] leading-5 font-semibold text-ink t-tabular">
                                    {liveHitRatio !== null ? formatPercent(liveHitRatio * 100) : 'N/A'}
                                </dd>
                                <p className="mt-0.5 font-mono text-[10.5px] leading-4 text-ink-faint t-tabular">
                                    {hostStatus
                                        ? `${hostStatus.cache.hits} hit · ${hostStatus.cache.misses} miss`
                                        : '—'}
                                </p>
                            </div>

                            <div className="rounded-control border border-border-subtle bg-ground/70 px-3 py-2.5">
                                <dt className="text-[11px] leading-4 text-ink-soft">Persisted Hits</dt>
                                <dd className="mt-1 font-mono text-[15px] leading-5 font-semibold text-ink t-tabular">
                                    {cacheStats.total_hits.toLocaleString()}
                                </dd>
                                <p className="mt-0.5 font-mono text-[10.5px] leading-4 text-ink-faint t-tabular">
                                    all-time hits
                                </p>
                            </div>

                            <div className="rounded-control border border-border-subtle bg-ground/70 px-3 py-2.5">
                                <dt className="text-[11px] leading-4 text-ink-soft">Committed Entries</dt>
                                <dd className="mt-1 font-mono text-[15px] leading-5 font-semibold text-ink t-tabular">
                                    {cacheStats.committed_entries.toLocaleString()}
                                </dd>
                                <p className="mt-0.5 font-mono text-[10.5px] leading-4 text-ink-faint t-tabular">
                                    active blobs
                                </p>
                            </div>

                            <div className="rounded-control border border-border-subtle bg-ground/70 px-3 py-2.5">
                                <dt className="text-[11px] leading-4 text-ink-soft">Pending Entries</dt>
                                <dd className="mt-1 font-mono text-[15px] leading-5 font-semibold text-ink t-tabular">
                                    {cacheStats.pending_entries.toLocaleString()}
                                </dd>
                                <p className="mt-0.5 font-mono text-[10.5px] leading-4 text-ink-faint t-tabular">
                                    in-flight uploads
                                </p>
                            </div>

                            <div className="rounded-control border border-border-subtle bg-ground/70 px-3 py-2.5">
                                <dt className="text-[11px] leading-4 text-ink-soft">Evicted Entries</dt>
                                <dd className="mt-1 font-mono text-[15px] leading-5 font-semibold text-ink t-tabular">
                                    {cacheStats.evicted_entries.toLocaleString()}
                                </dd>
                                <p className="mt-0.5 font-mono text-[10.5px] leading-4 text-ink-faint t-tabular">
                                    LRU reclaimed
                                </p>
                            </div>

                            <div className="rounded-control border border-border-subtle bg-ground/70 px-3 py-2.5">
                                <dt className="text-[11px] leading-4 text-ink-soft">Oldest / Newest</dt>
                                <dd className="mt-1 font-mono text-[12px] leading-5 font-semibold text-ink t-tabular">
                                    {formatShortTimestamp(cacheStats.oldest_entry_at)}
                                </dd>
                                <p className="mt-0.5 font-mono text-[10.5px] leading-4 text-ink-faint t-tabular">
                                    newest {formatShortTimestamp(cacheStats.newest_entry_at)}
                                </p>
                            </div>
                        </dl>

                        <div className="flex flex-col gap-2">
                            <div className="flex items-center justify-between gap-2">
                                <h3 className="text-[12.5px] leading-4 font-semibold tracking-[-0.01em] text-ink">
                                    Per-Repository Cache Breakdown
                                </h3>
                                <MonoChip>{sortedRepositories.length} repos</MonoChip>
                            </div>

                            {sortedRepositories.length === 0 ? (
                                <div className="rounded-control border border-border-subtle bg-ground/50 px-4 py-6 text-center">
                                    <p className="text-[12.5px] font-medium text-ink">
                                        No cached repository entries yet
                                    </p>
                                    <p className="mt-1 text-[11.5px] text-ink-soft">
                                        Per-repository <span className="font-mono">actions/cache</span> storage will
                                        appear here once jobs commit cache artifacts.
                                    </p>
                                </div>
                            ) : (
                                <div className="overflow-x-auto rounded-control border border-border-subtle">
                                    <table className="w-full min-w-[540px] border-collapse text-left">
                                        <thead>
                                            <tr className="border-b border-border-subtle bg-ground/70 text-[11px] leading-4 font-medium text-ink-soft">
                                                <th scope="col" className="px-3 py-2">
                                                    Repository
                                                </th>
                                                <th scope="col" className="w-44 px-3 py-2">
                                                    Share
                                                </th>
                                                <th scope="col" className="px-3 py-2 text-right">
                                                    Committed Size
                                                </th>
                                                <th scope="col" className="px-3 py-2 text-right">
                                                    Entries
                                                </th>
                                                <th scope="col" className="px-3 py-2 text-right">
                                                    Hits
                                                </th>
                                            </tr>
                                        </thead>
                                        <tbody className="divide-y divide-border-subtle text-[12.5px] leading-5">
                                            {sortedRepositories.map((repo) => {
                                                const sharePercent =
                                                    cacheStats.total_bytes > 0
                                                        ? Math.max(
                                                              0,
                                                              Math.min(
                                                                  100,
                                                                  (repo.committed_bytes / cacheStats.total_bytes) * 100,
                                                              ),
                                                          )
                                                        : 0;

                                                return (
                                                    <tr
                                                        key={repo.repository_id}
                                                        className="bg-surface transition-colors duration-120 hover:bg-elevated/60"
                                                    >
                                                        <td className="max-w-[240px] px-3 py-2.5">
                                                            <div
                                                                className="min-w-0 truncate font-mono text-[12px] text-ink"
                                                                title={repo.repository}
                                                            >
                                                                {repo.repository}
                                                            </div>
                                                        </td>
                                                        <td className="px-3 py-2.5">
                                                            <div className="flex items-center gap-2">
                                                                <div className="h-1.5 flex-1 overflow-hidden rounded-full border border-border-subtle bg-control">
                                                                    <div
                                                                        className="h-full rounded-full bg-accent-solid"
                                                                        style={{ width: `${sharePercent}%` }}
                                                                    />
                                                                </div>
                                                                <span className="w-9 shrink-0 text-right font-mono text-[11px] text-ink-soft t-tabular">
                                                                    {formatPercent(sharePercent)}
                                                                </span>
                                                            </div>
                                                        </td>
                                                        <td className="px-3 py-2.5 text-right font-mono text-[12px] text-ink t-tabular">
                                                            {formatBytes(repo.committed_bytes)}
                                                        </td>
                                                        <td className="px-3 py-2.5 text-right font-mono text-[12px] text-ink t-tabular">
                                                            <span>{repo.committed_entries}</span>
                                                            {repo.pending_entries > 0 ? (
                                                                <MonoChip className="ml-1.5 border-warn-border bg-warn-bg text-warn">
                                                                    +{repo.pending_entries} pending
                                                                </MonoChip>
                                                            ) : null}
                                                        </td>
                                                        <td className="px-3 py-2.5 text-right font-mono text-[12px] text-ink-soft t-tabular">
                                                            {repo.total_hits.toLocaleString()}
                                                        </td>
                                                    </tr>
                                                );
                                            })}
                                        </tbody>
                                    </table>
                                </div>
                            )}
                        </div>
                    </section>
                ) : null}
            </div>
        </>
    );
}
