import {
    createDialogController,
    Dialog as BaseDialog,
    DialogBackdrop as BaseDialogBackdrop,
    DialogClose as BaseDialogClose,
    DialogContent as BaseDialogContent,
    DialogDescription as BaseDialogDescription,
    DialogShortcut as BaseDialogShortcut,
    DialogTitle as BaseDialogTitle,
    DialogTrigger as BaseDialogTrigger,
    DialogViewport as BaseDialogViewport,
    type DialogProps,
} from '@ui-sdk/react/dialog';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { createDialogController, type DialogProps };
export const Dialog = BaseDialog;

export function DialogTrigger({ className, ...props }: ComponentProps<typeof BaseDialogTrigger>) {
    return (
        <BaseDialogTrigger
            {...props}
            className={mergePartClassName(
                'inline-flex h-8 cursor-pointer items-center justify-center gap-1.5 rounded-control border border-border bg-control px-3 text-[13px] font-medium text-ink transition-colors duration-120 hover:border-border-strong hover:bg-control-hover data-disabled:pointer-events-none data-disabled:opacity-50',
                className,
            )}
        />
    );
}

export function DialogBackdrop({ className, ...props }: ComponentProps<typeof BaseDialogBackdrop>) {
    return (
        <BaseDialogBackdrop
            {...props}
            className={mergePartClassName(
                'fixed inset-0 bg-black/60 backdrop-blur-[1px] transition-opacity duration-150 data-starting-style:opacity-0 data-ending-style:opacity-0 motion-reduce:transition-none',
                className,
            )}
        />
    );
}

export function DialogViewport({ className, ...props }: ComponentProps<typeof BaseDialogViewport>) {
    return (
        <BaseDialogViewport
            {...props}
            className={mergePartClassName(
                'fixed inset-0 flex items-center justify-center overflow-y-auto p-4',
                className,
            )}
        />
    );
}

export function DialogContent<Payload = unknown>({
    className,
    ...props
}: ComponentProps<typeof BaseDialogContent<Payload>>) {
    return (
        <BaseDialogContent
            {...props}
            className={mergePartClassName(
                'fixed top-1/2 left-1/2 w-[min(520px,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 rounded-panel border border-border-strong bg-elevated p-5 text-ink shadow-[0_24px_64px_rgba(0,0,0,0.55)] transition-[opacity,transform] duration-150 ease-[var(--ease-ui)] data-starting-style:scale-96 data-starting-style:opacity-0 data-ending-style:scale-96 data-ending-style:opacity-0 motion-reduce:transition-none',
                className,
            )}
        />
    );
}

export function DialogTitle({ className, ...props }: ComponentProps<typeof BaseDialogTitle>) {
    return (
        <BaseDialogTitle
            {...props}
            className={mergePartClassName(
                'text-[15px] leading-5 font-semibold tracking-[-0.015em] text-ink',
                className,
            )}
        />
    );
}

export function DialogDescription({ className, ...props }: ComponentProps<typeof BaseDialogDescription>) {
    return (
        <BaseDialogDescription
            {...props}
            className={mergePartClassName('mt-1.5 text-[13px] leading-[18px] text-ink-soft', className)}
        />
    );
}

export function DialogClose({ className, ...props }: ComponentProps<typeof BaseDialogClose>) {
    return (
        <BaseDialogClose
            {...props}
            className={mergePartClassName(
                'inline-flex h-8 cursor-pointer items-center justify-center gap-1.5 rounded-control border border-border bg-control px-3 text-[13px] font-medium text-ink transition-colors duration-120 hover:border-border-strong hover:bg-control-hover data-disabled:pointer-events-none data-disabled:opacity-50',
                className,
            )}
        />
    );
}

export function DialogShortcut({ className, ...props }: ComponentProps<typeof BaseDialogShortcut>) {
    return (
        <BaseDialogShortcut
            {...props}
            className={mergePartClassName(
                'rounded-chip border border-border bg-surface px-1.5 py-0.5 font-mono text-[10.5px] leading-none text-ink-soft t-tabular',
                className,
            )}
        />
    );
}
