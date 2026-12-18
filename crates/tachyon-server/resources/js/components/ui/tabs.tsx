import {
    createTabsController,
    Tabs as BaseTabs,
    TabsIndicator as BaseTabsIndicator,
    TabsList as BaseTabsList,
    TabsPanel as BaseTabsPanel,
    TabsTab as BaseTabsTab,
    TabsTabIcon as BaseTabsTabIcon,
} from '@ui-sdk/react/tabs';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { createTabsController };

export function Tabs<A extends string = string>({ className, ...props }: ComponentProps<typeof BaseTabs<A>>) {
    return <BaseTabs {...props} className={mergePartClassName('flex flex-col', className)} />;
}

export function TabsList({ className, ...props }: ComponentProps<typeof BaseTabsList>) {
    return (
        <BaseTabsList
            {...props}
            className={mergePartClassName(
                'relative inline-flex items-center gap-1 border-b border-border-subtle',
                className,
            )}
        />
    );
}

export function TabsTab({ className, ...props }: ComponentProps<typeof BaseTabsTab>) {
    return (
        <BaseTabsTab
            {...props}
            className={mergePartClassName(
                'relative inline-flex h-8 cursor-pointer items-center gap-1.5 px-2.5 text-[13px] leading-[18px] font-medium text-ink-soft transition-colors duration-120 hover:text-ink data-selected:text-ink data-disabled:pointer-events-none data-disabled:opacity-45',
                className,
            )}
        />
    );
}

export function TabsTabIcon({ className, ...props }: ComponentProps<typeof BaseTabsTabIcon>) {
    return (
        <BaseTabsTabIcon
            {...props}
            className={mergePartClassName('inline-flex h-3.5 w-3.5 shrink-0 items-center justify-center', className)}
        />
    );
}

export function TabsIndicator({ className, ...props }: ComponentProps<typeof BaseTabsIndicator>) {
    return (
        <BaseTabsIndicator
            {...props}
            className={mergePartClassName(
                'pointer-events-none absolute bottom-0 left-[var(--active-tab-left)] h-[2px] w-[var(--active-tab-width)] bg-accent transition-[left,width] duration-150 ease-[var(--ease-ui)] not-data-visible:opacity-0 data-[activation-direction=none]:transition-none motion-reduce:transition-none',
                className,
            )}
        />
    );
}

export function TabsPanel({ className, ...props }: ComponentProps<typeof BaseTabsPanel>) {
    return <BaseTabsPanel {...props} className={mergePartClassName('min-w-0', className)} />;
}
