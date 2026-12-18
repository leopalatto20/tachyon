import { type FormEvent, useEffect, useState } from 'react';

import { MonoChip } from '@/components/tachyon';
import {
    Button,
    Dialog,
    DialogBackdrop,
    DialogClose,
    DialogContent,
    DialogDescription,
    DialogTitle,
    DialogViewport,
    Field,
    FieldDescription,
    FieldError,
    FieldLabel,
    Input,
    toast,
} from '@/components/ui';
import { setupGithubManual, startGithubManifest } from '@/lib/api';
import { formatShortTimestamp } from '@/lib/format';
import type { GithubAppSetupRequest, GithubAppStatusResponse, GithubManifestStartResponse } from '@/types';

export interface GitHubAppCardProps {
    status: GithubAppStatusResponse | null;
    loading: boolean;
    error: string | null;
    onRefreshStatus: () => Promise<GithubAppStatusResponse | null>;
    onStatusUpdated: (next: GithubAppStatusResponse) => void;
    manifestOpen: boolean;
    onManifestOpenChange: (open: boolean) => void;
    manualOpen: boolean;
    onManualOpenChange: (open: boolean) => void;
}

export function GitHubAppCard({
    status,
    loading,
    error,
    onRefreshStatus,
    onStatusUpdated,
    manifestOpen,
    onManifestOpenChange,
    manualOpen,
    onManualOpenChange,
}: GitHubAppCardProps) {
    // Manifest wizard state
    const [appName, setAppName] = useState('');
    const [organization, setOrganization] = useState('');
    const [manifestWebhookUrl, setManifestWebhookUrl] = useState('');
    const [manifestSubmitting, setManifestSubmitting] = useState(false);
    const [manifestError, setManifestError] = useState<string | null>(null);
    const [manifestResult, setManifestResult] = useState<GithubManifestStartResponse | null>(null);
    const [checkingStatus, setCheckingStatus] = useState(false);

    // Manual import state
    const [manualAppId, setManualAppId] = useState('');
    const [manualSlug, setManualSlug] = useState('');
    const [manualName, setManualName] = useState('');
    const [manualWebhookUrl, setManualWebhookUrl] = useState('');
    const [manualWebhookSecret, setManualWebhookSecret] = useState('');
    const [manualPrivateKeyPem, setManualPrivateKeyPem] = useState('');
    const [manualSubmitting, setManualSubmitting] = useState(false);
    const [manualError, setManualError] = useState<string | null>(null);
    const [manualFieldErrors, setManualFieldErrors] = useState<Partial<Record<string, string>>>({});

    useEffect(() => {
        if (!manifestOpen) {
            setManifestError(null);
        }
    }, [manifestOpen]);

    useEffect(() => {
        if (!manualOpen) {
            setManualError(null);
            setManualFieldErrors({});
        }
    }, [manualOpen]);

    const handleStartManifest = async (event: FormEvent) => {
        event.preventDefault();
        setManifestError(null);
        setManifestSubmitting(true);

        try {
            const payload: { app_name?: string; organization?: string; webhook_url?: string } = {};
            if (appName.trim()) payload.app_name = appName.trim();
            if (organization.trim()) payload.organization = organization.trim();
            if (manifestWebhookUrl.trim()) payload.webhook_url = manifestWebhookUrl.trim();

            const result = await startGithubManifest(payload);
            setManifestResult(result);
            toast.success('GitHub App manifest prepared');
        } catch (err) {
            const message = err instanceof Error ? err.message : 'Failed to prepare GitHub App manifest';
            setManifestError(message);
            toast.error(message);
        } finally {
            setManifestSubmitting(false);
        }
    };

    const handleCheckConnection = async () => {
        setCheckingStatus(true);
        try {
            const next = await onRefreshStatus();
            if (next?.configured) {
                toast.success(`Connected to ${next.name ?? next.slug ?? 'GitHub App'}`);
                onManifestOpenChange(false);
                setManifestResult(null);
            } else {
                toast.info('GitHub App is not paired yet. Complete setup on GitHub first.');
            }
        } catch (err) {
            const message = err instanceof Error ? err.message : 'Unable to check GitHub App status';
            toast.error(message);
        } finally {
            setCheckingStatus(false);
        }
    };

    const handleManualSubmit = async (event: FormEvent) => {
        event.preventDefault();
        setManualError(null);

        const nextErrors: Partial<Record<string, string>> = {};
        const parsedAppId = Number(manualAppId.trim());
        if (!manualAppId.trim() || !Number.isInteger(parsedAppId) || parsedAppId <= 0) {
            nextErrors.app_id = 'Enter a valid positive integer App ID.';
        }
        if (!manualSlug.trim()) {
            nextErrors.slug = 'App slug is required.';
        }
        if (!manualWebhookUrl.trim()) {
            nextErrors.webhook_url = 'Webhook URL is required.';
        }
        if (!manualWebhookSecret.trim()) {
            nextErrors.webhook_secret = 'Webhook secret is required.';
        }
        if (!manualPrivateKeyPem.trim()) {
            nextErrors.private_key_pem = 'RSA private key PEM is required.';
        }

        if (Object.keys(nextErrors).length > 0) {
            setManualFieldErrors(nextErrors);
            return;
        }

        setManualFieldErrors({});
        setManualSubmitting(true);

        try {
            const body: GithubAppSetupRequest = {
                app_id: parsedAppId,
                slug: manualSlug.trim(),
                webhook_url: manualWebhookUrl.trim(),
                webhook_secret: manualWebhookSecret.trim(),
                private_key_pem: manualPrivateKeyPem.trim(),
                ...(manualName.trim() ? { name: manualName.trim() } : {}),
            };
            const updated = await setupGithubManual(body);
            onStatusUpdated(updated);
            onManualOpenChange(false);
            setManualWebhookSecret('');
            setManualPrivateKeyPem('');
            toast.success(`GitHub App ${updated.name ?? updated.slug ?? ''} configured`);
        } catch (err) {
            const message = err instanceof Error ? err.message : 'Failed to save GitHub App credentials';
            setManualError(message);
            toast.error(message);
        } finally {
            setManualSubmitting(false);
        }
    };

    const launchHref = manifestResult?.launch_url ?? manifestResult?.action_url;

    return (
        <>
            <section
                aria-label="GitHub App status"
                className="rounded-panel border border-border bg-surface p-4"
                data-slot="github-app-card"
            >
                {loading && !status ? (
                    <div className="flex items-center justify-between gap-3">
                        <div className="flex flex-col gap-1.5">
                            <div className="h-4 w-40 rounded-chip bg-elevated" />
                            <div className="h-3 w-64 rounded-chip bg-elevated" />
                        </div>
                        <div className="h-8 w-28 rounded-control bg-elevated" />
                    </div>
                ) : error && !status ? (
                    <div className="flex flex-wrap items-center justify-between gap-3">
                        <div className="min-w-0">
                            <div className="flex items-center gap-2">
                                <span
                                    data-status="error"
                                    data-tone="err"
                                    className="inline-flex items-center gap-1.5 rounded-chip border border-err-border bg-err-bg px-2 py-0.5 text-[11.5px] font-medium text-err"
                                >
                                    <svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true">
                                        <circle cx="8" cy="8" r="6" stroke="currentColor" strokeWidth="1.5" />
                                        <path
                                            d="M5.75 5.75L10.25 10.25M10.25 5.75L5.75 10.25"
                                            stroke="currentColor"
                                            strokeWidth="1.5"
                                            strokeLinecap="round"
                                        />
                                    </svg>
                                    Status Unavailable
                                </span>
                                <h2 className="text-[13px] leading-[18px] font-semibold tracking-[-0.01em] text-ink">
                                    GitHub App
                                </h2>
                            </div>
                            <p className="mt-1.5 text-[12px] leading-4 text-err">{error}</p>
                        </div>
                        <Button size="sm" onClick={() => void onRefreshStatus()}>
                            Retry
                        </Button>
                    </div>
                ) : status?.configured ? (
                    <div className="flex flex-col gap-3">
                        <div className="flex flex-wrap items-start justify-between gap-3">
                            <div className="min-w-0 flex-1">
                                <div className="flex flex-wrap items-center gap-2">
                                    <span
                                        data-status="connected"
                                        data-tone="ok"
                                        className="inline-flex items-center gap-1.5 rounded-chip border border-ok-border bg-ok-bg px-2 py-0.5 text-[11.5px] leading-4 font-medium text-ok"
                                    >
                                        <svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true">
                                            <circle cx="8" cy="8" r="6" stroke="currentColor" strokeWidth="1.5" />
                                            <path
                                                d="M5.25 8.15L7.1 10L10.85 6.25"
                                                stroke="currentColor"
                                                strokeWidth="1.5"
                                                strokeLinecap="round"
                                                strokeLinejoin="round"
                                            />
                                        </svg>
                                        Connected
                                    </span>
                                    <h2
                                        className="min-w-0 truncate text-[13px] leading-[18px] font-semibold tracking-[-0.01em] text-ink"
                                        title={status.name ?? status.slug ?? 'GitHub App'}
                                    >
                                        {status.name ?? status.slug ?? 'GitHub App'}
                                    </h2>
                                    {status.slug && status.name && status.slug !== status.name ? (
                                        <MonoChip title={status.slug}>{status.slug}</MonoChip>
                                    ) : null}
                                    {status.configured_via ? (
                                        <MonoChip
                                            data-configured-via={status.configured_via}
                                            tone={status.configured_via === 'manifest' ? 'ok' : 'muted'}
                                        >
                                            {status.configured_via}
                                        </MonoChip>
                                    ) : null}
                                </div>
                            </div>

                            <div className="flex shrink-0 flex-wrap items-center gap-2">
                                {status.html_url ? (
                                    <a
                                        href={status.html_url}
                                        target="_blank"
                                        rel="noreferrer"
                                        className="inline-flex h-7 items-center gap-1.5 rounded-control border border-border bg-control px-2.5 text-[12px] font-medium text-ink transition-colors duration-120 hover:border-border-strong hover:bg-control-hover"
                                    >
                                        Manage on GitHub
                                        <svg width="11" height="11" viewBox="0 0 16 16" fill="none" aria-hidden="true">
                                            <path
                                                d="M6 3H13V10M13 3L3 13"
                                                stroke="currentColor"
                                                strokeWidth="1.5"
                                                strokeLinecap="round"
                                                strokeLinejoin="round"
                                            />
                                        </svg>
                                    </a>
                                ) : null}
                                <Button size="sm" variant="ghost" onClick={() => onManualOpenChange(true)}>
                                    Manual Import
                                </Button>
                                <Button
                                    size="sm"
                                    onClick={() => {
                                        setManifestResult(null);
                                        onManifestOpenChange(true);
                                    }}
                                >
                                    Re-pair App
                                </Button>
                            </div>
                        </div>

                        <dl className="grid grid-cols-1 gap-2 border-t border-border-subtle pt-3 sm:grid-cols-3">
                            <div className="min-w-0">
                                <dt className="text-[11px] leading-4 text-ink-faint">App ID</dt>
                                <dd className="mt-0.5 font-mono text-[12.5px] leading-[18px] font-medium text-ink t-tabular">
                                    {status.app_id ?? '—'}
                                </dd>
                            </div>
                            <div className="min-w-0">
                                <dt className="text-[11px] leading-4 text-ink-faint">Installations</dt>
                                <dd className="mt-0.5 font-mono text-[12.5px] leading-[18px] font-medium text-ink t-tabular">
                                    {status.installation_count}
                                </dd>
                            </div>
                            <div className="min-w-0">
                                <dt className="text-[11px] leading-4 text-ink-faint">Webhook URL</dt>
                                <dd
                                    className="mt-0.5 min-w-0 truncate font-mono text-[12px] leading-[18px] text-ink-soft"
                                    title={status.webhook_url ?? undefined}
                                >
                                    {status.webhook_url ?? '—'}
                                </dd>
                            </div>
                        </dl>
                    </div>
                ) : (
                    <div className="flex flex-wrap items-center justify-between gap-4">
                        <div className="min-w-0 flex-1">
                            <div className="flex flex-wrap items-center gap-2">
                                <span
                                    data-status="unconfigured"
                                    data-tone="warn"
                                    className="inline-flex items-center gap-1.5 rounded-chip border border-warn-border bg-warn-bg px-2 py-0.5 text-[11.5px] leading-4 font-medium text-warn"
                                >
                                    <svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true">
                                        <path
                                            d="M8 2.25L14 13.25H2L8 2.25Z"
                                            stroke="currentColor"
                                            strokeWidth="1.4"
                                            strokeLinejoin="round"
                                        />
                                        <path
                                            d="M8 6.25V9.25M8 11.25H8.01"
                                            stroke="currentColor"
                                            strokeWidth="1.4"
                                            strokeLinecap="round"
                                        />
                                    </svg>
                                    Not Paired
                                </span>
                                <h2 className="text-[13px] leading-[18px] font-semibold tracking-[-0.01em] text-ink">
                                    Pair a GitHub App
                                </h2>
                            </div>
                            <p className="mt-1.5 text-[12.5px] leading-[18px] text-ink-soft">
                                Connect Tachyon to GitHub via the one-click App Manifest flow or import existing App
                                credentials to discover repositories and receive workflow webhooks.
                            </p>
                        </div>

                        <div className="flex shrink-0 flex-wrap items-center gap-2">
                            <Button
                                size="sm"
                                variant="primary"
                                onClick={() => {
                                    setManifestResult(null);
                                    onManifestOpenChange(true);
                                }}
                            >
                                Pair with Manifest
                            </Button>
                            <Button size="sm" onClick={() => onManualOpenChange(true)}>
                                Manual Import
                            </Button>
                        </div>
                    </div>
                )}
            </section>

            {/* Manifest Pairing Wizard Dialog */}
            <Dialog open={manifestOpen} onOpenChange={onManifestOpenChange}>
                <DialogBackdrop />
                <DialogViewport>
                    <DialogContent>
                        <DialogTitle>
                            {manifestResult ? 'Complete GitHub App Creation' : 'Pair GitHub App via Manifest'}
                        </DialogTitle>
                        <DialogDescription>
                            {manifestResult
                                ? 'Review the generated manifest endpoints, then continue to GitHub to create and install the App.'
                                : 'Generate a signed GitHub App manifest with pre-configured permissions and webhook routing.'}
                        </DialogDescription>

                        {manifestResult ? (
                            <div className="mt-4 flex flex-col gap-4">
                                <dl className="flex flex-col gap-2.5 rounded-control border border-border bg-surface p-3">
                                    <div className="min-w-0">
                                        <dt className="text-[11px] leading-4 text-ink-faint">App Name</dt>
                                        <dd className="mt-0.5 font-mono text-[12px] leading-4 text-ink">
                                            {manifestResult.manifest.name}
                                        </dd>
                                    </div>
                                    <div className="min-w-0">
                                        <dt className="text-[11px] leading-4 text-ink-faint">Webhook URL</dt>
                                        <dd
                                            className="mt-0.5 min-w-0 truncate font-mono text-[12px] leading-4 text-ink-soft"
                                            title={manifestResult.webhook_url}
                                        >
                                            {manifestResult.webhook_url}
                                        </dd>
                                    </div>
                                    <div className="min-w-0">
                                        <dt className="text-[11px] leading-4 text-ink-faint">Redirect URL</dt>
                                        <dd
                                            className="mt-0.5 min-w-0 truncate font-mono text-[12px] leading-4 text-ink-soft"
                                            title={manifestResult.redirect_url}
                                        >
                                            {manifestResult.redirect_url}
                                        </dd>
                                    </div>
                                    <div className="min-w-0">
                                        <dt className="text-[11px] leading-4 text-ink-faint">Expires At</dt>
                                        <dd className="mt-0.5 font-mono text-[12px] leading-4 text-ink-soft t-tabular">
                                            {formatShortTimestamp(manifestResult.expires_at)}
                                        </dd>
                                    </div>
                                </dl>

                                <div className="flex flex-wrap items-center justify-between gap-2">
                                    <Button
                                        type="button"
                                        size="sm"
                                        variant="ghost"
                                        onClick={() => setManifestResult(null)}
                                    >
                                        Back
                                    </Button>
                                    <div className="flex flex-wrap items-center gap-2">
                                        <Button
                                            type="button"
                                            size="sm"
                                            disabled={checkingStatus}
                                            onClick={() => void handleCheckConnection()}
                                        >
                                            {checkingStatus ? 'Checking…' : 'Check connection status'}
                                        </Button>
                                        {launchHref ? (
                                            <a
                                                href={launchHref}
                                                target="_blank"
                                                rel="noreferrer"
                                                className="inline-flex h-8 items-center justify-center gap-1.5 rounded-control border border-accent-border bg-accent-solid px-3 text-[13px] font-medium text-accent-fg transition-colors duration-120 hover:brightness-105"
                                            >
                                                Continue to GitHub
                                                <svg
                                                    width="12"
                                                    height="12"
                                                    viewBox="0 0 16 16"
                                                    fill="none"
                                                    aria-hidden="true"
                                                >
                                                    <path
                                                        d="M6 3H13V10M13 3L3 13"
                                                        stroke="currentColor"
                                                        strokeWidth="1.6"
                                                        strokeLinecap="round"
                                                        strokeLinejoin="round"
                                                    />
                                                </svg>
                                            </a>
                                        ) : null}
                                    </div>
                                </div>
                            </div>
                        ) : (
                            <form className="mt-4 flex flex-col gap-3.5" onSubmit={(e) => void handleStartManifest(e)}>
                                <Field>
                                    <FieldLabel htmlFor="manifest-app-name">App Name (optional)</FieldLabel>
                                    <Input
                                        id="manifest-app-name"
                                        placeholder="tachyon-ci"
                                        value={appName}
                                        onChange={(e) => setAppName(e.target.value)}
                                    />
                                    <FieldDescription>
                                        Custom GitHub App display name. Leave blank to use the server default.
                                    </FieldDescription>
                                </Field>

                                <Field>
                                    <FieldLabel htmlFor="manifest-org">GitHub Organization (optional)</FieldLabel>
                                    <Input
                                        id="manifest-org"
                                        placeholder="acme-corp"
                                        value={organization}
                                        onChange={(e) => setOrganization(e.target.value)}
                                    />
                                    <FieldDescription>
                                        Leave blank to create the App under your personal GitHub account.
                                    </FieldDescription>
                                </Field>

                                <Field>
                                    <FieldLabel htmlFor="manifest-webhook-url">Webhook URL (optional)</FieldLabel>
                                    <Input
                                        id="manifest-webhook-url"
                                        type="url"
                                        placeholder="https://ci.example.com/webhooks/github"
                                        value={manifestWebhookUrl}
                                        onChange={(e) => setManifestWebhookUrl(e.target.value)}
                                    />
                                </Field>

                                {manifestError ? (
                                    <p
                                        role="alert"
                                        className="rounded-control border border-err-border bg-err-bg px-3 py-2 text-[12px] leading-4 text-err"
                                    >
                                        {manifestError}
                                    </p>
                                ) : null}

                                <div className="mt-1 flex items-center justify-end gap-2">
                                    <DialogClose>Cancel</DialogClose>
                                    <Button type="submit" variant="primary" disabled={manifestSubmitting}>
                                        {manifestSubmitting ? 'Generating…' : 'Create Manifest'}
                                    </Button>
                                </div>
                            </form>
                        )}
                    </DialogContent>
                </DialogViewport>
            </Dialog>

            {/* Manual Credential Import Dialog */}
            <Dialog open={manualOpen} onOpenChange={onManualOpenChange}>
                <DialogBackdrop />
                <DialogViewport>
                    <DialogContent className="w-[min(560px,calc(100vw-2rem))]">
                        <DialogTitle>Manual GitHub App Import</DialogTitle>
                        <DialogDescription>
                            Import credentials from an existing GitHub App. Secrets are encrypted at rest and never
                            displayed after saving.
                        </DialogDescription>

                        <form className="mt-4 flex flex-col gap-3" onSubmit={(e) => void handleManualSubmit(e)}>
                            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                                <Field invalid={Boolean(manualFieldErrors.app_id)}>
                                    <FieldLabel htmlFor="manual-app-id">App ID</FieldLabel>
                                    <Input
                                        id="manual-app-id"
                                        inputMode="numeric"
                                        placeholder="123456"
                                        value={manualAppId}
                                        onChange={(e) => setManualAppId(e.target.value)}
                                    />
                                    {manualFieldErrors.app_id ? (
                                        <FieldError>{manualFieldErrors.app_id}</FieldError>
                                    ) : null}
                                </Field>

                                <Field invalid={Boolean(manualFieldErrors.slug)}>
                                    <FieldLabel htmlFor="manual-slug">App Slug</FieldLabel>
                                    <Input
                                        id="manual-slug"
                                        placeholder="tachyon-runner"
                                        value={manualSlug}
                                        onChange={(e) => setManualSlug(e.target.value)}
                                    />
                                    {manualFieldErrors.slug ? <FieldError>{manualFieldErrors.slug}</FieldError> : null}
                                </Field>
                            </div>

                            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                                <Field>
                                    <FieldLabel htmlFor="manual-name">Display Name (optional)</FieldLabel>
                                    <Input
                                        id="manual-name"
                                        placeholder="Tachyon CI"
                                        value={manualName}
                                        onChange={(e) => setManualName(e.target.value)}
                                    />
                                </Field>

                                <Field invalid={Boolean(manualFieldErrors.webhook_url)}>
                                    <FieldLabel htmlFor="manual-webhook-url">Webhook URL</FieldLabel>
                                    <Input
                                        id="manual-webhook-url"
                                        type="url"
                                        placeholder="https://ci.example.com/webhooks/github"
                                        value={manualWebhookUrl}
                                        onChange={(e) => setManualWebhookUrl(e.target.value)}
                                    />
                                    {manualFieldErrors.webhook_url ? (
                                        <FieldError>{manualFieldErrors.webhook_url}</FieldError>
                                    ) : null}
                                </Field>
                            </div>

                            <Field invalid={Boolean(manualFieldErrors.webhook_secret)}>
                                <FieldLabel htmlFor="manual-webhook-secret">Webhook Secret</FieldLabel>
                                <Input
                                    id="manual-webhook-secret"
                                    type="password"
                                    placeholder="whsec_..."
                                    value={manualWebhookSecret}
                                    onChange={(e) => setManualWebhookSecret(e.target.value)}
                                />
                                {manualFieldErrors.webhook_secret ? (
                                    <FieldError>{manualFieldErrors.webhook_secret}</FieldError>
                                ) : null}
                            </Field>

                            <Field invalid={Boolean(manualFieldErrors.private_key_pem)}>
                                <FieldLabel htmlFor="manual-private-key">Private Key (PEM)</FieldLabel>
                                <textarea
                                    id="manual-private-key"
                                    rows={4}
                                    placeholder={'-----BEGIN RSA PRIVATE KEY-----\n...\n-----END RSA PRIVATE KEY-----'}
                                    value={manualPrivateKeyPem}
                                    onChange={(e) => setManualPrivateKeyPem(e.target.value)}
                                    className="w-full min-w-0 resize-y rounded-control border border-border bg-control px-2.5 py-2 font-mono text-[11.5px] leading-4 text-ink placeholder:text-ink-faint transition-colors duration-120 hover:border-border-strong focus:border-accent-border"
                                />
                                {manualFieldErrors.private_key_pem ? (
                                    <FieldError>{manualFieldErrors.private_key_pem}</FieldError>
                                ) : null}
                            </Field>

                            {manualError ? (
                                <p
                                    role="alert"
                                    className="rounded-control border border-err-border bg-err-bg px-3 py-2 text-[12px] leading-4 text-err"
                                >
                                    {manualError}
                                </p>
                            ) : null}

                            <div className="mt-1 flex items-center justify-end gap-2">
                                <DialogClose>Cancel</DialogClose>
                                <Button type="submit" variant="primary" disabled={manualSubmitting}>
                                    {manualSubmitting ? 'Saving…' : 'Save Credentials'}
                                </Button>
                            </div>
                        </form>
                    </DialogContent>
                </DialogViewport>
            </Dialog>
        </>
    );
}
