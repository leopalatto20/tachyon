import { MonoChip, StatusBadge, StatusGlyph } from '@/components/tachyon';
import { Meter, MeterIndicator, MeterLabel, MeterTrack, MeterValue } from '@/components/ui';
import { cn } from '@/lib/cn';
import { formatBytes, formatElapsed, formatPercent } from '@/lib/format';
import type { HostRunnerSlot, HostStatusResponse, NodeStatus, RunnerSlotState, SemanticTone } from '@/types';

export interface HostTelemetryStripProps {
    hostStatus: HostStatusResponse | null;
    fallbackNodeStatus: NodeStatus;
    fallbackSlotsBusy: number;
    fallbackSlotsTotal: number;
    loading: boolean;
    error: string | null;
    nowMs: number;
    onSelectSlot?: (slot: HostRunnerSlot) => void;
}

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

function cacheTone(hitRatio: number | null): SemanticTone {
    if (hitRatio === null) {
        return 'muted';
    }
    if (hitRatio >= 0.7) {
        return 'ok';
    }
    if (hitRatio >= 0.4) {
        return 'warn';
    }
    return 'muted';
}

export function HostTelemetryStrip({
    hostStatus,
    fallbackNodeStatus,
    fallbackSlotsBusy,
    fallbackSlotsTotal,
    loading,
    error,
    nowMs,
    onSelectSlot,
}: HostTelemetryStripProps) {
    const nodeStatus = hostStatus?.node.status ?? fallbackNodeStatus;
    const isDraining = nodeStatus === 'draining';
    const isOffline = nodeStatus === 'offline';

    const cpuPercent = hostStatus?.utilization.cpu_percent ?? 0;
    const memPercent = hostStatus?.utilization.memory_percent ?? 0;
    const diskPercent = hostStatus?.utilization.disk_percent ?? 0;
    const hitRatio = hostStatus?.cache.hit_ratio ?? null;
    const cachePercent = hitRatio !== null ? Math.round(hitRatio * 100) : 0;

    const slots: HostRunnerSlot[] =
        hostStatus?.slots && hostStatus.slots.length > 0
            ? hostStatus.slots
            : buildFallbackSlots(
                  hostStatus?.utilization.slots_total ?? fallbackSlotsTotal,
                  hostStatus?.utilization.slots_busy ?? fallbackSlotsBusy,
              );

    const slotsBusy = hostStatus?.utilization.slots_busy ?? fallbackSlotsBusy;
    const slotsTotal = hostStatus?.utilization.slots_total ?? fallbackSlotsTotal;
    const queuedJobs = hostStatus?.saturation.queued_jobs ?? 0;

    return (
        <section
            aria-label="Host telemetry and runner slots"
            data-slot="host-telemetry-strip"
            data-node-status={nodeStatus}
            className={cn(
                'grid grid-cols-1 gap-3 border-b border-border bg-surface px-3 py-2.5 sm:px-4 lg:grid-cols-12',
                isDraining && 't-hatch-draining border-b-drain-border',
                isOffline && 'border-b-err-border',
            )}
        >
            <div className="grid grid-cols-2 gap-2 sm:grid-cols-4 lg:col-span-6">
                <div
                    className={cn(
                        'rounded-control border border-border-subtle bg-ground/70 px-2.5 py-2',
                        isOffline && 'opacity-65',
                    )}
                >
                    <Meter
                        value={cpuPercent}
                        min={0}
                        max={100}
                        tone={isOffline ? 'muted' : undefined}
                        aria-label="CPU utilization"
                    >
                        <div className="flex items-baseline justify-between gap-2">
                            <MeterLabel>CPU</MeterLabel>
                            <MeterValue>{hostStatus ? formatPercent(cpuPercent) : loading ? '…' : '—'}</MeterValue>
                        </div>
                        <MeterTrack>
                            <MeterIndicator />
                        </MeterTrack>
                        <p className="truncate font-mono text-[10.5px] leading-4 text-ink-faint t-tabular">
                            {hostStatus ? `${hostStatus.node.cpu_cores} cores` : '—'}
                        </p>
                    </Meter>
                </div>

                <div
                    className={cn(
                        'rounded-control border border-border-subtle bg-ground/70 px-2.5 py-2',
                        isOffline && 'opacity-65',
                    )}
                >
                    <Meter
                        value={memPercent}
                        min={0}
                        max={100}
                        tone={isOffline ? 'muted' : undefined}
                        aria-label="Memory utilization"
                    >
                        <div className="flex items-baseline justify-between gap-2">
                            <MeterLabel>RAM</MeterLabel>
                            <MeterValue>{hostStatus ? formatPercent(memPercent) : loading ? '…' : '—'}</MeterValue>
                        </div>
                        <MeterTrack>
                            <MeterIndicator />
                        </MeterTrack>
                        <p className="truncate font-mono text-[10.5px] leading-4 text-ink-faint t-tabular">
                            {hostStatus
                                ? `${formatBytes(hostStatus.utilization.memory_used_bytes)} / ${formatBytes(hostStatus.utilization.memory_total_bytes)}`
                                : '—'}
                        </p>
                    </Meter>
                </div>

                <div
                    className={cn(
                        'rounded-control border border-border-subtle bg-ground/70 px-2.5 py-2',
                        isOffline && 'opacity-65',
                    )}
                >
                    <Meter
                        value={diskPercent}
                        min={0}
                        max={100}
                        tone={isOffline ? 'muted' : undefined}
                        aria-label="NVMe utilization"
                    >
                        <div className="flex items-baseline justify-between gap-2">
                            <MeterLabel>NVMe</MeterLabel>
                            <MeterValue>{hostStatus ? formatPercent(diskPercent) : loading ? '…' : '—'}</MeterValue>
                        </div>
                        <MeterTrack>
                            <MeterIndicator />
                        </MeterTrack>
                        <p className="truncate font-mono text-[10.5px] leading-4 text-ink-faint t-tabular">
                            {hostStatus
                                ? `${formatBytes(hostStatus.utilization.disk_used_bytes)} / ${formatBytes(hostStatus.utilization.disk_total_bytes)}`
                                : '—'}
                        </p>
                    </Meter>
                </div>

                <div
                    className={cn(
                        'rounded-control border border-border-subtle bg-ground/70 px-2.5 py-2',
                        isOffline && 'opacity-65',
                    )}
                >
                    <Meter
                        value={cachePercent}
                        min={0}
                        max={100}
                        thresholdTone={false}
                        tone={isOffline ? 'muted' : cacheTone(hitRatio)}
                        aria-label="Cache hit rate"
                    >
                        <div className="flex items-baseline justify-between gap-2">
                            <MeterLabel>Cache Hit</MeterLabel>
                            <MeterValue>
                                {hitRatio !== null ? `${cachePercent}%` : hostStatus ? 'N/A' : loading ? '…' : '—'}
                            </MeterValue>
                        </div>
                        <MeterTrack>
                            <MeterIndicator />
                        </MeterTrack>
                        <p className="truncate font-mono text-[10.5px] leading-4 text-ink-faint t-tabular">
                            {hostStatus ? `${hostStatus.cache.hits} hit · ${hostStatus.cache.misses} miss` : '—'}
                        </p>
                    </Meter>
                </div>
            </div>

            <div className="flex min-w-0 flex-col justify-between gap-2 rounded-control border border-border-subtle bg-ground/70 px-2.5 py-2 lg:col-span-6">
                <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-2">
                        <span className="text-[11.5px] leading-4 font-medium text-ink-soft">Runner Slots</span>
                        <MonoChip>
                            {slotsBusy}/{slotsTotal} busy
                        </MonoChip>
                        {queuedJobs > 0 ? (
                            <MonoChip className="border-warn-border bg-warn-bg text-warn">{queuedJobs} queued</MonoChip>
                        ) : (
                            <MonoChip className="text-ink-faint">0 queued</MonoChip>
                        )}
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                        {error ? (
                            <span className="font-mono text-[10.5px] text-err" title={error}>
                                telemetry offline
                            </span>
                        ) : null}
                        {isDraining ? <StatusBadge status="draining" label="Draining" /> : null}
                    </div>
                </div>

                {slots.length === 0 ? (
                    <p className="font-mono text-[11px] leading-4 text-ink-faint">
                        No runner slots provisioned on this node.
                    </p>
                ) : (
                    <div data-slot="runner-slot-bar" className="flex flex-wrap items-stretch gap-1.5">
                        {slots.map((slot) => {
                            const tone = SLOT_TONE[slot.state];
                            const slotLabel = `S${slot.slot_index + 1}`;
                            const elapsed =
                                slot.state !== 'idle' && slot.started_at ? formatElapsed(slot.started_at, nowMs) : null;
                            const interactive = Boolean(slot.run_id && onSelectSlot);
                            const titleParts = [
                                `${slotLabel} · ${SLOT_LABEL[slot.state]}`,
                                slot.repository,
                                slot.job_name,
                                elapsed ? `elapsed ${elapsed}` : null,
                            ].filter(Boolean);

                            const slotClass = cn(
                                'flex min-w-[74px] flex-1 items-center justify-between gap-1.5 rounded-chip border px-2 py-1 text-left font-mono text-[11px] leading-4 t-tabular transition-colors duration-120',
                                slot.state === 'running' && 'border-ok-border bg-ok-bg text-ok',
                                slot.state === 'provisioning' && 't-hatch-provisioning text-info',
                                slot.state === 'cleaning' && 't-hatch-cleaning text-drain',
                                slot.state === 'idle' && 'border-border bg-surface text-muted',
                                interactive && 'cursor-pointer hover:border-border-strong',
                            );

                            const content = (
                                <>
                                    <span className="flex min-w-0 items-center gap-1">
                                        <SlotGlyph state={slot.state} />
                                        <span className="font-semibold">{slotLabel}</span>
                                    </span>
                                    <span className="truncate text-[10.5px] opacity-90">
                                        {elapsed ??
                                            (slot.state === 'idle' ? 'idle' : SLOT_LABEL[slot.state].toLowerCase())}
                                    </span>
                                </>
                            );

                            if (interactive) {
                                return (
                                    <button
                                        key={slot.id}
                                        type="button"
                                        data-slot-state={slot.state}
                                        data-tone={tone}
                                        title={titleParts.join(' · ')}
                                        aria-label={titleParts.join(', ')}
                                        onClick={() => onSelectSlot?.(slot)}
                                        className={slotClass}
                                    >
                                        {content}
                                    </button>
                                );
                            }

                            return (
                                <div
                                    key={slot.id}
                                    data-slot-state={slot.state}
                                    data-tone={tone}
                                    title={titleParts.join(' · ')}
                                    aria-label={titleParts.join(', ')}
                                    className={slotClass}
                                >
                                    {content}
                                </div>
                            );
                        })}
                    </div>
                )}
            </div>
        </section>
    );
}
