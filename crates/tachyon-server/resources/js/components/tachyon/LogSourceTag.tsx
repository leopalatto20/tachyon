import type { ComponentPropsWithoutRef } from 'react';

import { cn } from '@/lib/cn';
import type { LogSource } from '@/types';

export type LogSourceCode = 'TAP' | 'OUT' | 'ERR' | 'SYS';

const LOG_SOURCE_META: Record<LogSource, { code: LogSourceCode; label: string; className: string }> = {
    wiretap: {
        code: 'TAP',
        label: 'Wiretap',
        className: 'text-[var(--t-ansi-cyan)] border-border-subtle bg-surface',
    },
    container_stdout: {
        code: 'OUT',
        label: 'Container stdout',
        className: 'text-[var(--t-ansi-dim)] border-border-subtle bg-surface',
    },
    container_stderr: {
        code: 'ERR',
        label: 'Container stderr',
        className: 'text-[var(--t-ansi-red)] border-err-border bg-err-bg',
    },
    system: {
        code: 'SYS',
        label: 'System',
        className: 'text-[var(--t-ansi-magenta)] border-border-subtle bg-surface',
    },
};

export interface LogSourceTagProps extends Omit<ComponentPropsWithoutRef<'span'>, 'children'> {
    source: LogSource;
}

export function LogSourceTag({ source, className, ...props }: LogSourceTagProps) {
    const meta = LOG_SOURCE_META[source];

    return (
        <span
            data-log-source={source}
            data-tag={meta.code}
            title={props.title ?? meta.label}
            {...props}
            className={cn(
                'inline-flex shrink-0 items-center justify-center rounded-chip border px-1 py-px font-mono text-[10.5px] leading-4 font-medium tracking-[0.02em] t-tabular select-none',
                meta.className,
                className,
            )}
        >
            {meta.code}
        </span>
    );
}
