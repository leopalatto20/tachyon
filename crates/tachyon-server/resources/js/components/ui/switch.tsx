import { createSwitchController, Switch as BaseSwitch, SwitchThumb as BaseSwitchThumb } from '@ui-sdk/react/switch';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { createSwitchController };

export function Switch({ className, ...props }: ComponentProps<typeof BaseSwitch>) {
    return (
        <BaseSwitch
            {...props}
            className={mergePartClassName(
                'relative inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full border border-border bg-control p-0.5 transition-colors duration-150 ease-[var(--ease-ui)] hover:border-border-strong data-checked:border-accent-border data-checked:bg-accent-solid data-disabled:pointer-events-none data-disabled:opacity-50',
                className,
            )}
        />
    );
}

export function SwitchThumb({ className, ...props }: ComponentProps<typeof BaseSwitchThumb>) {
    return (
        <BaseSwitchThumb
            {...props}
            className={mergePartClassName(
                'pointer-events-none block h-3.5 w-3.5 rounded-full bg-ink transition-transform duration-150 ease-[var(--ease-ui)] data-checked:translate-x-4 data-checked:bg-accent-fg motion-reduce:transition-none',
                className,
            )}
        />
    );
}
