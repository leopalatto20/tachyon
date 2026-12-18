import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { AnchorHTMLAttributes, ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vite-plus/test';

import { toast } from '@/components/ui';
import AppShell, { resolveActiveNav } from '@/layouts/AppShell';
import { applyTheme } from '@/lib/theme';
import type { SharedPageProps } from '@/types';

const mockPage = vi.hoisted(() => ({
    url: '/',
    props: {
        name: 'Tachyon',
        status: null,
        tailscaleUser: {
            login: 'alice@tailnet.ts.net',
            bypassed: false,
        },
        nodeStatus: {
            status: 'online' as const,
            bootstrapped: true,
            node_key: 'node-local-1',
            name: 'build-node-1',
            hostname: 'mac-studio.tailnet.ts.net',
            max_slots: 4,
            slots_busy: 1,
            slots_total: 4,
        },
    } satisfies SharedPageProps,
}));

const mockVisit = vi.hoisted(() => vi.fn());

vi.mock('@inertiajs/react', () => ({
    Link: ({
        href,
        children,
        ...rest
    }: AnchorHTMLAttributes<HTMLAnchorElement> & { href: string; children?: ReactNode }) => (
        <a href={href} {...rest}>
            {children}
        </a>
    ),
    usePage: () => mockPage,
    router: {
        visit: mockVisit,
    },
}));

describe('AppShell', () => {
    beforeEach(() => {
        applyTheme('dark');
        mockPage.url = '/';
        mockVisit.mockReset();
    });

    it('renders the 44px top bar with brand mark, route links, NodeStatus badge, Tailscale identity, theme toggle, and ⌘K trigger', async () => {
        const user = userEvent.setup();

        const { container } = render(
            <AppShell>
                <div>Page body</div>
            </AppShell>,
        );

        const header = container.querySelector('[data-slot="app-shell-header"]');
        expect(header).toBeTruthy();
        expect(header?.className).toContain('h-11');

        expect(screen.getByText('Tachyon')).toBeTruthy();
        expect(screen.getByText('Page body')).toBeTruthy();

        const liveTab = screen.getByRole('tab', { name: 'Live' });
        const historyTab = screen.getByRole('tab', { name: 'History' });
        const reposTab = screen.getByRole('tab', { name: 'Repos' });
        const hostTab = screen.getByRole('tab', { name: 'Host & Cache' });

        expect(liveTab.getAttribute('href')).toBe('/');
        expect(liveTab.getAttribute('aria-current')).toBe('page');
        expect(historyTab.getAttribute('href')).toBe('/runs');
        expect(reposTab.getAttribute('href')).toBe('/repos');
        expect(hostTab.getAttribute('href')).toBe('/host');

        const statusBadge = container.querySelector('[data-status="online"]');
        expect(statusBadge).toBeTruthy();
        expect(statusBadge?.getAttribute('data-tone')).toBe('ok');

        expect(screen.getByText('alice@tailnet.ts.net')).toBeTruthy();

        const themeButton = screen.getByRole('button', { name: 'Switch to light theme' });
        expect(document.documentElement.dataset.theme).toBe('dark');
        await user.click(themeButton);
        expect(document.documentElement.dataset.theme).toBe('light');
        expect(screen.getByRole('button', { name: 'Switch to dark theme' })).toBeTruthy();

        // Command palette trigger opens the palette.
        await user.click(screen.getByRole('button', { name: 'Open command palette' }));
        expect(await screen.findByRole('combobox', { name: 'Search commands' })).toBeTruthy();
        await user.keyboard('{Escape}');
        await waitFor(() => {
            expect(screen.queryByRole('combobox', { name: 'Search commands' })).toBeNull();
        });

        // OverlayHost renders toasts cleanly.
        toast.success('Shell toast active');
        expect(await screen.findByText('Shell toast active')).toBeTruthy();
        toast.dismiss();
    });

    it('resolves active navigation hrefs across nested routes and query strings', () => {
        expect(resolveActiveNav('/')).toBe('/');
        expect(resolveActiveNav('/?tab=active')).toBe('/');
        expect(resolveActiveNav('/runs')).toBe('/runs');
        expect(resolveActiveNav('/runs/42?attempt=2')).toBe('/runs');
        expect(resolveActiveNav('/repos')).toBe('/repos');
        expect(resolveActiveNav('/repos/12')).toBe('/repos');
        expect(resolveActiveNav('/host')).toBe('/host');
        expect(resolveActiveNav('/host?section=cache')).toBe('/host');
    });
});
