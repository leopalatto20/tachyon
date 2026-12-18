export type LogSource = 'wiretap' | 'container_stdout' | 'container_stderr' | 'system';

export type StepLogStatus = 'in_progress' | 'completed' | 'failed';

export interface JobLogLine {
    seq: number;
    step_number?: number;
    step_name?: string;
    source: LogSource;
    timestamp: string;
    line: string;
}

export interface JobLogStepSummary {
    step_number: number;
    step_name: string;
    status: StepLogStatus;
    line_count: number;
    first_seq: number;
    last_seq: number;
}

export interface JobLogsResponse {
    job_id: number;
    total_lines: number;
    truncated: boolean;
    steps: JobLogStepSummary[];
    lines: JobLogLine[];
}

export interface JobLogStreamComplete {
    job_id: number;
    status: string;
    conclusion?: string;
    last_seq: number;
}

export interface LogPruneResponse {
    removed_files: number;
    reclaimed_bytes: number;
    retained_files: number;
}
