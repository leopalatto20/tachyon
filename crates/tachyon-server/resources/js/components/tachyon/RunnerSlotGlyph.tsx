import { StatusGlyph } from '@/components/tachyon/StatusGlyph';
import type { HostRunnerSlot, RunnerSlotState, SemanticTone } from '@/types';

export const SLOT_TONE: Record<RunnerSlotState, SemanticTone> = {
    running: 'ok',
    provisioning: 'info',
    cleaning: 'drain',
    idle: 'muted',
};

export const SLOT_LABEL: Record<RunnerSlotState, string> = {
    running: 'Running',
    provisioning: 'Provisioning',
    cleaning: 'Cleaning',
    idle: 'Idle',
};

export function SlotGlyph({ state }: { state: RunnerSlotState }) {
    if (state === 'running') {
        return (
            <svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true" className="shrink-0">
                <path
                    d="M9.2 1.8L3.8 9h4l-1 5.2L12.2 7h-4l1-5.2Z"
                    stroke="currentColor"
                    strokeWidth="1.4"
                    strokeLinejoin="round"
                />
            </svg>
        );
    }
    if (state === 'provisioning') {
        return <StatusGlyph kind="spinner" size={12} spin />;
    }
    if (state === 'cleaning') {
        return (
            <svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true" className="shrink-0">
                <path
                    d="M11.8 2.2L7.5 6.5M5 6.2L9.8 11M4.2 7.2L2.2 12.2l1.6 1.6 5-2"
                    stroke="currentColor"
                    strokeWidth="1.35"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                />
            </svg>
        );
    }
    return <StatusGlyph kind="dashed-dot" size={12} />;
}

export function buildFallbackSlots(total: number, busy: number): HostRunnerSlot[] {
    const count = Math.max(0, Math.min(total, 32));
    return Array.from({ length: count }, (_, idx) => ({
        id: -(idx + 1),
        slot_index: idx,
        name: `slot-${idx}`,
        state: idx < busy ? 'running' : 'idle',
    }));
}
