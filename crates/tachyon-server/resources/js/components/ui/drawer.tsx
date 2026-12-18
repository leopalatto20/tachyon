import {
    createDrawerController,
    Drawer as BaseDrawer,
    DrawerBackdrop as BaseDrawerBackdrop,
    DrawerClose as BaseDrawerClose,
    DrawerContent as BaseDrawerContent,
    DrawerDescription as BaseDrawerDescription,
    DrawerHandle as BaseDrawerHandle,
    DrawerOutlet as BaseDrawerOutlet,
    DrawerShortcut as BaseDrawerShortcut,
    DrawerTitle as BaseDrawerTitle,
    DrawerTrigger as BaseDrawerTrigger,
    type DrawerProps,
} from '@ui-sdk/react/drawer';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { createDrawerController, type DrawerProps };

export function Drawer({ side = 'right', ...props }: DrawerProps) {
    return <BaseDrawer side={side} {...props} />;
}

export function DrawerTrigger({ className, ...props }: ComponentProps<typeof BaseDrawerTrigger>) {
    return (
        <BaseDrawerTrigger
            {...props}
            className={mergePartClassName(
                'inline-flex h-8 cursor-pointer items-center justify-center gap-1.5 rounded-control border border-border bg-control px-3 text-[13px] font-medium text-ink transition-colors duration-120 hover:border-border-strong hover:bg-control-hover data-disabled:pointer-events-none data-disabled:opacity-50',
                className,
            )}
        />
    );
}

export function DrawerBackdrop({ className, ...props }: ComponentProps<typeof BaseDrawerBackdrop>) {
    return (
        <BaseDrawerBackdrop
            {...props}
            className={mergePartClassName('fixed inset-0 bg-black/60 backdrop-blur-[1px]', className)}
        />
    );
}

export function DrawerContent<Payload = unknown>({
    className,
    ...props
}: ComponentProps<typeof BaseDrawerContent<Payload>>) {
    return (
        <BaseDrawerContent
            {...props}
            className={mergePartClassName(
                'flex h-full w-[min(680px,92vw)] flex-col border-l border-border-strong bg-surface text-ink shadow-[-16px_0_48px_rgba(0,0,0,0.45)] data-[side=left]:border-r data-[side=left]:border-l-0 data-[side=bottom]:h-auto data-[side=bottom]:w-full data-[side=bottom]:border-t data-[side=bottom]:border-l-0 data-[side=top]:h-auto data-[side=top]:w-full data-[side=top]:border-b data-[side=top]:border-l-0',
                className,
            )}
        />
    );
}

export function DrawerHandle({ className, ...props }: ComponentProps<typeof BaseDrawerHandle>) {
    return (
        <BaseDrawerHandle
            {...props}
            className={mergePartClassName(
                'mx-auto my-2 h-1 w-9 shrink-0 rounded-full bg-border-strong transition-colors hover:bg-accent',
                className,
            )}
        />
    );
}

export function DrawerTitle({ className, ...props }: ComponentProps<typeof BaseDrawerTitle>) {
    return (
        <BaseDrawerTitle
            {...props}
            className={mergePartClassName(
                'text-[15px] leading-5 font-semibold tracking-[-0.015em] text-ink',
                className,
            )}
        />
    );
}

export function DrawerDescription({ className, ...props }: ComponentProps<typeof BaseDrawerDescription>) {
    return (
        <BaseDrawerDescription
            {...props}
            className={mergePartClassName('mt-1 text-[12px] leading-4 text-ink-soft', className)}
        />
    );
}

export function DrawerClose({ className, ...props }: ComponentProps<typeof BaseDrawerClose>) {
    return (
        <BaseDrawerClose
            {...props}
            className={mergePartClassName(
                'inline-flex h-7 cursor-pointer items-center justify-center rounded-control border border-border bg-control px-2.5 text-[12px] font-medium text-ink transition-colors duration-120 hover:border-border-strong hover:bg-control-hover data-disabled:pointer-events-none data-disabled:opacity-50',
                className,
            )}
        />
    );
}

export function DrawerShortcut({ className, ...props }: ComponentProps<typeof BaseDrawerShortcut>) {
    return (
        <BaseDrawerShortcut
            {...props}
            className={mergePartClassName(
                'rounded-chip border border-border bg-elevated px-1.5 py-0.5 font-mono text-[10.5px] leading-none text-ink-soft t-tabular',
                className,
            )}
        />
    );
}

export const DrawerOutlet = BaseDrawerOutlet;
