import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useMemo, useState } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vite-plus/test';

import {
    type CommandAction,
    CommandPaletteProvider,
    CommandPaletteTrigger,
    useCommandActions,
} from '@/components/CommandPalette';
import { applyTheme } from '@/lib/theme';

function PageActionRegistrar({ onCancel }: { onCancel: () => void }) {
    const actions = useMemo<CommandAction[]>(
        () => [
            {
                id: 'run:cancel',
                label: 'Cancel active job',
                group: 'Run Actions',
                keywords: ['stop', 'abort'],
                run: onCancel,
            },
        ],
        [onCancel],
    );

    useCommandActions(actions);
    return null;
}

function PaletteTestHarness({ onNavigate, onCancel }: { onNavigate: (href: string) => void; onCancel: () => void }) {
    const [mounted, setMounted] = useState(true);

    return (
        <CommandPaletteProvider onNavigate={onNavigate}>
            <CommandPaletteTrigger />
            <button type="button" onClick={() => setMounted((v) => !v)}>
                Toggle page actions
            </button>
            {mounted ? <PageActionRegistrar onCancel={onCancel} /> : null}
        </CommandPaletteProvider>
    );
}

describe('CommandPalette', () => {
    beforeEach(() => {
        applyTheme('dark');
    });

    it('opens via Cmd+K / Ctrl+K, filters items, executes navigation & theme actions, and restores focus on Esc', async () => {
        const user = userEvent.setup();
        const onNavigate = vi.fn();
        const onCancel = vi.fn();

        render(<PaletteTestHarness onNavigate={onNavigate} onCancel={onCancel} />);

        const trigger = screen.getByRole('button', { name: 'Open command palette' });
        trigger.focus();
        expect(document.activeElement).toBe(trigger);

        fireEvent.keyDown(window, { key: 'k', metaKey: true });

        const searchInput = await screen.findByRole('combobox', { name: 'Search commands' });
        expect(searchInput).toBeTruthy();

        // Filter and run a navigation action.
        await user.type(searchInput, 'Host');
        await user.click(screen.getByRole('option', { name: 'Go to Host & Cache' }));
        expect(onNavigate).toHaveBeenCalledWith('/host');

        await waitFor(() => {
            expect(screen.queryByRole('combobox', { name: 'Search commands' })).toBeNull();
        });

        // Re-open with Ctrl+K and switch theme.
        fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
        const inputAgain = await screen.findByRole('combobox', { name: 'Search commands' });
        await user.type(inputAgain, 'Light');
        await user.click(screen.getByRole('option', { name: 'Switch to Light theme' }));
        expect(document.documentElement.dataset.theme).toBe('light');

        // Re-open from trigger, press Escape, and verify focus recovery.
        await user.click(trigger);
        await screen.findByRole('combobox', { name: 'Search commands' });
        await user.keyboard('{Escape}');

        await waitFor(() => {
            expect(screen.queryByRole('combobox', { name: 'Search commands' })).toBeNull();
        });
        await waitFor(() => {
            expect(document.activeElement).toBe(trigger);
        });
    });

    it('registers and unregisters extensible page actions via useCommandActions', async () => {
        const user = userEvent.setup();
        const onNavigate = vi.fn();
        const onCancel = vi.fn();

        render(<PaletteTestHarness onNavigate={onNavigate} onCancel={onCancel} />);

        await user.click(screen.getByRole('button', { name: 'Open command palette' }));
        expect(await screen.findByText('Cancel active job')).toBeTruthy();

        await user.click(screen.getByText('Cancel active job'));
        expect(onCancel).toHaveBeenCalledTimes(1);

        // Unmount page action registrar and confirm the action is cleaned up.
        await user.click(screen.getByRole('button', { name: 'Toggle page actions' }));
        await user.click(screen.getByRole('button', { name: 'Open command palette' }));
        await screen.findByRole('combobox', { name: 'Search commands' });
        expect(screen.queryByText('Cancel active job')).toBeNull();
    });
});
