import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { AnchorHTMLAttributes, ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vite-plus/test';

import { CommandPaletteProvider } from '@/components/CommandPalette';
import { OverlayHost } from '@/components/ui';
import Runs from '@/pages/Runs';
import type {
    CacheStatsResponse,
    JobLogsResponse,
    RepositoryResponse,
    RunListResponse,
    RunLookupResponse,
    RunResponse,
    SharedPageProps,
} from '@/types';

const mockPage = vi.hoisted(() => ({
    url: '/runs',
    props: {
        name: 'Tachyon',
        status: null,
        tailscaleUser: { login: 'alice@tailnet.ts.net', bypassed: false },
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

vi.mock('@inertiajs/react', () => ({
    Head: () => null,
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
    router: { visit: vi.fn() },
}));

class MockEventSource {
    static instances: MockEventSource[] = [];
    readonly url: string;
    onopen: ((event: Event) => void) | null = null;
    onerror: ((event: Event) => void) | null = null;
    closed = false;

    constructor(url: string) {
        this.url = url;
        MockEventSource.instances.push(this);
    }

    addEventListener() {}
    removeEventListener() {}
    close() {
        this.closed = true;
    }
}

const SAMPLE_REPOS: RepositoryResponse[] = [
    {
        id: 1,
        github_repo_id: 1001,
        github_installation_id: 2001,
        owner: 'acme',
        name: 'tachyon-api',
        full_name: 'acme/tachyon-api',
        default_branch: 'main',
        is_private: true,
        enabled: true,
        docker_enabled: true,
        timeout_seconds: 1800,
        max_concurrency: 2,
        labels: ['self-hosted', 'tachyon'],
        extra_env_keys: [],
        created_at: '2026-01-01T00:00:00Z',
        updated_at: '2026-01-01T00:00:00Z',
    },
    {
        id: 2,
        github_repo_id: 1002,
        github_installation_id: 2001,
        owner: 'acme',
        name: 'tachyon-web',
        full_name: 'acme/tachyon-web',
        default_branch: 'main',
        is_private: false,
        enabled: true,
        docker_enabled: false,
        timeout_seconds: 900,
        max_concurrency: 2,
        labels: ['self-hosted'],
        extra_env_keys: [],
        created_at: '2026-01-01T00:00:00Z',
        updated_at: '2026-01-01T00:00:00Z',
    },
];

const SAMPLE_CACHE_STATS: CacheStatsResponse = {
    total_bytes: 512_000_000,
    max_bytes: 2_000_000_000,
    target_bytes: 1_500_000_000,
    pending_entries: 0,
    committed_entries: 12,
    evicted_entries: 2,
    total_hits: 42,
    by_repository: [
        {
            repository_id: 1,
            repository: 'acme/tachyon-api',
            committed_bytes: 400_000_000,
            committed_entries: 9,
            pending_entries: 0,
            total_hits: 42,
        },
        {
            repository_id: 2,
            repository: 'acme/tachyon-web',
            committed_bytes: 112_000_000,
            committed_entries: 3,
            pending_entries: 0,
            total_hits: 0,
        },
    ],
};

// Completed durations: 30s, 60s, 180s -> P50 = 60s (1m 00s), P95 = 180s (3m 00s), Success rate = 2/3 (67%)
const SAMPLE_RUNS_PAGE_1: RunResponse[] = [
    {
        run_id: 9001,
        run_attempt: 1,
        repository_id: 1,
        repository: 'acme/tachyon-api',
        workflow_name: 'Rust CI',
        head_sha: 'a1b2c3d4e5f67890',
        head_branch: 'main',
        status: 'completed',
        conclusion: 'success',
        jobs: { total: 3, queued: 0, in_progress: 0, succeeded: 3, failed: 0, cancelled: 0, skipped: 0 },
        queued_at: '2026-12-18T02:00:00Z',
        started_at: '2026-12-18T02:00:05Z',
        completed_at: '2026-12-18T02:00:35Z', // 30s
    },
    {
        run_id: 9002,
        run_attempt: 1,
        repository_id: 2,
        repository: 'acme/tachyon-web',
        workflow_name: 'Web Build',
        head_sha: '1122334455667788',
        head_branch: 'feat/runs-ui',
        status: 'completed',
        conclusion: 'failure',
        jobs: { total: 2, queued: 0, in_progress: 0, succeeded: 1, failed: 1, cancelled: 0, skipped: 0 },
        queued_at: '2026-12-18T01:50:00Z',
        started_at: '2026-12-18T01:50:00Z',
        completed_at: '2026-12-18T01:53:00Z', // 180s (3m 00s)
    },
    {
        run_id: 9003,
        run_attempt: 2,
        repository_id: 1,
        repository: 'acme/tachyon-api',
        workflow_name: 'Clippy & Deny',
        head_sha: 'ffeeddccbbaa9988',
        head_branch: 'main',
        status: 'completed',
        conclusion: 'success',
        jobs: { total: 1, queued: 0, in_progress: 0, succeeded: 1, failed: 0, cancelled: 0, skipped: 0 },
        queued_at: '2026-12-18T01:40:00Z',
        started_at: '2026-12-18T01:40:00Z',
        completed_at: '2026-12-18T01:41:00Z', // 60s (1m 00s)
    },
    {
        run_id: 9004,
        run_attempt: 1,
        repository_id: 2,
        repository: 'acme/tachyon-web',
        workflow_name: 'E2E Suite',
        head_sha: '9988776655443322',
        head_branch: 'release/v2',
        status: 'in_progress',
        jobs: { total: 2, queued: 0, in_progress: 1, succeeded: 1, failed: 0, cancelled: 0, skipped: 0 },
        queued_at: '2026-12-18T02:10:00Z',
        started_at: '2026-12-18T02:10:05Z',
    },
];

const SAMPLE_RUNS_PAGE_2: RunResponse[] = [
    {
        run_id: 8999,
        run_attempt: 1,
        repository_id: 1,
        repository: 'acme/tachyon-api',
        workflow_name: 'Nightly Bench',
        head_sha: 'deadbeef00112233',
        head_branch: 'main',
        status: 'completed',
        conclusion: 'cancelled',
        jobs: { total: 1, queued: 0, in_progress: 0, succeeded: 0, failed: 0, cancelled: 1, skipped: 0 },
        queued_at: '2026-12-18T01:00:00Z',
        started_at: '2026-12-18T01:00:00Z',
        completed_at: '2026-12-18T01:00:45Z', // 45s
    },
];

const SAMPLE_RUN_LOOKUP: RunLookupResponse = {
    run: SAMPLE_RUNS_PAGE_1[0],
    jobs: [
        {
            id: 501,
            github_job_id: 7001,
            name: 'cargo-test',
            status: 'completed',
            conclusion: 'success',
            labels: ['self-hosted', 'tachyon'],
            started_at: '2026-12-18T02:00:05Z',
            completed_at: '2026-12-18T02:00:35Z',
            duration_ms: 30_000,
            failed_steps: [],
        },
    ],
};

const SAMPLE_JOB_LOGS: JobLogsResponse = {
    job_id: 501,
    total_lines: 1,
    truncated: false,
    steps: [
        {
            step_number: 1,
            step_name: 'Run tests',
            status: 'completed',
            first_seq: 1,
            last_seq: 1,
            line_count: 1,
        },
    ],
    lines: [
        {
            seq: 1,
            timestamp: '2026-12-18T02:00:10Z',
            source: 'container_stdout',
            step_number: 1,
            step_name: 'Run tests',
            line: 'test result: ok. 42 passed; 0 failed',
        },
    ],
};

function jsonResponse(payload: unknown, status = 200): Response {
    return new Response(JSON.stringify(payload), {
        status,
        headers: { 'Content-Type': 'application/json' },
    });
}

function renderRunsPage() {
    return render(
        <CommandPaletteProvider>
            <OverlayHost />
            <Runs />
        </CommandPaletteProvider>,
    );
}

describe('Runs page (/runs)', () => {
    let fetchMock: ReturnType<typeof vi.fn>;

    beforeEach(() => {
        MockEventSource.instances = [];
        vi.stubGlobal('EventSource', MockEventSource);

        fetchMock = vi.fn(async (input: RequestInfo | URL) => {
            const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
            const parsed = new URL(url, 'http://localhost');

            if (parsed.pathname === '/api/v1/repos') {
                return jsonResponse(SAMPLE_REPOS);
            }
            if (parsed.pathname === '/api/v1/cache') {
                return jsonResponse(SAMPLE_CACHE_STATS);
            }
            if (parsed.pathname === '/api/v1/runs/lookup') {
                return jsonResponse(SAMPLE_RUN_LOOKUP);
            }
            if (parsed.pathname === '/api/v1/jobs/501/logs') {
                return jsonResponse(SAMPLE_JOB_LOGS);
            }
            if (parsed.pathname === '/api/v1/runs') {
                const cursor = parsed.searchParams.get('cursor');
                const repo = parsed.searchParams.get('repo');
                const branch = parsed.searchParams.get('branch');
                const sha = parsed.searchParams.get('sha');

                if (cursor === 'cursor-page-2') {
                    return jsonResponse({ runs: SAMPLE_RUNS_PAGE_2 } satisfies RunListResponse);
                }

                let runs = SAMPLE_RUNS_PAGE_1;
                if (repo) {
                    runs = runs.filter((r) => r.repository === repo);
                }
                if (branch) {
                    runs = runs.filter((r) => r.head_branch?.includes(branch));
                }
                if (sha) {
                    runs = runs.filter((r) => r.head_sha?.includes(sha));
                }

                const payload: RunListResponse = {
                    runs,
                    next_cursor: !repo && !branch && !sha ? 'cursor-page-2' : undefined,
                };
                return jsonResponse(payload);
            }

            return jsonResponse({ message: `Unhandled URL ${url}` }, 404);
        });

        vi.stubGlobal('fetch', fetchMock);
    });

    afterEach(() => {
        vi.unstubAllGlobals();
    });

    it('renders runs, computes P50/P95 speed analytics, trend chart, and cache hit badges', async () => {
        const { container } = renderRunsPage();

        expect(await screen.findByText('Rust CI')).toBeTruthy();
        expect(screen.getByText('Web Build')).toBeTruthy();
        expect(screen.getByText('Clippy & Deny')).toBeTruthy();
        expect(screen.getByText('E2E Suite')).toBeTruthy();

        // Analytics strip figures
        expect(container.querySelector('[data-metric="p50"]')?.textContent).toBe('1m 00s');
        expect(container.querySelector('[data-metric="p95"]')?.textContent).toBe('3m 00s');
        expect(container.querySelector('[data-metric="success-rate"]')?.textContent).toBe('67%');
        expect(container.querySelector('[data-metric="completed-count"]')?.textContent).toBe('3');

        // Duration trend SVG chart has 3 completed bars + P50 reference line
        const chartBars = container.querySelectorAll('[data-trend-bar]');
        expect(chartBars.length).toBe(3);
        expect(container.querySelector('[data-p50-line]')).toBeTruthy();

        // Speed badge & cache hit badge (acme/tachyon-api has 42 hits; acme/tachyon-web has 0)
        const rustRow = container.querySelector('[data-run-row="1:9001:1"]') as HTMLElement;
        expect(rustRow).toBeTruthy();
        expect(within(rustRow).getByText('≤ P50')).toBeTruthy();
        expect(within(rustRow).getByText('cache · 42')).toBeTruthy();

        const webRow = container.querySelector('[data-run-row="2:9002:1"]') as HTMLElement;
        expect(webRow).toBeTruthy();
        expect(within(webRow).getByText('1 failed')).toBeTruthy();
        expect(within(webRow).queryByText(/cache ·/)).toBeNull();
    });

    it('filters by repository, branch, status, and conclusion, and resets filters', async () => {
        const user = userEvent.setup();
        renderRunsPage();

        expect(await screen.findByText('Rust CI')).toBeTruthy();

        // Server-side Repository filter via Select
        const repoTrigger = screen.getByRole('combobox', { name: 'Repository' });
        await user.click(repoTrigger);
        await user.click(await screen.findByRole('option', { name: 'acme/tachyon-api' }));

        await waitFor(() => {
            expect(screen.queryByText('Web Build')).toBeNull();
        });
        expect(screen.getByText('Rust CI')).toBeTruthy();
        expect(fetchMock).toHaveBeenCalledWith(
            expect.stringContaining('/api/v1/runs?repo=acme%2Ftachyon-api'),
            expect.anything(),
        );

        // Reset button clears repo filter
        const resetBtn = screen.getByRole('button', { name: 'Reset' });
        await user.click(resetBtn);
        expect(await screen.findByText('Web Build')).toBeTruthy();

        // Server-side Branch filter
        const branchInput = screen.getByLabelText('Branch');
        await user.type(branchInput, 'feat/runs-ui');

        await waitFor(() => {
            expect(screen.queryByText('Rust CI')).toBeNull();
        });
        expect(screen.getByText('Web Build')).toBeTruthy();

        await user.click(screen.getByRole('button', { name: 'Reset' }));
        expect(await screen.findByText('Rust CI')).toBeTruthy();

        // Client-side Status filter via SegmentedControl
        await user.click(screen.getByRole('radio', { name: 'Running' }));
        expect(screen.getByText('E2E Suite')).toBeTruthy();
        expect(screen.queryByText('Rust CI')).toBeNull();

        await user.click(screen.getByRole('radio', { name: 'All' }));
        expect(screen.getByText('Rust CI')).toBeTruthy();

        // Client-side Conclusion filter via Select
        const conclusionTrigger = screen.getByRole('combobox', { name: 'Conclusion' });
        await user.click(conclusionTrigger);
        await user.click(await screen.findByRole('option', { name: 'Failure' }));

        expect(screen.getByText('Web Build')).toBeTruthy();
        expect(screen.queryByText('Rust CI')).toBeNull();
    });

    it('loads additional runs via next_cursor when clicking Load more', async () => {
        const user = userEvent.setup();
        renderRunsPage();

        expect(await screen.findByText('Rust CI')).toBeTruthy();
        const loadMoreBtn = screen.getByRole('button', { name: 'Load more' });
        await user.click(loadMoreBtn);

        expect(await screen.findByText('Nightly Bench')).toBeTruthy();
        expect(fetchMock).toHaveBeenCalledWith(expect.stringContaining('cursor=cursor-page-2'), expect.anything());
        // Second page has no next_cursor, so Load more disappears
        expect(screen.queryByRole('button', { name: 'Load more' })).toBeNull();
    });

    it('opens the Log Inspector drawer on row click and on keyboard Enter', async () => {
        const user = userEvent.setup();
        const { container } = renderRunsPage();

        expect(await screen.findByText('Rust CI')).toBeTruthy();

        // Click row opens drawer and loads logs
        const firstRow = container.querySelector('[data-run-row="1:9001:1"]') as HTMLElement;
        await user.click(firstRow);

        expect(await screen.findByText('test result: ok. 42 passed; 0 failed')).toBeTruthy();

        // Escape closes drawer
        await user.keyboard('{Escape}');
        await waitFor(() => {
            expect(screen.queryByText('test result: ok. 42 passed; 0 failed')).toBeNull();
        });

        // Keyboard roving focus + Enter opens drawer
        firstRow.focus();
        await user.keyboard('{Enter}');
        expect(await screen.findByText('test result: ok. 42 passed; 0 failed')).toBeTruthy();

        await user.keyboard('{Escape}');
        await waitFor(() => {
            expect(screen.queryByText('test result: ok. 42 passed; 0 failed')).toBeNull();
        });

        // '/' focuses the Branch input
        await user.keyboard('/');
        expect(document.activeElement).toBe(screen.getByLabelText('Branch'));
    });

    it('renders error state with Retry recovery and empty state', async () => {
        const user = userEvent.setup();
        let shouldFail = true;

        fetchMock.mockImplementation(async (input: RequestInfo | URL) => {
            const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
            const parsed = new URL(url, 'http://localhost');

            if (parsed.pathname === '/api/v1/repos') {
                return jsonResponse(SAMPLE_REPOS);
            }
            if (parsed.pathname === '/api/v1/cache') {
                return jsonResponse(SAMPLE_CACHE_STATS);
            }
            if (parsed.pathname === '/api/v1/runs') {
                if (shouldFail) {
                    return jsonResponse({ message: 'Database temporarily unavailable' }, 503);
                }
                return jsonResponse({ runs: [] } satisfies RunListResponse);
            }
            return jsonResponse({}, 404);
        });

        renderRunsPage();

        expect(await screen.findByText('Unable to load workflow runs')).toBeTruthy();
        expect(screen.getByText('Database temporarily unavailable')).toBeTruthy();

        shouldFail = false;
        await user.click(screen.getByRole('button', { name: 'Retry' }));

        expect(await screen.findByText('No workflow runs yet')).toBeTruthy();
        expect(screen.getByText('No completed runs with duration data to plot.')).toBeTruthy();
    });
});
