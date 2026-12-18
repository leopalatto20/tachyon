import type {
    ApiErrorResponse,
    HostStatusResponse,
    JobCancelResponse,
    JobLogsResponse,
    RunListResponse,
    RunLookupResponse,
    RunRerunRequest,
    RunRerunResponse,
} from '@/types';

export class ApiClientError extends Error {
    readonly status: number;
    readonly code?: string;
    readonly details?: string;

    constructor(message: string, status: number, code?: string, details?: string) {
        super(message);
        this.name = 'ApiClientError';
        this.status = status;
        this.code = code;
        this.details = details;
    }
}

async function requestJson<T>(url: string, init?: RequestInit): Promise<T> {
    const headers = new Headers(init?.headers);
    if (!headers.has('Accept')) {
        headers.set('Accept', 'application/json');
    }
    if (init?.body && !headers.has('Content-Type')) {
        headers.set('Content-Type', 'application/json');
    }

    const response = await fetch(url, {
        ...init,
        headers,
    });

    if (!response.ok) {
        let message = `Request failed with status ${response.status}`;
        let code: string | undefined;
        let details: string | undefined;
        try {
            const payload = (await response.json()) as Partial<ApiErrorResponse>;
            if (payload.message) {
                message = payload.message;
                code = payload.code;
                details = payload.details;
            }
        } catch {
            // Keep default status message when body is not JSON.
        }
        throw new ApiClientError(message, response.status, code, details);
    }

    return (await response.json()) as T;
}

export function fetchHostStatus(signal?: AbortSignal): Promise<HostStatusResponse> {
    return requestJson<HostStatusResponse>('/api/v1/host/status', { signal });
}

export interface FetchRunsOptions {
    repo?: string;
    branch?: string;
    sha?: string;
    cursor?: string;
    limit?: number;
    signal?: AbortSignal;
}

export function fetchRuns(options: FetchRunsOptions = {}): Promise<RunListResponse> {
    const params = new URLSearchParams();
    if (options.repo) params.set('repo', options.repo);
    if (options.branch) params.set('branch', options.branch);
    if (options.sha) params.set('sha', options.sha);
    if (options.cursor) params.set('cursor', options.cursor);
    if (options.limit !== undefined) params.set('limit', String(options.limit));
    const query = params.toString();
    return requestJson<RunListResponse>(query ? `/api/v1/runs?${query}` : '/api/v1/runs', {
        signal: options.signal,
    });
}

export function fetchRunLookup(repo: string | number, runId: number, signal?: AbortSignal): Promise<RunLookupResponse> {
    const params = new URLSearchParams({
        repo: String(repo),
        run_id: String(runId),
    });
    return requestJson<RunLookupResponse>(`/api/v1/runs/lookup?${params.toString()}`, { signal });
}

export function fetchJobLogs(
    jobId: number,
    options?: { tail?: number; afterSeq?: number; signal?: AbortSignal },
): Promise<JobLogsResponse> {
    const params = new URLSearchParams();
    if (options?.tail !== undefined) params.set('tail', String(options.tail));
    if (options?.afterSeq !== undefined) params.set('after_seq', String(options.afterSeq));
    const query = params.toString();
    return requestJson<JobLogsResponse>(query ? `/api/v1/jobs/${jobId}/logs?${query}` : `/api/v1/jobs/${jobId}/logs`, {
        signal: options?.signal,
    });
}

export function jobLogStreamUrl(jobId: number, lastEventId?: number): string {
    if (lastEventId && lastEventId > 0) {
        return `/api/v1/jobs/${jobId}/logs/stream?last_event_id=${lastEventId}`;
    }
    return `/api/v1/jobs/${jobId}/logs/stream`;
}

export function cancelJob(jobId: number): Promise<JobCancelResponse> {
    return requestJson<JobCancelResponse>(`/api/v1/jobs/${jobId}/cancel`, {
        method: 'POST',
    });
}

export function rerunRun(runId: number, body: RunRerunRequest = {}): Promise<RunRerunResponse> {
    return requestJson<RunRerunResponse>(`/api/v1/runs/${runId}/rerun`, {
        method: 'POST',
        body: JSON.stringify(body),
    });
}
