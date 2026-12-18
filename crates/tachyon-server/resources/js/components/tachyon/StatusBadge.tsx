import type { ComponentPropsWithoutRef } from 'react';

import { cn } from '@/lib/cn';
import type {
    GithubAppConfiguredVia,
    JobConclusion,
    JobEventLevel,
    JobStatus,
    NodeStatus,
    RunStatus,
    SemanticTone,
    StepLogStatus,
} from '@/types';

import { StatusGlyph, type StatusGlyphKind } from './StatusGlyph';

export type TachyonStatusValue =
    | RunStatus
    | JobStatus
    | JobConclusion
    | NodeStatus
    | StepLogStatus
    | JobEventLevel
    | GithubAppConfiguredVia;

export interface StatusMeta {
    status: TachyonStatusValue;
    tone: SemanticTone;
    label: string;
    glyph: StatusGlyphKind;
    spin?: boolean;
    hatch?: 'draining';
    mono?: boolean;
}

const STATUS_META_MAP: Record<TachyonStatusValue, Omit<StatusMeta, 'status'>> = {
    queued: { tone: 'muted', label: 'Queued', glyph: 'dashed-dot' },
    in_progress: { tone: 'warn', label: 'In Progress', glyph: 'spinner', spin: true },
    completed: { tone: 'ok', label: 'Completed', glyph: 'check-circle' },
    cancelled: { tone: 'muted', label: 'Cancelled', glyph: 'slash-circle' },
    failed: { tone: 'err', label: 'Failed', glyph: 'x-circle' },
    success: { tone: 'ok', label: 'Success', glyph: 'check-circle' },
    failure: { tone: 'err', label: 'Failure', glyph: 'x-circle' },
    timed_out: { tone: 'err', label: 'Timed Out', glyph: 'clock-circle' },
    skipped: { tone: 'muted', label: 'Skipped', glyph: 'minus-circle' },
    neutral: { tone: 'muted', label: 'Neutral', glyph: 'minus-circle' },
    action_required: { tone: 'warn', label: 'Action Req', glyph: 'alert-triangle' },
    stale: { tone: 'muted', label: 'Stale', glyph: 'pause-circle' },
    online: { tone: 'ok', label: 'Online', glyph: 'check-circle' },
    draining: { tone: 'drain', label: 'Draining', glyph: 'pause-circle', hatch: 'draining' },
    offline: { tone: 'err', label: 'Offline', glyph: 'x-circle' },
    debug: { tone: 'muted', label: 'Debug', glyph: 'debug-dot' },
    info: { tone: 'info', label: 'Info', glyph: 'info-circle' },
    warn: { tone: 'warn', label: 'Warn', glyph: 'alert-triangle' },
    error: { tone: 'err', label: 'Error', glyph: 'x-circle' },
    manifest: { tone: 'ok', label: 'manifest', glyph: 'check-circle', mono: true },
    manual: { tone: 'muted', label: 'manual', glyph: 'sliders', mono: true },
};

export function resolveStatusMeta(status: TachyonStatusValue, conclusion?: JobConclusion): StatusMeta {
    const resolvedStatus: TachyonStatusValue = status === 'completed' && conclusion ? conclusion : status;
    return {
        status: resolvedStatus,
        ...STATUS_META_MAP[resolvedStatus],
    };
}

const TONE_CLASSES: Record<SemanticTone, string> = {
    ok: 'border-ok-border bg-ok-bg text-ok',
    warn: 'border-warn-border bg-warn-bg text-warn',
    err: 'border-err-border bg-err-bg text-err',
    info: 'border-info-border bg-info-bg text-info',
    drain: 'border-drain-border bg-drain-bg text-drain',
    muted: 'border-muted-border bg-muted-bg text-muted',
};

export interface StatusBadgeProps extends Omit<ComponentPropsWithoutRef<'span'>, 'children'> {
    status: TachyonStatusValue;
    conclusion?: JobConclusion;
    label?: string;
    iconOnly?: boolean;
    size?: 'sm' | 'md';
}

export function StatusBadge({
    status,
    conclusion,
    label,
    iconOnly = false,
    size = 'sm',
    className,
    ...props
}: StatusBadgeProps) {
    const meta = resolveStatusMeta(status, conclusion);
    const displayLabel = label ?? meta.label;
    const glyphSize = size === 'sm' ? 12 : 14;

    return (
        <span
            data-status={meta.status}
            data-tone={meta.tone}
            role={iconOnly ? 'img' : undefined}
            aria-label={iconOnly ? displayLabel : props['aria-label']}
            title={props.title ?? (iconOnly ? displayLabel : undefined)}
            {...props}
            className={cn(
                'inline-flex shrink-0 items-center rounded-chip border font-medium leading-4 whitespace-nowrap select-none',
                iconOnly
                    ? 'justify-center p-1'
                    : size === 'sm'
                      ? 'gap-1.5 px-1.5 py-0.5 text-[11px]'
                      : 'gap-1.5 px-2 py-0.5 text-[12px]',
                meta.mono && 'font-mono t-tabular',
                meta.hatch === 'draining' && 't-hatch-draining',
                TONE_CLASSES[meta.tone],
                className,
            )}
        >
            <StatusGlyph kind={meta.glyph} size={glyphSize} spin={meta.spin} />
            {!iconOnly && <span>{displayLabel}</span>}
        </span>
    );
}
