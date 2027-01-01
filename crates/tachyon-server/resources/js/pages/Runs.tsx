import { Head, usePage } from '@inertiajs/react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { type CommandAction, useCommandActions } from '@/components/CommandPalette';
import { LogInspector, type LogInspectorHandle, runSelectionKey } from '@/components/live';
import { DurationTrendChart } from '@/components/runs';
import { MonoChip, StatusBadge } from '@/components/tachyon';
import {
    Button,
    Drawer,
    DrawerBackdrop,
    DrawerContent,
    DrawerTitle,
    Field,
    FieldLabel,
    Input,
    Kbd,
    SegmentedControl,
    SegmentedControlIndicator,
    SegmentedControlItem,
    Select,
    SelectContent,
    SelectItem,
    SelectTrigger,
    SelectValue,
} from '@/components/ui';
import { fetchCacheStats, fetchRepositories, fetchRuns } from '@/lib/api';
import { cn } from '@/lib/cn';
import {
    computeDurationMs,
    computePercentile,
    formatDurationMs,
    formatElapsed,
    formatPercent,
    formatRelativeTime,
    shortSha,
} from '@/lib/format';
import { useGlobalShortcuts, useRovingFocus } from '@/lib/keyboard';
import type {
    CacheStatsResponse,
    JobConclusion,
    RepositoryResponse,
    RunResponse,
    RunStatus,
    SharedPageProps,
} from '@/types';

type StatusFilter = 'all' | RunStatus;
type ConclusionFilter = 'all' | 'success' | 'failure' | 'cancelled' | 'timed_out';

const PAGE_LIMIT = 50;
const FILTER_DEBOUNCE_MS = 250;

const CONCLUSION_OPTIONS: ReadonlyArray<{ value: ConclusionFilter; label: string }> = [
    { value: 'all', label: 'All conclusions' },
    { value: 'success', label: 'Success' },
    { value: 'failure', label: 'Failure' },
    { value: 'cancelled', label: 'Cancelled' },
    { value: 'timed_out', label: 'Timed Out' },
];

function ChevronDownIcon() {
    return (
        <svg
            aria-hidden="true"
            viewBox="0 0 16 16"
            className="h-3.5 w-3.5 shrink-0 text-ink-faint"
            fill="none"
            stroke="currentColor"
            strokeWidth={1.6}
            strokeLinecap="round"
            strokeLinejoin="round"
        >
            <path d="M4.5 6.5 8 10l3.5-3.5" />
        </svg>
    );
}

function RefreshIcon({ spinning }: { spinning: boolean }) {
    return (
        <svg
            aria-hidden="true"
            viewBox="0 0 16 16"
            className={cn('h-3.5 w-3.5 shrink-0', spinning && 'animate-spin motion-reduce:animate-none')}
            fill="none"
            stroke="currentColor"
            strokeWidth={1.6}
            strokeLinecap="round"
            strokeLinejoin="round"
        >
            <path d="M13.5 8a5.5 5.5 0 1 1-1.45-3.73" />
            <path d="M13.5 2.75v2.5h-2.5" />
        </svg>
    );
}

function mergeUniqueRuns(existing: RunResponse[], incoming: RunResponse[]): RunResponse[] {
    const seen = new Set(existing.map((run) => runSelectionKey(run)));
    const merged = [...existing];
    for (const run of incoming) {
        const key = runSelectionKey(run);
        if (!seen.has(key)) {
            seen.add(key);
            merged.push(run);
        }
    }
    return merged;
}

