import { Head, usePage } from '@inertiajs/react';

import { MonoChip, StatusBadge } from '@/components/tachyon';
import type { SharedPageProps } from '@/types';

export default function Runs() {
    const { nodeStatus } = usePage<SharedPageProps>().props;

    return (
        <>
            <Head title="History — Tachyon" />
            <div className="flex flex-1 flex-col gap-4 p-4 sm:p-5">
                <section className="flex flex-wrap items-center justify-between gap-3 border-b border-border-subtle pb-3">
                    <div className="min-w-0">
                        <h1 className="text-[18px] leading-6 font-semibold tracking-[-0.02em] text-ink">Run History</h1>
                        <p className="mt-0.5 text-[11.5px] leading-4 text-ink-soft">
                            Filterable workflow run history, P50/P95 duration metrics, and archived job logs.
                        </p>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                        {nodeStatus.hostname ? <MonoChip>{nodeStatus.hostname}</MonoChip> : null}
                        <StatusBadge status={nodeStatus.status} />
                    </div>
                </section>

                <section className="rounded-panel border border-border bg-surface p-4">
                    <h2 className="text-[13px] leading-[18px] font-semibold tracking-[-0.01em] text-ink">
                        Workflow Runs
                    </h2>
                    <p className="mt-2 text-[13px] leading-[18px] text-ink-soft">
                        Dense run history table with repository, branch, status, and conclusion filters mounts here.
                    </p>
                </section>
            </div>
        </>
    );
}
