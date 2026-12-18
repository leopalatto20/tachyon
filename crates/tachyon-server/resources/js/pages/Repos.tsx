import { Head, usePage } from '@inertiajs/react';

import type { SharedPageProps } from '@/types';

export default function Repos() {
    const { tailscaleUser, nodeStatus } = usePage<SharedPageProps>().props;

    return (
        <>
            <Head title="Repos — Tachyon" />
            <div className="bg-ground text-ink flex min-h-screen items-center justify-center px-6">
                <main className="bg-surface border-border rounded-panel flex w-full max-w-lg flex-col gap-3 border px-5 py-4">
                    <div className="flex items-center justify-between gap-3">
                        <h1 className="text-sm font-semibold tracking-tight">Repos</h1>
                        <span className="bg-muted-bg border-border text-ink-soft rounded-chip t-tabular border px-2 py-0.5 font-mono text-xs">
                            {nodeStatus.status}
                        </span>
                    </div>
                    <p className="text-ink-soft text-[13px] leading-[18px]">
                        Connected GitHub repositories and admission controls will render here.
                    </p>
                    {tailscaleUser ? <p className="text-ink-faint font-mono text-xs">{tailscaleUser.login}</p> : null}
                </main>
            </div>
        </>
    );
}