export default function Runs() {
    const { nodeStatus } = usePage<SharedPageProps>().props;

    // Server-side filters
    const [repoFilter, setRepoFilter] = useState<string>('all');
    const [branchFilter, setBranchFilter] = useState<string>('');
    const [shaFilter, setShaFilter] = useState<string>('');

    // Client-side filters
    const [statusFilter, setStatusFilter] = useState<StatusFilter>('all');
    const [conclusionFilter, setConclusionFilter] = useState<ConclusionFilter>('all');

    // Data state
    const [runs, setRuns] = useState<RunResponse[]>([]);
    const [nextCursor, setNextCursor] = useState<string | undefined>(undefined);
    const [loading, setLoading] = useState<boolean>(true);
    const [loadingMore, setLoadingMore] = useState<boolean>(false);
    const [error, setError] = useState<string | null>(null);

    const [repositories, setRepositories] = useState<RepositoryResponse[]>([]);
    const [cacheStats, setCacheStats] = useState<CacheStatsResponse | null>(null);
    const [reloadToken, setReloadToken] = useState<number>(0);

    // Selection & drawer state
    const [selectedRunKey, setSelectedRunKey] = useState<string | null>(null);
    const [drawerOpen, setDrawerOpen] = useState<boolean>(false);
    const [nowMs, setNowMs] = useState<number>(() => Date.now());

    const branchInputRef = useRef<HTMLInputElement | null>(null);
    const inspectorRef = useRef<LogInspectorHandle | null>(null);

    // Load repositories & cache stats (initial + on manual refresh)
    useEffect(() => {
        const controller = new AbortController();

        void Promise.allSettled([fetchRepositories(controller.signal), fetchCacheStats(controller.signal)]).then(
            ([reposResult, cacheResult]) => {
                if (controller.signal.aborted) return;
                if (reposResult.status === 'fulfilled') {
                    setRepositories(reposResult.value);
                }
                if (cacheResult.status === 'fulfilled') {
                    setCacheStats(cacheResult.value);
                }
            },
        );

        return () => controller.abort();
    }, [reloadToken]);

    const [debouncedBranch, setDebouncedBranch] = useState(branchFilter);
    const [debouncedSha, setDebouncedSha] = useState(shaFilter);

    useEffect(() => {
        const trimmedBranch = branchFilter.trim();
        const trimmedSha = shaFilter.trim();
        if (trimmedBranch === '' && trimmedSha === '') {
            setDebouncedBranch('');
            setDebouncedSha('');
            return;
        }
        const timer = window.setTimeout(() => {
            setDebouncedBranch(trimmedBranch);
            setDebouncedSha(trimmedSha);
        }, FILTER_DEBOUNCE_MS);
        return () => window.clearTimeout(timer);
    }, [branchFilter, shaFilter]);

    const loadMoreControllerRef = useRef<AbortController | null>(null);

    // Load runs whenever server-side filters or reloadToken change
    useEffect(() => {
        loadMoreControllerRef.current?.abort();
        loadMoreControllerRef.current = null;
        setLoadingMore(false);

        const controller = new AbortController();
        setLoading(true);
        setError(null);

        void fetchRuns({
            repo: repoFilter !== 'all' ? repoFilter : undefined,
            branch: debouncedBranch || undefined,
            sha: debouncedSha || undefined,
            limit: PAGE_LIMIT,
            signal: controller.signal,
        })
            .then((response) => {
                if (controller.signal.aborted) return;
                setRuns(response.runs);
                setNextCursor(response.next_cursor);
                setNowMs(Date.now());
                setLoading(false);
            })
            .catch((err: unknown) => {
                if (controller.signal.aborted) return;
                setError(err instanceof Error ? err.message : 'Failed to load workflow runs');
                setLoading(false);
            });

        return () => {
            controller.abort();
            loadMoreControllerRef.current?.abort();
            loadMoreControllerRef.current = null;
        };
    }, [repoFilter, debouncedBranch, debouncedSha, reloadToken]);

    const handleRefresh = useCallback(() => {
        setNowMs(Date.now());
        setReloadToken((token) => token + 1);
    }, []);

    const handleLoadMore = useCallback(async () => {
        if (!nextCursor || loadingMore) return;
        loadMoreControllerRef.current?.abort();
        const controller = new AbortController();
        loadMoreControllerRef.current = controller;

        setLoadingMore(true);
        setError(null);

        const trimmedBranch = branchFilter.trim();
        const trimmedSha = shaFilter.trim();

        try {
            const response = await fetchRuns({
                repo: repoFilter !== 'all' ? repoFilter : undefined,
                branch: trimmedBranch || undefined,
                sha: trimmedSha || undefined,
                cursor: nextCursor,
                limit: PAGE_LIMIT,
                signal: controller.signal,
            });
            if (controller.signal.aborted) return;
            setRuns((prev) => mergeUniqueRuns(prev, response.runs));
            setNextCursor(response.next_cursor);
            setNowMs(Date.now());
        } catch (err: unknown) {
            if (controller.signal.aborted) return;
            setError(err instanceof Error ? err.message : 'Failed to load more workflow runs');
        } finally {
            if (!controller.signal.aborted) {
                setLoadingMore(false);
            }
        }
    }, [nextCursor, loadingMore, repoFilter, branchFilter, shaFilter]);

    const hasActiveFilters =
        repoFilter !== 'all' ||
        branchFilter.trim() !== '' ||
        shaFilter.trim() !== '' ||
        statusFilter !== 'all' ||
        conclusionFilter !== 'all';

    const handleResetFilters = useCallback(() => {
        setRepoFilter('all');
        setBranchFilter('');
        setShaFilter('');
        setStatusFilter('all');
        setConclusionFilter('all');
    }, []);

    // Per-repo cache hit lookup (by repository_id and full_name)
    const repoCacheHits = useMemo(() => {
        const byId = new Map<number, number>();
        const byName = new Map<string, number>();
        for (const entry of cacheStats?.by_repository ?? []) {
            if (entry.total_hits > 0) {
                byId.set(entry.repository_id, entry.total_hits);
                byName.set(entry.repository, entry.total_hits);
            }
        }
        return { byId, byName };
    }, [cacheStats]);

    // Client-side filtered runs
    const filteredRuns = useMemo(() => {
        return runs.filter((run) => {
            if (statusFilter !== 'all' && run.status !== statusFilter) {
                return false;
            }
            if (conclusionFilter !== 'all' && run.conclusion !== (conclusionFilter as JobConclusion)) {
                return false;
            }
            return true;
        });
    }, [runs, statusFilter, conclusionFilter]);

    // Speed analytics computed from filtered completed runs
    const analytics = useMemo(() => {
        const completed = filteredRuns.filter((run) => run.status === 'completed');
        const durations: number[] = [];
        let succeeded = 0;

        for (const run of completed) {
            if (run.conclusion === 'success') {
                succeeded += 1;
            }
            const ms = computeDurationMs(run.started_at, run.completed_at);
            if (ms !== null) {
                durations.push(ms);
            }
        }

        const p50Ms = computePercentile(durations, 0.5);
        const p95Ms = computePercentile(durations, 0.95);
        const successRate = completed.length > 0 ? (succeeded / completed.length) * 100 : null;

        return {
            completedCount: completed.length,
            succeededCount: succeeded,
            p50Ms,
            p95Ms,
            successRate,
        };
    }, [filteredRuns]);

    const runByKey = useMemo(() => {
        const map = new Map<string, RunResponse>();
        for (const run of filteredRuns) {
            map.set(runSelectionKey(run), run);
        }
        return map;
    }, [filteredRuns]);

    const selectedRun = useMemo(() => {
        if (!selectedRunKey) return null;
        return runs.find((run) => runSelectionKey(run) === selectedRunKey) ?? null;
    }, [runs, selectedRunKey]);

    const openInspectorForRun = useCallback((run: RunResponse) => {
        setSelectedRunKey(runSelectionKey(run));
        setDrawerOpen(true);
    }, []);

    const { focusItem, getItemProps } = useRovingFocus<string>({
        orientation: 'vertical',
        enableVimKeys: true,
        onFocusChange: (key) => {
            if (!key) return;
            const run = runByKey.get(key);
            if (run) {
                setSelectedRunKey(key);
            }
        },
        onActivate: (key) => {
            const run = runByKey.get(key);
            if (run) {
                openInspectorForRun(run);
            }
        },
    });

    const stepSelection = useCallback(
        (delta: 1 | -1) => {
            if (filteredRuns.length === 0) return;
            const currentIdx = selectedRunKey
                ? filteredRuns.findIndex((run) => runSelectionKey(run) === selectedRunKey)
                : -1;
            const nextIdx =
                currentIdx === -1
                    ? delta > 0
                        ? 0
                        : filteredRuns.length - 1
                    : Math.max(0, Math.min(filteredRuns.length - 1, currentIdx + delta));
            const nextRun = filteredRuns[nextIdx];
            if (!nextRun) return;
            const key = runSelectionKey(nextRun);
            setSelectedRunKey(key);
            focusItem(key);
        },
        [filteredRuns, selectedRunKey, focusItem],
    );

    useGlobalShortcuts([
        {
            key: 'j',
            enabled: !drawerOpen,
            handler: (event) => {
                if (event.target instanceof HTMLElement && event.target.closest('[data-run-row]')) {
                    return;
                }
                stepSelection(1);
            },
        },
        {
            key: 'k',
            enabled: !drawerOpen,
            handler: (event) => {
                if (event.target instanceof HTMLElement && event.target.closest('[data-run-row]')) {
                    return;
                }
                stepSelection(-1);
            },
        },
        {
            key: '/',
            handler: () => {
                if (drawerOpen) {
                    inspectorRef.current?.focusSearch();
                } else {
                    branchInputRef.current?.focus();
                }
            },
        },
        {
            key: 'f',
            enabled: drawerOpen,
            handler: () => {
                inspectorRef.current?.jumpToFailure();
            },
        },
    ]);

    const commandActions = useMemo<CommandAction[]>(
        () => [
            {
                id: 'runs:refresh',
                label: 'Refresh run history',
                group: 'Run History',
                keywords: ['refresh', 'reload', 'runs', 'history'],
                run: handleRefresh,
            },
            {
                id: 'runs:reset-filters',
                label: 'Reset filters',
                group: 'Run History',
                keywords: ['reset', 'clear', 'filter', 'runs'],
                run: handleResetFilters,
            },
        ],
        [handleRefresh, handleResetFilters],
    );

    useCommandActions(commandActions);

    const successRateTone =
        analytics.successRate === null
            ? 'text-ink-soft'
            : analytics.successRate >= 90
              ? 'text-ok'
              : analytics.successRate >= 70
                ? 'text-warn'
                : 'text-err';

    return (
        <>
            <Head title="History — Tachyon" />
            <div className="flex flex-1 flex-col gap-4 p-4 sm:p-5">
                {/* Header */}
                <section className="flex flex-wrap items-center justify-between gap-3 border-b border-border-subtle pb-3">
                    <div className="min-w-0">
                        <div className="flex items-center gap-2">
                            <h1 className="text-[18px] leading-6 font-semibold tracking-[-0.02em] text-ink">
                                Run History
                            </h1>
                            <MonoChip>{filteredRuns.length}</MonoChip>
                        </div>
                        <p className="mt-0.5 text-[11.5px] leading-4 text-ink-soft">
                            Filterable workflow run history, P50/P95 speed analytics, and archived job logs.
                        </p>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                        {nodeStatus.hostname ? <MonoChip>{nodeStatus.hostname}</MonoChip> : null}
                        <StatusBadge status={nodeStatus.status} />
                        <Button
                            size="sm"
                            variant="default"
                            onClick={handleRefresh}
                            disabled={loading}
                            aria-label="Refresh run history"
                        >
                            <RefreshIcon spinning={loading} />
                            Refresh
                        </Button>
                    </div>
                </section>

                {/* Speed Analytics Strip */}
                <section
                    aria-label="Speed analytics"
                    data-slot="speed-analytics"
                    className="grid grid-cols-1 gap-3 rounded-panel border border-border bg-surface p-4 lg:grid-cols-12"
                >
                    <div className="grid grid-cols-2 gap-3 sm:grid-cols-4 lg:col-span-6">
                        <div className="flex flex-col justify-between rounded-control border border-border-subtle bg-ground/60 px-3 py-2.5">
                            <span className="text-[11px] leading-4 text-ink-soft">P50 Duration</span>
                            <span
                                data-metric="p50"
                                className="mt-1 font-mono text-[18px] leading-6 font-semibold tracking-[-0.02em] text-ink t-tabular"
                            >
                                {formatDurationMs(analytics.p50Ms)}
                            </span>
                            <span className="mt-0.5 text-[10.5px] leading-4 text-ink-faint">Median completed</span>
                        </div>

                        <div className="flex flex-col justify-between rounded-control border border-border-subtle bg-ground/60 px-3 py-2.5">
                            <span className="text-[11px] leading-4 text-ink-soft">P95 Duration</span>
                            <span
                                data-metric="p95"
                                className="mt-1 font-mono text-[18px] leading-6 font-semibold tracking-[-0.02em] text-ink t-tabular"
                            >
                                {formatDurationMs(analytics.p95Ms)}
                            </span>
                            <span className="mt-0.5 text-[10.5px] leading-4 text-ink-faint">Tail latency</span>
                        </div>

                        <div className="flex flex-col justify-between rounded-control border border-border-subtle bg-ground/60 px-3 py-2.5">
                            <span className="text-[11px] leading-4 text-ink-soft">Success Rate</span>
                            <span
                                data-metric="success-rate"
                                className={cn(
                                    'mt-1 font-mono text-[18px] leading-6 font-semibold tracking-[-0.02em] t-tabular',
                                    successRateTone,
                                )}
                            >
                                {formatPercent(analytics.successRate)}
                            </span>
                            <span className="mt-0.5 font-mono text-[10.5px] leading-4 text-ink-faint t-tabular">
                                {analytics.succeededCount}/{analytics.completedCount} passed
                            </span>
                        </div>

                        <div className="flex flex-col justify-between rounded-control border border-border-subtle bg-ground/60 px-3 py-2.5">
                            <span className="text-[11px] leading-4 text-ink-soft">Completed</span>
                            <span
                                data-metric="completed-count"
                                className="mt-1 font-mono text-[18px] leading-6 font-semibold tracking-[-0.02em] text-ink t-tabular"
                            >
                                {analytics.completedCount}
                            </span>
                            <span className="mt-0.5 font-mono text-[10.5px] leading-4 text-ink-faint t-tabular">
                                of {filteredRuns.length} shown
                            </span>
                        </div>
                    </div>

                    <div className="lg:col-span-6">
                        <DurationTrendChart
                            runs={filteredRuns}
                            p50Ms={analytics.p50Ms}
                            p95Ms={analytics.p95Ms}
                            onSelectRun={openInspectorForRun}
                        />
                    </div>
                </section>

                {/* Filter Toolbar */}
                <section
                    aria-label="Run filters"
                    data-slot="run-filters"
                    className="flex flex-wrap items-end gap-3 rounded-panel border border-border bg-surface p-3"
                >
                    <Field className="w-full sm:w-[210px]">
                        <FieldLabel>Repository</FieldLabel>
                        <Select
                            value={repoFilter}
                            onValueChange={(value) => {
                                if (value) setRepoFilter(value);
                            }}
                        >
                            <SelectTrigger>
                                <SelectValue placeholder="All repositories" />
                                <ChevronDownIcon />
                            </SelectTrigger>
                            <SelectContent>
                                <SelectItem value="all">All repositories</SelectItem>
                                {repositories.map((repo) => (
                                    <SelectItem key={repo.id} value={repo.full_name}>
                                        {repo.full_name}
                                    </SelectItem>
                                ))}
                            </SelectContent>
                        </Select>
                    </Field>

                    <Field className="w-full sm:w-[190px]">
                        <FieldLabel>Branch</FieldLabel>
                        <div className="relative flex items-center">
                            <Input
                                ref={branchInputRef}
                                type="search"
                                value={branchFilter}
                                onChange={(event) => setBranchFilter(event.target.value)}
                                placeholder="e.g. main"
                                className="pr-8 font-mono text-[12px]"
                            />
                            <Kbd className="pointer-events-none absolute right-2">/</Kbd>
                        </div>
                    </Field>

                    <Field className="w-full sm:w-[155px]">
                        <FieldLabel>Commit SHA</FieldLabel>
                        <Input
                            type="search"
                            value={shaFilter}
                            onChange={(event) => setShaFilter(event.target.value)}
                            placeholder="e.g. a1b2c3d"
                            className="font-mono text-[12px]"
                        />
                    </Field>

                    <div className="flex flex-col gap-1">
                        <span className="text-[12px] leading-4 font-medium text-ink">Status</span>
                        <SegmentedControl<StatusFilter>
                            aria-label="Filter by status"
                            value={statusFilter}
                            onValueChange={(value) => {
                                if (value) setStatusFilter(value);
                            }}
                        >
                            <SegmentedControlIndicator />
                            <SegmentedControlItem value="all">All</SegmentedControlItem>
                            <SegmentedControlItem value="in_progress">Running</SegmentedControlItem>
                            <SegmentedControlItem value="queued">Queued</SegmentedControlItem>
                            <SegmentedControlItem value="completed">Completed</SegmentedControlItem>
                        </SegmentedControl>
                    </div>

                    <Field className="w-full sm:w-[165px]">
                        <FieldLabel>Conclusion</FieldLabel>
                        <Select
                            value={conclusionFilter}
                            onValueChange={(value) => {
                                if (value) setConclusionFilter(value as ConclusionFilter);
                            }}
                        >
                            <SelectTrigger>
                                <SelectValue placeholder="All conclusions" />
                                <ChevronDownIcon />
                            </SelectTrigger>
                            <SelectContent>
                                {CONCLUSION_OPTIONS.map((opt) => (
                                    <SelectItem key={opt.value} value={opt.value}>
                                        {opt.label}
                                    </SelectItem>
                                ))}
                            </SelectContent>
                        </Select>
                    </Field>

                    {hasActiveFilters ? (
                        <Button size="sm" variant="ghost" onClick={handleResetFilters} className="h-8">
                            Reset
                        </Button>
                    ) : null}
                </section>

                {/* Inline error banner when runs already loaded */}
                {error && runs.length > 0 ? (
                    <div
                        role="alert"
                        className="flex items-center justify-between gap-3 rounded-control border border-err-border bg-err-bg px-3 py-2 text-[12px] text-err"
                    >
                        <span>{error}</span>
                        <Button size="sm" variant="default" onClick={handleRefresh}>
                            Retry
                        </Button>
                    </div>
                ) : null}

                {/* Dense Run History Table */}
                <section
                    aria-label="Workflow run history"
                    data-slot="run-history-table"
                    className="flex flex-col overflow-hidden rounded-panel border border-border bg-surface"
                >
                    <div className="flex items-center justify-between gap-2 border-b border-border-subtle px-4 py-2.5">
                        <div className="flex items-center gap-2">
                            <h2 className="text-[13px] leading-[18px] font-semibold tracking-[-0.01em] text-ink">
                                Workflow Runs
                            </h2>
                            <MonoChip>{filteredRuns.length}</MonoChip>
                        </div>
                        <span className="hidden text-[11px] text-ink-faint sm:inline">
                            <Kbd>j</Kbd> / <Kbd>k</Kbd> navigate · <Kbd>Enter</Kbd> inspect logs · <Kbd>/</Kbd> filter
                        </span>
                    </div>

                    {error && runs.length === 0 ? (
                        <div className="flex flex-col items-center justify-center gap-2.5 px-6 py-12 text-center">
                            <p className="text-[13px] font-medium text-err">Unable to load workflow runs</p>
                            <p className="max-w-sm text-[12px] text-ink-soft">{error}</p>
                            <Button size="sm" variant="default" onClick={handleRefresh}>
                                Retry
                            </Button>
                        </div>
                    ) : loading && runs.length === 0 ? (
                        <div
                            className="flex flex-col divide-y divide-border-subtle"
                            aria-busy="true"
                            aria-label="Loading runs"
                        >
                            {Array.from({ length: 6 }, (_, idx) => (
                                <div key={idx} className="flex h-12 items-center gap-3 px-4">
                                    <div className="h-5 w-20 animate-pulse rounded-chip bg-elevated" />
                                    <div className="h-4 flex-1 animate-pulse rounded-chip bg-elevated" />
                                    <div className="h-4 w-28 animate-pulse rounded-chip bg-elevated" />
                                    <div className="h-4 w-16 animate-pulse rounded-chip bg-elevated" />
                                </div>
                            ))}
                        </div>
                    ) : filteredRuns.length === 0 ? (
                        <div className="flex flex-col items-center justify-center gap-2 px-6 py-12 text-center">
                            <p className="text-[13px] font-medium text-ink">
                                {hasActiveFilters ? 'No runs match the current filters' : 'No workflow runs yet'}
                            </p>
                            <p className="max-w-sm text-[12px] text-ink-soft">
                                {hasActiveFilters
                                    ? 'Try broadening or resetting the repository, branch, SHA, status, or conclusion filters.'
                                    : 'Trigger a GitHub Actions workflow on a registered repository to populate run history.'}
                            </p>
                            {hasActiveFilters ? (
                                <Button size="sm" variant="default" onClick={handleResetFilters}>
                                    Reset filters
                                </Button>
                            ) : null}
                        </div>
                    ) : (
                        <div className="overflow-x-auto">
                            <div className="min-w-[840px]">
                                {/* Column headers */}
                                <div
                                    aria-hidden="true"
                                    className="grid grid-cols-[118px_minmax(220px,2.2fr)_minmax(150px,1.2fr)_96px_minmax(175px,1.2fr)_96px] items-center gap-3 border-b border-border-subtle bg-ground/50 px-4 py-2 text-[11px] leading-4 font-medium text-ink-faint"
                                >
                                    <span>Status</span>
                                    <span>Workflow &amp; Run</span>
                                    <span>Ref</span>
                                    <span>Jobs</span>
                                    <span>Duration</span>
                                    <span className="text-right">Started</span>
                                </div>

                                {/* Rows (48px height, 1px --t-border-subtle dividers) */}
                                <ul aria-label="Workflow runs" className="divide-y divide-border-subtle">
                                    {filteredRuns.map((run) => {
                                        const key = runSelectionKey(run);
                                        const selected = key === selectedRunKey;
                                        const itemProps = getItemProps(key);
                                        const durationMs = computeDurationMs(run.started_at, run.completed_at);
                                        const durationLabel =
                                            durationMs !== null
                                                ? formatDurationMs(durationMs)
                                                : formatElapsed(
                                                      run.started_at ?? run.queued_at,
                                                      nowMs,
                                                      run.completed_at,
                                                  );

                                        const speedBadge =
                                            durationMs !== null && analytics.p50Ms !== null && analytics.p95Ms !== null
                                                ? durationMs > analytics.p95Ms
                                                    ? { label: '> P95', tone: 'err' as const }
                                                    : durationMs >= analytics.p95Ms && analytics.p95Ms > analytics.p50Ms
                                                      ? { label: '≥ P95', tone: 'warn' as const }
                                                      : durationMs <= analytics.p50Ms
                                                        ? { label: '≤ P50', tone: 'ok' as const }
                                                        : null
                                                : null;

                                        const cacheHits =
                                            repoCacheHits.byId.get(run.repository_id) ??
                                            repoCacheHits.byName.get(run.repository) ??
                                            0;

                                        const timestampIso = run.started_at ?? run.queued_at ?? run.completed_at;
                                        const workflowTitle = run.workflow_name ?? `Workflow #${run.run_id}`;

                                        return (
                                            <li key={key}>
                                                <button
                                                    type="button"
                                                    {...itemProps}
                                                    data-run-row={key}
                                                    data-selected={selected ? '' : undefined}
                                                    aria-current={selected ? 'true' : undefined}
                                                    onClick={() => openInspectorForRun(run)}
                                                    className={cn(
                                                        'grid h-12 w-full cursor-pointer grid-cols-[118px_minmax(220px,2.2fr)_minmax(150px,1.2fr)_96px_minmax(175px,1.2fr)_96px] items-center gap-3 border-l-2 border-l-transparent px-4 text-left transition-colors duration-120 hover:bg-elevated/60',
                                                        selected && 'border-l-accent bg-elevated/40',
                                                    )}
                                                >
                                                    {/* Status */}
                                                    <div className="flex min-w-0 items-center">
                                                        <StatusBadge status={run.status} conclusion={run.conclusion} />
                                                    </div>

                                                    {/* Workflow & Run */}
                                                    <div className="flex min-w-0 flex-col justify-center">
                                                        <div className="flex min-w-0 items-center gap-1.5">
                                                            <span
                                                                className="min-w-0 truncate text-[13px] leading-[18px] font-medium text-ink"
                                                                title={workflowTitle}
                                                            >
                                                                {workflowTitle}
                                                            </span>
                                                            <MonoChip
                                                                className="shrink-0"
                                                                title={`Run #${run.run_id} attempt ${run.run_attempt}`}
                                                            >
                                                                #{run.run_id}·{run.run_attempt}
                                                            </MonoChip>
                                                        </div>
                                                        <span
                                                            className="min-w-0 truncate text-[11.5px] leading-4 text-ink-soft"
                                                            title={run.repository}
                                                        >
                                                            {run.repository}
                                                        </span>
                                                    </div>

                                                    {/* Ref */}
                                                    <div className="flex min-w-0 items-center gap-1.5">
                                                        {run.head_branch ? (
                                                            <MonoChip className="max-w-[120px]" title={run.head_branch}>
                                                                {run.head_branch}
                                                            </MonoChip>
                                                        ) : null}
                                                        {run.head_sha ? (
                                                            <MonoChip className="shrink-0" title={run.head_sha}>
                                                                {shortSha(run.head_sha)}
                                                            </MonoChip>
                                                        ) : null}
                                                        {!run.head_branch && !run.head_sha ? (
                                                            <span className="font-mono text-[11px] text-ink-faint">
                                                                —
                                                            </span>
                                                        ) : null}
                                                    </div>

                                                    {/* Jobs */}
                                                    <div className="flex min-w-0 flex-col justify-center font-mono text-[11.5px] leading-4 t-tabular">
                                                        <span className="text-ink">
                                                            {run.jobs.succeeded}/{run.jobs.total}
                                                        </span>
                                                        {run.jobs.failed > 0 ? (
                                                            <span className="text-[10.5px] text-err">
                                                                {run.jobs.failed} failed
                                                            </span>
                                                        ) : null}
                                                    </div>

                                                    {/* Duration + P50/P95 + Cache hit badge */}
                                                    <div className="flex min-w-0 items-center gap-1.5">
                                                        <span className="shrink-0 font-mono text-[12px] leading-4 text-ink t-tabular">
                                                            {durationLabel}
                                                        </span>
                                                        {speedBadge ? (
                                                            <MonoChip tone={speedBadge.tone} className="shrink-0">
                                                                {speedBadge.label}
                                                            </MonoChip>
                                                        ) : null}
                                                        {cacheHits > 0 ? (
                                                            <MonoChip
                                                                tone="info"
                                                                className="shrink-0"
                                                                title={`${cacheHits} cache hits for ${run.repository}`}
                                                            >
                                                                cache · {cacheHits}
                                                            </MonoChip>
                                                        ) : null}
                                                    </div>

                                                    {/* Started / Updated */}
                                                    <div className="text-right">
                                                        <span
                                                            className="font-mono text-[11.5px] leading-4 text-ink-soft t-tabular"
                                                            title={timestampIso ?? undefined}
                                                        >
                                                            {formatRelativeTime(timestampIso, nowMs)}
                                                        </span>
                                                    </div>
                                                </button>
                                            </li>
                                        );
                                    })}
                                </ul>
                            </div>
                        </div>
                    )}

                    {/* Keyset pagination footer */}
                    {nextCursor ? (
                        <div className="flex items-center justify-center border-t border-border-subtle px-4 py-3">
                            <Button
                                size="sm"
                                variant="default"
                                onClick={() => void handleLoadMore()}
                                disabled={loadingMore}
                            >
                                {loadingMore ? 'Loading more…' : 'Load more'}
                            </Button>
                        </div>
                    ) : null}
                </section>
            </div>

            {/* Log Inspector Drawer */}
            <Drawer side="right" open={drawerOpen} onOpenChange={setDrawerOpen}>
                <DrawerBackdrop />
                <DrawerContent className="p-0">
                    <DrawerTitle className="sr-only">
                        {selectedRun
                            ? `Logs for ${selectedRun.workflow_name ?? `Workflow #${selectedRun.run_id}`}`
                            : 'Workflow run log inspector'}
                    </DrawerTitle>
                    <LogInspector
                        run={selectedRun}
                        inspectorRef={inspectorRef}
                        onMutated={handleRefresh}
                        onCloseDrawer={() => setDrawerOpen(false)}
                    />
                </DrawerContent>
            </Drawer>
        </>
    );
}
