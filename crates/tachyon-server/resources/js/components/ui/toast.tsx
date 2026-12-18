import {
    createOverlays,
    OverlayHost as BaseOverlayHost,
    overlays,
    type OverlayHostProps,
} from '@ui-sdk/react/overlays';
import {
    createToaster,
    toast,
    Toast as BaseToast,
    ToastAction as BaseToastAction,
    ToastClose as BaseToastClose,
    ToastDescription as BaseToastDescription,
    ToastProgress as BaseToastProgress,
    ToastRegion as BaseToastRegion,
    ToastTitle as BaseToastTitle,
    type ToastData,
    type ToastRegionProps,
} from '@ui-sdk/react/toast';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { createOverlays, createToaster, overlays, toast, type OverlayHostProps, type ToastData, type ToastRegionProps };

const TOAST_REGION_BASE =
    'fixed right-4 bottom-4 z-50 flex w-[min(360px,calc(100vw-2rem))] flex-col gap-2 outline-none';

const TOAST_BASE =
    'relative flex items-start justify-between gap-3 overflow-hidden rounded-panel border border-border-strong bg-elevated px-3.5 py-3 text-ink shadow-[0_14px_40px_rgba(0,0,0,0.48)] transition-[opacity,transform] duration-150 ease-[var(--ease-ui)] data-starting-style:translate-y-2 data-starting-style:opacity-0 data-ending-style:translate-y-2 data-ending-style:opacity-0 data-[type=success]:border-ok-border data-[type=error]:border-err-border data-[type=warning]:border-warn-border data-[type=info]:border-info-border motion-reduce:transition-none';

export function ToastRegion({ className, ...props }: ToastRegionProps) {
    return <BaseToastRegion {...props} className={mergePartClassName(TOAST_REGION_BASE, className)} />;
}

export function Toast({ className, ...props }: ComponentProps<typeof BaseToast>) {
    return <BaseToast {...props} className={mergePartClassName(TOAST_BASE, className)} />;
}

export function ToastTitle({ className, ...props }: ComponentProps<typeof BaseToastTitle>) {
    return (
        <BaseToastTitle
            {...props}
            className={mergePartClassName('text-[13px] leading-[18px] font-semibold text-ink', className)}
        />
    );
}

export function ToastDescription({ className, ...props }: ComponentProps<typeof BaseToastDescription>) {
    return (
        <BaseToastDescription
            {...props}
            className={mergePartClassName('mt-0.5 text-[12px] leading-4 text-ink-soft', className)}
        />
    );
}

export function ToastProgress({ className, ...props }: ComponentProps<typeof BaseToastProgress>) {
    return (
        <BaseToastProgress
            {...props}
            className={mergePartClassName('absolute right-0 bottom-0 left-0 h-0.5 bg-accent', className)}
        />
    );
}

export function ToastAction({ className, ...props }: ComponentProps<typeof BaseToastAction>) {
    return (
        <BaseToastAction
            {...props}
            className={mergePartClassName(
                'inline-flex h-7 shrink-0 cursor-pointer items-center justify-center rounded-control border border-accent-border bg-accent-muted px-2.5 text-[12px] font-medium text-accent transition-colors hover:brightness-110',
                className,
            )}
        />
    );
}

export function ToastClose({ className, ...props }: ComponentProps<typeof BaseToastClose>) {
    return (
        <BaseToastClose
            {...props}
            className={mergePartClassName(
                'inline-flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded-control border border-transparent text-ink-soft transition-colors hover:border-border hover:bg-control hover:text-ink',
                className,
            )}
        />
    );
}

export function OverlayHost({ toast: toastRegionProps, ...props }: OverlayHostProps) {
    const defaultRenderToast = () => (
        <Toast>
            <div className="min-w-0 flex-1">
                <ToastTitle />
                <ToastDescription />
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
                <ToastAction />
                <ToastClose aria-label="Dismiss notification">×</ToastClose>
            </div>
        </Toast>
    );

    return (
        <BaseOverlayHost
            {...props}
            toast={{
                side: 'bottom',
                align: 'end',
                'aria-label': 'Notifications',
                ...toastRegionProps,
                className: mergePartClassName(TOAST_REGION_BASE, toastRegionProps?.className),
                children: toastRegionProps?.children ?? defaultRenderToast,
            }}
        />
    );
}
