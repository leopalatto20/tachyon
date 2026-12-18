import { createRovingFocus, definePrimitive, type RovingFocusMoveContext, type RovingOrientation } from '@ui-sdk/core';
import {
    type FocusEvent as ReactFocusEvent,
    type KeyboardEvent as ReactKeyboardEvent,
    useCallback,
    useEffect,
    useId,
    useMemo,
    useRef,
    useSyncExternalStore,
} from 'react';

const EDITABLE_TAGS = new Set(['INPUT', 'TEXTAREA', 'SELECT']);

export function isEditableTarget(target: EventTarget | null): boolean {
    if (!target || typeof HTMLElement === 'undefined' || !(target instanceof HTMLElement)) {
        return false;
    }

    if (EDITABLE_TAGS.has(target.tagName) || target.isContentEditable) {
        return true;
    }

    const contentEditableAttr = target.getAttribute('contenteditable');
    if (contentEditableAttr === '' || contentEditableAttr === 'true') {
        return true;
    }

    return target.closest('[contenteditable=""], [contenteditable="true"]') !== null;
}

export interface GlobalShortcut {
    key: string;
    mod?: boolean;
    shift?: boolean;
    alt?: boolean;
    allowInEditable?: boolean;
    preventDefault?: boolean;
    enabled?: boolean;
    handler: (event: KeyboardEvent) => void;
}

function matchesShortcut(event: KeyboardEvent, shortcut: GlobalShortcut): boolean {
    if (shortcut.enabled === false) {
        return false;
    }

    if (event.isComposing) {
        return false;
    }

    const wantsMod = shortcut.mod === true;
    const hasMod = event.metaKey || event.ctrlKey;
    if (wantsMod !== hasMod) {
        return false;
    }

    if (shortcut.alt !== undefined && event.altKey !== shortcut.alt) {
        return false;
    }
    if (shortcut.alt === undefined && event.altKey) {
        return false;
    }

    if (shortcut.shift !== undefined && event.shiftKey !== shortcut.shift) {
        return false;
    }

    if (!shortcut.allowInEditable && isEditableTarget(event.target)) {
        return false;
    }

    return event.key.toLowerCase() === shortcut.key.toLowerCase();
}

export function registerGlobalShortcuts(
    shortcuts: readonly GlobalShortcut[],
    target: Window | Document | null = typeof window !== 'undefined' ? window : null,
): () => void {
    if (!target) {
        return () => {};
    }

    const listener = (rawEvent: Event) => {
        const event = rawEvent as KeyboardEvent;
        for (const shortcut of shortcuts) {
            if (!matchesShortcut(event, shortcut)) {
                continue;
            }
            if (shortcut.preventDefault !== false) {
                event.preventDefault();
            }
            shortcut.handler(event);
            return;
        }
    };

    target.addEventListener('keydown', listener);
    return () => {
        target.removeEventListener('keydown', listener);
    };
}

export function useGlobalShortcuts(shortcuts: readonly GlobalShortcut[]): void {
    const shortcutsRef = useRef(shortcuts);
    shortcutsRef.current = shortcuts;

    useEffect(() => {
        if (typeof window === 'undefined') {
            return;
        }

        const listener = (event: KeyboardEvent) => {
            for (const shortcut of shortcutsRef.current) {
                if (!matchesShortcut(event, shortcut)) {
                    continue;
                }
                if (shortcut.preventDefault !== false) {
                    event.preventDefault();
                }
                shortcut.handler(event);
                return;
            }
        };

        window.addEventListener('keydown', listener);
        return () => {
            window.removeEventListener('keydown', listener);
        };
    }, []);
}

export function useGlobalShortcut(shortcut: GlobalShortcut): void {
    useGlobalShortcuts([shortcut]);
}

interface RovingItemMeta {
    disabled?: boolean;
}

interface RovingGroupState {
    focused: string | null;
}

interface RovingGroupOptions {
    orientation?: RovingOrientation | 'both';
    loop?: boolean;
    enableVimKeys?: boolean;
}

function stepRovingIndex(
    event: KeyboardEvent,
    context: RovingFocusMoveContext<RovingItemMeta>,
    options: { orientation: RovingOrientation | 'both'; loop: boolean; enableVimKeys: boolean },
): string | undefined {
    if (event.metaKey || event.ctrlKey || event.altKey) {
        return undefined;
    }

    const { from, items, rtl } = context;
    if (items.length === 0) {
        return undefined;
    }

    const currentIndex = items.findIndex((item) => item.key === from.key);
    if (currentIndex === -1) {
        return undefined;
    }

    const allowVertical = options.orientation === 'vertical' || options.orientation === 'both';
    const allowHorizontal = options.orientation === 'horizontal' || options.orientation === 'both';

    let delta: number | null = null;

    if (event.key === 'Home') {
        return items[0]?.key;
    }
    if (event.key === 'End') {
        return items[items.length - 1]?.key;
    }

    if (allowVertical) {
        if (event.key === 'ArrowDown' || (options.enableVimKeys && event.key === 'j')) {
            delta = 1;
        } else if (event.key === 'ArrowUp' || (options.enableVimKeys && event.key === 'k')) {
            delta = -1;
        }
    }

    if (delta === null && allowHorizontal) {
        if (event.key === 'ArrowRight') {
            delta = rtl ? -1 : 1;
        } else if (event.key === 'ArrowLeft') {
            delta = rtl ? 1 : -1;
        }
    }

    if (delta === null) {
        return undefined;
    }

    const rawNext = currentIndex + delta;
    const nextIndex = options.loop
        ? (rawNext + items.length) % items.length
        : Math.max(0, Math.min(items.length - 1, rawNext));

    return items[nextIndex]?.key;
}

