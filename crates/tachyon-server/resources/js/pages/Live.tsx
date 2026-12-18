import { Head, usePage } from '@inertiajs/react';

import { MonoChip, StatusBadge } from '@/components/tachyon';
import { Kbd } from '@/components/ui';
import type { SharedPageProps } from '@/types';

export default function Live() {
    const { nodeStatus } = usePage<SharedPageProps>().props;

    return (
        <>
            <Head title="Live — Tachyon" />
            <div className="flex flex-1 flex-col gap-4 p-4 sm:p-5">
                <section className="flex flex-wrap items-center justify-between gap-3 border-b border-border-subtle pb-3">
                    <div className="min-w-0">
                        <h1 className="text-[18px] leading-6 font-semibold tracking-[-0.02em] text-ink">
                            Live Run Board
                        </h1>
                        <p className="mt-0.5 text-[11.5px] leading-4 text-ink-soft">
                            Real-time runner slot occupancy, active workflow jobs, and streaming log inspector.
                        </p>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                        <MonoChip>
                            {nodeStatus.slots_busy}/{nodeStatus.slots_total} slots busy
                        </MonoChip>
                        <StatusBadge status={nodeStatus.status} />
                    </div>
                </section>

                <section className="rounded-panel border border-border bg-surface p-4">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                        <h2 className="text-[13px] leading-[18px] font-semibold tracking-[-0.01em] text-ink">
                            Active Execution Stream
                        </h2>
                        <span className="inline-flex items-center gap-1.5 text-[11.5px] text-ink-faint">
                            <span>Press</span>
                            <Kbd>⌘K</Kbd>
                            <span>to jump anywhere</span>
                        </span>
                    </div>
                    <p className="mt-2 text-[13px] leading-[18px] text-ink-soft">
                        Host telemetry strip, runner slot occupancy bar, and resizable log inspector mount here.
                    </p>
                </section>
            </div>
        </>
    );
}
