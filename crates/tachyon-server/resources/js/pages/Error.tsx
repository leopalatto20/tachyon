import { Head } from '@inertiajs/react';

interface Props {
    error: {
        status: number;
        message: string;
    };
}

export default function Error({ error }: Props) {
    return (
        <>
            <Head title={`${error.status} — Tachyon`} />
            <div className="bg-ground text-ink flex min-h-screen items-center justify-center px-6">
                <main className="bg-surface border-border rounded-panel flex max-w-md items-center gap-4 border px-5 py-4">
                    <span
                        data-status="failed"
                        data-tone="err"
                        className="bg-err-bg border-err-border text-err rounded-chip t-tabular border px-2 py-0.5 font-mono text-sm font-semibold"
                    >
                        {error.status}
                    </span>
                    <p className="text-ink-soft min-w-0 text-[13px] leading-[18px]">{error.message}</p>
                </main>
            </div>
        </>
    );
}
