import { router } from '@inertiajs/react';
import {
    Command,
    CommandEmpty,
    CommandGroup,
    CommandGroupLabel,
    CommandInput,
    CommandItem,
    CommandItemText,
    CommandList,
    CommandSeparator,
    CommandShortcut,
} from '@ui-sdk/react/command';
import {
    createContext,
    type ReactNode,
    useCallback,
    useContext,
    useEffect,
    useId,
    useMemo,
    useRef,
    useState,
} from 'react';

import {
    Dialog,
    DialogBackdrop,
    DialogContent,
    DialogTitle,
    DialogTrigger,
    DialogViewport,
    Kbd,
} from '@/components/ui';
import { cn } from '@/lib/cn';
import { useGlobalShortcut } from '@/lib/keyboard';
import { useTheme } from '@/lib/theme';

export interface CommandAction {
    id: string;
    label: string;
    group?: string;
    keywords?: string[];
    shortcut?: string;
    disabled?: boolean;
    run: () => void | Promise<void>;
}

interface CommandPaletteContextValue {
    open: boolean;
    setOpen: (next: boolean) => void;
    toggle: () => void;
    actions: readonly CommandAction[];
    registerActions: (sourceId: string, actions: readonly CommandAction[]) => () => void;
}

const CommandPaletteContext = createContext<CommandPaletteContextValue | null>(null);

export function useCommandPalette(): CommandPaletteContextValue {
    const context = useContext(CommandPaletteContext);
    if (!context) {
        throw new Error('useCommandPalette must be used within a CommandPaletteProvider');
    }
    return context;
}

export function useCommandActions(actions: readonly CommandAction[]): void {
    const context = useContext(CommandPaletteContext);
    const sourceId = useId();
    const registerActions = context?.registerActions;

    useEffect(() => {
        if (!registerActions) {
            return;
        }
        return registerActions(sourceId, actions);
    }, [registerActions, sourceId, actions]);
}

export interface CommandPaletteProviderProps {
    children: ReactNode;
    onNavigate?: (href: string) => void;
}

export function CommandPaletteProvider({ children, onNavigate }: CommandPaletteProviderProps) {
    const [open, setOpen] = useState(false);
    const [registry, setRegistry] = useState<Record<string, readonly CommandAction[]>>({});
    const returnFocusRef = useRef<HTMLElement | null>(null);

    const applyOpenTransition = useCallback((prev: boolean, next: boolean) => {
        if (!prev && next && typeof document !== 'undefined') {
            returnFocusRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
        }
        if (prev && !next) {
            const target = returnFocusRef.current;
            returnFocusRef.current = null;
            if (target && target.isConnected) {
                queueMicrotask(() => {
                    if (target.isConnected && document.activeElement !== target) {
                        target.focus();
                    }
                });
            }
        }
        return next;
    }, []);

    const handleOpenChange = useCallback(
        (next: boolean) => {
            setOpen((prev) => applyOpenTransition(prev, next));
        },
        [applyOpenTransition],
    );

    const toggle = useCallback(() => {
        setOpen((prev) => applyOpenTransition(prev, !prev));
    }, [applyOpenTransition]);

    const registerActions = useCallback((sourceId: string, nextActions: readonly CommandAction[]) => {
        setRegistry((prev) => ({ ...prev, [sourceId]: nextActions }));
        return () => {
            setRegistry((prev) => {
                if (!(sourceId in prev)) {
                    return prev;
                }
                const next = { ...prev };
                delete next[sourceId];
                return next;
            });
        };
    }, []);

    useGlobalShortcut({
        key: 'k',
        mod: true,
        allowInEditable: true,
        handler: toggle,
    });

    const actions = useMemo(() => Object.values(registry).flat(), [registry]);

    const value = useMemo<CommandPaletteContextValue>(
        () => ({
            open,
            setOpen: handleOpenChange,
            toggle,
            actions,
            registerActions,
        }),
        [open, handleOpenChange, toggle, actions, registerActions],
    );

    return (
        <CommandPaletteContext.Provider value={value}>
            <Dialog open={open} onOpenChange={handleOpenChange}>
                {children}
                <CommandPaletteDialog onNavigate={onNavigate} />
            </Dialog>
        </CommandPaletteContext.Provider>
    );
}

export interface CommandPaletteTriggerProps {
    className?: string;
}

