export type SemanticTone = 'ok' | 'warn' | 'err' | 'info' | 'drain' | 'muted';

export type ApiErrorCode = 'invalid_request' | 'unauthenticated' | 'forbidden' | 'not_found' | 'conflict' | 'internal';

export interface ApiErrorResponse {
    code: ApiErrorCode;
    message: string;
    details?: string;
}

export type HealthStatus = 'ok' | 'degraded';

export interface HealthResponse {
    status: HealthStatus;
    service: string;
    version: string;
}
