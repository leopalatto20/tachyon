import type { ComponentPropsWithoutRef } from 'react';

import { cn } from '@/lib/cn';

export type KbdProps = ComponentPropsWithoutRef<'kbd'>;

export function Kbd({ className, ...props }: KbdProps) {
    return (
        <kbd
            {...props}
            className={cn(
                'inline-flex items-center justify-center rounded-chip border border-border bg-elevated px-1.5 py-0.5 font-mono text-[10.5px] leading-none font-normal text-ink-soft t-tabular',
                className,
            )}
        />
    );
}
