import {
    AlertDialog as BaseAlertDialog,
    AlertDialogBackdrop as BaseAlertDialogBackdrop,
    AlertDialogClose as BaseAlertDialogClose,
    AlertDialogContent as BaseAlertDialogContent,
    AlertDialogDescription as BaseAlertDialogDescription,
    AlertDialogShortcut as BaseAlertDialogShortcut,
    AlertDialogTitle as BaseAlertDialogTitle,
    AlertDialogTrigger as BaseAlertDialogTrigger,
    confirm,
    createAlertDialogController,
    createConfirm,
    type AlertDialogProps,
} from '@ui-sdk/react/alert-dialog';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { confirm, createAlertDialogController, createConfirm, type AlertDialogProps };
export const AlertDialog = BaseAlertDialog;

export function AlertDialogTrigger({ className, ...props }: ComponentProps<typeof BaseAlertDialogTrigger>) {
    return (
        <BaseAlertDialogTrigger
            {...props}
            className={mergePartClassName(
                'inline-flex h-8 cursor-pointer items-center justify-center gap-1.5 rounded-control border border-border bg-control px-3 text-[13px] font-medium text-ink transition-colors duration-120 hover:border-border-strong hover:bg-control-hover data-disabled:pointer-events-none data-disabled:opacity-50',
                className,
            )}
        />
    );
}

export function AlertDialogBackdrop({ className, ...props }: ComponentProps<typeof BaseAlertDialogBackdrop>) {
    return (
        <BaseAlertDialogBackdrop
            {...props}
            className={mergePartClassName(
                'fixed inset-0 bg-black/65 backdrop-blur-[1px] transition-opacity duration-150 data-starting-style:opacity-0 data-ending-style:opacity-0 motion-reduce:transition-none',
                className,
            )}
        />
    );
}

export function AlertDialogContent<Payload = unknown>({
    className,
    ...props
}: ComponentProps<typeof BaseAlertDialogContent<Payload>>) {
    return (
        <BaseAlertDialogContent
            {...props}
            className={mergePartClassName(
                'fixed top-1/2 left-1/2 w-[min(440px,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 rounded-panel border border-border-strong bg-elevated p-5 text-ink shadow-[0_24px_64px_rgba(0,0,0,0.55)] transition-[opacity,transform] duration-150 ease-[var(--ease-ui)] data-starting-style:scale-96 data-starting-style:opacity-0 data-ending-style:scale-96 data-ending-style:opacity-0 motion-reduce:transition-none',
                className,
            )}
        />
    );
}

export function AlertDialogTitle({ className, ...props }: ComponentProps<typeof BaseAlertDialogTitle>) {
    return (
        <BaseAlertDialogTitle
            {...props}
            className={mergePartClassName(
                'text-[15px] leading-5 font-semibold tracking-[-0.015em] text-ink',
                className,
            )}
        />
    );
}

export function AlertDialogDescription({ className, ...props }: ComponentProps<typeof BaseAlertDialogDescription>) {
    return (
        <BaseAlertDialogDescription
            {...props}
            className={mergePartClassName('mt-1.5 text-[13px] leading-[18px] text-ink-soft', className)}
        />
    );
}

export type AlertDialogCloseProps = ComponentProps<typeof BaseAlertDialogClose> & {
    tone?: 'default' | 'danger';
};

export function AlertDialogClose({ tone, value, className, ...props }: AlertDialogCloseProps) {
    const resolvedTone = tone ?? (value === 'confirm' ? 'danger' : 'default');
    const toneClasses =
        resolvedTone === 'danger'
            ? 'border-err-border bg-err-bg text-err hover:brightness-110'
            : 'border-border bg-control text-ink hover:border-border-strong hover:bg-control-hover';

    return (
        <BaseAlertDialogClose
            {...props}
            value={value}
            className={mergePartClassName(
                `inline-flex h-8 cursor-pointer items-center justify-center gap-1.5 rounded-control border px-3 text-[13px] font-medium transition-colors duration-120 data-disabled:pointer-events-none data-disabled:opacity-50 data-pending:opacity-70 ${toneClasses}`,
                className,
            )}
        />
    );
}

export function AlertDialogShortcut({ className, ...props }: ComponentProps<typeof BaseAlertDialogShortcut>) {
    return (
        <BaseAlertDialogShortcut
            {...props}
            className={mergePartClassName(
                'rounded-chip border border-border bg-surface px-1.5 py-0.5 font-mono text-[10.5px] leading-none text-ink-soft t-tabular',
                className,
            )}
        />
    );
}