const rovingGroupPrimitive = definePrimitive({
    name: 'tachyon-roving-group',
    options: {
        orientation: 'string',
        loop: 'boolean',
        enableVimKeys: 'boolean',
    },
    state: (_options: RovingGroupOptions): RovingGroupState => ({
        focused: null,
    }),
    api: (context) => {
        const roving = createRovingFocus<RovingGroupState, RovingItemMeta>(context, {
            slot: 'item',
            key: 'focused',
            orientation: () => context.options().orientation ?? 'vertical',
            loop: () => context.options().loop ?? false,
            disabled: (item) => item.props.disabled === true,
            move: (event, moveContext) =>
                stepRovingIndex(event, moveContext, {
                    orientation: context.options().orientation ?? 'vertical',
                    loop: context.options().loop ?? false,
                    enableVimKeys: context.options().enableVimKeys ?? true,
                }),
        });

        return { roving };
    },
    slots: () => ({}),
});

export interface UseRovingFocusOptions<Key extends string = string> {
    orientation?: RovingOrientation | 'both';
    loop?: boolean;
    enableVimKeys?: boolean;
    onFocusChange?: (key: Key | null) => void;
    onActivate?: (key: Key) => void;
}

export interface RovingItemProps {
    ref: (el: HTMLElement | null) => void;
    tabIndex: 0 | -1;
    onKeyDown: (event: ReactKeyboardEvent<HTMLElement>) => void;
    onFocus: (event: ReactFocusEvent<HTMLElement>) => void;
    'data-roving-focused'?: '';
}

export interface UseRovingFocusResult<Key extends string = string> {
    focusedKey: Key | null;
    focusItem: (key?: Key) => void;
    getItemProps: (key: Key, options?: { disabled?: boolean }) => RovingItemProps;
}

export function useRovingFocus<Key extends string = string>(
    options: UseRovingFocusOptions<Key> = {},
): UseRovingFocusResult<Key> {
    const { orientation = 'vertical', loop = false, enableVimKeys = true, onFocusChange, onActivate } = options;

    const onFocusChangeRef = useRef(onFocusChange);
    onFocusChangeRef.current = onFocusChange;

    const onActivateRef = useRef(onActivate);
    onActivateRef.current = onActivate;

    const groupId = useId();

    const instanceRef = useRef<ReturnType<typeof rovingGroupPrimitive> | null>(null);
    if (!instanceRef.current) {
        instanceRef.current = rovingGroupPrimitive({ id: groupId, orientation, loop, enableVimKeys });
    }
    const instance = instanceRef.current;

    useEffect(() => {
        instance.setOptions({ id: groupId, orientation, loop, enableVimKeys });
    }, [instance, groupId, orientation, loop, enableVimKeys]);

    useEffect(() => {
        return () => {
            instance.destroy();
        };
    }, [instance]);

    const subscribe = useCallback((listener: () => void) => instance.subscribe(() => listener()), [instance]);
    const getSnapshot = useCallback(() => instance.get().focused as Key | null, [instance]);
    const focusedKey = useSyncExternalStore(subscribe, getSnapshot, () => null);

    const prevFocusedRef = useRef<Key | null>(null);
    useEffect(() => {
        if (prevFocusedRef.current !== focusedKey) {
            prevFocusedRef.current = focusedKey;
            onFocusChangeRef.current?.(focusedKey);
        }
    }, [focusedKey]);

    const cleanupsRef = useRef(new Map<string, () => void>());
    const elementsRef = useRef(new Map<string, HTMLElement>());

    useEffect(() => {
        const cleanups = cleanupsRef.current;
        const elements = elementsRef.current;
        return () => {
            for (const cleanup of cleanups.values()) {
                cleanup();
            }
            cleanups.clear();
            elements.clear();
        };
    }, []);

    const focusItem = useCallback(
        (key?: Key) => {
            instance.api.roving.focus(key);
        },
        [instance],
    );

    const getItemProps = useCallback(
        (key: Key, itemOptions?: { disabled?: boolean }): RovingItemProps => {
            const disabled = itemOptions?.disabled === true;
            const part = { key, props: { disabled } };
            const tabIndex = instance.api.roving.tabIndex(instance.get(), part) === '0' ? 0 : -1;

            return {
                ref: (el: HTMLElement | null) => {
                    const prevEl = elementsRef.current.get(key);
                    if (prevEl === el) {
                        return;
                    }

                    cleanupsRef.current.get(key)?.();
                    cleanupsRef.current.delete(key);

                    if (el) {
                        elementsRef.current.set(key, el);
                        const unbind = instance.api.roving.bind(el, part);
                        cleanupsRef.current.set(key, unbind);
                    } else {
                        elementsRef.current.delete(key);
                    }
                },
                tabIndex,
                'data-roving-focused': focusedKey === key ? '' : undefined,
                onKeyDown: (event: ReactKeyboardEvent<HTMLElement>) => {
                    if (isEditableTarget(event.target) && event.target !== event.currentTarget) {
                        return;
                    }

                    const moved = instance.api.roving.keydown(event.nativeEvent, event.currentTarget);
                    if (moved) {
                        return;
                    }

                    if (
                        event.key === 'Enter' &&
                        !disabled &&
                        !event.metaKey &&
                        !event.ctrlKey &&
                        !event.altKey &&
                        onActivateRef.current
                    ) {
                        event.preventDefault();
                        onActivateRef.current(key);
                    }
                },
                onFocus: () => {
                    instance.api.roving.remember(key);
                },
            };
        },
        [instance, focusedKey],
    );

    return useMemo(
        () => ({
            focusedKey,
            focusItem,
            getItemProps,
        }),
        [focusedKey, focusItem, getItemProps],
    );
}
