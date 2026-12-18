import {
    createPopoverController,
    Popover as BasePopover,
    PopoverArrow as BasePopoverArrow,
    PopoverClose as BasePopoverClose,
    PopoverContent as BasePopoverContent,
    PopoverDescription as BasePopoverDescription,
    PopoverShortcut as BasePopoverShortcut,
    PopoverTitle as BasePopoverTitle,
    PopoverTrigger as BasePopoverTrigger,
    type PopoverProps,
} from '@ui-sdk/react/popover';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { createPopoverController, type PopoverProps };
export const Popover = BasePopover;

export function PopoverTrigger({ className, ...props }: ComponentProps<typeof BasePopoverTrigger>) {
    return (
        <BasePopoverTrigger
            {...props}
            className={mergePartClassName(
                'inline-flex h-8 cursor-pointer items-center justify-center gap-1.5 rounded-control border border-border bg-control px-3 text-[13px] font-medium text-ink transition-colors duration-120 hover:border-border-strong hover:bg-control-hover data-open:border-accent-border data-open:bg-control-hover data-disabled:pointer-events-none data-disabled:opacity-50',
                className,
            )}
        />
    );
}

export function PopoverContent<Payload = unknown>({
    sideOffset = 6,
    className,
    ...props
}: ComponentProps<typeof BasePopoverContent<Payload>>) {
    return (
        <BasePopoverContent
            sideOffset={sideOffset}
            {...props}
            className={mergePartClassName(
                'min-w-[200px] max-w-[min(360px,calc(100vw-1rem))] origin-(--transform-origin) rounded-panel border border-border-strong bg-elevated p-3 text-[13px] text-ink shadow-[0_12px_36px_rgba(0,0,0,0.45)] transition-[opacity,transform] duration-120 ease-[var(--ease-ui)] data-starting-style:scale-96 data-starting-style:opacity-0 data-ending-style:scale-96 data-ending-style:opacity-0 motion-reduce:transition-none',
                className,
            )}
        />
    );
}

export function PopoverTitle({ className, ...props }: ComponentProps<typeof BasePopoverTitle>) {
    return (
        <BasePopoverTitle
            {...props}
            className={mergePartClassName('text-[13px] leading-[18px] font-semibold text-ink', className)}
        />
    );
}

export function PopoverDescription({ className, ...props }: ComponentProps<typeof BasePopoverDescription>) {
    return (
        <BasePopoverDescription
            {...props}
            className={mergePartClassName('mt-1 text-[12px] leading-4 text-ink-soft', className)}
        />
    );
}

export function PopoverClose({ className, ...props }: ComponentProps<typeof BasePopoverClose>) {
    return (
        <BasePopoverClose
            {...props}
            className={mergePartClassName(
                'inline-flex h-7 cursor-pointer items-center justify-center rounded-control border border-border bg-control px-2.5 text-[12px] font-medium text-ink transition-colors duration-120 hover:bg-control-hover',
                className,
            )}
        />
    );
}

export function PopoverArrow({ className, ...props }: ComponentProps<typeof BasePopoverArrow>) {
    return (
        <BasePopoverArrow
            {...props}
            className={mergePartClassName('h-2 w-2 rotate-45 border border-border-strong bg-elevated', className)}
        />
    );
}

export function PopoverShortcut({ className, ...props }: ComponentProps<typeof BasePopoverShortcut>) {
    return (
        <BasePopoverShortcut
            {...props}
            className={mergePartClassName(
                'rounded-chip border border-border bg-surface px-1.5 py-0.5 font-mono text-[10.5px] leading-none text-ink-soft t-tabular',
                className,
            )}
        />
    );
}
