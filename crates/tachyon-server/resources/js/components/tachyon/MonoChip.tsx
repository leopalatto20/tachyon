import type { ComponentPropsWithoutRef, ReactNode } from 'react';

import { cn } from '@/lib/cn';
import type { SemanticTone } from '@/types';

const TONE_CLASSES: Record<SemanticTone, string> = {
    ok: 'border-ok-border bg-ok-bg text-ok',
    warn: 'border-warn-border bg-warn-bg text-warn',
    err: 'border-err-border bg-err-bg text-err',
    info: 'border-info-border bg-info-bg text-info',
    drain: 'border-drain-border bg-drain-bg text-drain',
    muted: 'border-muted-border bg-muted-bg text-muted',
};

export interface MonoChipProps extends ComponentPropsWithoutRef<'span'> {
    tone?: SemanticTone;
    children: ReactNode;
}

export function MonoChip({ tone, title, className, children, ...props }: MonoChipProps) {
    const resolvedTitle =
        title ?? (typeof children === 'string' || typeof children === 'number' ? String(children) : undefined);

    return (
        <span
            data-tone={tone}
            title={resolvedTitle}
            {...props}
            className={cn(
                'inline-block max-w-full min-w-0 truncate rounded-chip border px-1.5 py-0.5 font-mono text-[11px] leading-4 font-normal t-tabular',
                tone ? TONE_CLASSES[tone] : 'border-border bg-elevated text-ink-soft',
                className,
            )}
        >
            {children}
        </span>
    );
}