export function CommandPaletteTrigger({ className }: CommandPaletteTriggerProps) {
    return (
        <DialogTrigger
            aria-label="Open command palette"
            className={cn(
                'h-7 gap-2 border-border bg-control px-2 text-[12px] text-ink-soft hover:border-border-strong hover:bg-control-hover hover:text-ink',
                className,
            )}
        >
            <svg
                width="13"
                height="13"
                viewBox="0 0 16 16"
                fill="none"
                aria-hidden="true"
                className="shrink-0 text-ink-faint"
            >
                <circle cx="7" cy="7" r="4.75" stroke="currentColor" strokeWidth="1.4" />
                <path d="M10.75 10.75L14 14" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
            </svg>
            <span className="hidden sm:inline">Search</span>
            <Kbd>⌘K</Kbd>
        </DialogTrigger>
    );
}

interface CommandPaletteDialogProps {
    onNavigate?: (href: string) => void;
}

const NAVIGATION_ITEMS = [
    {
        id: 'nav:live',
        label: 'Live',
        href: '/',
        keywords: ['live', 'board', 'runners', 'slots', 'logs', 'home'],
    },
    {
        id: 'nav:runs',
        label: 'History',
        href: '/runs',
        keywords: ['runs', 'history', 'workflows', 'jobs'],
    },
    {
        id: 'nav:repos',
        label: 'Repos',
        href: '/repos',
        keywords: ['repos', 'repositories', 'github', 'app', 'pairing'],
    },
    {
        id: 'nav:host',
        label: 'Host & Cache',
        href: '/host',
        keywords: ['host', 'node', 'cache', 'telemetry', 'disk', 'drain'],
    },
] as const;

