import {
    Field as BaseField,
    FieldDescription as BaseFieldDescription,
    FieldError as BaseFieldError,
    FieldGroup as BaseFieldGroup,
    FieldLabel as BaseFieldLabel,
    FieldLegend as BaseFieldLegend,
    FieldSet as BaseFieldSet,
} from '@ui-sdk/react/field';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export function Field({ className, ...props }: ComponentProps<typeof BaseField>) {
    return <BaseField {...props} className={mergePartClassName('flex flex-col gap-1.5', className)} />;
}

export function FieldLabel({ className, ...props }: ComponentProps<typeof BaseFieldLabel>) {
    return (
        <BaseFieldLabel
            {...props}
            className={mergePartClassName(
                'text-[12px] leading-4 font-medium text-ink data-disabled:opacity-50',
                className,
            )}
        />
    );
}

export function FieldDescription({ className, ...props }: ComponentProps<typeof BaseFieldDescription>) {
    return (
        <BaseFieldDescription
            {...props}
            className={mergePartClassName('text-[11.5px] leading-4 text-ink-soft', className)}
        />
    );
}

export function FieldError({ className, ...props }: ComponentProps<typeof BaseFieldError>) {
    return (
        <BaseFieldError
            {...props}
            className={mergePartClassName('text-[11.5px] leading-4 font-medium text-err', className)}
        />
    );
}

export function FieldSet({ className, ...props }: ComponentProps<typeof BaseFieldSet>) {
    return <BaseFieldSet {...props} className={mergePartClassName('flex flex-col gap-3 border-0 p-0', className)} />;
}

export function FieldLegend({ className, ...props }: ComponentProps<typeof BaseFieldLegend>) {
    return (
        <BaseFieldLegend
            {...props}
            className={mergePartClassName(
                'text-[13px] leading-[18px] font-semibold tracking-[-0.01em] text-ink',
                className,
            )}
        />
    );
}

export function FieldGroup({ className, ...props }: ComponentProps<typeof BaseFieldGroup>) {
    return <BaseFieldGroup {...props} className={mergePartClassName('flex flex-col gap-3', className)} />;
}
