import {
    createNumberInputController,
    NumberInput as BaseNumberInput,
    NumberInputControl as BaseNumberInputControl,
    NumberInputDecrement as BaseNumberInputDecrement,
    NumberInputGroup as BaseNumberInputGroup,
    NumberInputIncrement as BaseNumberInputIncrement,
    NumberInputScrubArea as BaseNumberInputScrubArea,
    NumberInputScrubAreaCursor as BaseNumberInputScrubAreaCursor,
} from '@ui-sdk/react/number-input';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { createNumberInputController };

export function NumberInput({ className, ...props }: ComponentProps<typeof BaseNumberInput>) {
    return <BaseNumberInput {...props} className={mergePartClassName('inline-flex flex-col gap-1', className)} />;
}

export function NumberInputGroup({ className, ...props }: ComponentProps<typeof BaseNumberInputGroup>) {
    return (
        <BaseNumberInputGroup
            {...props}
            className={mergePartClassName(
                'inline-flex h-8 w-full min-w-0 items-stretch overflow-hidden rounded-control border border-border bg-control transition-colors duration-120 hover:border-border-strong focus-within:border-accent-border data-invalid:border-err-border data-disabled:opacity-50',
                className,
            )}
        />
    );
}

export function NumberInputControl({ className, ...props }: ComponentProps<typeof BaseNumberInputControl>) {
    return (
        <BaseNumberInputControl
            {...props}
            className={mergePartClassName(
                'h-full w-full min-w-0 bg-transparent px-2.5 font-mono text-[13px] leading-[18px] text-ink t-tabular outline-none placeholder:text-ink-faint',
                className,
            )}
        />
    );
}

const STEPPER_BUTTON_CLASSES =
    'inline-flex w-7 shrink-0 cursor-pointer items-center justify-center border-border text-ink-soft transition-colors duration-120 select-none hover:bg-control-hover hover:text-ink data-disabled:pointer-events-none data-disabled:opacity-40';

export function NumberInputDecrement({ className, ...props }: ComponentProps<typeof BaseNumberInputDecrement>) {
    return (
        <BaseNumberInputDecrement
            {...props}
            className={mergePartClassName(`border-r ${STEPPER_BUTTON_CLASSES}`, className)}
        />
    );
}

export function NumberInputIncrement({ className, ...props }: ComponentProps<typeof BaseNumberInputIncrement>) {
    return (
        <BaseNumberInputIncrement
            {...props}
            className={mergePartClassName(`border-l ${STEPPER_BUTTON_CLASSES}`, className)}
        />
    );
}

export const NumberInputScrubArea = BaseNumberInputScrubArea;
export const NumberInputScrubAreaCursor = BaseNumberInputScrubAreaCursor;