function CommandPaletteDialog({ onNavigate }: CommandPaletteDialogProps) {
    const { open, setOpen, actions } = useCommandPalette();
    const { theme, setTheme, toggleTheme } = useTheme();
    const [query, setQuery] = useState('');

    useEffect(() => {
        if (!open) {
            setQuery('');
        }
    }, [open]);

    const navigate = useCallback(
        (href: string) => {
            if (onNavigate) {
                onNavigate(href);
            } else {
                router.visit(href);
            }
        },
        [onNavigate],
    );

    const builtInActions = useMemo<CommandAction[]>(() => {
        const navActions: CommandAction[] = NAVIGATION_ITEMS.map((item) => ({
            id: item.id,
            label: `Go to ${item.label}`,
            group: 'Navigation',
            keywords: [...item.keywords],
            run: () => navigate(item.href),
        }));

        const appearanceActions: CommandAction[] = [
            {
                id: 'theme:toggle',
                label: theme === 'dark' ? 'Switch to Light theme' : 'Switch to Dark theme',
                group: 'Appearance',
                keywords: ['theme', 'dark', 'light', 'appearance', 'toggle', 'color'],
                run: () => {
                    toggleTheme();
                },
            },
            {
                id: 'theme:dark',
                label: 'Use Dark theme',
                group: 'Appearance',
                keywords: ['dark', 'obsidian', 'theme', 'appearance'],
                run: () => {
                    setTheme('dark');
                },
            },
            {
                id: 'theme:light',
                label: 'Use Light theme',
                group: 'Appearance',
                keywords: ['light', 'theme', 'appearance'],
                run: () => {
                    setTheme('light');
                },
            },
        ];

        return [...navActions, ...appearanceActions];
    }, [navigate, theme, toggleTheme, setTheme]);

    const actionMap = useMemo(() => {
        const map = new Map<string, CommandAction>();
        for (const action of actions) {
            map.set(action.id, action);
        }
        for (const action of builtInActions) {
            if (!map.has(action.id)) {
                map.set(action.id, action);
            }
        }
        return map;
    }, [actions, builtInActions]);

    const customGroups = useMemo(() => {
        const grouped = new Map<string, CommandAction[]>();
        for (const action of actions) {
            const groupName = action.group ?? 'Actions';
            const list = grouped.get(groupName);
            if (list) {
                list.push(action);
            } else {
                grouped.set(groupName, [action]);
            }
        }
        return Array.from(grouped.entries());
    }, [actions]);

    const handleAction = useCallback(
        (value: string) => {
            const action = actionMap.get(value);
            setOpen(false);
            if (action && !action.disabled) {
                void action.run();
            }
        },
        [actionMap, setOpen],
    );

    return (
        <>
            <DialogBackdrop />
            <DialogViewport className="items-start pt-[14vh]">
                <DialogContent className="top-[14vh] w-[min(560px,calc(100vw-2rem))] translate-y-0 overflow-hidden p-0">
                    <DialogTitle className="sr-only">Command palette</DialogTitle>
                    <Command
                        query={query}
                        onQueryChange={setQuery}
                        onAction={handleAction}
                        loop
                        className="flex flex-col"
                    >
                        <div className="flex items-center gap-2.5 border-b border-border-subtle px-3.5 py-2.5">
                            <svg
                                width="15"
                                height="15"
                                viewBox="0 0 16 16"
                                fill="none"
                                aria-hidden="true"
                                className="shrink-0 text-ink-faint"
                            >
                                <circle cx="7" cy="7" r="4.75" stroke="currentColor" strokeWidth="1.4" />
                                <path
                                    d="M10.75 10.75L14 14"
                                    stroke="currentColor"
                                    strokeWidth="1.4"
                                    strokeLinecap="round"
                                />
                            </svg>
                            <CommandInput
                                aria-label="Search commands"
                                placeholder="Type a command or jump to a page…"
                                className="h-7 min-w-0 flex-1 bg-transparent text-[13px] leading-[18px] text-ink placeholder:text-ink-faint focus:outline-none"
                            />
                            <Kbd>Esc</Kbd>
                        </div>

                        <CommandEmpty className="px-4 py-8 text-center text-[13px] text-ink-soft">
                            No matching commands.
                        </CommandEmpty>

                        <CommandList className="max-h-[340px] overflow-y-auto p-1.5">
                            {customGroups.map(([groupName, groupActions], index) => (
                                <div key={groupName}>
                                    {index > 0 ? <CommandSeparator className="my-1.5 h-px bg-border-subtle" /> : null}
                                    <CommandGroup>
                                        <CommandGroupLabel className="px-2.5 py-1.5 font-mono text-[10.5px] font-medium tracking-wider text-ink-faint uppercase">
                                            {groupName}
                                        </CommandGroupLabel>
                                        {groupActions.map((action) => (
                                            <CommandPaletteItem key={action.id} action={action} />
                                        ))}
                                    </CommandGroup>
                                </div>
                            ))}

                            {customGroups.length > 0 ? (
                                <CommandSeparator className="my-1.5 h-px bg-border-subtle" />
                            ) : null}

                            <CommandGroup>
                                <CommandGroupLabel className="px-2.5 py-1.5 font-mono text-[10.5px] font-medium tracking-wider text-ink-faint uppercase">
                                    Navigation
                                </CommandGroupLabel>
                                {builtInActions
                                    .filter((action) => action.group === 'Navigation')
                                    .map((action) => (
                                        <CommandPaletteItem key={action.id} action={action} />
                                    ))}
                            </CommandGroup>

                            <CommandSeparator className="my-1.5 h-px bg-border-subtle" />

                            <CommandGroup>
                                <CommandGroupLabel className="px-2.5 py-1.5 font-mono text-[10.5px] font-medium tracking-wider text-ink-faint uppercase">
                                    Appearance
                                </CommandGroupLabel>
                                {builtInActions
                                    .filter((action) => action.group === 'Appearance')
                                    .map((action) => (
                                        <CommandPaletteItem key={action.id} action={action} />
                                    ))}
                            </CommandGroup>
                        </CommandList>
                    </Command>
                </DialogContent>
            </DialogViewport>
        </>
    );
}

function CommandPaletteItem({ action }: { action: CommandAction }) {
    return (
        <CommandItem
            value={action.id}
            label={action.label}
            keywords={action.keywords}
            disabled={action.disabled}
            shortcut={action.shortcut}
            className="flex cursor-pointer items-center justify-between gap-3 rounded-control px-2.5 py-2 text-[13px] leading-[18px] text-ink transition-colors duration-120 data-disabled:pointer-events-none data-disabled:opacity-45 data-highlighted:bg-control-hover data-highlighted:text-ink"
        >
            <CommandItemText className="min-w-0 truncate [&>mark]:bg-accent-muted [&>mark]:text-accent">
                {action.label}
            </CommandItemText>
            {action.shortcut ? (
                <CommandShortcut className="shrink-0 rounded-chip border border-border bg-surface px-1.5 py-0.5 font-mono text-[10.5px] leading-none text-ink-soft t-tabular" />
            ) : null}
        </CommandItem>
    );
}
