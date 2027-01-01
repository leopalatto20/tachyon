import { useMemo } from 'react';

import { computeDurationMs, formatDurationMs } from '@/lib/format';
import type { JobConclusion, RunResponse } from '@/types';

export interface DurationTrendChartProps {
    runs: RunResponse[];
    p50Ms: number | null;
    p95Ms: number | null;
    onSelectRun?: (run: RunResponse) => void;
}

interface ChartPoint {
    key: string;
    run: RunResponse;
    durationMs: number;
    fill: string;
    tone: 'ok' | 'err' | 'warn' | 'muted';
    tooltip: string;
}

const MAX_BARS = 32;
const VIEWBOX_WIDTH = 560;
const VIEWBOX_HEIGHT = 84;
const PAD_TOP = 10;
const PAD_BOTTOM = 12;
const PAD_LEFT = 4;
const PAD_RIGHT = 4;

function toneForConclusion(conclusion: JobConclusion | undefined): {
    fill: string;
    tone: 'ok' | 'err' | 'warn' | 'muted';
} {
    switch (conclusion) {
        case 'success':
            return { fill: 'var(--t-ok)', tone: 'ok' };
        case 'failure':
        case 'timed_out':
            return { fill: 'var(--t-err)', tone: 'err' };
        case 'action_required':
            return { fill: 'var(--t-warn)', tone: 'warn' };
        default:
            return { fill: 'var(--t-muted)', tone: 'muted' };
    }
}

export function DurationTrendChart({ runs, p50Ms, p95Ms, onSelectRun }: DurationTrendChartProps) {
    const points = useMemo<ChartPoint[]>(() => {
        const completed: ChartPoint[] = [];
        for (const run of runs) {
            if (run.status !== 'completed') continue;
            const durationMs = computeDurationMs(run.started_at, run.completed_at);
            if (durationMs === null) continue;
            const { fill, tone } = toneForConclusion(run.conclusion);
            const label = run.workflow_name ?? `Workflow #${run.run_id}`;
            const statusText = run.conclusion ?? run.status;
            completed.push({
                key: `${run.repository_id}:${run.run_id}:${run.run_attempt}`,
                run,
                durationMs,
                fill,
                tone,
                tooltip: `${label} #${run.run_id}·${run.run_attempt} (${run.repository}) — ${formatDurationMs(durationMs)} · ${statusText}`,
            });
            if (completed.length >= MAX_BARS) break;
        }
        // Plot chronologically left-to-right (oldest in window on left, newest on right).
        return completed.reverse();
    }, [runs]);

    if (points.length === 0) {
        return (
            <div
                data-slot="duration-trend-empty"
                className="flex h-[84px] items-center justify-center rounded-control border border-dashed border-border-subtle bg-ground/40 px-3 text-[11.5px] text-ink-faint"
            >
                No completed runs with duration data to plot.
            </div>
        );
    }

    const plotHeight = VIEWBOX_HEIGHT - PAD_TOP - PAD_BOTTOM;
    const plotWidth = VIEWBOX_WIDTH - PAD_LEFT - PAD_RIGHT;
    const maxDuration = Math.max(1, p95Ms ?? 0, p50Ms ?? 0, ...points.map((point) => point.durationMs));

    const slotWidth = plotWidth / points.length;
    const barGap = points.length > 20 ? 2 : 4;
    const barWidth = Math.max(4, Math.min(24, slotWidth - barGap));
    const p50Y =
        p50Ms !== null ? PAD_TOP + plotHeight - Math.max(0, Math.min(1, p50Ms / maxDuration)) * plotHeight : null;

    return (
        <div data-slot="duration-trend-chart" className="flex flex-col gap-1">
            <div className="flex items-center justify-between gap-2 text-[11px] leading-4 text-ink-soft">
                <span className="font-medium text-ink">Duration Trend</span>
                <div className="flex items-center gap-3 font-mono text-[10.5px] text-ink-faint t-tabular">
                    <span>{points.length} completed</span>
                    {p50Ms !== null ? <span className="text-accent">P50 {formatDurationMs(p50Ms)}</span> : null}
                    <span>max {formatDurationMs(maxDuration)}</span>
                </div>
            </div>

            <svg
                role={onSelectRun ? 'group' : 'img'}
                aria-label={`Duration trend across ${points.length} completed runs${p50Ms !== null ? `, P50 ${formatDurationMs(p50Ms)}` : ''}`}
                viewBox={`0 0 ${VIEWBOX_WIDTH} ${VIEWBOX_HEIGHT}`}
                preserveAspectRatio="none"
                className="h-[84px] w-full overflow-visible rounded-control border border-border-subtle bg-ground/60"
            >
                {/* Baseline */}
                <line
                    x1={PAD_LEFT}
                    x2={VIEWBOX_WIDTH - PAD_RIGHT}
                    y1={VIEWBOX_HEIGHT - PAD_BOTTOM}
                    y2={VIEWBOX_HEIGHT - PAD_BOTTOM}
                    stroke="var(--t-border-subtle)"
                    strokeWidth={1}
                />

                {/* Bars */}
                {points.map((point, index) => {
                    const ratio = Math.max(0.06, point.durationMs / maxDuration);
                    const barHeight = Math.max(3, ratio * plotHeight);
                    const x = PAD_LEFT + index * slotWidth + (slotWidth - barWidth) / 2;
                    const y = VIEWBOX_HEIGHT - PAD_BOTTOM - barHeight;

                    return (
                        <rect
                            key={point.key}
                            x={x}
                            y={y}
                            width={barWidth}
                            height={barHeight}
                            rx={2}
                            fill={point.fill}
                            fillOpacity={0.85}
                            data-trend-bar={point.key}
                            data-tone={point.tone}
                            className={
                                onSelectRun
                                    ? 'cursor-pointer transition-opacity duration-120 hover:opacity-100 focus-visible:outline-2 focus-visible:outline-accent'
                                    : undefined
                            }
                            role={onSelectRun ? 'button' : undefined}
                            tabIndex={onSelectRun ? 0 : undefined}
                            aria-label={onSelectRun ? point.tooltip : undefined}
                            onClick={onSelectRun ? () => onSelectRun(point.run) : undefined}
                            onKeyDown={
                                onSelectRun
                                    ? (event) => {
                                          if (event.key === 'Enter' || event.key === ' ') {
                                              event.preventDefault();
                                              onSelectRun(point.run);
                                          }
                                      }
                                    : undefined
                            }
                        >
                            <title>{point.tooltip}</title>
                        </rect>
                    );
                })}

                {/* Dashed P50 reference line */}
                {p50Y !== null ? (
                    <g data-p50-line="">
                        <line
                            x1={PAD_LEFT}
                            x2={VIEWBOX_WIDTH - PAD_RIGHT}
                            y1={p50Y}
                            y2={p50Y}
                            stroke="var(--t-accent)"
                            strokeWidth={1.25}
                            strokeDasharray="4 3"
                        >
                            <title>{`P50 median duration: ${formatDurationMs(p50Ms)}`}</title>
                        </line>
                    </g>
                ) : null}
            </svg>
        </div>
    );
}
