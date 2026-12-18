import {
    createToggleController,
    createToggleGroupController,
    Toggle as BaseToggle,
    ToggleGroup as BaseToggleGroup,
    ToggleIcon as BaseToggleIcon,
} from '@ui-sdk/react/toggle';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { createToggleController, createToggleGroupController };

export function Toggle({ className, ...props }: ComponentProps<typeof BaseToggle>) {
    return (
        <BaseToggle
            {...props}
            className={mergePartClassName(
                'inline-flex h-7 cursor-pointer items-center justify-center gap-1.5 rounded-control border border-border bg-control px-2.5 text-[12px] leading-4 font-medium text-ink-soft transition-colors duration-120 select-none hover:border-border-strong hover:bg-control-hover hover:text-ink data-pressed:border-accent-border data-pressed:bg-accent-muted data-pressed:text-accent data-disabled:pointer-events-none data-disabled:opacity-45',
                className,
            )}
        />
    );
}

export function ToggleGroup<T extends string = string>({
    className,
    ...props
}: ComponentProps<typeof BaseToggleGroup<T>>) {
    return <BaseToggleGroup {...props} className={mergePartClassName('inline-flex items-center gap-1', className)} />;
}

export function ToggleIcon({ className, ...props }: ComponentProps<typeof BaseToggleIcon>) {
    return (
        <BaseToggleIcon
            {...props}
            className={mergePartClassName('inline-flex h-3.5 w-3.5 shrink-0 items-center justify-center', className)}
        />
    );
}
