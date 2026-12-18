import type {
    ApiErrorResponse,
    AvailableRepositoryResponse,
    CachePruneRequest,
    CachePruneResponse,
    CacheStatsResponse,
    GithubAppSetupRequest,
    GithubAppStatusResponse,
    GithubManifestStartRequest,
    GithubManifestStartResponse,
    HostAdmissionResponse,
    HostStatusResponse,
    JobCancelResponse,
    JobLogsResponse,
    RegisterRepositoryRequest,
    RepositoryResponse,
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

async function requestEmpty(url: string, init?: RequestInit): Promise<void> {
    const headers = new Headers(init?.headers);
    if (!headers.has('Accept')) {
        headers.set('Accept', 'application/json');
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

export function fetchGithubStatus(signal?: AbortSignal): Promise<GithubAppStatusResponse> {
    return requestJson<GithubAppStatusResponse>('/api/v1/github/status', { signal });
}

export function startGithubManifest(body: GithubManifestStartRequest = {}): Promise<GithubManifestStartResponse> {
    return requestJson<GithubManifestStartResponse>('/api/v1/github/manifest', {
        method: 'POST',
        body: JSON.stringify(body),
    });
}

export function setupGithubManual(body: GithubAppSetupRequest): Promise<GithubAppStatusResponse> {
    return requestJson<GithubAppStatusResponse>('/api/v1/github/setup', {
        method: 'POST',
        body: JSON.stringify(body),
    });
}

export function fetchRepositories(signal?: AbortSignal): Promise<RepositoryResponse[]> {
    return requestJson<RepositoryResponse[]>('/api/v1/repos', { signal });
}

export function fetchAvailableRepositories(signal?: AbortSignal): Promise<AvailableRepositoryResponse[]> {
    return requestJson<AvailableRepositoryResponse[]>('/api/v1/repos?available=true', { signal });
}

export function registerRepository(body: RegisterRepositoryRequest): Promise<RepositoryResponse> {
    return requestJson<RepositoryResponse>('/api/v1/repos', {
        method: 'POST',
        body: JSON.stringify(body),
    });
}

export interface RepositoryPatchRequest {
    labels?: string[] | null;
    max_concurrency?: number;
    docker_enabled?: boolean;
    timeout_seconds?: number;
    extra_env?: Record<string, string | null>;
}

export function patchRepository(id: number, patch: RepositoryPatchRequest): Promise<RepositoryResponse> {
    return requestJson<RepositoryResponse>(`/api/v1/repos/${id}`, {
        method: 'PATCH',
        body: JSON.stringify(patch),
    });
}

export function pauseRepository(id: number): Promise<RepositoryResponse> {
    return requestJson<RepositoryResponse>(`/api/v1/repos/${id}/pause`, {
        method: 'POST',
    });
}

export function resumeRepository(id: number): Promise<RepositoryResponse> {
    return requestJson<RepositoryResponse>(`/api/v1/repos/${id}/resume`, {
        method: 'POST',
    });
}

export function deleteRepository(id: number): Promise<void> {
    return requestEmpty(`/api/v1/repos/${id}`, {
        method: 'DELETE',
    });
}

export function fetchCacheStats(signal?: AbortSignal): Promise<CacheStatsResponse> {
    return requestJson<CacheStatsResponse>('/api/v1/cache', { signal });
}

export function pruneCache(body: CachePruneRequest = {}): Promise<CachePruneResponse> {
    return requestJson<CachePruneResponse>('/api/v1/cache/prune', {
        method: 'POST',
        body: JSON.stringify(body),
    });
}

export function drainHost(): Promise<HostAdmissionResponse> {
    return requestJson<HostAdmissionResponse>('/api/v1/host/drain', {
        method: 'POST',
    });
}

export function resumeHost(): Promise<HostAdmissionResponse> {
    return requestJson<HostAdmissionResponse>('/api/v1/host/resume', {
        method: 'POST',
    });
}
