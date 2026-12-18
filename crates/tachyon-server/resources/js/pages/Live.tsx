import { Head, usePage } from '@inertiajs/react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { type CommandAction, useCommandActions } from '@/components/CommandPalette';
import {
    type BoardFilter,
    HostTelemetryStrip,
    isRunActive,
    LogInspector,
    type LogInspectorHandle,
    RunBoard,
    type RunBoardHandle,
    runSelectionKey,
} from '@/components/live';
import {
    Drawer,
    DrawerBackdrop,
    DrawerContent,
    DrawerTitle,
    Resizable,
    ResizableHandle,
    ResizablePanel,
} from '@/components/ui';
import { fetchHostStatus, fetchRuns } from '@/lib/api';
import { useGlobalShortcuts } from '@/lib/keyboard';
import type { HostRunnerSlot, HostStatusResponse, RunResponse, SharedPageProps } from '@/types';

const WIDE_VIEWPORT_QUERY = '(min-width: 1180px)';
const ACTIVE_POLL_INTERVAL_MS = 2000;
const IDLE_POLL_INTERVAL_MS = 5000;

function useIsWideViewport(): boolean {
    const [isWide, setIsWide] = useState<boolean>(() => {
        if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
            return true;
        }
        return window.matchMedia(WIDE_VIEWPORT_QUERY).matches;
    });

    useEffect(() => {
        if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
            return;
        }
        const mql = window.matchMedia(WIDE_VIEWPORT_QUERY);
        const onChange = (event: MediaQueryListEvent) => setIsWide(event.matches);
        setIsWide(mql.matches);
        mql.addEventListener('change', onChange);
        return () => mql.removeEventListener('change', onChange);
    }, []);

    return isWide;
}

