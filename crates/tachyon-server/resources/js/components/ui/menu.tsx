import {
    createMenuController,
    Menu as BaseMenu,
    MenuArrow as BaseMenuArrow,
    MenuCheckboxItem as BaseMenuCheckboxItem,
    MenuContent as BaseMenuContent,
    MenuContextTrigger as BaseMenuContextTrigger,
    MenuGroup as BaseMenuGroup,
    MenuGroupLabel as BaseMenuGroupLabel,
    MenuItem as BaseMenuItem,
    MenuItemIcon as BaseMenuItemIcon,
    MenuItemIndicator as BaseMenuItemIndicator,
    MenuRadioGroup as BaseMenuRadioGroup,
    MenuRadioItem as BaseMenuRadioItem,
    MenuSeparator as BaseMenuSeparator,
    MenuShortcut as BaseMenuShortcut,
    MenuSub as BaseMenuSub,
    MenuSubContent as BaseMenuSubContent,
    MenuSubTrigger as BaseMenuSubTrigger,
    MenuTrigger as BaseMenuTrigger,
    type MenuProps,
    type MenuSubProps,
} from '@ui-sdk/react/menu';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { createMenuController, type MenuProps, type MenuSubProps };
export const Menu = BaseMenu;
export const MenuSub = BaseMenuSub;
export const MenuContextTrigger = BaseMenuContextTrigger;

export function MenuTrigger({ className, ...props }: ComponentProps<typeof BaseMenuTrigger>) {
    return (
        <BaseMenuTrigger
            {...props}
            className={mergePartClassName(
                'inline-flex h-8 cursor-pointer items-center justify-center gap-1.5 rounded-control border border-border bg-control px-3 text-[13px] font-medium text-ink transition-colors duration-120 hover:border-border-strong hover:bg-control-hover data-open:border-accent-border data-open:bg-control-hover data-disabled:pointer-events-none data-disabled:opacity-50',
                className,
            )}
        />
    );
}

const MENU_CONTENT_BASE =
    'min-w-[180px] max-h-(--available-height) overflow-y-auto origin-(--transform-origin) rounded-panel border border-border-strong bg-elevated p-1 text-ink shadow-[0_12px_36px_rgba(0,0,0,0.45)] transition-[opacity,transform] duration-120 ease-[var(--ease-ui)] data-starting-style:scale-96 data-starting-style:opacity-0 data-ending-style:scale-96 data-ending-style:opacity-0 motion-reduce:transition-none';

export function MenuContent<Payload = unknown>({
    sideOffset = 6,
    className,
    ...props
}: ComponentProps<typeof BaseMenuContent<Payload>>) {
    return (
        <BaseMenuContent
            sideOffset={sideOffset}
            {...props}
            className={mergePartClassName(MENU_CONTENT_BASE, className)}
        />
    );
}

export function MenuSubContent<Payload = unknown>({
    sideOffset = 4,
    className,
    ...props
}: ComponentProps<typeof BaseMenuSubContent<Payload>>) {
    return (
        <BaseMenuSubContent
            sideOffset={sideOffset}
            {...props}
            className={mergePartClassName(MENU_CONTENT_BASE, className)}
        />
    );
}

const MENU_ITEM_BASE =
    'flex w-full cursor-pointer items-center gap-2 rounded-control px-2.5 py-1.5 text-left text-[13px] leading-[18px] text-ink select-none transition-colors duration-120 data-highlighted:bg-control-hover data-disabled:pointer-events-none data-disabled:opacity-45 data-destructive:text-err data-destructive:data-highlighted:bg-err-bg';

export function MenuItem({ className, ...props }: ComponentProps<typeof BaseMenuItem>) {
    return <BaseMenuItem {...props} className={mergePartClassName(MENU_ITEM_BASE, className)} />;
}

export function MenuSubTrigger({ className, ...props }: ComponentProps<typeof BaseMenuSubTrigger>) {
    return <BaseMenuSubTrigger {...props} className={mergePartClassName(MENU_ITEM_BASE, className)} />;
}

export function MenuCheckboxItem({ className, ...props }: ComponentProps<typeof BaseMenuCheckboxItem>) {
    return <BaseMenuCheckboxItem {...props} className={mergePartClassName(MENU_ITEM_BASE, className)} />;
}

export const MenuRadioGroup = BaseMenuRadioGroup;

export function MenuRadioItem({ className, ...props }: ComponentProps<typeof BaseMenuRadioItem>) {
    return <BaseMenuRadioItem {...props} className={mergePartClassName(MENU_ITEM_BASE, className)} />;
}

export function MenuItemIndicator({ className, ...props }: ComponentProps<typeof BaseMenuItemIndicator>) {
    return (
        <BaseMenuItemIndicator
            {...props}
            className={mergePartClassName(
                'inline-flex h-3.5 w-3.5 shrink-0 items-center justify-center text-accent',
                className,
            )}
        />
    );
}

export function MenuItemIcon({ className, ...props }: ComponentProps<typeof BaseMenuItemIcon>) {
    return (
        <BaseMenuItemIcon
            {...props}
            className={mergePartClassName(
                'inline-flex h-4 w-4 shrink-0 items-center justify-center text-ink-soft',
                className,
            )}
        />
    );
}

export function MenuShortcut({ className, ...props }: ComponentProps<typeof BaseMenuShortcut>) {
    return (
        <BaseMenuShortcut
            {...props}
            className={mergePartClassName('ml-auto pl-3 font-mono text-[11px] text-ink-faint t-tabular', className)}
        />
    );
}

export function MenuGroup({ className, ...props }: ComponentProps<typeof BaseMenuGroup>) {
    return <BaseMenuGroup {...props} className={mergePartClassName('py-0.5', className)} />;
}

export function MenuGroupLabel({ className, ...props }: ComponentProps<typeof BaseMenuGroupLabel>) {
    return (
        <BaseMenuGroupLabel
            {...props}
            className={mergePartClassName(
                'px-2.5 py-1 text-[11px] font-semibold tracking-[0.02em] text-ink-faint uppercase',
                className,
            )}
        />
    );
}

export function MenuSeparator({ className, ...props }: ComponentProps<typeof BaseMenuSeparator>) {
    return <BaseMenuSeparator {...props} className={mergePartClassName('my-1 h-px bg-border-subtle', className)} />;
}

export function MenuArrow({ className, ...props }: ComponentProps<typeof BaseMenuArrow>) {
    return (
        <BaseMenuArrow
            {...props}
            className={mergePartClassName('h-2 w-2 rotate-45 border border-border-strong bg-elevated', className)}
        />
    );
}
