export type JobStatus = 'queued' | 'in_progress' | 'completed' | 'cancelled' | 'failed';

export type JobConclusion =
    | 'success'
    | 'failure'
    | 'cancelled'
    | 'timed_out'
    | 'skipped'
    | 'neutral'
    | 'action_required'
    | 'stale';

export type RunStatus = 'queued' | 'in_progress' | 'completed';

export interface RunJobCounts {
    total: number;
    queued: number;
    in_progress: number;
    succeeded: number;
    failed: number;
    cancelled: number;
    skipped: number;
}

export interface RunResponse {
    run_id: number;
    run_attempt: number;
    repository_id: number;
    repository: string;
    workflow_name?: string;
    head_sha?: string;
    head_branch?: string;
    status: RunStatus;
    conclusion?: JobConclusion;
    jobs: RunJobCounts;
    queued_at?: string;
    started_at?: string;
    completed_at?: string;
}

export interface RunListResponse {
    runs: RunResponse[];
    next_cursor?: string;
}

export interface FailedStepResponse {
    number: number;
    name: string;
    conclusion: string;
    error_tail: string[];
}

export interface RunJobResponse {
    id: number;
    github_job_id: number;
    name: string;
    status: JobStatus;
    conclusion?: JobConclusion;
    labels: string[];
    started_at?: string;
    completed_at?: string;
    duration_ms?: number;
    failed_steps: FailedStepResponse[];
}

export interface RunLookupResponse {
    run: RunResponse;
    jobs: RunJobResponse[];
}

export type JobEventKind =
    | 'job_queued'
    | 'job_started'
    | 'job_completed'
    | 'status_changed'
    | 'slot_assigned'
    | 'log_chunk'
    | 'step_started'
    | 'step_completed'
    | 'step_failed'
    | 'error'
    | 'metric';

export type JobEventLevel = 'debug' | 'info' | 'warn' | 'error';

export interface PollEvent {
    id: number;
    job_id: number;
    job_name: string;
    run_id: number;
    sequence: number;
    kind: JobEventKind;
    level: JobEventLevel;
    message: string;
    occurred_at: string;
    step_number?: number;
    step_name?: string;
    conclusion?: string;
    error_tail?: string[];
}

export interface PollSummary {
    jobs: RunJobCounts;
    runs: RunResponse[];
}

export interface PollResponse {
    cursor: number;
    done: boolean;
    failed: boolean;
    timed_out: boolean;
    events: PollEvent[];
    summary: PollSummary;
}

export type CancelOutcome = 'cancelled' | 'already_terminal';

export interface JobCancelResponse {
    job_id: number;
    run_id: number;
    status: JobStatus;
    conclusion?: JobConclusion;
    outcome: CancelOutcome;
    upstream_run_cancelled: boolean;
    executor_signalled: boolean;
}

export interface RunRerunRequest {
    failed_only?: boolean;
}

export type RerunOutcome = 'requested' | 'already_running' | 'no_failed_jobs';

export interface RunRerunResponse {
    run_id: number;
    run_attempt: number;
    failed_only: boolean;
    outcome: RerunOutcome;
}
