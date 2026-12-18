import { Link, usePage } from '@inertiajs/react';
import type { ReactNode } from 'react';

import { CommandPaletteProvider, CommandPaletteTrigger } from '@/components/CommandPalette';
import { BrandMark, MonoChip, StatusBadge } from '@/components/tachyon';
import { Button, OverlayHost, Tabs, TabsIndicator, TabsList, TabsTab } from '@/components/ui';
import { useTheme } from '@/lib/theme';
import type { SharedPageProps } from '@/types';

export const APP_NAV_ITEMS = [
    { href: '/', label: 'Live' },
    { href: '/runs', label: 'History' },
    { href: '/repos', label: 'Repos' },
    { href: '/host', label: 'Host & Cache' },
] as const;

export type AppNavHref = (typeof APP_NAV_ITEMS)[number]['href'];

export function resolveActiveNav(url: string): AppNavHref {
    const pathname = url.split('?')[0]?.split('#')[0] ?? '/';
    if (pathname === '/runs' || pathname.startsWith('/runs/')) {
        return '/runs';
    }
    if (pathname === '/repos' || pathname.startsWith('/repos/')) {
        return '/repos';
    }
    if (pathname === '/host' || pathname.startsWith('/host/')) {
        return '/host';
    }
    return '/';
}

export interface AppShellProps {
    children: ReactNode;
}

export default function AppShell({ children }: AppShellProps) {
    const page = usePage<SharedPageProps>();
    const { nodeStatus, tailscaleUser } = page.props;
    const activeNav = resolveActiveNav(page.url);
    const { theme, toggleTheme } = useTheme();

    const nextThemeLabel = theme === 'dark' ? 'Switch to light theme' : 'Switch to dark theme';

    return (
        <CommandPaletteProvider>
            <div className="flex min-h-screen flex-col bg-ground text-ink">
                <header
                    data-slot="app-shell-header"
                    className="sticky top-0 z-30 flex h-11 shrink-0 items-center justify-between gap-3 border-b border-border bg-surface px-3 sm:px-4"
                >
                    <div className="flex min-w-0 items-center gap-4">
                        <Link
                            href="/"
                            className="inline-flex shrink-0 items-center gap-2 rounded-control py-1 text-[13px] font-semibold tracking-[-0.02em] text-ink transition-opacity duration-120 hover:opacity-90"
                        >
                            <BrandMark size={24} decorative />
                            <span>Tachyon</span>
                        </Link>

                        <nav aria-label="Primary" className="flex h-11 items-center">
                            <Tabs value={activeNav} className="h-full flex-row">
                                <TabsList aria-label="Primary navigation" className="h-11 gap-0.5 border-b-0">
                                    {APP_NAV_ITEMS.map((item) => (
                                        <TabsTab
                                            key={item.href}
                                            value={item.href}
                                            render={<Link href={item.href} />}
                                            aria-current={activeNav === item.href ? 'page' : undefined}
                                            className="h-11 rounded-none px-2.5 text-[13px] leading-[18px]"
                                        >
                                            {item.label}
                                        </TabsTab>
                                    ))}
                                    <TabsIndicator />
                                </TabsList>
                            </Tabs>
                        </nav>
                    </div>

                    <div className="flex shrink-0 items-center gap-2">
                        <StatusBadge
                            status={nodeStatus.status}
                            title={`Node ${nodeStatus.status} (${nodeStatus.slots_busy}/${nodeStatus.slots_total} slots busy)`}
                        />

                        {tailscaleUser ? (
                            <MonoChip className="hidden max-w-[180px] md:inline-block" title={tailscaleUser.login}>
                                {tailscaleUser.login}
                            </MonoChip>
                        ) : null}

                        <Button
                            type="button"
                            variant="ghost"
                            size="icon"
                            onClick={toggleTheme}
                            aria-label={nextThemeLabel}
                            title={nextThemeLabel}
                            data-theme-toggle={theme}
                        >
                            {theme === 'dark' ? (
                                <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true">
                                    <circle cx="8" cy="8" r="3" stroke="currentColor" strokeWidth="1.4" />
                                    <path
                                        d="M8 1.5V3M8 13V14.5M1.5 8H3M13 8H14.5M3.4 3.4L4.46 4.46M11.54 11.54L12.6 12.6M12.6 3.4L11.54 4.46M4.46 11.54L3.4 12.6"
                                        stroke="currentColor"
                                        strokeWidth="1.4"
                                        strokeLinecap="round"
                                    />
                                </svg>
                            ) : (
                                <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true">
                                    <path
                                        d="M13.2 9.95A5.5 5.5 0 0 1 6.05 2.8a5.5 5.5 0 1 0 7.15 7.15Z"
                                        stroke="currentColor"
                                        strokeWidth="1.4"
                                        strokeLinecap="round"
                                        strokeLinejoin="round"
                                    />
                                </svg>
                            )}
                        </Button>

                        <CommandPaletteTrigger />
                    </div>
                </header>

                <main className="flex min-h-0 flex-1 flex-col">{children}</main>

                <OverlayHost />
            </div>
        </CommandPaletteProvider>
    );
}
