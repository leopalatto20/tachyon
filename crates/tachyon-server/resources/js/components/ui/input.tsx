import {
    createInputController,
    Input as BaseInput,
    InputClear as BaseInputClear,
    InputGroup as BaseInputGroup,
} from '@ui-sdk/react/input';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { createInputController };

export function Input({ className, ...props }: ComponentProps<typeof BaseInput>) {
    return (
        <BaseInput
            {...props}
            className={mergePartClassName(
                'h-8 w-full min-w-0 rounded-control border border-border bg-control px-2.5 text-[13px] leading-[18px] text-ink placeholder:text-ink-faint transition-colors duration-120 hover:border-border-strong focus:border-accent-border data-invalid:border-err-border data-disabled:pointer-events-none data-disabled:opacity-50',
                className,
            )}
        />
    );
}

export function InputGroup({ className, ...props }: ComponentProps<typeof BaseInputGroup>) {
    return (
        <BaseInputGroup
            {...props}
            className={mergePartClassName(
                'inline-flex h-8 w-full min-w-0 items-center gap-1.5 rounded-control border border-border bg-control px-2.5 text-[13px] text-ink transition-colors duration-120 hover:border-border-strong focus-within:border-accent-border data-invalid:border-err-border data-disabled:opacity-50',
                className,
            )}
        />
    );
}

export function InputClear({ className, ...props }: ComponentProps<typeof BaseInputClear>) {
    return (
        <BaseInputClear
            {...props}
            className={mergePartClassName(
                'inline-flex h-5 w-5 shrink-0 cursor-pointer items-center justify-center rounded-chip text-ink-soft transition-colors hover:bg-control-hover hover:text-ink',
                className,
            )}
        />
    );
}
