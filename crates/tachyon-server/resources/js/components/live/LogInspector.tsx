import { createVirtualizer } from '@ui-sdk/core';
import { type RefObject, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';

import { LogSourceTag, MonoChip, StatusBadge } from '@/components/tachyon';
import {
    AlertDialog,
    AlertDialogBackdrop,
    AlertDialogClose,
    AlertDialogContent,
    AlertDialogDescription,
    AlertDialogTitle,
    AlertDialogTrigger,
    Button,
    Input,
    Kbd,
    Popover,
    PopoverContent,
    PopoverDescription,
    PopoverTitle,
    PopoverTrigger,
    SegmentedControl,
    SegmentedControlIndicator,
    SegmentedControlItem,
    Tabs,
    TabsIndicator,
    TabsList,
    TabsTab,
    Toggle,
    toast,
} from '@/components/ui';
import { ansiToneClass, parseAnsiLine, stripAnsi } from '@/lib/ansi';
import { cancelJob, fetchJobLogs, fetchRunLookup, jobLogStreamUrl, rerunRun } from '@/lib/api';
import { cn } from '@/lib/cn';
import { formatDurationMs, formatLogTimestamp, shortSha } from '@/lib/format';
import type {
    JobConclusion,
    JobLogLine,
    JobLogStepSummary,
    JobLogStreamComplete,
    JobStatus,
    LogSource,
    RunJobResponse,
    RunResponse,
    StepLogStatus,
} from '@/types';

export type LogSourceFilter = 'all' | LogSource;

export interface LogInspectorHandle {
    jumpToFailure: () => void;
    focusSearch: () => void;
    toggleTailLock: () => void;
}

export interface LogInspectorProps {
    run: RunResponse | null;
    preferredJobId?: number | null;
    inspectorRef?: RefObject<LogInspectorHandle | null>;
    onMutated?: () => void;
    onCloseDrawer?: () => void;
    onReturnFocusToBoard?: () => void;
}

const LOG_ROW_HEIGHT = 22;
const TAIL_UNLOCK_THRESHOLD_PX = 48;

function pickDefaultJob(jobs: RunJobResponse[], preferredJobId?: number | null): RunJobResponse | null {
    if (jobs.length === 0) return null;
    if (preferredJobId) {
        const match = jobs.find((job) => job.id === preferredJobId);
        if (match) return match;
    }
    const failed = jobs.find(
        (job) =>
            job.status === 'failed' ||
            job.conclusion === 'failure' ||
            job.conclusion === 'timed_out' ||
            job.failed_steps.length > 0,
    );
    if (failed) return failed;
    const running = jobs.find((job) => job.status === 'in_progress');
    if (running) return running;
    return jobs[0] ?? null;
}

function deriveStepsFromLines(
    baseSteps: JobLogStepSummary[],
    lines: JobLogLine[],
    failedStepNumbers: Set<number>,
    jobTerminal: boolean,
): JobLogStepSummary[] {
    const byStep = new Map<number, JobLogStepSummary>();
    for (const step of baseSteps) {
        byStep.set(step.step_number, { ...step });
    }

    const observedCounts = new Map<number, number>();
    for (const line of lines) {
        if (line.step_number === undefined) continue;
        const count = (observedCounts.get(line.step_number) ?? 0) + 1;
        observedCounts.set(line.step_number, count);
        const existing = byStep.get(line.step_number);
        if (existing) {
            existing.line_count = Math.max(existing.line_count, count);
            if (line.seq < existing.first_seq) existing.first_seq = line.seq;
            if (line.seq > existing.last_seq) existing.last_seq = line.seq;
            if (failedStepNumbers.has(line.step_number)) {
                existing.status = 'failed';
            }
        } else {
            const status: StepLogStatus = failedStepNumbers.has(line.step_number)
                ? 'failed'
                : jobTerminal
                  ? 'completed'
                  : 'in_progress';
            byStep.set(line.step_number, {
                step_number: line.step_number,
                step_name: line.step_name ?? `Step ${line.step_number}`,
                status,
                line_count: count,
                first_seq: line.seq,
                last_seq: line.seq,
            });
        }
    }

    const sorted = Array.from(byStep.values()).sort((a, b) => a.step_number - b.step_number);
    if (!jobTerminal && sorted.length > 1) {
        for (let i = 0; i < sorted.length - 1; i += 1) {
            const step = sorted[i];
            if (step && step.status === 'in_progress') {
                step.status = 'completed';
            }
        }
    }
    return sorted;
}

const ansiCache = new WeakMap<JobLogLine, ReturnType<typeof parseAnsiLine>>();

function getParsedAnsiLine(line: JobLogLine): ReturnType<typeof parseAnsiLine> {
    let cached = ansiCache.get(line);
    if (!cached) {
        cached = parseAnsiLine(line.line);
        ansiCache.set(line, cached);
    }
    return cached;
}

function isTerminalJob(status: JobStatus): boolean {
    return status === 'completed' || status === 'cancelled' || status === 'failed';
}

export function LogInspector({
    run,
    preferredJobId,
    inspectorRef,
    onMutated,
    onCloseDrawer,
    onReturnFocusToBoard,
}: LogInspectorProps) {
    const [jobs, setJobs] = useState<RunJobResponse[]>([]);
    const [selectedJobId, setSelectedJobId] = useState<number | null>(null);
    const [jobsLoading, setJobsLoading] = useState(false);
    const [jobsError, setJobsError] = useState<string | null>(null);

    const [lines, setLines] = useState<JobLogLine[]>([]);
    const [baseSteps, setBaseSteps] = useState<JobLogStepSummary[]>([]);
    const [logsLoading, setLogsLoading] = useState(false);
    const [logsError, setLogsError] = useState<string | null>(null);
    const [logsReloadNonce, setLogsReloadNonce] = useState(0);
    const [streamStatus, setStreamStatus] = useState<'idle' | 'connecting' | 'streaming' | 'complete' | 'error'>(
        'idle',
    );
    const [streamCompletion, setStreamCompletion] = useState<JobLogStreamComplete | null>(null);

    const [searchQuery, setSearchQuery] = useState('');
    const [sourceFilter, setSourceFilter] = useState<LogSourceFilter>('all');
    const [tailLocked, setTailLocked] = useState(true);
    const [unseenCount, setUnseenCount] = useState(0);
    const [highlightedSeq, setHighlightedSeq] = useState<number | null>(null);
    const [pendingJumpSeq, setPendingJumpSeq] = useState<number | null>(null);
    const [lookupRefreshNonce, setLookupRefreshNonce] = useState(0);

    const [rerunOpen, setRerunOpen] = useState(false);
    const [rerunning, setRerunning] = useState(false);
    const [cancelling, setCancelling] = useState(false);

    const searchInputRef = useRef<HTMLInputElement | null>(null);
    const scrollerRef = useRef<HTMLDivElement | null>(null);
    const tailLockedRef = useRef(tailLocked);
    tailLockedRef.current = tailLocked;
    const seenSeqRef = useRef<Set<number>>(new Set());
    const onMutatedRef = useRef(onMutated);
    onMutatedRef.current = onMutated;
    const loadedRunKeyRef = useRef<string | null>(null);

    // Fetch jobs for the selected run, refreshing silently when run status or job counts change.
    useEffect(() => {
        if (!run) {
            loadedRunKeyRef.current = null;
            setJobs([]);
            setSelectedJobId(null);
            setJobsError(null);
            return;
        }

        const runKey = `${run.repository_id}:${run.run_id}:${run.run_attempt}`;
        const isSameRun = loadedRunKeyRef.current === runKey;

        const controller = new AbortController();
        if (!isSameRun) {
            setJobsLoading(true);
        }
        setJobsError(null);

        void fetchRunLookup(run.repository_id, run.run_id, controller.signal)
            .then((response) => {
                loadedRunKeyRef.current = runKey;
                setJobs(response.jobs);
                setSelectedJobId((prev) => {
                    if (preferredJobId && response.jobs.some((job) => job.id === preferredJobId)) {
                        return preferredJobId;
                    }
                    if (prev && response.jobs.some((job) => job.id === prev)) {
                        return prev;
                    }
                    return pickDefaultJob(response.jobs, preferredJobId)?.id ?? null;
                });
            })
            .catch((err: unknown) => {
                if (controller.signal.aborted) return;
                if (!isSameRun) {
                    setJobsError(err instanceof Error ? err.message : 'Failed to load run jobs');
                    setJobs([]);
                    setSelectedJobId(null);
                }
            })
            .finally(() => {
                if (!controller.signal.aborted) {
                    setJobsLoading(false);
                }
            });

        return () => {
            controller.abort();
        };
    }, [
        run?.repository_id,
        run?.run_id,
        run?.run_attempt,
        run?.status,
        run?.conclusion,
        run?.completed_at,
        run?.jobs.total,
        run?.jobs.succeeded,
        run?.jobs.failed,
        run?.jobs.in_progress,
        run?.jobs.queued,
        run?.jobs.cancelled,
        run?.jobs.skipped,
        preferredJobId,
        lookupRefreshNonce,
    ]);

    const activeJob = useMemo(() => jobs.find((job) => job.id === selectedJobId) ?? null, [jobs, selectedJobId]);
    const activeJobTerminalRef = useRef(false);
    activeJobTerminalRef.current = activeJob ? isTerminalJob(activeJob.status) : false;

    const effectiveJobStatus: JobStatus =
        (streamCompletion?.status as JobStatus | undefined) ?? activeJob?.status ?? 'queued';
    const effectiveJobConclusion: JobConclusion | undefined =
        (streamCompletion?.conclusion as JobConclusion | undefined) ?? activeJob?.conclusion;

    // Fetch initial log snapshot and attach SSE stream for the selected job.
    useEffect(() => {
        if (!selectedJobId) {
            setLines([]);
            setBaseSteps([]);
            setLogsError(null);
            setStreamStatus('idle');
            setStreamCompletion(null);
            setHighlightedSeq(null);
            setUnseenCount(0);
            seenSeqRef.current.clear();
            return;
        }

        const controller = new AbortController();
        let eventSource: EventSource | null = null;
        let disposed = false;
        let pendingLines: JobLogLine[] = [];
        let pendingUnseen = 0;
        let flushRafId: number | null = null;

        setLines([]);
        setBaseSteps([]);
        setLogsLoading(true);
        setLogsError(null);
        setStreamStatus('connecting');
        setStreamCompletion(null);
        setHighlightedSeq(null);
        setUnseenCount(0);
        setTailLocked(true);
        seenSeqRef.current = new Set();

        const flushPendingLines = () => {
            flushRafId = null;
            if (disposed || pendingLines.length === 0) {
                pendingLines = [];
                pendingUnseen = 0;
                return;
            }
            const batch = pendingLines;
            const unseenDelta = pendingUnseen;
            pendingLines = [];
            pendingUnseen = 0;
            setLines((prev) => prev.concat(batch));
            if (unseenDelta > 0) {
                setUnseenCount((count) => count + unseenDelta);
            }
        };

        const appendIncomingLine = (incoming: JobLogLine) => {
            if (seenSeqRef.current.has(incoming.seq)) {
                return;
            }
            seenSeqRef.current.add(incoming.seq);
            pendingLines.push(incoming);
            if (!tailLockedRef.current) {
                pendingUnseen += 1;
            }
            if (typeof window !== 'undefined' && typeof window.requestAnimationFrame === 'function') {
                if (flushRafId === null) {
                    flushRafId = window.requestAnimationFrame(flushPendingLines);
                }
            } else {
                flushPendingLines();
            }
        };

        const openStream = (lastSeq: number) => {
            if (disposed || typeof EventSource === 'undefined') {
                return;
            }
            const source = new EventSource(jobLogStreamUrl(selectedJobId, lastSeq));
            eventSource = source;

            source.onopen = () => {
                if (!disposed) {
                    setStreamStatus('streaming');
                }
            };

            source.addEventListener('log', (event) => {
                if (disposed) return;
                try {
                    const parsed = JSON.parse((event as MessageEvent<string>).data) as JobLogLine;
                    setStreamStatus('streaming');
                    appendIncomingLine(parsed);
                } catch {
                    // Ignore malformed SSE payload.
                }
            });

            source.addEventListener('complete', (event) => {
                if (disposed) return;
                flushPendingLines();
                try {
                    const parsed = JSON.parse((event as MessageEvent<string>).data) as JobLogStreamComplete;
                    setStreamCompletion(parsed);
                    setJobs((prev) =>
                        prev.map((job) =>
                            job.id === selectedJobId
                                ? {
                                      ...job,
                                      status: (parsed.status as JobStatus | undefined) ?? job.status,
                                      conclusion: (parsed.conclusion as JobConclusion | undefined) ?? job.conclusion,
                                  }
                                : job,
                        ),
                    );
                } catch {
                    // Keep existing status.
                }
                setStreamStatus('complete');
                source.close();
                setLookupRefreshNonce((n) => n + 1);
                onMutatedRef.current?.();
            });

            source.onerror = () => {
                if (disposed) return;
                setStreamStatus((prev) => (prev === 'complete' ? 'complete' : 'error'));
            };
        };

        void fetchJobLogs(selectedJobId, { signal: controller.signal })
            .then((snapshot) => {
                if (disposed) return;
                const deduped: JobLogLine[] = [];
                let maxSeq = 0;
                for (const line of snapshot.lines) {
                    if (!seenSeqRef.current.has(line.seq)) {
                        seenSeqRef.current.add(line.seq);
                        deduped.push(line);
                        if (line.seq > maxSeq) maxSeq = line.seq;
                    }
                }
                setBaseSteps(snapshot.steps);
                setLines(deduped);
                setLogsLoading(false);
                if (activeJobTerminalRef.current) {
                    setStreamStatus('complete');
                } else {
                    openStream(maxSeq);
                }
            })
            .catch((err: unknown) => {
                if (disposed || controller.signal.aborted) return;
                setLogsLoading(false);
                if (!activeJobTerminalRef.current && typeof EventSource !== 'undefined') {
                    openStream(0);
                } else {
                    setLogsError(err instanceof Error ? err.message : 'Failed to load job logs');
                    setStreamStatus('error');
                }
            });

        return () => {
            disposed = true;
            if (
                flushRafId !== null &&
                typeof window !== 'undefined' &&
                typeof window.cancelAnimationFrame === 'function'
            ) {
                window.cancelAnimationFrame(flushRafId);
            }
            controller.abort();
            eventSource?.close();
        };
    }, [selectedJobId, logsReloadNonce]);

    const failedStepNumbers = useMemo(() => {
        const set = new Set<number>();
        if (activeJob) {
            for (const step of activeJob.failed_steps) {
                set.add(step.number);
            }
        }
        for (const step of baseSteps) {
            if (step.status === 'failed') {
                set.add(step.step_number);
            }
        }
        return set;
    }, [activeJob, baseSteps]);

    const steps = useMemo(
        () => deriveStepsFromLines(baseSteps, lines, failedStepNumbers, isTerminalJob(effectiveJobStatus)),
        [baseSteps, lines, failedStepNumbers, effectiveJobStatus],
    );

    const filteredLines = useMemo(() => {
        const needle = searchQuery.trim().toLowerCase();
        return lines.filter((line) => {
            if (sourceFilter !== 'all' && line.source !== sourceFilter) {
                return false;
            }
            if (!needle) {
                return true;
            }
            return stripAnsi(line.line).toLowerCase().includes(needle);
        });
    }, [lines, searchQuery, sourceFilter]);

    const filteredLinesRef = useRef(filteredLines);
    filteredLinesRef.current = filteredLines;

    const virtualizerRef = useRef<ReturnType<typeof createVirtualizer> | null>(null);
    if (!virtualizerRef.current) {
        virtualizerRef.current = createVirtualizer({
            count: () => filteredLinesRef.current.length,
            estimate: () => LOG_ROW_HEIGHT,
            key: (index) => String(filteredLinesRef.current[index]?.seq ?? index),
            overscan: 10,
        });
    }
    const virtualizer = virtualizerRef.current;

    const [scrollerEl, setScrollerEl] = useState<HTMLDivElement | null>(null);
    const setScroller = useCallback((el: HTMLDivElement | null) => {
        scrollerRef.current = el;
        setScrollerEl(el);
    }, []);

    useEffect(() => {
        if (!scrollerEl) return;
        return virtualizer.connect(scrollerEl);
    }, [scrollerEl, virtualizer]);

    useEffect(() => {
        virtualizer.refresh();
    }, [filteredLines, virtualizer]);

    const subscribeVirtualizer = useCallback((listener: () => void) => virtualizer.subscribe(listener), [virtualizer]);
    const getVirtualItems = useCallback(() => virtualizer.items(), [virtualizer]);
    const virtualItems = useSyncExternalStore(subscribeVirtualizer, getVirtualItems, () => []);
    const totalHeight = virtualizer.size();

    // Auto-scroll to bottom when tail is locked and new lines arrive.
    useEffect(() => {
        if (!tailLocked || filteredLines.length === 0) return;
        virtualizer.scrollToIndex(filteredLines.length - 1, { align: 'end' });
    }, [filteredLines.length, tailLocked, virtualizer]);

    const handleScroll = useCallback(() => {
        const el = scrollerRef.current;
        if (!el) return;
        const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
        if (distanceFromBottom > TAIL_UNLOCK_THRESHOLD_PX && tailLockedRef.current) {
            setTailLocked(false);
        }
    }, []);

    const resumeTail = useCallback(() => {
        setTailLocked(true);
        setUnseenCount(0);
        if (filteredLinesRef.current.length > 0) {
            virtualizer.scrollToIndex(filteredLinesRef.current.length - 1, { align: 'end' });
        }
    }, [virtualizer]);

    const scrollToSeq = useCallback(
        (seq: number) => {
            setTailLocked(false);
            setHighlightedSeq(seq);
            const idx = filteredLinesRef.current.findIndex((line) => line.seq >= seq);
            if (idx >= 0) {
                virtualizer.scrollToIndex(idx, { align: 'center' });
            }
        },
        [virtualizer],
    );

    const firstFailureSeq = useMemo(() => {
        const failedStep = steps.find((step) => step.status === 'failed');
        if (failedStep) {
            return failedStep.first_seq;
        }
        const firstErrLine = lines.find((line) => line.source === 'container_stderr');
        return firstErrLine?.seq ?? null;
    }, [steps, lines]);

    const jumpToFailure = useCallback(() => {
        if (firstFailureSeq === null) {
            toast.info('No failure step or stderr line found in this job');
            return;
        }
        // Clear filters if the target line is hidden so the jump always lands visibly.
        if (sourceFilter !== 'all' || searchQuery.trim().length > 0) {
            setSourceFilter('all');
            setSearchQuery('');
        }
        setTailLocked(false);
        setHighlightedSeq(firstFailureSeq);
        setPendingJumpSeq(firstFailureSeq);
    }, [firstFailureSeq, searchQuery, sourceFilter]);

    useEffect(() => {
        if (pendingJumpSeq === null) return;
        const idx = filteredLines.findIndex((line) => line.seq >= pendingJumpSeq);
        if (idx >= 0) {
            virtualizer.scrollToIndex(idx, { align: 'center' });
            setPendingJumpSeq(null);
        }
    }, [pendingJumpSeq, filteredLines, virtualizer]);

    useEffect(() => {
        if (!inspectorRef) return;
        inspectorRef.current = {
            jumpToFailure,
            focusSearch: () => {
                searchInputRef.current?.focus();
            },
            toggleTailLock: () => {
                setTailLocked((prev) => {
                    if (!prev) {
                        setUnseenCount(0);
                    }
                    return !prev;
                });
            },
        };
        return () => {
            inspectorRef.current = null;
        };
    }, [inspectorRef, jumpToFailure]);

    const handleCancelJob = useCallback(async () => {
        if (!activeJob) return;
        setCancelling(true);
        try {
            const result = await cancelJob(activeJob.id);
            toast.success(
                result.outcome === 'cancelled'
                    ? `Cancelled job #${result.job_id}`
                    : `Job #${result.job_id} is already ${result.status}`,
            );
            onMutated?.();
        } catch (err) {
            toast.error(err instanceof Error ? err.message : 'Failed to cancel job');
        } finally {
            setCancelling(false);
        }
    }, [activeJob, onMutated]);

    const handleRerun = useCallback(
        async (failedOnly: boolean) => {
            if (!run) return;
            setRerunning(true);
            setRerunOpen(false);
            try {
                const result = await rerunRun(run.run_id, { failed_only: failedOnly });
                if (result.outcome === 'requested') {
                    toast.success(
                        failedOnly
                            ? `Re-run requested for failed jobs in #${run.run_id}`
                            : `Re-run requested for all jobs in #${run.run_id}`,
                    );
                } else if (result.outcome === 'already_running') {
                    toast.info(`Run #${run.run_id} is already running`);
                } else {
                    toast.info(`Run #${run.run_id} has no failed jobs to re-run`);
                }
                onMutated?.();
            } catch (err) {
                toast.error(err instanceof Error ? err.message : 'Failed to request re-run');
            } finally {
                setRerunning(false);
            }
        },
        [run, onMutated],
    );

    if (!run) {
        return (
            <section
                aria-label="Streaming log inspector"
                data-slot="log-inspector"
                className="flex h-full min-h-0 flex-col items-center justify-center gap-2 bg-ground px-6 text-center"
            >
                <p className="text-[13px] font-medium text-ink">Select a run to inspect live logs</p>
                <p className="max-w-xs text-[12px] text-ink-soft">
                    Use <Kbd>j</Kbd> / <Kbd>k</Kbd> to move through runs and <Kbd>Enter</Kbd> to stream logs over SSE.
                </p>
            </section>
        );
    }

    const canCancel = activeJob !== null && !isTerminalJob(effectiveJobStatus);

    return (
        <section
            aria-label="Streaming log inspector"
            data-slot="log-inspector"
            className="flex h-full min-h-0 flex-col bg-ground"
        >
            <header className="flex h-16 shrink-0 items-center justify-between gap-3 border-b border-border-subtle bg-surface px-4">
                <div className="flex min-w-0 flex-1 flex-col gap-1 overflow-hidden">
                    <div className="flex min-w-0 items-center gap-2 whitespace-nowrap">
                        <StatusBadge
                            status={activeJob ? effectiveJobStatus : run.status}
                            conclusion={activeJob ? effectiveJobConclusion : run.conclusion}
                            className="shrink-0"
                        />
                        <h2
                            className="min-w-0 truncate text-[13px] leading-[20px] font-semibold tracking-[-0.01em] text-ink"
                            title={run.workflow_name ?? `Workflow #${run.run_id}`}
                        >
                            {run.workflow_name ?? `Workflow #${run.run_id}`}
                        </h2>
                        <MonoChip className="shrink-0" title={`Run #${run.run_id} attempt ${run.run_attempt}`}>
                            #{run.run_id}·{run.run_attempt}
                        </MonoChip>
                        {streamStatus === 'streaming' ? (
                            <MonoChip className="shrink-0 border-accent-border bg-accent-muted text-accent">
                                LIVE
                            </MonoChip>
                        ) : streamStatus === 'error' ? (
                            <MonoChip className="shrink-0 border-err-border bg-err-bg text-err">STREAM ERROR</MonoChip>
                        ) : null}
                    </div>
                    <div className="flex min-w-0 items-center gap-1.5 overflow-hidden text-[11.5px] leading-4 whitespace-nowrap text-ink-soft t-tabular">
                        <span className="min-w-0 max-w-[200px] truncate" title={run.repository}>
                            {run.repository}
                        </span>
                        {run.head_branch ? (
                            <>
                                <span aria-hidden="true" className="shrink-0 text-ink-faint">
                                    ·
                                </span>
                                <span
                                    className="min-w-0 max-w-[160px] truncate font-mono text-[11px] text-ink-soft"
                                    title={run.head_branch}
                                >
                                    {run.head_branch}
                                </span>
                            </>
                        ) : null}
                        {run.head_sha ? (
                            <>
                                <span aria-hidden="true" className="shrink-0 text-ink-faint">
                                    ·
                                </span>
                                <span className="shrink-0 font-mono text-[11px] text-ink-faint" title={run.head_sha}>
                                    {shortSha(run.head_sha)}
                                </span>
                            </>
                        ) : null}
                        {activeJob?.duration_ms !== undefined ? (
                            <>
                                <span aria-hidden="true" className="shrink-0 text-ink-faint">
                                    ·
                                </span>
                                <span className="shrink-0 font-mono text-[11px] whitespace-nowrap text-ink-faint">
                                    {formatDurationMs(activeJob.duration_ms)}
                                </span>
                            </>
                        ) : null}
                    </div>
                </div>

                <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                    <Button
                        size="sm"
                        variant={firstFailureSeq !== null ? 'danger' : 'default'}
                        disabled={firstFailureSeq === null}
                        onClick={jumpToFailure}
                        aria-label="Jump to failure"
                        title="Jump to first failed step or error line (f)"
                    >
                        <span>Jump to failure</span>
                        <Kbd>f</Kbd>
                    </Button>

                    <Popover open={rerunOpen} onOpenChange={setRerunOpen}>
                        <PopoverTrigger
                            disabled={rerunning}
                            className="h-7 px-2.5 text-[12px]"
                            aria-label="Re-run workflow options"
                        >
                            {rerunning ? 'Re-running…' : 'Re-run'}
                        </PopoverTrigger>
                        <PopoverContent align="end" className="w-60 p-2">
                            <PopoverTitle className="px-2 py-1">Re-run workflow</PopoverTitle>
                            <PopoverDescription className="px-2 pb-2">
                                Dispatch a new attempt on GitHub for run #{run.run_id}.
                            </PopoverDescription>
                            <div className="flex flex-col gap-1">
                                <Button
                                    size="sm"
                                    variant="default"
                                    className="w-full justify-start"
                                    onClick={() => void handleRerun(true)}
                                >
                                    Re-run failed jobs
                                </Button>
                                <Button
                                    size="sm"
                                    variant="ghost"
                                    className="w-full justify-start"
                                    onClick={() => void handleRerun(false)}
                                >
                                    Re-run all jobs
                                </Button>
                            </div>
                        </PopoverContent>
                    </Popover>

                    <AlertDialog>
                        <AlertDialogTrigger
                            disabled={!canCancel || cancelling}
                            className="h-7 border-err-border bg-err-bg px-2.5 text-[12px] text-err hover:brightness-110"
                        >
                            {cancelling ? 'Cancelling…' : 'Cancel'}
                        </AlertDialogTrigger>
                        <AlertDialogBackdrop />
                        <AlertDialogContent>
                            <AlertDialogTitle>Cancel job?</AlertDialogTitle>
                            <AlertDialogDescription>
                                Stop{' '}
                                <span className="font-mono text-ink">{activeJob?.name ?? `run #${run.run_id}`}</span>{' '}
                                locally and request cancellation of workflow run #{run.run_id} on GitHub.
                            </AlertDialogDescription>
                            <div className="mt-4 flex items-center justify-end gap-2">
                                <AlertDialogClose value="cancel">Keep running</AlertDialogClose>
                                <AlertDialogClose value="confirm" tone="danger" onClick={() => void handleCancelJob()}>
                                    Cancel job
                                </AlertDialogClose>
                            </div>
                        </AlertDialogContent>
                    </AlertDialog>

                    {onCloseDrawer ? (
                        <Button size="sm" variant="ghost" onClick={onCloseDrawer} aria-label="Close log inspector">
                            Close
                        </Button>
                    ) : null}
                </div>
            </header>

            <div className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border-subtle bg-surface/40 px-4">
                <div className="relative flex min-w-[140px] flex-1 items-center">
                    <Input
                        ref={searchInputRef}
                        type="search"
                        value={searchQuery}
                        onChange={(event) => setSearchQuery(event.target.value)}
                        onKeyDown={(event) => {
                            if (event.key === 'Escape') {
                                event.preventDefault();
                                event.currentTarget.blur();
                                onReturnFocusToBoard?.();
                            }
                        }}
                        aria-label="Search log lines"
                        placeholder="Search logs…"
                        className="h-7 pr-8 text-[12px]"
                    />
                    <Kbd className="pointer-events-none absolute right-2">/</Kbd>
                </div>

                <div className="flex shrink-0 items-center gap-2">
                    <SegmentedControl<LogSourceFilter>
                        aria-label="Filter log source"
                        value={sourceFilter}
                        onValueChange={(value) => {
                            if (value) setSourceFilter(value);
                        }}
                    >
                        <SegmentedControlIndicator />
                        <SegmentedControlItem value="all">All</SegmentedControlItem>
                        <SegmentedControlItem value="wiretap">TAP</SegmentedControlItem>
                        <SegmentedControlItem value="container_stdout">OUT</SegmentedControlItem>
                        <SegmentedControlItem value="container_stderr">ERR</SegmentedControlItem>
                        <SegmentedControlItem value="system">SYS</SegmentedControlItem>
                    </SegmentedControl>

                    <Toggle
                        pressed={tailLocked}
                        onPressedChange={(pressed) => {
                            setTailLocked(pressed);
                            if (pressed) {
                                setUnseenCount(0);
                                if (filteredLinesRef.current.length > 0) {
                                    virtualizer.scrollToIndex(filteredLinesRef.current.length - 1, {
                                        align: 'end',
                                    });
                                }
                            }
                        }}
                        aria-label="Lock auto-scroll tail"
                    >
                        Tail lock
                    </Toggle>
                </div>
            </div>

            {jobs.length > 1 ? (
                <div className="border-b border-border-subtle bg-surface/20 px-3.5">
                    <Tabs
                        value={selectedJobId !== null ? String(selectedJobId) : undefined}
                        onValueChange={(value) => {
                            const nextId = Number(value);
                            if (Number.isFinite(nextId) && nextId > 0) {
                                setSelectedJobId(nextId);
                            }
                        }}
                    >
                        <TabsList aria-label="Jobs in workflow run" className="gap-1 overflow-x-auto border-b-0">
                            {jobs.map((job) => (
                                <TabsTab
                                    key={job.id}
                                    value={String(job.id)}
                                    className="h-8 shrink-0 gap-1.5 px-2.5 text-[12px]"
                                >
                                    <StatusBadge
                                        status={job.status}
                                        conclusion={job.conclusion}
                                        iconOnly
                                        className="border-0 bg-transparent px-0"
                                    />
                                    <span className="max-w-[180px] truncate" title={job.name}>
                                        {job.name}
                                    </span>
                                </TabsTab>
                            ))}
                            <TabsIndicator />
                        </TabsList>
                    </Tabs>
                </div>
            ) : null}

            {steps.length > 0 ? (
                <div
                    data-slot="step-strip"
                    aria-label="Workflow steps"
                    className="flex items-center gap-1.5 overflow-x-auto border-b border-border-subtle bg-log-bg/60 px-3.5 py-1.5"
                >
                    {steps.map((step) => (
                        <button
                            key={step.step_number}
                            type="button"
                            data-step-status={step.status}
                            onClick={() => scrollToSeq(step.first_seq)}
                            title={`${step.step_number}. ${step.step_name} (${step.line_count} lines)`}
                            className={cn(
                                'inline-flex h-6 shrink-0 cursor-pointer items-center gap-1.5 rounded-chip border px-2 font-mono text-[11px] leading-4 transition-colors duration-120 t-tabular',
                                step.status === 'failed' && 'border-err-border bg-err-bg text-err hover:brightness-110',
                                step.status === 'in_progress' &&
                                    'border-warn-border bg-warn-bg text-warn hover:brightness-110',
                                step.status === 'completed' &&
                                    'border-border bg-surface text-ink-soft hover:border-border-strong hover:text-ink',
                            )}
                        >
                            <StatusBadge status={step.status} iconOnly className="border-0 bg-transparent px-0 py-0" />
                            <span className="max-w-[160px] truncate">{step.step_name}</span>
                        </button>
                    ))}
                </div>
            ) : null}

            <div className="relative min-h-0 flex-1 bg-log-bg text-log-ink">
                {jobsError ? (
                    <div className="flex h-full items-center justify-center p-6 text-center text-[12px] text-err">
                        {jobsError}
                    </div>
                ) : logsError && lines.length === 0 ? (
                    <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center">
                        <p className="font-mono text-[12px] text-err">{logsError}</p>
                        <Button size="sm" variant="default" onClick={() => setLogsReloadNonce((n) => n + 1)}>
                            Retry
                        </Button>
                    </div>
                ) : jobsLoading || logsLoading ? (
                    <div
                        className="flex h-full items-center justify-center p-6 font-mono text-[12px] text-log-gutter"
                        aria-busy="true"
                    >
                        Loading job logs…
                    </div>
                ) : filteredLines.length === 0 ? (
                    <div className="flex h-full flex-col items-center justify-center gap-1.5 p-6 text-center">
                        <p className="font-mono text-[12px] text-log-ink">
                            {lines.length === 0
                                ? streamStatus === 'streaming'
                                    ? 'Waiting for log output…'
                                    : 'No log lines recorded for this job.'
                                : 'No log lines match the active filter.'}
                        </p>
                        {lines.length > 0 ? (
                            <Button
                                size="sm"
                                variant="default"
                                onClick={() => {
                                    setSearchQuery('');
                                    setSourceFilter('all');
                                }}
                            >
                                Clear log filter
                            </Button>
                        ) : null}
                    </div>
                ) : (
                    <div
                        ref={setScroller}
                        onScroll={handleScroll}
                        data-slot="log-viewport"
                        role="log"
                        aria-label="Job log output"
                        aria-live="off"
                        className="h-full w-full overflow-auto font-mono text-[11.5px] leading-[22px] t-tabular"
                    >
                        <div
                            style={{
                                height: `${Math.max(totalHeight, filteredLines.length * LOG_ROW_HEIGHT)}px`,
                                position: 'relative',
                                width: '100%',
                            }}
                        >
                            {virtualItems.map((item) => {
                                const line = filteredLines[item.index];
                                if (!line) return null;
                                const isHighlighted = highlightedSeq === line.seq;
                                const isStderr = line.source === 'container_stderr';
                                const segments = getParsedAnsiLine(line);

                                return (
                                    <div
                                        key={item.key}
                                        data-log-seq={line.seq}
                                        data-highlighted-line={isHighlighted ? '' : undefined}
                                        style={{
                                            position: 'absolute',
                                            top: `${item.start}px`,
                                            left: 0,
                                            height: `${LOG_ROW_HEIGHT}px`,
                                        }}
                                        className={cn(
                                            'flex min-w-full w-max items-center gap-2 px-3 whitespace-pre',
                                            isStderr && 'bg-[var(--t-log-err-bg)]',
                                            isHighlighted &&
                                                'border-l-[3px] border-l-[var(--t-log-err-rail)] bg-[var(--t-log-err-highlight)] pl-[9px]',
                                        )}
                                    >
                                        <span className="w-10 shrink-0 text-right text-log-gutter select-none">
                                            {line.seq}
                                        </span>
                                        <span className="w-14 shrink-0 text-log-ts select-none">
                                            {formatLogTimestamp(line.timestamp)}
                                        </span>
                                        <LogSourceTag source={line.source} className="shrink-0" />
                                        <span className="flex-1">
                                            {segments.length === 0
                                                ? ' '
                                                : segments.map((seg, segIdx) => (
                                                      <span
                                                          key={segIdx}
                                                          className={cn(
                                                              ansiToneClass(seg.tone),
                                                              seg.bold && 'font-semibold',
                                                          )}
                                                      >
                                                          {seg.text}
                                                      </span>
                                                  ))}
                                        </span>
                                    </div>
                                );
                            })}
                        </div>
                    </div>
                )}

                {!tailLocked && filteredLines.length > 0 ? (
                    <button
                        type="button"
                        data-slot="resume-tail-pill"
                        onClick={resumeTail}
                        className="absolute right-4 bottom-3 inline-flex cursor-pointer items-center gap-1.5 rounded-full border border-accent-border bg-elevated px-3 py-1 font-mono text-[11px] font-medium text-accent shadow-[0_8px_24px_rgba(0,0,0,0.35)] transition-opacity duration-120 hover:opacity-95 t-tabular"
                    >
                        <span>↓ Resume live tail</span>
                        {unseenCount > 0 ? <span>(+{unseenCount})</span> : null}
                    </button>
                ) : null}
            </div>
        </section>
    );
}
