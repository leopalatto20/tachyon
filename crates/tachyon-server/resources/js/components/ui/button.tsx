import { Button as BaseButton, type ButtonProps as BaseButtonProps } from '@ui-sdk/react/button';

import { mergePartClassName } from '@/lib/cn';

export type ButtonVariant = 'default' | 'primary' | 'ghost' | 'danger';
export type ButtonSize = 'sm' | 'md' | 'icon';

export interface ButtonProps extends BaseButtonProps {
    variant?: ButtonVariant;
    size?: ButtonSize;
}

const VARIANT_CLASSES: Record<ButtonVariant, string> = {
    default: 'border-border bg-control text-ink hover:bg-control-hover hover:border-border-strong',
    primary: 'border-accent-border bg-accent-solid text-accent-fg hover:brightness-105',
    ghost: 'border-transparent bg-transparent text-ink-soft hover:bg-control hover:text-ink',
    danger: 'border-err-border bg-err-bg text-err hover:brightness-110',
};

const SIZE_CLASSES: Record<ButtonSize, string> = {
    sm: 'h-7 px-2.5 text-[12px] leading-4 gap-1.5',
    md: 'h-8 px-3 text-[13px] leading-[18px] gap-1.5',
    icon: 'h-7 w-7 p-0 justify-center',
};

const BASE_CLASSES =
    'inline-flex shrink-0 items-center justify-center rounded-control border font-medium transition-colors duration-120 ease-[var(--ease-ui)] select-none cursor-pointer data-disabled:pointer-events-none data-disabled:opacity-50 data-pending:opacity-70';

export function Button({ variant = 'default', size = 'md', className, ...props }: ButtonProps) {
    return (
        <BaseButton
            {...props}
            className={mergePartClassName(
                `${BASE_CLASSES} ${VARIANT_CLASSES[variant]} ${SIZE_CLASSES[size]}`,
                className,
            )}
        />
    );
}
