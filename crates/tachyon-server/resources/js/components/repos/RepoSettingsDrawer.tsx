import { type FormEvent, useEffect, useState } from 'react';

import { MonoChip } from '@/components/tachyon';
import {
    AlertDialog,
    AlertDialogBackdrop,
    AlertDialogClose,
    AlertDialogContent,
    AlertDialogDescription,
    AlertDialogTitle,
    AlertDialogTrigger,
    Button,
    Drawer,
    DrawerBackdrop,
    DrawerClose,
    DrawerContent,
    DrawerDescription,
    DrawerTitle,
    Field,
    FieldDescription,
    FieldError,
    FieldLabel,
    Input,
    NumberInput,
    NumberInputControl,
    NumberInputDecrement,
    NumberInputGroup,
    NumberInputIncrement,
    Switch,
    SwitchThumb,
    toast,
} from '@/components/ui';
import { ApiClientError, deleteRepository, patchRepository, type RepositoryPatchRequest } from '@/lib/api';
import { formatDurationMs } from '@/lib/format';
import type { RepositoryResponse } from '@/types';

export interface RepoSettingsDrawerProps {
    repo: RepositoryResponse | null;
    open: boolean;
    onOpenChange: (open: boolean) => void;
    onUpdated: (updated: RepositoryResponse) => void;
    onDeleted: (repoId: number) => void;
}

function parseLabelsInput(raw: string): string[] {
    return raw
        .split(',')
        .map((label) => label.trim())
        .filter((label) => label.length > 0);
}

