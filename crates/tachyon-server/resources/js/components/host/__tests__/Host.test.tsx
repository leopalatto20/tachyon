import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vite-plus/test';

import { CommandPaletteProvider } from '@/components/CommandPalette';
import { OverlayHost } from '@/components/ui';
import * as api from '@/lib/api';
import Host from '@/pages/Host';
import type { CachePruneResponse, CacheStatsResponse, HostStatusResponse } from '@/types';

vi.mock('@inertiajs/react', () => ({
    Head: ({ title }: { title?: string }) => <title>{title}</title>,
    router: { reload: vi.fn() },
    usePage: () => ({
        props: {
            nodeStatus: {
                status: 'online',
                slots_busy: 2,
                slots_total: 4,
            },
        },
    }),
}));

vi.mock('@/lib/api', () => ({
    fetchHostStatus: vi.fn(),
    fetchCacheStats: vi.fn(),
    drainHost: vi.fn(),
    resumeHost: vi.fn(),
    pruneCache: vi.fn(),
}));

const mockedFetchHostStatus = vi.mocked(api.fetchHostStatus);
const mockedFetchCacheStats = vi.mocked(api.fetchCacheStats);
const mockedDrainHost = vi.mocked(api.drainHost);
const mockedResumeHost = vi.mocked(api.resumeHost);
const mockedPruneCache = vi.mocked(api.pruneCache);

function makeHostStatus(overrides: Partial<HostStatusResponse> = {}): HostStatusResponse {
    const now = new Date().toISOString();
    const twoMinutesAgo = new Date(Date.now() - 125_000).toISOString();

    return {
        node: {
            id: 1,
            node_key: 'tachyon-local-01',
            name: 'mac-studio-nvme',
            hostname: 'studio.tailnet.ts.net',
            status: 'online',
            os: 'linux',
            arch: 'aarch64',
            cpu_cores: 16,
            total_memory_bytes: 64 * 1024 * 1024 * 1024,
            max_slots: 4,
            labels: ['self-hosted', 'tachyon', 'linux-arm64'],
            last_heartbeat_at: now,
        },
        utilization: {
            cpu_percent: 42,
            memory_percent: 74,
            memory_used_bytes: 47 * 1024 * 1024 * 1024,
            memory_total_bytes: 64 * 1024 * 1024 * 1024,
            disk_percent: 88,
            disk_used_bytes: 880 * 1024 * 1024 * 1024,
            disk_total_bytes: 1000 * 1024 * 1024 * 1024,
            slots_busy: 3,
            slots_total: 4,
            slot_percent: 75,
        },
        saturation: {
            queued_jobs: 2,
            in_progress_jobs: 3,
        },
        cache: {
            hits: 84,
            misses: 16,
            hit_ratio: 0.84,
        },
        slots: [
            {
                id: 101,
                slot_index: 0,
                name: 'slot-0',
                state: 'running',
                job_id: 5001,
                run_id: 9001,
                repository: 'acme/tachyon',
                job_name: 'cargo-test-workspace',
                started_at: twoMinutesAgo,
            },
            {
                id: 102,
                slot_index: 1,
                name: 'slot-1',
                state: 'provisioning',
                job_id: 5002,
                run_id: 9002,
                repository: 'acme/web-console',
                job_name: 'vite-build',
                started_at: now,
            },
            {
                id: 103,
                slot_index: 2,
                name: 'slot-2',
                state: 'cleaning',
                job_id: 5003,
                run_id: 9003,
                repository: 'acme/infra',
                job_name: 'docker-prune',
                started_at: now,
            },
            {
                id: 104,
                slot_index: 3,
                name: 'slot-3',
                state: 'idle',
            },
        ],
        ...overrides,
    };
}

function makeCacheStats(overrides: Partial<CacheStatsResponse> = {}): CacheStatsResponse {
    return {
        total_bytes: 6 * 1024 * 1024 * 1024, // 6 GiB
        max_bytes: 10 * 1024 * 1024 * 1024, // 10 GiB
        target_bytes: 8 * 1024 * 1024 * 1024, // 8 GiB
        pending_entries: 2,
        committed_entries: 42,
        evicted_entries: 7,
        total_hits: 318,
        oldest_entry_at: '2026-04-01T10:15:00Z',
        newest_entry_at: '2026-04-12T18:45:00Z',
        by_repository: [
            {
                repository_id: 1,
                repository: 'acme/tachyon',
                committed_bytes: 4 * 1024 * 1024 * 1024,
                committed_entries: 28,
                pending_entries: 2,
                total_hits: 210,
            },
            {
                repository_id: 2,
                repository: 'acme/web-console',
                committed_bytes: 2 * 1024 * 1024 * 1024,
                committed_entries: 14,
                pending_entries: 0,
                total_hits: 108,
            },
        ],
        ...overrides,
    };
}

function renderHostPage() {
    return render(
        <CommandPaletteProvider>
            <Host />
            <OverlayHost />
        </CommandPaletteProvider>,
    );
}

