import { Link } from '@inertiajs/react';
import { type RefObject, useEffect, useMemo } from 'react';

import { MonoChip, StatusBadge } from '@/components/tachyon';
import { Button, Input, Kbd, SegmentedControl, SegmentedControlIndicator, SegmentedControlItem } from '@/components/ui';
import { cn } from '@/lib/cn';
import { formatElapsed, shortSha } from '@/lib/format';
import { useRovingFocus } from '@/lib/keyboard';
import type { RunResponse } from '@/types';

export type BoardFilter = 'all' | 'active' | 'failed';

export interface RunBoardHandle {
    focusSelected: () => void;
    stepSelection: (delta: 1 | -1) => void;
}

export interface RunBoardProps {
    runs: RunResponse[];
    selectedRunKey: string | null;
    filter: BoardFilter;
    onFilterChange: (next: BoardFilter) => void;
    searchQuery: string;
    onSearchQueryChange: (next: string) => void;
    searchInputRef: RefObject<HTMLInputElement | null>;
    boardRef?: RefObject<RunBoardHandle | null>;
    loading: boolean;
    error: string | null;
    onRetry: () => void;
    onSelectRun: (run: RunResponse) => void;
    onClickRun: (run: RunResponse) => void;
    onInspectRun: (run: RunResponse) => void;
    nowMs: number;
}

export function runSelectionKey(run: Pick<RunResponse, 'repository_id' | 'run_id' | 'run_attempt'>): string {
    return `${run.repository_id}:${run.run_id}:${run.run_attempt}`;
}

export function isRunActive(run: RunResponse): boolean {
    return run.status === 'queued' || run.status === 'in_progress';
}

export function isRunFailed(run: RunResponse): boolean {
    return run.conclusion === 'failure' || run.conclusion === 'timed_out' || run.jobs.failed > 0;
}

