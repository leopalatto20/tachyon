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