export default function Live() {
    const { nodeStatus } = usePage<SharedPageProps>().props;
    const isWide = useIsWideViewport();

    const [hostStatus, setHostStatus] = useState<HostStatusResponse | null>(null);
    const [hostLoading, setHostLoading] = useState(true);
    const [hostError, setHostError] = useState<string | null>(null);

    const [runs, setRuns] = useState<RunResponse[]>([]);
    const [runsLoading, setRunsLoading] = useState(true);
    const [runsError, setRunsError] = useState<string | null>(null);

    const [filter, setFilter] = useState<BoardFilter>('all');
    const [searchQuery, setSearchQuery] = useState('');
    const [selectedRunKey, setSelectedRunKey] = useState<string | null>(null);
    const [preferredJobId, setPreferredJobId] = useState<number | null>(null);
    const [drawerOpen, setDrawerOpen] = useState(false);
    const [nowMs, setNowMs] = useState(() => Date.now());

    const boardSearchRef = useRef<HTMLInputElement | null>(null);
    const boardRef = useRef<RunBoardHandle | null>(null);
    const inspectorRef = useRef<LogInspectorHandle | null>(null);

    const loadBoard = useCallback(async (signal?: AbortSignal) => {
        const [hostResult, runsResult] = await Promise.allSettled([
            fetchHostStatus(signal),
            fetchRuns({ limit: 50, signal }),
        ]);

        if (signal?.aborted) {
            return;
        }

        if (hostResult.status === 'fulfilled') {
            setHostStatus(hostResult.value);
            setHostError(null);
        } else {
            setHostError(hostResult.reason instanceof Error ? hostResult.reason.message : 'Host telemetry unavailable');
        }
        setHostLoading(false);

        if (runsResult.status === 'fulfilled') {
            const nextRuns = runsResult.value.runs;
            setRuns(nextRuns);
            setRunsError(null);
            setSelectedRunKey((prev) => {
                if (prev && nextRuns.some((run) => runSelectionKey(run) === prev)) {
                    return prev;
                }
                const firstActive = nextRuns.find(isRunActive);
                const fallback = firstActive ?? nextRuns[0];
                return fallback ? runSelectionKey(fallback) : null;
            });
        } else {
            setRunsError(runsResult.reason instanceof Error ? runsResult.reason.message : 'Failed to load runs');
        }
        setRunsLoading(false);
    }, []);

    const hasActiveWork = useMemo(
        () =>
            runs.some(isRunActive) ||
            (hostStatus?.utilization.slots_busy ?? 0) > 0 ||
            (hostStatus?.saturation.queued_jobs ?? 0) > 0,
        [runs, hostStatus],
    );

    useEffect(() => {
        const controller = new AbortController();
        void loadBoard(controller.signal);
        return () => controller.abort();
    }, [loadBoard]);

    useEffect(() => {
        const intervalMs = hasActiveWork ? ACTIVE_POLL_INTERVAL_MS : IDLE_POLL_INTERVAL_MS;
        let pollController: AbortController | null = null;
        const timer = window.setInterval(() => {
            if (typeof document !== 'undefined' && document.hidden) {
                return;
            }
            pollController?.abort();
            pollController = new AbortController();
            void loadBoard(pollController.signal);
        }, intervalMs);
        return () => {
            window.clearInterval(timer);
            pollController?.abort();
        };
    }, [hasActiveWork, loadBoard]);

    useEffect(() => {
        if (!hasActiveWork) return;
        const timer = window.setInterval(() => {
            setNowMs(Date.now());
        }, 1000);
        return () => window.clearInterval(timer);
    }, [hasActiveWork]);

    const selectedRun = useMemo(
        () => runs.find((run) => runSelectionKey(run) === selectedRunKey) ?? null,
        [runs, selectedRunKey],
    );

    const handleSelectRun = useCallback((run: RunResponse) => {
        setSelectedRunKey(runSelectionKey(run));
        setPreferredJobId(null);
    }, []);

    const handleClickRun = useCallback(
        (run: RunResponse) => {
            setSelectedRunKey(runSelectionKey(run));
            setPreferredJobId(null);
            if (!isWide) {
                setDrawerOpen(true);
            }
        },
        [isWide],
    );

    const handleInspectRun = useCallback(
        (run: RunResponse) => {
            setSelectedRunKey(runSelectionKey(run));
            setPreferredJobId(null);
            if (isWide) {
                queueMicrotask(() => inspectorRef.current?.focusSearch());
            } else {
                setDrawerOpen(true);
            }
        },
        [isWide],
    );

    const handleReturnFocusToBoard = useCallback(() => {
        boardRef.current?.focusSelected();
    }, []);

    const handleSelectSlot = useCallback(
        (slot: HostRunnerSlot) => {
            if (!slot.run_id) return;
            const match = runs.find((run) => run.run_id === slot.run_id);
            if (match) {
                setSelectedRunKey(runSelectionKey(match));
                setPreferredJobId(slot.job_id ?? null);
                if (!isWide) {
                    setDrawerOpen(true);
                }
            }
        },
        [runs, isWide],
    );

    const handleRefresh = useCallback(() => {
        setNowMs(Date.now());
        void loadBoard();
    }, [loadBoard]);

    useGlobalShortcuts([
        {
            key: 'j',
            handler: (event) => {
                if (event.target instanceof HTMLElement && event.target.closest('[data-run-row]')) {
                    return;
                }
                boardRef.current?.stepSelection(1);
            },
        },
        {
            key: 'k',
            handler: (event) => {
                if (event.target instanceof HTMLElement && event.target.closest('[data-run-row]')) {
                    return;
                }
                boardRef.current?.stepSelection(-1);
            },
        },
        {
            key: 'f',
            handler: () => {
                inspectorRef.current?.jumpToFailure();
            },
        },
        {
            key: '/',
            handler: () => {
                if (!isWide && drawerOpen) {
                    inspectorRef.current?.focusSearch();
                } else {
                    boardSearchRef.current?.focus();
                }
            },
        },
    ]);

    const commandActions = useMemo<CommandAction[]>(
        () => [
            {
                id: 'live:refresh',
                label: 'Refresh Live Run Board',
                group: 'Live Board',
                keywords: ['refresh', 'reload', 'poll', 'sync'],
                run: handleRefresh,
            },
            {
                id: 'live:jump-failure',
                label: 'Jump to first failure in logs',
                group: 'Live Board',
                keywords: ['failure', 'error', 'jump', 'stderr', 'step'],
                shortcut: 'f',
                run: () => inspectorRef.current?.jumpToFailure(),
            },
            {
                id: 'live:toggle-tail',
                label: 'Toggle live log tail lock',
                group: 'Live Board',
                keywords: ['tail', 'scroll', 'follow', 'logs'],
                run: () => inspectorRef.current?.toggleTailLock(),
            },
            {
                id: 'live:filter-failed',
                label: 'Filter board to failed runs',
                group: 'Live Board',
                keywords: ['filter', 'failed', 'errors'],
                run: () => setFilter('failed'),
            },
            {
                id: 'live:filter-active',
                label: 'Filter board to active runs',
                group: 'Live Board',
                keywords: ['filter', 'active', 'running', 'queued'],
                run: () => setFilter('active'),
            },
        ],
        [handleRefresh],
    );

    useCommandActions(commandActions);

    const boardNode = (
        <RunBoard
            runs={runs}
            selectedRunKey={selectedRunKey}
            filter={filter}
            onFilterChange={setFilter}
            searchQuery={searchQuery}
            onSearchQueryChange={setSearchQuery}
            searchInputRef={boardSearchRef}
            boardRef={boardRef}
            loading={runsLoading}
            error={runsError}
            onRetry={handleRefresh}
            onSelectRun={handleSelectRun}
            onClickRun={handleClickRun}
            onInspectRun={handleInspectRun}
            nowMs={nowMs}
        />
    );

    return (
        <>
            <Head title="Live — Tachyon" />
            <div className="flex h-[calc(100dvh-44px)] min-h-0 flex-col overflow-hidden">
                <HostTelemetryStrip
                    hostStatus={hostStatus}
                    fallbackNodeStatus={nodeStatus.status}
                    fallbackSlotsBusy={nodeStatus.slots_busy}
                    fallbackSlotsTotal={nodeStatus.slots_total}
                    loading={hostLoading}
                    error={hostError}
                    nowMs={nowMs}
                    onSelectSlot={handleSelectSlot}
                />

                {isWide ? (
                    <div className="min-h-0 flex-1 overflow-hidden">
                        <Resizable orientation="horizontal">
                            <ResizablePanel defaultSize={44} minSize={28}>
                                {boardNode}
                            </ResizablePanel>
                            <ResizableHandle
                                aria-label="Resize run board and log inspector"
                                className="z-10 -mx-[3px]"
                            />
                            <ResizablePanel defaultSize={56} minSize={28}>
                                <LogInspector
                                    run={selectedRun}
                                    preferredJobId={preferredJobId}
                                    inspectorRef={inspectorRef}
                                    onMutated={handleRefresh}
                                    onReturnFocusToBoard={handleReturnFocusToBoard}
                                />
                            </ResizablePanel>
                        </Resizable>
                    </div>
                ) : (
                    <div className="min-h-0 flex-1 overflow-hidden">
                        {boardNode}
                        <Drawer side="right" open={drawerOpen} onOpenChange={setDrawerOpen}>
                            <DrawerBackdrop />
                            <DrawerContent className="p-0">
                                <DrawerTitle className="sr-only">Streaming log inspector</DrawerTitle>
                                <LogInspector
                                    run={selectedRun}
                                    preferredJobId={preferredJobId}
                                    inspectorRef={inspectorRef}
                                    onMutated={handleRefresh}
                                    onCloseDrawer={() => setDrawerOpen(false)}
                                />
                            </DrawerContent>
                        </Drawer>
                    </div>
                )}
            </div>
        </>
    );
}