describe('Host page (/host)', () => {
    beforeEach(() => {
        vi.clearAllMocks();
    });

    it('renders node overview, utilization meters with thresholds, runner slot states, and per-repo cache breakdown', async () => {
        mockedFetchHostStatus.mockResolvedValue(makeHostStatus());
        mockedFetchCacheStats.mockResolvedValue(makeCacheStats());

        renderHostPage();

        // Node overview
        expect(await screen.findByText('mac-studio-nvme')).toBeTruthy();
        expect(screen.getByText('studio.tailnet.ts.net')).toBeTruthy();
        expect(screen.getByText('tachyon-local-01')).toBeTruthy();
        expect(screen.getByText('linux/aarch64')).toBeTruthy();
        expect(screen.getByText('linux-arm64')).toBeTruthy();

        // Utilization meters with threshold tones: CPU 42% (ok), Memory 74% (warn), NVMe 88% (err), Slots 75% (warn)
        const cpuMeter = screen.getByRole('meter', { name: 'CPU utilization' });
        const memMeter = screen.getByRole('meter', { name: 'Memory utilization' });
        const diskMeter = screen.getByRole('meter', { name: 'NVMe Disk utilization' });
        const slotsMeter = screen.getByRole('meter', { name: 'Runner Slots utilization' });
        expect(cpuMeter.getAttribute('data-tone')).toBe('ok');
        expect(memMeter.getAttribute('data-tone')).toBe('warn');
        expect(diskMeter.getAttribute('data-tone')).toBe('err');
        expect(slotsMeter.getAttribute('data-tone')).toBe('warn');

        // Saturation badges
        expect(screen.getByText('2 queued')).toBeTruthy();
        expect(screen.getByText('3 in progress')).toBeTruthy();

        // Runner slot occupancy grid encodes all 4 states
        const slotGrid = document.querySelector('[data-slot="runner-slot-grid"]');
        expect(slotGrid).not.toBeNull();
        expect(slotGrid?.querySelector('[data-slot-state="running"]')?.textContent).toContain('cargo-test-workspace');
        expect(slotGrid?.querySelector('[data-slot-state="provisioning"]')?.textContent).toContain('vite-build');
        expect(slotGrid?.querySelector('[data-slot-state="cleaning"]')?.textContent).toContain('docker-prune');
        expect(slotGrid?.querySelector('[data-slot-state="idle"]')?.textContent).toContain(
            'Waiting for job assignment',
        );

        // Cache storage & hit-rate stats
        expect(screen.getByText('6.0 GiB / 10.0 GiB')).toBeTruthy();
        expect(screen.getByText('Low-water target: 8.0 GiB')).toBeTruthy();
        expect(screen.getByText('84%')).toBeTruthy();
        expect(screen.getByText('318')).toBeTruthy();

        // Per-repository cache breakdown
        const table = screen.getByRole('table');
        expect(within(table).getByText('acme/tachyon')).toBeTruthy();
        expect(within(table).getByText('4.0 GiB')).toBeTruthy();
        expect(within(table).getByText('+2 pending')).toBeTruthy();
        expect(within(table).getByText('acme/web-console')).toBeTruthy();
        expect(within(table).getByText('2.0 GiB')).toBeTruthy();
    });

    it('drains the node via AlertDialog confirmation and resumes admission', async () => {
        const user = userEvent.setup();
        const onlineStatus = makeHostStatus();
        const drainingStatus = makeHostStatus({
            node: { ...onlineStatus.node, status: 'draining' },
        });

        mockedFetchHostStatus
            .mockResolvedValueOnce(onlineStatus)
            .mockResolvedValueOnce(drainingStatus)
            .mockResolvedValueOnce(onlineStatus);
        mockedFetchCacheStats.mockResolvedValue(makeCacheStats());
        mockedDrainHost.mockResolvedValue({ node_id: 1, status: 'draining', changed: true });
        mockedResumeHost.mockResolvedValue({ node_id: 1, status: 'online', changed: true });

        renderHostPage();

        const drainTrigger = await screen.findByRole('button', { name: 'Drain Node' });
        await user.click(drainTrigger);

        // Confirm inside AlertDialog
        const dialog = await screen.findByRole('alertdialog');
        expect(within(dialog).getByText('Drain local node?')).toBeTruthy();
        await user.click(within(dialog).getByRole('button', { name: 'Drain Node' }));

        await waitFor(() => {
            expect(mockedDrainHost).toHaveBeenCalledTimes(1);
        });

        // Node banner switches to draining with diagonal hatch treatment
        await waitFor(() => {
            const overview = document.querySelector('[data-slot="node-overview"]');
            expect(overview?.getAttribute('data-node-status')).toBe('draining');
            expect(overview?.className).toContain('t-hatch-draining');
        });

        // Resume Admission button appears and calls resumeHost()
        const resumeButton = await screen.findByRole('button', { name: 'Resume Admission' });
        await user.click(resumeButton);

        await waitFor(() => {
            expect(mockedResumeHost).toHaveBeenCalledTimes(1);
        });

        await waitFor(() => {
            const overview = document.querySelector('[data-slot="node-overview"]');
            expect(overview?.getAttribute('data-node-status')).toBe('online');
        });
    });

    it('prunes cache with preset and custom MiB targets and displays dismissible prune summary', async () => {
        const user = userEvent.setup();
        const stats = makeCacheStats();
        const pruneResult: CachePruneResponse = {
            expired_pending_entries: 1,
            evicted_entries: 12,
            evicted_bytes: 3 * 1024 * 1024 * 1024,
            orphan_files_removed: 2,
            orphan_dirs_removed: 0,
            missing_file_entries_cleaned: 0,
            remaining_committed_bytes: 3 * 1024 * 1024 * 1024,
            remaining_committed_entries: 30,
        };

        mockedFetchHostStatus.mockResolvedValue(makeHostStatus());
        mockedFetchCacheStats.mockResolvedValue(stats);
        mockedPruneCache.mockResolvedValue(pruneResult);

        renderHostPage();

        // 1. Prune using "50% of current" preset
        const pruneTrigger = await screen.findByRole('button', { name: 'Prune Cache' });
        await user.click(pruneTrigger);

        const dialog = await screen.findByRole('alertdialog');
        await user.click(within(dialog).getByText('50% of current'));
        await user.click(within(dialog).getByRole('button', { name: 'Prune cache' }));

        await waitFor(() => {
            expect(mockedPruneCache).toHaveBeenCalledWith({
                max_bytes_override: Math.floor(stats.total_bytes / 2),
            });
        });

        // Inline prune summary strip appears with metrics and can be dismissed
        const summary = await screen.findByRole('status', { name: 'Last prune summary' });
        expect(summary.textContent).toContain('12 evicted');
        expect(summary.textContent).toContain('3.0 GiB');
        expect(summary.textContent).toContain('1 pending expired');
        expect(summary.textContent).toContain('2 orphan files removed');

        await user.click(within(summary).getByRole('button', { name: 'Dismiss prune summary' }));
        expect(screen.queryByRole('status', { name: 'Last prune summary' })).toBeNull();

        // 2. Prune using Default target (max_bytes_override: null)
        await user.click(screen.getByRole('button', { name: 'Prune Cache' }));
        const defaultDialog = await screen.findByRole('alertdialog');
        await user.click(within(defaultDialog).getByRole('button', { name: 'Prune cache' }));

        await waitFor(() => {
            expect(mockedPruneCache).toHaveBeenLastCalledWith({
                max_bytes_override: null,
            });
        });

        // 3. Prune using Clear all (0 B)
        await user.click(screen.getByRole('button', { name: 'Prune Cache' }));
        const clearDialog = await screen.findByRole('alertdialog');
        await user.click(within(clearDialog).getByText('Clear all (0 B)'));
        await user.click(within(clearDialog).getByRole('button', { name: 'Prune cache' }));

        await waitFor(() => {
            expect(mockedPruneCache).toHaveBeenLastCalledWith({
                max_bytes_override: 0,
            });
        });

        // 4. Prune using Custom (MiB) target
        await user.click(screen.getByRole('button', { name: 'Prune Cache' }));
        const customDialog = await screen.findByRole('alertdialog');
        await user.click(within(customDialog).getByText('Custom (MiB)'));

        const numberInput = within(customDialog).getByLabelText('Custom max size (MiB)');
        await user.clear(numberInput);
        await user.type(numberInput, '256');
        await user.tab();
        await user.click(within(customDialog).getByRole('button', { name: 'Prune cache' }));

        await waitFor(() => {
            expect(mockedPruneCache).toHaveBeenLastCalledWith({
                max_bytes_override: 256 * 1024 * 1024,
            });
        });
    });

    it('renders empty per-repository cache state and error retry state', async () => {
        const user = userEvent.setup();
        mockedFetchHostStatus
            .mockRejectedValueOnce(new Error('Host API unreachable'))
            .mockResolvedValueOnce(makeHostStatus({ slots: [] }));
        mockedFetchCacheStats
            .mockRejectedValueOnce(new Error('Cache DB locked'))
            .mockResolvedValueOnce(makeCacheStats({ by_repository: [], total_bytes: 0, committed_entries: 0 }));

        renderHostPage();

        // Initial error alerts
        expect(await screen.findByText('Host telemetry unavailable')).toBeTruthy();
        expect(screen.getByText('Host API unreachable')).toBeTruthy();
        expect(screen.getByText('Cache statistics unavailable')).toBeTruthy();
        expect(screen.getByText('Cache DB locked')).toBeTruthy();

        // Retry recovers and shows empty repository breakdown
        const retryButtons = screen.getAllByRole('button', { name: 'Retry' });
        await user.click(retryButtons[0]!);

        expect(await screen.findByText('mac-studio-nvme')).toBeTruthy();
        expect(await screen.findByText('No cached repository entries yet')).toBeTruthy();
    });
});
