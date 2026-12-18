import { Head, usePage } from '@inertiajs/react';

import { MonoChip, StatusBadge } from '@/components/tachyon';
import type { SharedPageProps } from '@/types';

export default function Host() {
    const { nodeStatus } = usePage<SharedPageProps>().props;

    return (
        <>
            <Head title="Host & Cache — Tachyon" />
            <div className="flex flex-1 flex-col gap-4 p-4 sm:p-5">
                <section className="flex flex-wrap items-center justify-between gap-3 border-b border-border-subtle pb-3">
                    <div className="min-w-0">
                        <h1 className="text-[18px] leading-6 font-semibold tracking-[-0.02em] text-ink">
                            Host &amp; Cache
                        </h1>
                        <p className="mt-0.5 text-[11.5px] leading-4 text-ink-soft">
                            Local node telemetry, NVMe cache utilization, manual prune, and node drain controls.
                        </p>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                        <MonoChip>
                            {nodeStatus.slots_busy}/{nodeStatus.slots_total} slots
                        </MonoChip>
                        <StatusBadge status={nodeStatus.status} />
                    </div>
                </section>

                <section className="rounded-panel border border-border bg-surface p-4">
                    <h2 className="text-[13px] leading-[18px] font-semibold tracking-[-0.01em] text-ink">
                        Node Telemetry &amp; Cache Storage
                    </h2>
                    <p className="mt-2 text-[13px] leading-[18px] text-ink-soft">
                        Disk usage gauges, cache hit-rate statistics, prune confirmation, and drain toggle mount here.
                    </p>
                </section>
            </div>
        </>
    );
}
