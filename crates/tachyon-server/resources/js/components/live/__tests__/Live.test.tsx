import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { AnchorHTMLAttributes, ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vite-plus/test';

import { CommandPaletteProvider } from '@/components/CommandPalette';
import { OverlayHost } from '@/components/ui';
import Live from '@/pages/Live';
import type {
    HostStatusResponse,
    JobCancelResponse,
    JobLogLine,
    JobLogsResponse,
    JobLogStreamComplete,
    RunListResponse,
    RunLookupResponse,
    RunRerunResponse,
    SharedPageProps,
} from '@/types';

const mockPage = vi.hoisted(() => ({
    url: '/',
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
            slots_busy: 3,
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
    private listeners = new Map<string, Array<(event: MessageEvent<string>) => void>>();

    constructor(url: string) {
        this.url = url;
        MockEventSource.instances.push(this);
    }

    addEventListener(type: string, listener: (event: MessageEvent<string>) => void) {
        const list = this.listeners.get(type) ?? [];
        list.push(listener);
        this.listeners.set(type, list);
    }

    removeEventListener(type: string, listener: (event: MessageEvent<string>) => void) {
        const list = this.listeners.get(type) ?? [];
        this.listeners.set(
            type,
            list.filter((fn) => fn !== listener),
        );
    }

    emit(type: string, payload: unknown) {
        const event = new MessageEvent(type, { data: JSON.stringify(payload) });
        for (const fn of this.listeners.get(type) ?? []) {
            fn(event);
        }
    }

    close() {
        this.closed = true;
    }
}

const SAMPLE_HOST_STATUS: HostStatusResponse = {
    node: {
        id: 1,
        node_key: 'local',
        name: 'mac-studio',
        hostname: 'mac-studio.tailnet.ts.net',
        status: 'online',
        os: 'macos',
        arch: 'aarch64',
        cpu_cores: 16,
        total_memory_bytes: 68_719_476_736,
        max_slots: 4,
        labels: ['self-hosted', 'tachyon'],
    },
    utilization: {
        cpu_percent: 42.5,
        memory_percent: 74.0,
        memory_used_bytes: 50_852_412_784,
        memory_total_bytes: 68_719_476_736,
        disk_percent: 88.2,
        disk_used_bytes: 882_000_000_000,
        disk_total_bytes: 1_000_000_000_000,
        slots_busy: 3,
        slots_total: 4,
        slot_percent: 75.0,
    },
    saturation: {
        queued_jobs: 2,
        in_progress_jobs: 1,
    },
    cache: {
        hits: 82,
        misses: 18,
        hit_ratio: 0.82,
    },
    slots: [
        {
            id: 1,
            slot_index: 0,
            name: 'slot-0',
            state: 'running',
            job_id: 101,
            run_id: 5001,
            repository: 'acme/tachyon-api',
            job_name: 'cargo-test',
            started_at: new Date(Date.now() - 45_000).toISOString(),
        },
        {
            id: 2,
            slot_index: 1,
            name: 'slot-1',
            state: 'provisioning',
            job_id: 102,
            run_id: 5002,
            repository: 'acme/tachyon-web',
            job_name: 'vitest',
            started_at: new Date(Date.now() - 5_000).toISOString(),
        },
        {
            id: 3,
            slot_index: 2,
            name: 'slot-2',
            state: 'cleaning',
            started_at: new Date(Date.now() - 2_000).toISOString(),
        },
        {
            id: 4,
            slot_index: 3,
            name: 'slot-3',
            state: 'idle',
        },
    ],
};

const SAMPLE_RUNS: RunListResponse = {
    runs: [
        {
            run_id: 5001,
            run_attempt: 1,
            repository_id: 10,
            repository: 'acme/tachyon-api',
            workflow_name: 'CI Rust Workspace',
            head_sha: 'abcdef1234567890abcdef1234567890abcdef12',
            head_branch: 'feat/live-board',
            status: 'in_progress',
            jobs: {
                total: 2,
                queued: 0,
                in_progress: 1,
                succeeded: 0,
                failed: 1,
                cancelled: 0,
                skipped: 0,
            },
            started_at: new Date(Date.now() - 45_000).toISOString(),
        },
        {
            run_id: 5002,
            run_attempt: 1,
            repository_id: 11,
            repository: 'acme/tachyon-web',
            workflow_name: 'Frontend Checks',
            head_sha: '1122334455667788990011223344556677889900',
            head_branch: 'main',
            status: 'completed',
            conclusion: 'success',
            jobs: {
                total: 1,
                queued: 0,
                in_progress: 0,
                succeeded: 1,
                failed: 0,
                cancelled: 0,
                skipped: 0,
            },
            started_at: new Date(Date.now() - 120_000).toISOString(),
            completed_at: new Date(Date.now() - 90_000).toISOString(),
        },
    ],
};

const SAMPLE_LOOKUP: RunLookupResponse = {
    run: SAMPLE_RUNS.runs[0]!,
    jobs: [
        {
            id: 101,
            github_job_id: 900101,
            name: 'cargo-test',
            status: 'in_progress',
            labels: ['self-hosted', 'tachyon'],
            started_at: new Date(Date.now() - 45_000).toISOString(),
            failed_steps: [
                {
                    number: 2,
                    name: 'Run unit tests',
                    conclusion: 'failure',
                    error_tail: ['assertion failed: left == right'],
                },
            ],
        },
    ],
};

const SAMPLE_LOGS: JobLogsResponse = {
    job_id: 101,
    total_lines: 3,
    truncated: false,
    steps: [
        {
            step_number: 1,
            step_name: 'Checkout',
            status: 'completed',
            line_count: 1,
            first_seq: 1,
            last_seq: 1,
        },
        {
            step_number: 2,
            step_name: 'Run unit tests',
            status: 'failed',
            line_count: 2,
            first_seq: 2,
            last_seq: 3,
        },
    ],
    lines: [
        {
            seq: 1,
            step_number: 1,
            step_name: 'Checkout',
            source: 'system',
            timestamp: '2026-12-18T02:00:01Z',
            line: 'Checked out commit abcdef1',
        },
        {
            seq: 2,
            step_number: 2,
            step_name: 'Run unit tests',
            source: 'container_stdout',
            timestamp: '2026-12-18T02:00:02Z',
            line: 'running 12 tests',
        },
        {
            seq: 3,
            step_number: 2,
            step_name: 'Run unit tests',
            source: 'container_stderr',
            timestamp: '2026-12-18T02:00:03Z',
            line: 'assertion failed: left == right',
        },
    ],
};

function mockMatchMedia(matches: boolean) {
    Object.defineProperty(window, 'matchMedia', {
        writable: true,
        value: vi.fn().mockImplementation((query: string) => ({
            matches,
            media: query,
            onchange: null,
            addEventListener: vi.fn(),
            removeEventListener: vi.fn(),
            addListener: vi.fn(),
            removeListener: vi.fn(),
            dispatchEvent: vi.fn(),
        })),
    });
}

function renderLive() {
    return render(
        <CommandPaletteProvider>
            <Live />
            <OverlayHost />
        </CommandPaletteProvider>,
    );
}

describe('Live Run Board & Streaming Log Inspector', () => {
    const fetchMock = vi.fn();

    beforeEach(() => {
        MockEventSource.instances = [];
        vi.stubGlobal('EventSource', MockEventSource);
        vi.stubGlobal('fetch', fetchMock);
        mockMatchMedia(true);

        fetchMock.mockImplementation(async (input: RequestInfo | URL, init?: RequestInit) => {
            const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
            if (url.startsWith('/api/v1/host/status')) {
                return new Response(JSON.stringify(SAMPLE_HOST_STATUS), { status: 200 });
            }
            if (url.startsWith('/api/v1/runs/lookup')) {
                return new Response(JSON.stringify(SAMPLE_LOOKUP), { status: 200 });
            }
            if (url.startsWith('/api/v1/runs/5001/rerun') && init?.method === 'POST') {
                const payload: RunRerunResponse = {
                    run_id: 5001,
                    run_attempt: 2,
                    failed_only: true,
                    outcome: 'requested',
                };
                return new Response(JSON.stringify(payload), { status: 200 });
            }
            if (url.startsWith('/api/v1/runs')) {
                return new Response(JSON.stringify(SAMPLE_RUNS), { status: 200 });
            }
            if (url.startsWith('/api/v1/jobs/101/logs')) {
                return new Response(JSON.stringify(SAMPLE_LOGS), { status: 200 });
            }
            if (url.startsWith('/api/v1/jobs/101/cancel') && init?.method === 'POST') {
                const payload: JobCancelResponse = {
                    job_id: 101,
                    run_id: 5001,
                    status: 'cancelled',
                    conclusion: 'cancelled',
                    outcome: 'cancelled',
                    upstream_run_cancelled: true,
                    executor_signalled: true,
                };
                return new Response(JSON.stringify(payload), { status: 200 });
            }
            return new Response(JSON.stringify({ code: 'not_found', message: 'not found' }), { status: 404 });
        });
    });

    afterEach(() => {
        vi.unstubAllGlobals();
        vi.restoreAllMocks();
    });

    it('renders telemetry meters, 4-state runner slots, run board, and streams live SSE log lines', async () => {
        const { container } = renderLive();

        await waitFor(() => {
            expect(screen.getByText('43%')).toBeTruthy();
        });
        expect(screen.getByText('74%')).toBeTruthy();
        expect(screen.getByText('88%')).toBeTruthy();
        expect(screen.getByText('82%')).toBeTruthy();
        expect(screen.getByText('2 queued')).toBeTruthy();

        const slotBar = container.querySelector('[data-slot="runner-slot-bar"]');
        expect(slotBar?.querySelector('[data-slot-state="running"]')).toBeTruthy();
        expect(slotBar?.querySelector('[data-slot-state="provisioning"]')).toBeTruthy();
        expect(slotBar?.querySelector('[data-slot-state="cleaning"]')).toBeTruthy();
        expect(slotBar?.querySelector('[data-slot-state="idle"]')).toBeTruthy();

        // Run board shows both runs.
        const board = container.querySelector('[data-slot="run-board"]') as HTMLElement;
        expect(within(board).getByText('CI Rust Workspace')).toBeTruthy();
        expect(within(board).getByText('Frontend Checks')).toBeTruthy();

        // SSE stream connects with last_event_id=3 from initial snapshot.
        await waitFor(() => {
            expect(MockEventSource.instances.length).toBe(1);
        });
        const stream = MockEventSource.instances[0]!;
        expect(stream.url).toBe('/api/v1/jobs/101/logs/stream?last_event_id=3');

        const liveLine: JobLogLine = {
            seq: 4,
            step_number: 2,
            step_name: 'Run unit tests',
            source: 'wiretap',
            timestamp: '2026-12-18T02:00:04Z',
            line: 'streamed live over SSE',
        };

        act(() => {
            stream.emit('log', liveLine);
        });

        await waitFor(() => {
            expect(screen.getByText('LIVE')).toBeTruthy();
        });

        const complete: JobLogStreamComplete = {
            job_id: 101,
            status: 'completed',
            conclusion: 'failure',
            last_seq: 4,
        };
        act(() => {
            stream.emit('complete', complete);
        });

        expect(stream.closed).toBe(true);
    });

    it('supports jump-to-failure (f), Re-run popover, and Cancel AlertDialog mutations', async () => {
        const user = userEvent.setup();
        renderLive();

        await waitFor(() => {
            expect(MockEventSource.instances.length).toBe(1);
        });

        // Jump to failure unlocks tail lock and surfaces the floating resume pill.
        const jumpButton = screen.getByRole('button', { name: 'Jump to failure' }) as HTMLButtonElement;
        expect(jumpButton.disabled).toBe(false);
        await user.click(jumpButton);

        await waitFor(() => {
            expect(screen.getByText(/Resume live tail/)).toBeTruthy();
        });

        // Re-run popover -> Re-run failed jobs.
        await user.click(screen.getByRole('button', { name: 'Re-run workflow options' }));
        await user.click(await screen.findByRole('button', { name: 'Re-run failed jobs' }));

        await waitFor(() => {
            expect(fetchMock).toHaveBeenCalledWith(
                '/api/v1/runs/5001/rerun',
                expect.objectContaining({
                    method: 'POST',
                    body: JSON.stringify({ failed_only: true }),
                }),
            );
        });

        // Cancel AlertDialog -> confirm cancel.
        await user.click(screen.getByRole('button', { name: 'Cancel' }));
        const confirmBtn = await screen.findByRole('button', { name: 'Cancel job' });
        await user.click(confirmBtn);

        await waitFor(() => {
            expect(fetchMock).toHaveBeenCalledWith(
                '/api/v1/jobs/101/cancel',
                expect.objectContaining({ method: 'POST' }),
            );
        });
    });

    it('virtualizes large log streams so DOM stays bounded under 50 rows', async () => {
        const manyLines: JobLogLine[] = Array.from({ length: 1500 }, (_, i) => ({
            seq: i + 1,
            step_number: 1,
            step_name: 'Build',
            source: 'container_stdout',
            timestamp: '2026-12-18T02:00:01Z',
            line: `log line ${i + 1}`,
        }));

        fetchMock.mockImplementation(async (input: RequestInfo | URL) => {
            const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
            if (url.startsWith('/api/v1/host/status')) {
                return new Response(JSON.stringify(SAMPLE_HOST_STATUS), { status: 200 });
            }
            if (url.startsWith('/api/v1/runs/lookup')) {
                return new Response(JSON.stringify(SAMPLE_LOOKUP), { status: 200 });
            }
            if (url.startsWith('/api/v1/runs')) {
                return new Response(JSON.stringify(SAMPLE_RUNS), { status: 200 });
            }
            if (url.startsWith('/api/v1/jobs/101/logs')) {
                const payload: JobLogsResponse = {
                    job_id: 101,
                    total_lines: manyLines.length,
                    truncated: false,
                    steps: [
                        {
                            step_number: 1,
                            step_name: 'Build',
                            status: 'in_progress',
                            line_count: manyLines.length,
                            first_seq: 1,
                            last_seq: manyLines.length,
                        },
                    ],
                    lines: manyLines,
                };
                return new Response(JSON.stringify(payload), { status: 200 });
            }
            return new Response(null, { status: 404 });
        });

        const { container } = renderLive();

        await waitFor(() => {
            expect(container.querySelector('[data-slot="log-viewport"]')).toBeTruthy();
        });

        const renderedRows = container.querySelectorAll('[data-log-seq]');
        expect(renderedRows.length).toBeLessThanOrEqual(50);
    });

    it('opens the Log Inspector inside a right-side Drawer on narrow viewports (< 1180px)', async () => {
        mockMatchMedia(false);
        const user = userEvent.setup();
        renderLive();

        const runRow = await screen.findByText('CI Rust Workspace');
        await user.click(runRow);

        await waitFor(() => {
            expect(screen.getByRole('button', { name: 'Close log inspector' })).toBeTruthy();
        });

        fireEvent.keyDown(document, { key: 'Escape' });
    });

    it('keeps focus on run rows when clicking in split view so j/k and Arrow keys switch runs, and Esc returns focus from log search', async () => {
        const user = userEvent.setup();
        const { container } = renderLive();

        const board = container.querySelector('[data-slot="run-board"]') as HTMLElement;
        const firstRow = (await within(board).findByText('CI Rust Workspace')).closest('button') as HTMLButtonElement;
        const secondRow = within(board).getByText('Frontend Checks').closest('button') as HTMLButtonElement;
        const logSearch = screen.getByRole('searchbox', { name: 'Search log lines' });

        await user.click(firstRow);
        expect(document.activeElement).toBe(firstRow);
        expect(document.activeElement).not.toBe(logSearch);

        await user.keyboard('j');
        await waitFor(() => {
            expect(document.activeElement).toBe(secondRow);
        });
        expect(secondRow.getAttribute('data-selected')).toBe('');

        await user.keyboard('{Enter}');
        await waitFor(() => {
            expect(document.activeElement).toBe(logSearch);
        });

        await user.keyboard('{Escape}');
        await waitFor(() => {
            expect(document.activeElement).toBe(secondRow);
        });
        expect(container.querySelector('[data-slot="log-inspector"]')).toBeTruthy();
    });

    it('updates job tab badges when run transitions from in_progress to completed without remounting', async () => {
        const { LogInspector } = await import('@/components/live/LogInspector');
        let lookupCount = 0;

        const runningRun = SAMPLE_RUNS.runs[0]!;
        const matrixJobs = [
            SAMPLE_LOOKUP.jobs[0]!,
            {
                ...SAMPLE_LOOKUP.jobs[0]!,
                id: 102,
                github_job_id: 9002,
                name: 'test (arm64)',
                status: 'in_progress' as const,
                conclusion: undefined,
            },
        ];
        const initialLookup: RunLookupResponse = {
            run: runningRun,
            jobs: matrixJobs,
        };
        const completedRun = {
            ...runningRun,
            status: 'completed' as const,
            conclusion: 'success' as const,
            completed_at: '2026-12-18T02:02:00Z',
            jobs: { total: 2, queued: 0, in_progress: 0, succeeded: 2, failed: 0, cancelled: 0, skipped: 0 },
        };
        const completedLookup: RunLookupResponse = {
            run: completedRun,
            jobs: matrixJobs.map((job) => ({
                ...job,
                status: 'completed' as const,
                conclusion: 'success' as const,
            })),
        };

        fetchMock.mockImplementation(async (input: RequestInfo | URL) => {
            const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
            if (url.startsWith('/api/v1/runs/lookup')) {
                lookupCount += 1;
                return new Response(JSON.stringify(lookupCount === 1 ? initialLookup : completedLookup), {
                    status: 200,
                });
            }
            if (url.startsWith('/api/v1/jobs/')) {
                return new Response(JSON.stringify(SAMPLE_LOGS), { status: 200 });
            }
            return new Response(JSON.stringify({ code: 'not_found', message: 'not found' }), { status: 404 });
        });

        const { rerender } = render(<LogInspector run={runningRun} />);

        const tablist = await screen.findByRole('tablist', { name: 'Jobs in workflow run' });
        await waitFor(() => {
            const tabs = within(tablist).getAllByRole('tab');
            expect(tabs.length).toBe(2);
            expect(within(tabs[0]!).getByLabelText('In Progress')).toBeTruthy();
        });

        rerender(<LogInspector run={completedRun} />);

        await waitFor(() => {
            expect(lookupCount).toBeGreaterThanOrEqual(2);
            const tabs = within(tablist).getAllByRole('tab');
            expect(within(tabs[0]!).getByLabelText('Success')).toBeTruthy();
            expect(within(tabs[1]!).getByLabelText('Success')).toBeTruthy();
        });
    });
});