export function RunBoard({
    runs,
    selectedRunKey,
    filter,
    onFilterChange,
    searchQuery,
    onSearchQueryChange,
    searchInputRef,
    boardRef,
    loading,
    error,
    onRetry,
    onSelectRun,
    onClickRun,
    onInspectRun,
    nowMs,
}: RunBoardProps) {
    const counts = useMemo(() => {
        let active = 0;
        let failed = 0;
        for (const run of runs) {
            if (isRunActive(run)) active += 1;
            if (isRunFailed(run)) failed += 1;
        }
        return { all: runs.length, active, failed };
    }, [runs]);

    const visibleRuns = useMemo(() => {
        const needle = searchQuery.trim().toLowerCase();
        const filtered = runs.filter((run) => {
            if (filter === 'active' && !isRunActive(run)) return false;
            if (filter === 'failed' && !isRunFailed(run)) return false;
            if (!needle) return true;
            return (
                run.repository.toLowerCase().includes(needle) ||
                (run.workflow_name ?? '').toLowerCase().includes(needle) ||
                (run.head_branch ?? '').toLowerCase().includes(needle) ||
                (run.head_sha ?? '').toLowerCase().includes(needle) ||
                String(run.run_id).includes(needle)
            );
        });

        // Pin active & queued runs above recently completed runs while preserving recency within each group.
        return filtered.sort((a, b) => {
            const activeDelta = Number(isRunActive(b)) - Number(isRunActive(a));
            if (activeDelta !== 0) return activeDelta;
            return 0;
        });
    }, [runs, filter, searchQuery]);

    const runByKey = useMemo(() => {
        const map = new Map<string, RunResponse>();
        for (const run of visibleRuns) {
            map.set(runSelectionKey(run), run);
        }
        return map;
    }, [visibleRuns]);

    const { focusItem, getItemProps } = useRovingFocus<string>({
        orientation: 'vertical',
        enableVimKeys: true,
        onFocusChange: (key) => {
            if (!key) return;
            const run = runByKey.get(key);
            if (run) {
                onSelectRun(run);
            }
        },
        onActivate: (key) => {
            const run = runByKey.get(key);
            if (run) {
                onInspectRun(run);
            }
        },
    });

    useEffect(() => {
        if (!boardRef) return;
        boardRef.current = {
            focusSelected: () => {
                const targetKey =
                    selectedRunKey && runByKey.has(selectedRunKey)
                        ? selectedRunKey
                        : visibleRuns[0]
                          ? runSelectionKey(visibleRuns[0])
                          : undefined;
                if (targetKey) {
                    focusItem(targetKey);
                }
            },
            stepSelection: (delta: 1 | -1) => {
                if (visibleRuns.length === 0) return;
                const currentIdx = selectedRunKey
                    ? visibleRuns.findIndex((run) => runSelectionKey(run) === selectedRunKey)
                    : -1;
                const nextIdx =
                    currentIdx === -1
                        ? delta > 0
                            ? 0
                            : visibleRuns.length - 1
                        : Math.max(0, Math.min(visibleRuns.length - 1, currentIdx + delta));
                const nextRun = visibleRuns[nextIdx];
                if (!nextRun) return;
                const key = runSelectionKey(nextRun);
                onSelectRun(nextRun);
                focusItem(key);
            },
        };
        return () => {
            boardRef.current = null;
        };
    }, [boardRef, focusItem, onSelectRun, runByKey, selectedRunKey, visibleRuns]);

    return (
        <section aria-label="Live run board" data-slot="run-board" className="flex h-full min-h-0 flex-col bg-ground">
            <div className="flex h-16 shrink-0 items-center justify-between gap-3 border-b border-border-subtle bg-surface px-4">
                <div className="flex min-w-0 flex-col gap-1">
                    <div className="flex min-w-0 items-center gap-2">
                        <h1 className="truncate text-[13px] leading-[20px] font-semibold tracking-[-0.01em] text-ink">
                            Live Run Board
                        </h1>
                        <MonoChip>{visibleRuns.length}</MonoChip>
                    </div>
                    <div className="flex items-center gap-2 text-[11.5px] leading-4 text-ink-soft t-tabular">
                        <span>
                            {counts.active} active · {counts.failed} failed
                        </span>
                        <span aria-hidden="true" className="text-ink-faint">
                            ·
                        </span>
                        <Link
                            href="/runs"
                            className="font-medium text-ink-soft transition-colors duration-120 hover:text-ink"
                        >
                            History →
                        </Link>
                    </div>
                </div>

                <SegmentedControl<BoardFilter>
                    aria-label="Filter runs"
                    value={filter}
                    onValueChange={(value) => {
                        if (value) onFilterChange(value);
                    }}
                    className="shrink-0"
                >
                    <SegmentedControlIndicator />
                    <SegmentedControlItem value="all">
                        All <span className="font-mono text-[10.5px] text-ink-faint t-tabular">{counts.all}</span>
                    </SegmentedControlItem>
                    <SegmentedControlItem value="active">
                        Active <span className="font-mono text-[10.5px] text-ink-faint t-tabular">{counts.active}</span>
                    </SegmentedControlItem>
                    <SegmentedControlItem value="failed">
                        Failed <span className="font-mono text-[10.5px] text-ink-faint t-tabular">{counts.failed}</span>
                    </SegmentedControlItem>
                </SegmentedControl>
            </div>

            <div className="flex h-11 shrink-0 items-center gap-2 border-b border-border-subtle bg-surface/40 px-4">
                <div className="relative flex min-w-0 flex-1 items-center">
                    <Input
                        ref={searchInputRef}
                        type="search"
                        value={searchQuery}
                        onChange={(event) => onSearchQueryChange(event.target.value)}
                        aria-label="Filter runs by repository, workflow, branch, or SHA"
                        placeholder="Filter repo, workflow, branch, SHA…"
                        className="h-7 pr-8 text-[12px]"
                    />
                    <Kbd className="pointer-events-none absolute right-2">/</Kbd>
                </div>
            </div>

            <div className="min-h-0 flex-1 overflow-y-auto">
                {error && runs.length === 0 ? (
                    <div className="flex flex-col items-center justify-center gap-2.5 px-6 py-12 text-center">
                        <p className="text-[13px] font-medium text-err">Unable to load workflow runs</p>
                        <p className="max-w-sm text-[12px] text-ink-soft">{error}</p>
                        <Button size="sm" variant="default" onClick={onRetry}>
                            Retry
                        </Button>
                    </div>
                ) : loading && runs.length === 0 ? (
                    <div className="flex flex-col gap-1 p-3" aria-busy="true" aria-label="Loading runs">
                        {Array.from({ length: 5 }, (_, idx) => (
                            <div
                                key={idx}
                                className="h-14 animate-pulse rounded-control border border-border-subtle bg-surface"
                            />
                        ))}
                    </div>
                ) : visibleRuns.length === 0 ? (
                    <div className="flex flex-col items-center justify-center gap-2 px-6 py-12 text-center">
                        <p className="text-[13px] font-medium text-ink">
                            {runs.length === 0 ? 'No workflow runs yet' : 'No runs match the current filter'}
                        </p>
                        <p className="max-w-sm text-[12px] text-ink-soft">
                            {runs.length === 0
                                ? 'Trigger a GitHub Actions workflow on a registered repository and it will stream here live.'
                                : 'Try clearing the search query or switching back to All runs.'}
                        </p>
                        {runs.length > 0 ? (
                            <Button
                                size="sm"
                                variant="default"
                                onClick={() => {
                                    onFilterChange('all');
                                    onSearchQueryChange('');
                                }}
                            >
                                Reset filters
                            </Button>
                        ) : null}
                    </div>
                ) : (
                    <ul className="divide-y divide-border-subtle" aria-label="Workflow runs">
                        {visibleRuns.map((run) => {
                            const key = runSelectionKey(run);
                            const selected = key === selectedRunKey;
                            const itemProps = getItemProps(key);
                            const elapsed = formatElapsed(run.started_at ?? run.queued_at, nowMs, run.completed_at);

                            return (
                                <li key={key}>
                                    <button
                                        type="button"
                                        {...itemProps}
                                        data-run-row={key}
                                        data-selected={selected ? '' : undefined}
                                        aria-current={selected ? 'true' : undefined}
                                        onClick={() => onClickRun(run)}
                                        className={cn(
                                            'flex w-full cursor-pointer flex-col gap-1.5 border-l-2 border-l-transparent px-3 py-2.5 text-left transition-colors duration-120 hover:bg-surface/80',
                                            selected && 'border-l-accent bg-surface',
                                        )}
                                    >
                                        <div className="flex min-w-0 items-center justify-between gap-2">
                                            <div className="flex min-w-0 items-center gap-2">
                                                <StatusBadge
                                                    status={run.status}
                                                    conclusion={run.conclusion}
                                                    className="shrink-0"
                                                />
                                                <span
                                                    className="min-w-0 truncate text-[13px] leading-[18px] font-medium text-ink"
                                                    title={run.workflow_name ?? `Workflow #${run.run_id}`}
                                                >
                                                    {run.workflow_name ?? `Workflow #${run.run_id}`}
                                                </span>
                                            </div>
                                            <span className="shrink-0 font-mono text-[11.5px] leading-4 text-ink-soft t-tabular">
                                                {elapsed}
                                            </span>
                                        </div>

                                        <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
                                            <div className="flex min-w-0 items-center gap-1.5">
                                                <span
                                                    className="min-w-0 max-w-[190px] truncate text-[11.5px] leading-4 text-ink-soft"
                                                    title={run.repository}
                                                >
                                                    {run.repository}
                                                </span>
                                                <MonoChip title={`Run #${run.run_id} attempt ${run.run_attempt}`}>
                                                    #{run.run_id}·{run.run_attempt}
                                                </MonoChip>
                                                {run.head_branch ? (
                                                    <MonoChip className="max-w-[140px]" title={run.head_branch}>
                                                        {run.head_branch}
                                                    </MonoChip>
                                                ) : null}
                                                {run.head_sha ? (
                                                    <MonoChip className="hidden sm:inline-block" title={run.head_sha}>
                                                        {shortSha(run.head_sha)}
                                                    </MonoChip>
                                                ) : null}
                                            </div>

                                            <span className="shrink-0 font-mono text-[10.5px] leading-4 text-ink-faint t-tabular">
                                                {run.jobs.in_progress > 0
                                                    ? `${run.jobs.in_progress} running`
                                                    : run.jobs.queued > 0
                                                      ? `${run.jobs.queued} queued`
                                                      : run.jobs.failed > 0
                                                        ? `${run.jobs.failed}/${run.jobs.total} failed`
                                                        : `${run.jobs.succeeded}/${run.jobs.total} jobs`}
                                            </span>
                                        </div>
                                    </button>
                                </li>
                            );
                        })}
                    </ul>
                )}
            </div>
        </section>
    );
}
