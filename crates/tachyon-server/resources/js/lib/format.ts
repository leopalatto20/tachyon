export function formatBytes(bytes: number): string {
    if (!Number.isFinite(bytes) || bytes < 0) {
        return '0 B';
    }
    const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
    let value = bytes;
    let unitIndex = 0;
    while (value >= 1024 && unitIndex < units.length - 1) {
        value /= 1024;
        unitIndex += 1;
    }
    const digits = unitIndex === 0 ? 0 : value >= 100 ? 0 : 1;
    return `${value.toFixed(digits)} ${units[unitIndex]}`;
}

export function formatDurationMs(ms: number | null | undefined): string {
    if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) {
        return '—';
    }
    const totalSeconds = Math.floor(ms / 1000);
    if (totalSeconds < 60) {
        return `${totalSeconds}s`;
    }
    const hours = Math.floor(totalSeconds / 3600);
    const minutes = Math.floor((totalSeconds % 3600) / 60);
    const seconds = totalSeconds % 60;
    if (hours > 0) {
        return `${hours}h ${String(minutes).padStart(2, '0')}m`;
    }
    return `${minutes}m ${String(seconds).padStart(2, '0')}s`;
}

export function formatElapsed(startedAt: string | undefined, nowMs: number, completedAt?: string): string {
    if (!startedAt) {
        return '—';
    }
    const startMs = Date.parse(startedAt);
    if (Number.isNaN(startMs)) {
        return '—';
    }
    const endMs = completedAt ? Date.parse(completedAt) : nowMs;
    if (Number.isNaN(endMs)) {
        return '—';
    }
    return formatDurationMs(Math.max(0, endMs - startMs));
}

export function shortSha(sha: string | undefined): string {
    if (!sha) {
        return '';
    }
    return sha.slice(0, 7);
}

export function formatLogTimestamp(iso: string): string {
    const parsed = Date.parse(iso);
    if (Number.isNaN(parsed)) {
        return '--:--:--';
    }
    const date = new Date(parsed);
    const hh = String(date.getUTCHours()).padStart(2, '0');
    const mm = String(date.getUTCMinutes()).padStart(2, '0');
    const ss = String(date.getUTCSeconds()).padStart(2, '0');
    return `${hh}:${mm}:${ss}`;
}

export function formatPercent(value: number | null | undefined): string {
    if (value === null || value === undefined || !Number.isFinite(value)) {
        return '—';
    }
    const clamped = Math.max(0, Math.min(100, value));
    return `${Math.round(clamped)}%`;
}

export function computeDurationMs(startedAt: string | undefined, completedAt: string | undefined): number | null {
    if (!startedAt || !completedAt) {
        return null;
    }
    const startMs = Date.parse(startedAt);
    const endMs = Date.parse(completedAt);
    if (Number.isNaN(startMs) || Number.isNaN(endMs) || endMs < startMs) {
        return null;
    }
    return endMs - startMs;
}

export function computePercentile(values: number[], percentile: number): number | null {
    const valid = values.filter((v) => Number.isFinite(v) && v >= 0).sort((a, b) => a - b);
    if (valid.length === 0) {
        return null;
    }
    const clamped = Math.max(0, Math.min(1, percentile));
    const index = Math.min(valid.length - 1, Math.max(0, Math.ceil(clamped * valid.length) - 1));
    return valid[index] ?? null;
}

export function formatRelativeTime(iso: string | undefined, nowMs: number = Date.now()): string {
    if (!iso) {
        return '—';
    }
    const parsed = Date.parse(iso);
    if (Number.isNaN(parsed)) {
        return '—';
    }
    const diffSeconds = Math.max(0, Math.floor((nowMs - parsed) / 1000));
    if (diffSeconds < 10) return 'just now';
    if (diffSeconds < 60) return `${diffSeconds}s ago`;
    const minutes = Math.floor(diffSeconds / 60);
    if (minutes < 60) return `${minutes}m ago`;
    const hours = Math.floor(minutes / 60);
    if (hours < 24) return `${hours}h ago`;
    const days = Math.floor(hours / 24);
    return `${days}d ago`;
}

export function formatShortTimestamp(iso: string | undefined): string {
    if (!iso) {
        return '—';
    }
    const parsed = Date.parse(iso);
    if (Number.isNaN(parsed)) {
        return '—';
    }
    const d = new Date(parsed);
    const month = String(d.getUTCMonth() + 1).padStart(2, '0');
    const day = String(d.getUTCDate()).padStart(2, '0');
    const hh = String(d.getUTCHours()).padStart(2, '0');
    const mm = String(d.getUTCMinutes()).padStart(2, '0');
    return `${month}-${day} ${hh}:${mm}Z`;
}