export function RepoSettingsDrawer({ repo, open, onOpenChange, onUpdated, onDeleted }: RepoSettingsDrawerProps) {
    const [labelsInput, setLabelsInput] = useState('');
    const [maxConcurrency, setMaxConcurrency] = useState<number>(1);
    const [timeoutSeconds, setTimeoutSeconds] = useState<number>(3600);
    const [dockerEnabled, setDockerEnabled] = useState(false);

    const [removedEnvKeys, setRemovedEnvKeys] = useState<string[]>([]);
    const [addedEnvVars, setAddedEnvVars] = useState<Record<string, string>>({});
    const [newEnvKey, setNewEnvKey] = useState('');
    const [newEnvValue, setNewEnvValue] = useState('');
    const [envInputError, setEnvInputError] = useState<string | null>(null);

    const [saving, setSaving] = useState(false);
    const [saveError, setSaveError] = useState<string | null>(null);
    const [deleting, setDeleting] = useState(false);
    const [deleteError, setDeleteError] = useState<string | null>(null);

    useEffect(() => {
        if (!repo || !open) {
            return;
        }
        setLabelsInput(repo.labels.join(', '));
        setMaxConcurrency(repo.max_concurrency);
        setTimeoutSeconds(repo.timeout_seconds);
        setDockerEnabled(repo.docker_enabled);
        setRemovedEnvKeys([]);
        setAddedEnvVars({});
        setNewEnvKey('');
        setNewEnvValue('');
        setEnvInputError(null);
        setSaveError(null);
        setDeleteError(null);
    }, [repo, open]);

    const handleQueueRemoveExistingKey = (key: string) => {
        setRemovedEnvKeys((prev) => (prev.includes(key) ? prev : [...prev, key]));
        setAddedEnvVars((prev) => {
            if (!(key in prev)) {
                return prev;
            }
            const next = { ...prev };
            delete next[key];
            return next;
        });
    };

    const handleUndoRemoveExistingKey = (key: string) => {
        setRemovedEnvKeys((prev) => prev.filter((item) => item !== key));
    };

    const handleAddEnvVar = () => {
        const trimmedKey = newEnvKey.trim();
        if (!trimmedKey) {
            setEnvInputError('Environment variable key cannot be empty.');
            return;
        }
        setEnvInputError(null);
        setAddedEnvVars((prev) => ({ ...prev, [trimmedKey]: newEnvValue }));
        setRemovedEnvKeys((prev) => prev.filter((item) => item !== trimmedKey));
        setNewEnvKey('');
        setNewEnvValue('');
    };

    const handleRemoveStagedEnvVar = (key: string) => {
        setAddedEnvVars((prev) => {
            const next = { ...prev };
            delete next[key];
            return next;
        });
    };

    const handleSave = async (event: FormEvent) => {
        event.preventDefault();
        if (!repo) {
            return;
        }
        setSaveError(null);

        if (!Number.isInteger(maxConcurrency) || maxConcurrency < 1 || maxConcurrency > 64) {
            setSaveError('Max concurrency must be an integer between 1 and 64.');
            return;
        }
        if (!Number.isInteger(timeoutSeconds) || timeoutSeconds < 60 || timeoutSeconds > 432000) {
            setSaveError('Timeout must be an integer between 60 and 432,000 seconds.');
            return;
        }

        const extraEnvPatch: Record<string, string | null> = {};
        for (const key of removedEnvKeys) {
            extraEnvPatch[key] = null;
        }
        for (const [key, value] of Object.entries(addedEnvVars)) {
            extraEnvPatch[key] = value;
        }
        if (newEnvKey.trim()) {
            extraEnvPatch[newEnvKey.trim()] = newEnvValue;
        }

        const patch: RepositoryPatchRequest = {
            labels: parseLabelsInput(labelsInput),
            max_concurrency: maxConcurrency,
            timeout_seconds: timeoutSeconds,
            docker_enabled: dockerEnabled,
            ...(Object.keys(extraEnvPatch).length > 0 ? { extra_env: extraEnvPatch } : {}),
        };

        setSaving(true);
        try {
            const updated = await patchRepository(repo.id, patch);
            onUpdated(updated);
            toast.success(`Saved settings for ${updated.full_name}`);
            onOpenChange(false);
        } catch (err) {
            const message = err instanceof Error ? err.message : 'Failed to update repository settings';
            setSaveError(message);
            toast.error(message);
        } finally {
            setSaving(false);
        }
    };

    const handleDelete = async () => {
        if (!repo) {
            return;
        }
        setDeleteError(null);
        setDeleting(true);
        try {
            await deleteRepository(repo.id);
            onDeleted(repo.id);
            toast.success(`Removed ${repo.full_name}`);
            onOpenChange(false);
        } catch (err) {
            const message =
                err instanceof ApiClientError && err.status === 409
                    ? err.message
                    : err instanceof Error
                      ? err.message
                      : 'Failed to remove repository';
            setDeleteError(message);
            toast.error(message);
        } finally {
            setDeleting(false);
        }
    };

    const activeExistingEnvKeys = repo
        ? repo.extra_env_keys.filter((key) => !removedEnvKeys.includes(key) && !(key in addedEnvVars))
        : [];
    const stagedEnvKeys = Object.keys(addedEnvVars);

    return (
        <Drawer side="right" open={open} onOpenChange={onOpenChange}>
            <DrawerBackdrop />
            <DrawerContent className="w-[min(520px,94vw)]">
                {repo ? (
                    <div className="flex h-full flex-col overflow-hidden">
                        {/* Header */}
                        <div className="flex items-start justify-between gap-3 border-b border-border-subtle px-5 py-4">
                            <div className="min-w-0 flex-1">
                                <DrawerTitle className="min-w-0 truncate font-mono" title={repo.full_name}>
                                    {repo.full_name}
                                </DrawerTitle>
                                <DrawerDescription>
                                    Runner labels, concurrency limits, Docker access, and redacted environment
                                    variables.
                                </DrawerDescription>
                            </div>
                            <DrawerClose aria-label="Close repository settings">Close</DrawerClose>
                        </div>

                        {/* Body */}
                        <div className="flex flex-1 flex-col gap-5 overflow-y-auto px-5 py-4">
                            <form
                                id="repo-settings-form"
                                className="flex flex-col gap-5"
                                onSubmit={(e) => void handleSave(e)}
                            >
                                <Field>
                                    <FieldLabel htmlFor="repo-labels-input">Runner Labels</FieldLabel>
                                    <Input
                                        id="repo-labels-input"
                                        placeholder="self-hosted, linux, x64"
                                        value={labelsInput}
                                        onChange={(e) => setLabelsInput(e.target.value)}
                                    />
                                    <FieldDescription>
                                        Comma-separated labels matched against workflow{' '}
                                        <code className="font-mono">runs-on</code>.
                                    </FieldDescription>
                                </Field>

                                <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                                    <Field>
                                        <FieldLabel htmlFor="repo-max-concurrency">Max Concurrency</FieldLabel>
                                        <NumberInput
                                            value={maxConcurrency}
                                            min={1}
                                            max={64}
                                            step={1}
                                            onValueChange={(value) => {
                                                if (value !== null) {
                                                    setMaxConcurrency(value);
                                                }
                                            }}
                                        >
                                            <NumberInputGroup>
                                                <NumberInputDecrement aria-label="Decrease max concurrency">
                                                    −
                                                </NumberInputDecrement>
                                                <NumberInputControl id="repo-max-concurrency" />
                                                <NumberInputIncrement aria-label="Increase max concurrency">
                                                    +
                                                </NumberInputIncrement>
                                            </NumberInputGroup>
                                        </NumberInput>
                                        <FieldDescription>Concurrent jobs allowed (1–64).</FieldDescription>
                                    </Field>

                                    <Field>
                                        <FieldLabel htmlFor="repo-timeout-seconds">Timeout (seconds)</FieldLabel>
                                        <NumberInput
                                            value={timeoutSeconds}
                                            min={60}
                                            max={432000}
                                            step={60}
                                            onValueChange={(value) => {
                                                if (value !== null) {
                                                    setTimeoutSeconds(value);
                                                }
                                            }}
                                        >
                                            <NumberInputGroup>
                                                <NumberInputDecrement aria-label="Decrease timeout">
                                                    −
                                                </NumberInputDecrement>
                                                <NumberInputControl id="repo-timeout-seconds" />
                                                <NumberInputIncrement aria-label="Increase timeout">
                                                    +
                                                </NumberInputIncrement>
                                            </NumberInputGroup>
                                        </NumberInput>
                                        <FieldDescription>
                                            <span className="font-mono t-tabular">
                                                {formatDurationMs(timeoutSeconds * 1000)}
                                            </span>{' '}
                                            (60–432,000s)
                                        </FieldDescription>
                                    </Field>
                                </div>

                                <div className="flex items-center justify-between gap-3 rounded-control border border-border bg-elevated/60 px-3.5 py-3">
                                    <div className="min-w-0">
                                        <label
                                            htmlFor="repo-docker-switch"
                                            className="block text-[13px] leading-[18px] font-medium text-ink"
                                        >
                                            Docker Enabled
                                        </label>
                                        <p className="mt-0.5 text-[11.5px] leading-4 text-ink-soft">
                                            Allow jobs in this repository to access the container runtime.
                                        </p>
                                    </div>
                                    <Switch
                                        id="repo-docker-switch"
                                        checked={dockerEnabled}
                                        onCheckedChange={(checked) => setDockerEnabled(checked)}
                                        aria-label="Docker Enabled"
                                    >
                                        <SwitchThumb />
                                    </Switch>
                                </div>

                                {/* Redacted Extra Environment Variables */}
                                <section className="flex flex-col gap-3 rounded-control border border-border bg-elevated/40 p-3.5">
                                    <div className="flex items-center justify-between gap-2">
                                        <div>
                                            <h3 className="text-[12.5px] leading-4 font-semibold text-ink">
                                                Redacted Environment Variables
                                            </h3>
                                            <p className="mt-0.5 text-[11.5px] leading-4 text-ink-soft">
                                                Stored values are write-only and never returned by the server.
                                            </p>
                                        </div>
                                        <MonoChip>{activeExistingEnvKeys.length + stagedEnvKeys.length} keys</MonoChip>
                                    </div>

                                    {activeExistingEnvKeys.length > 0 || stagedEnvKeys.length > 0 ? (
                                        <div className="flex flex-wrap gap-1.5">
                                            {activeExistingEnvKeys.map((key) => (
                                                <span
                                                    key={key}
                                                    className="inline-flex items-center gap-1 rounded-chip border border-border bg-surface py-0.5 pr-1 pl-2 font-mono text-[11px] leading-4 text-ink"
                                                >
                                                    <span className="max-w-[200px] truncate" title={key}>
                                                        {key}
                                                    </span>
                                                    <button
                                                        type="button"
                                                        aria-label={`Remove ${key}`}
                                                        onClick={() => handleQueueRemoveExistingKey(key)}
                                                        className="inline-flex h-4 w-4 cursor-pointer items-center justify-center rounded-chip text-ink-soft transition-colors hover:bg-err-bg hover:text-err"
                                                    >
                                                        ×
                                                    </button>
                                                </span>
                                            ))}
                                            {stagedEnvKeys.map((key) => (
                                                <span
                                                    key={`staged-${key}`}
                                                    className="inline-flex items-center gap-1 rounded-chip border border-ok-border bg-ok-bg py-0.5 pr-1 pl-2 font-mono text-[11px] leading-4 text-ok"
                                                >
                                                    <span className="max-w-[200px] truncate" title={key}>
                                                        +{key}
                                                    </span>
                                                    <button
                                                        type="button"
                                                        aria-label={`Cancel adding ${key}`}
                                                        onClick={() => handleRemoveStagedEnvVar(key)}
                                                        className="inline-flex h-4 w-4 cursor-pointer items-center justify-center rounded-chip text-ok transition-colors hover:bg-control-hover hover:text-ink"
                                                    >
                                                        ×
                                                    </button>
                                                </span>
                                            ))}
                                        </div>
                                    ) : (
                                        <p className="text-[11.5px] leading-4 text-ink-faint">
                                            No environment variables configured.
                                        </p>
                                    )}

                                    {removedEnvKeys.length > 0 ? (
                                        <div className="flex flex-wrap items-center gap-1.5 text-[11.5px] leading-4 text-warn">
                                            <span>Queued for removal:</span>
                                            {removedEnvKeys.map((key) => (
                                                <button
                                                    key={`undo-${key}`}
                                                    type="button"
                                                    onClick={() => handleUndoRemoveExistingKey(key)}
                                                    className="cursor-pointer rounded-chip border border-warn-border bg-warn-bg px-1.5 py-0.5 font-mono text-[10.5px] text-warn hover:brightness-110"
                                                    title={`Undo removing ${key}`}
                                                >
                                                    {key} (undo)
                                                </button>
                                            ))}
                                        </div>
                                    ) : null}

                                    <div className="grid grid-cols-1 gap-2 sm:grid-cols-[1fr_1fr_auto]">
                                        <Input
                                            aria-label="Environment variable key"
                                            placeholder="KEY_NAME"
                                            value={newEnvKey}
                                            onChange={(e) => {
                                                setNewEnvKey(e.target.value);
                                                if (envInputError) setEnvInputError(null);
                                            }}
                                            className="font-mono text-[12px]"
                                        />
                                        <Input
                                            aria-label="Environment variable value"
                                            type="password"
                                            placeholder="Secret value"
                                            value={newEnvValue}
                                            onChange={(e) => setNewEnvValue(e.target.value)}
                                            className="font-mono text-[12px]"
                                        />
                                        <Button type="button" size="md" onClick={handleAddEnvVar}>
                                            Add
                                        </Button>
                                    </div>
                                    {envInputError ? <FieldError>{envInputError}</FieldError> : null}
                                </section>

                                {saveError ? (
                                    <p
                                        role="alert"
                                        className="rounded-control border border-err-border bg-err-bg px-3 py-2 text-[12px] leading-4 text-err"
                                    >
                                        {saveError}
                                    </p>
                                ) : null}
                            </form>

                            {/* Danger Zone */}
                            <section
                                aria-label="Danger Zone"
                                className="mt-2 flex flex-col gap-3 rounded-control border border-err-border bg-err-bg/40 p-3.5"
                            >
                                <div>
                                    <h3 className="text-[12.5px] leading-4 font-semibold text-err">Danger Zone</h3>
                                    <p className="mt-1 text-[11.5px] leading-4 text-ink-soft">
                                        Removing a repository stops Tachyon from admitting new workflow jobs for it.
                                        Repositories with active jobs cannot be deleted until jobs finish or are
                                        cancelled.
                                    </p>
                                </div>

                                {deleteError ? (
                                    <p
                                        role="alert"
                                        className="rounded-control border border-err-border bg-err-bg px-2.5 py-1.5 text-[12px] leading-4 text-err"
                                    >
                                        {deleteError}
                                    </p>
                                ) : null}

                                <div>
                                    <AlertDialog>
                                        <AlertDialogTrigger
                                            disabled={deleting}
                                            className="h-8 border-err-border bg-err-bg px-3 text-[12.5px] text-err hover:brightness-110"
                                        >
                                            {deleting ? 'Removing…' : 'Remove Repository'}
                                        </AlertDialogTrigger>
                                        <AlertDialogBackdrop />
                                        <AlertDialogContent>
                                            <AlertDialogTitle>Remove {repo.full_name}?</AlertDialogTitle>
                                            <AlertDialogDescription>
                                                This unregisters{' '}
                                                <span className="font-mono text-ink">{repo.full_name}</span> and clears
                                                its saved runner labels and environment variables. You can re-enable it
                                                later from Available repositories.
                                            </AlertDialogDescription>
                                            <div className="mt-4 flex items-center justify-end gap-2">
                                                <AlertDialogClose value="cancel">Cancel</AlertDialogClose>
                                                <AlertDialogClose
                                                    value="confirm"
                                                    tone="danger"
                                                    onClick={() => void handleDelete()}
                                                >
                                                    Confirm Remove
                                                </AlertDialogClose>
                                            </div>
                                        </AlertDialogContent>
                                    </AlertDialog>
                                </div>
                            </section>
                        </div>

                        {/* Footer */}
                        <div className="flex items-center justify-end gap-2 border-t border-border-subtle px-5 py-3">
                            <DrawerClose className="h-8 px-3 text-[13px]">Cancel</DrawerClose>
                            <Button type="submit" form="repo-settings-form" variant="primary" disabled={saving}>
                                {saving ? 'Saving…' : 'Save Changes'}
                            </Button>
                        </div>
                    </div>
                ) : null}
            </DrawerContent>
        </Drawer>
    );
}
