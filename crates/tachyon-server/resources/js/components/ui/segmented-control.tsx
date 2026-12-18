import {
    createSegmentedControlController,
    SegmentedControl as BaseSegmentedControl,
    SegmentedControlIndicator as BaseSegmentedControlIndicator,
    SegmentedControlItem as BaseSegmentedControlItem,
} from '@ui-sdk/react/segmented-control';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { createSegmentedControlController };

export function SegmentedControl<T extends string = string>({
    className,
    ...props
}: ComponentProps<typeof BaseSegmentedControl<T>>) {
    return (
        <BaseSegmentedControl
            {...props}
            className={mergePartClassName(
                'relative isolate inline-flex items-center rounded-control border border-border bg-surface p-0.5 data-[orientation=vertical]:flex-col data-disabled:opacity-50',
                className,
            )}
        />
    );
}

export function SegmentedControlIndicator({
    className,
    ...props
}: ComponentProps<typeof BaseSegmentedControlIndicator>) {
    return (
        <BaseSegmentedControlIndicator
            {...props}
            className={mergePartClassName(
                'pointer-events-none absolute top-[var(--segmented-control-indicator-top)] left-[var(--segmented-control-indicator-left)] -z-10 h-[var(--segmented-control-indicator-height)] w-[var(--segmented-control-indicator-width)] rounded-[5px] border border-border-strong bg-elevated transition-[top,left,width,height] duration-150 ease-[var(--ease-ui)] not-data-visible:opacity-0 data-[activation-direction=none]:transition-none motion-reduce:transition-none',
                className,
            )}
        />
    );
}

export function SegmentedControlItem({ className, ...props }: ComponentProps<typeof BaseSegmentedControlItem>) {
    return (
        <BaseSegmentedControlItem
            {...props}
            className={mergePartClassName(
                'inline-flex h-7 cursor-pointer items-center justify-center gap-1.5 rounded-[5px] px-2.5 text-[12px] leading-4 font-medium text-ink-soft transition-colors duration-120 select-none hover:text-ink data-checked:text-ink data-disabled:pointer-events-none data-disabled:opacity-45',
                className,
            )}
        />
    );
}
