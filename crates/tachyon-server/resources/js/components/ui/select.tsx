import {
    createSelectController,
    Select as BaseSelect,
    SelectArrow as BaseSelectArrow,
    SelectClear as BaseSelectClear,
    SelectContent as BaseSelectContent,
    SelectEmpty as BaseSelectEmpty,
    SelectGroup as BaseSelectGroup,
    SelectGroupLabel as BaseSelectGroupLabel,
    SelectInput as BaseSelectInput,
    SelectItem as BaseSelectItem,
    SelectItemIcon as BaseSelectItemIcon,
    SelectItemIndicator as BaseSelectItemIndicator,
    SelectItemText as BaseSelectItemText,
    SelectLabel as BaseSelectLabel,
    SelectList as BaseSelectList,
    SelectSeparator as BaseSelectSeparator,
    SelectStatus as BaseSelectStatus,
    SelectTrigger as BaseSelectTrigger,
    SelectValue as BaseSelectValue,
    SelectValueIcon as BaseSelectValueIcon,
    type SelectProps,
} from '@ui-sdk/react/select';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { createSelectController, type SelectProps };
export const Select = BaseSelect;

export function SelectLabel({ className, ...props }: ComponentProps<typeof BaseSelectLabel>) {
    return (
        <BaseSelectLabel
            {...props}
            className={mergePartClassName('text-[12px] leading-4 font-medium text-ink', className)}
        />
    );
}

export function SelectTrigger({ className, ...props }: ComponentProps<typeof BaseSelectTrigger>) {
    return (
        <BaseSelectTrigger
            {...props}
            className={mergePartClassName(
                'inline-flex h-8 w-full min-w-0 cursor-pointer items-center justify-between gap-2 rounded-control border border-border bg-control px-2.5 text-left text-[13px] leading-[18px] text-ink transition-colors duration-120 hover:border-border-strong hover:bg-control-hover data-open:border-accent-border data-invalid:border-err-border data-disabled:pointer-events-none data-disabled:opacity-50',
                className,
            )}
        />
    );
}

export function SelectValue({ className, ...props }: ComponentProps<typeof BaseSelectValue>) {
    return (
        <BaseSelectValue
            {...props}
            className={mergePartClassName('min-w-0 truncate data-placeholder:text-ink-faint', className)}
        />
    );
}

export function SelectContent({ sideOffset = 6, className, ...props }: ComponentProps<typeof BaseSelectContent>) {
    return (
        <BaseSelectContent
            sideOffset={sideOffset}
            {...props}
            className={mergePartClassName(
                'min-w-[max(160px,var(--anchor-width))] max-h-(--available-height) overflow-y-auto origin-(--transform-origin) rounded-panel border border-border-strong bg-elevated p-1 text-ink shadow-[0_12px_36px_rgba(0,0,0,0.45)] transition-[opacity,transform] duration-120 ease-[var(--ease-ui)] data-starting-style:scale-96 data-starting-style:opacity-0 data-ending-style:scale-96 data-ending-style:opacity-0 motion-reduce:transition-none',
                className,
            )}
        />
    );
}

export function SelectList({ className, ...props }: ComponentProps<typeof BaseSelectList>) {
    return <BaseSelectList {...props} className={mergePartClassName('flex flex-col', className)} />;
}

export function SelectInput({ className, ...props }: ComponentProps<typeof BaseSelectInput>) {
    return (
        <BaseSelectInput
            {...props}
            className={mergePartClassName(
                'mb-1 h-7 w-full rounded-control border border-border bg-control px-2 text-[12px] text-ink placeholder:text-ink-faint',
                className,
            )}
        />
    );
}

export function SelectEmpty({ className, ...props }: ComponentProps<typeof BaseSelectEmpty>) {
    return (
        <BaseSelectEmpty
            {...props}
            className={mergePartClassName('px-2.5 py-2 text-[12px] text-ink-soft', className)}
        />
    );
}

export function SelectStatus({ className, ...props }: ComponentProps<typeof BaseSelectStatus>) {
    return (
        <BaseSelectStatus
            {...props}
            className={mergePartClassName('px-2.5 py-1 text-[11px] text-ink-faint', className)}
        />
    );
}

export function SelectItem<T = string>({ className, ...props }: ComponentProps<typeof BaseSelectItem<T>>) {
    return (
        <BaseSelectItem
            {...props}
            className={mergePartClassName(
                'flex w-full cursor-pointer items-center gap-2 rounded-control px-2.5 py-1.5 text-[13px] leading-[18px] text-ink select-none transition-colors duration-120 data-highlighted:bg-control-hover data-selected:text-accent data-disabled:pointer-events-none data-disabled:opacity-45',
                className,
            )}
        />
    );
}

export function SelectItemText({ className, ...props }: ComponentProps<typeof BaseSelectItemText>) {
    return <BaseSelectItemText {...props} className={mergePartClassName('min-w-0 flex-1 truncate', className)} />;
}

export function SelectItemIndicator({ className, ...props }: ComponentProps<typeof BaseSelectItemIndicator>) {
    return (
        <BaseSelectItemIndicator
            {...props}
            className={mergePartClassName(
                'inline-flex h-3.5 w-3.5 shrink-0 items-center justify-center text-accent',
                className,
            )}
        />
    );
}

export function SelectItemIcon({ className, ...props }: ComponentProps<typeof BaseSelectItemIcon>) {
    return (
        <BaseSelectItemIcon
            {...props}
            className={mergePartClassName(
                'inline-flex h-4 w-4 shrink-0 items-center justify-center text-ink-soft',
                className,
            )}
        />
    );
}

export function SelectValueIcon({ className, ...props }: ComponentProps<typeof BaseSelectValueIcon>) {
    return (
        <BaseSelectValueIcon
            {...props}
            className={mergePartClassName(
                'inline-flex h-4 w-4 shrink-0 items-center justify-center text-ink-soft',
                className,
            )}
        />
    );
}

export function SelectGroup({ className, ...props }: ComponentProps<typeof BaseSelectGroup>) {
    return <BaseSelectGroup {...props} className={mergePartClassName('py-0.5', className)} />;
}

export function SelectGroupLabel({ className, ...props }: ComponentProps<typeof BaseSelectGroupLabel>) {
    return (
        <BaseSelectGroupLabel
            {...props}
            className={mergePartClassName(
                'px-2.5 py-1 text-[11px] font-semibold tracking-[0.02em] text-ink-faint uppercase',
                className,
            )}
        />
    );
}

export function SelectSeparator({ className, ...props }: ComponentProps<typeof BaseSelectSeparator>) {
    return <BaseSelectSeparator {...props} className={mergePartClassName('my-1 h-px bg-border-subtle', className)} />;
}

export function SelectClear({ className, ...props }: ComponentProps<typeof BaseSelectClear>) {
    return (
        <BaseSelectClear
            {...props}
            className={mergePartClassName(
                'inline-flex h-5 w-5 shrink-0 cursor-pointer items-center justify-center rounded-chip text-ink-soft hover:bg-control-hover hover:text-ink',
                className,
            )}
        />
    );
}

export function SelectArrow({ className, ...props }: ComponentProps<typeof BaseSelectArrow>) {
    return (
        <BaseSelectArrow
            {...props}
            className={mergePartClassName('h-2 w-2 rotate-45 border border-border-strong bg-elevated', className)}
        />
    );
}
