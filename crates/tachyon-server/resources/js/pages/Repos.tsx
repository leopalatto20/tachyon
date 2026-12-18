import { Head, usePage } from '@inertiajs/react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { type CommandAction, useCommandActions } from '@/components/CommandPalette';
import { GitHubAppCard, RepoSettingsDrawer } from '@/components/repos';
import { MonoChip, StatusBadge } from '@/components/tachyon';
import {
    Button,
    Input,
    Kbd,
    Switch,
    SwitchThumb,
    Tabs,
    TabsIndicator,
    TabsList,
    TabsPanel,
    TabsTab,
    toast,
} from '@/components/ui';
import {
    ApiClientError,
    fetchAvailableRepositories,
    fetchGithubStatus,
    fetchRepositories,
    pauseRepository,
    registerRepository,
    resumeRepository,
} from '@/lib/api';
import { formatDurationMs } from '@/lib/format';
import { useGlobalShortcut } from '@/lib/keyboard';
import type {
    AvailableRepositoryResponse,
    GithubAppStatusResponse,
    RepositoryResponse,
    SharedPageProps,
} from '@/types';

type ReposTab = 'registered' | 'available';

export default function Repos() {
    const { nodeStatus } = usePage<SharedPageProps>().props;

    // GitHub App status & pairing dialogs
    const [githubStatus, setGithubStatus] = useState<GithubAppStatusResponse | null>(null);
    const [githubLoading, setGithubLoading] = useState(true);
    const [githubError, setGithubError] = useState<string | null>(null);
    const [manifestOpen, setManifestOpen] = useState(false);
    const [manualOpen, setManualOpen] = useState(false);

    // Registered repositories
    const [repositories, setRepositories] = useState<RepositoryResponse[]>([]);
    const [reposLoading, setReposLoading] = useState(true);
    const [reposError, setReposError] = useState<string | null>(null);
    const [togglingIds, setTogglingIds] = useState<Record<number, boolean>>({});

    // Available repositories
    const [availableRepos, setAvailableRepos] = useState<AvailableRepositoryResponse[]>([]);
    const [availableLoading, setAvailableLoading] = useState(false);
    const [availableError, setAvailableError] = useState<{ message: string; isUnconfigured: boolean } | null>(null);
    const [availableFetchedOnce, setAvailableFetchedOnce] = useState(false);
    const [registeringIds, setRegisteringIds] = useState<Record<number, boolean>>({});

    // Tabs, search, and settings drawer
    const [activeTab, setActiveTab] = useState<ReposTab>('registered');
    const [searchQuery, setSearchQuery] = useState('');
    const [editingRepoId, setEditingRepoId] = useState<number | null>(null);
    const [drawerOpen, setDrawerOpen] = useState(false);

    const searchInputRef = useRef<HTMLInputElement | null>(null);

    const loadGithubStatus = useCallback(async (signal?: AbortSignal): Promise<GithubAppStatusResponse | null> => {
        setGithubLoading(true);
        try {
            const status = await fetchGithubStatus(signal);
            if (!signal?.aborted) {
                setGithubStatus(status);
                setGithubError(null);
            }
            return status;
        } catch (err) {
            if (!signal?.aborted) {
                const message = err instanceof Error ? err.message : 'Failed to load GitHub App status';
                setGithubError(message);
            }
            return null;
        } finally {
            if (!signal?.aborted) {
                setGithubLoading(false);
            }
        }
    }, []);

    const loadRepositories = useCallback(async (signal?: AbortSignal) => {
        setReposLoading(true);
        try {
            const list = await fetchRepositories(signal);
            if (!signal?.aborted) {
                setRepositories(list);
                setReposError(null);
            }
        } catch (err) {
            if (!signal?.aborted) {
                const message = err instanceof Error ? err.message : 'Failed to load repositories';
                setReposError(message);
            }
        } finally {
            if (!signal?.aborted) {
                setReposLoading(false);
            }
        }
    }, []);

    const syncAvailableRepositories = useCallback(async () => {
        setAvailableLoading(true);
        setAvailableError(null);
        try {
            const list = await fetchAvailableRepositories();
            setAvailableRepos(list);
            setAvailableFetchedOnce(true);
        } catch (err) {
            const isUnconfigured =
                (err instanceof ApiClientError && err.status === 409) ||
                (githubStatus !== null && !githubStatus.configured);
            const message = err instanceof Error ? err.message : 'Failed to sync repositories from GitHub';
            setAvailableError({ message, isUnconfigured });
            setAvailableFetchedOnce(true);
        } finally {
            setAvailableLoading(false);
        }
    }, [githubStatus]);

    useEffect(() => {
        const controller = new AbortController();
        void Promise.allSettled([loadGithubStatus(controller.signal), loadRepositories(controller.signal)]);
        return () => {
            controller.abort();
        };
    }, [loadGithubStatus, loadRepositories]);

    useEffect(() => {
        if (activeTab === 'available' && githubStatus?.configured && !availableFetchedOnce && !availableLoading) {
            void syncAvailableRepositories();
        }
    }, [activeTab, githubStatus, availableFetchedOnce, availableLoading, syncAvailableRepositories]);

    useGlobalShortcut({
        key: '/',
        handler: () => {
            searchInputRef.current?.focus();
            searchInputRef.current?.select();
        },
    });

    const commandActions = useMemo<CommandAction[]>(
        () => [
            {
                id: 'repos:sync-available',
                label: 'Sync available repos',
                group: 'Repositories',
                keywords: ['sync', 'github', 'available', 'repos', 'refresh'],
                run: () => {
                    setActiveTab('available');
                    void syncAvailableRepositories();
                },
            },
            {
                id: 'repos:pair-github',
                label: 'Pair GitHub App',
                group: 'Repositories',
                keywords: ['github', 'app', 'pair', 'manifest', 'setup'],
                run: () => {
                    setManifestOpen(true);
                },
            },
        ],
        [syncAvailableRepositories],
    );

    useCommandActions(commandActions);

    const normalizedQuery = searchQuery.trim().toLowerCase();

    const filteredRegistered = useMemo(() => {
        if (!normalizedQuery) {
            return repositories;
        }
        return repositories.filter(
            (repo) =>
                repo.full_name.toLowerCase().includes(normalizedQuery) ||
                repo.labels.some((label) => label.toLowerCase().includes(normalizedQuery)),
        );
    }, [repositories, normalizedQuery]);

    const registeredGithubIds = useMemo(() => new Set(repositories.map((repo) => repo.github_repo_id)), [repositories]);

    const filteredAvailable = useMemo(() => {
        if (!normalizedQuery) {
            return availableRepos;
        }
        return availableRepos.filter((repo) => repo.full_name.toLowerCase().includes(normalizedQuery));
    }, [availableRepos, normalizedQuery]);

    const editingRepo = useMemo(
        () => repositories.find((repo) => repo.id === editingRepoId) ?? null,
        [repositories, editingRepoId],
    );

    const handleToggleRepo = useCallback(async (repo: RepositoryResponse, nextEnabled: boolean) => {
        setTogglingIds((prev) => ({ ...prev, [repo.id]: true }));
        setRepositories((prev) => prev.map((item) => (item.id === repo.id ? { ...item, enabled: nextEnabled } : item)));

        try {
            const updated = nextEnabled ? await resumeRepository(repo.id) : await pauseRepository(repo.id);
            setRepositories((prev) => prev.map((item) => (item.id === updated.id ? updated : item)));
            toast.success(updated.enabled ? `Enabled ${updated.full_name}` : `Paused ${updated.full_name}`);
        } catch (err) {
            setRepositories((prev) =>
                prev.map((item) => (item.id === repo.id ? { ...item, enabled: repo.enabled } : item)),
            );
            const message = err instanceof Error ? err.message : `Failed to update ${repo.full_name}`;
            toast.error(message);
        } finally {
            setTogglingIds((prev) => {
                const next = { ...prev };
                delete next[repo.id];
                return next;
            });
        }
    }, []);

    const handleRegisterAvailable = useCallback(
        async (available: AvailableRepositoryResponse) => {
            setRegisteringIds((prev) => ({ ...prev, [available.github_repo_id]: true }));
            try {
                const created = await registerRepository({ github_repo_id: available.github_repo_id });
                setAvailableRepos((prev) =>
                    prev.map((item) =>
                        item.github_repo_id === available.github_repo_id
                            ? { ...item, registered: true, repository_id: created.id, enabled: created.enabled }
                            : item,
                    ),
                );
                await loadRepositories();
                toast.success(`Registered ${created.full_name}`);
            } catch (err) {
                const message = err instanceof Error ? err.message : `Failed to enable ${available.full_name}`;
                toast.error(message);
            } finally {
                setRegisteringIds((prev) => {
                    const next = { ...prev };
                    delete next[available.github_repo_id];
                    return next;
                });
            }
        },
        [loadRepositories],
    );

    const handleOpenSettings = (repo: RepositoryResponse) => {
        setEditingRepoId(repo.id);
        setDrawerOpen(true);
    };

    const handleRepoUpdated = (updated: RepositoryResponse) => {
        setRepositories((prev) => prev.map((item) => (item.id === updated.id ? updated : item)));
    };

    const handleRepoDeleted = (repoId: number) => {
        const removed = repositories.find((item) => item.id === repoId);
        setRepositories((prev) => prev.filter((item) => item.id !== repoId));
        if (removed) {
            setAvailableRepos((prev) =>
                prev.map((item) =>
                    item.github_repo_id === removed.github_repo_id
                        ? { ...item, registered: false, repository_id: undefined, enabled: undefined }
                        : item,
                ),
            );
        }
        setEditingRepoId(null);
    };

    return (
        <>
            <Head title="Repos — Tachyon" />
            <div className="flex flex-1 flex-col gap-4 p-4 sm:p-5">
                <section className="flex flex-wrap items-center justify-between gap-3 border-b border-border-subtle pb-3">
                    <div className="min-w-0">
                        <h1 className="text-[18px] leading-6 font-semibold tracking-[-0.02em] text-ink">
                            Repositories
                        </h1>
                        <p className="mt-0.5 text-[11.5px] leading-4 text-ink-soft">
                            Connected GitHub App repositories, runner labels, and per-repo concurrency controls.
                        </p>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                        {nodeStatus.node_key ? <MonoChip>{nodeStatus.node_key}</MonoChip> : null}
                        <StatusBadge status={nodeStatus.status} />
                    </div>
                </section>

                <GitHubAppCard
                    status={githubStatus}
                    loading={githubLoading}
                    error={githubError}
                    onRefreshStatus={() => loadGithubStatus()}
                    onStatusUpdated={(next) => {
                        setGithubStatus(next);
                        setGithubError(null);
                        setAvailableError(null);
                        setAvailableFetchedOnce(false);
                    }}
                    manifestOpen={manifestOpen}
                    onManifestOpenChange={setManifestOpen}
                    manualOpen={manualOpen}
                    onManualOpenChange={setManualOpen}
                />

                <section className="flex flex-col rounded-panel border border-border bg-surface">
                    <Tabs
                        value={activeTab}
                        onValueChange={(value) => {
                            if (value === 'registered' || value === 'available') {
                                setActiveTab(value);
                            }
                        }}
                    >
                        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-border-subtle px-4 pt-2">
                            <TabsList aria-label="Repository views" className="border-b-0">
                                <TabsTab value="registered">
                                    <span>Registered</span>
                                    <MonoChip className="px-1.5 py-0 text-[10.5px]">{repositories.length}</MonoChip>
                                </TabsTab>
                                <TabsTab value="available">
                                    <span>Available on GitHub</span>
                                    {availableFetchedOnce ? (
                                        <MonoChip className="px-1.5 py-0 text-[10.5px]">
                                            {availableRepos.length}
                                        </MonoChip>
                                    ) : null}
                                </TabsTab>
                                <TabsIndicator />
                            </TabsList>

                            <div className="flex min-w-0 flex-1 items-center justify-end gap-2 pb-2 sm:flex-initial">
                                <div className="relative flex w-full max-w-[280px] min-w-0 items-center">
                                    <Input
                                        ref={searchInputRef}
                                        type="search"
                                        aria-label="Filter repositories"
                                        placeholder="Filter by repo or label…"
                                        value={searchQuery}
                                        onChange={(e) => setSearchQuery(e.target.value)}
                                        className="pr-8"
                                    />
                                    {!searchQuery ? (
                                        <Kbd className="pointer-events-none absolute right-2">/</Kbd>
                                    ) : null}
                                </div>
                                {activeTab === 'available' ? (
                                    <Button
                                        size="md"
                                        disabled={availableLoading}
                                        onClick={() => void syncAvailableRepositories()}
                                    >
                                        {availableLoading ? 'Syncing…' : 'Sync from GitHub'}
                                    </Button>
                                ) : null}
                            </div>
                        </div>

                        {/* Registered Tab */}
                        <TabsPanel value="registered">
                            {reposLoading && repositories.length === 0 ? (
                                <div className="flex flex-col divide-y divide-border-subtle">
                                    {[0, 1, 2].map((index) => (
                                        <div
                                            key={index}
                                            className="flex items-center justify-between gap-4 px-4 py-3.5"
                                        >
                                            <div className="flex flex-col gap-1.5">
                                                <div className="h-4 w-48 rounded-chip bg-elevated" />
                                                <div className="h-3 w-72 rounded-chip bg-elevated" />
                                            </div>
                                            <div className="h-7 w-24 rounded-control bg-elevated" />
                                        </div>
                                    ))}
                                </div>
                            ) : reposError ? (
                                <div className="flex flex-wrap items-center justify-between gap-3 p-5">
                                    <p className="text-[13px] text-err">{reposError}</p>
                                    <Button size="sm" onClick={() => void loadRepositories()}>
                                        Retry
                                    </Button>
                                </div>
                            ) : repositories.length === 0 ? (
                                <div className="flex flex-col items-center justify-center gap-2.5 px-4 py-10 text-center">
                                    <p className="text-[13px] font-medium text-ink">No repositories registered yet</p>
                                    <p className="max-w-md text-[12px] leading-4 text-ink-soft">
                                        {githubStatus?.configured
                                            ? 'Browse available repositories from your GitHub App installation and enable the ones you want Tachyon to run.'
                                            : 'Pair a GitHub App first, then select repositories to admit workflow jobs.'}
                                    </p>
                                    <div className="mt-1 flex items-center gap-2">
                                        {githubStatus?.configured ? (
                                            <Button
                                                size="sm"
                                                variant="primary"
                                                onClick={() => setActiveTab('available')}
                                            >
                                                Browse Available on GitHub
                                            </Button>
                                        ) : (
                                            <Button size="sm" variant="primary" onClick={() => setManifestOpen(true)}>
                                                Pair with Manifest
                                            </Button>
                                        )}
                                    </div>
                                </div>
                            ) : filteredRegistered.length === 0 ? (
                                <div className="flex flex-col items-center justify-center gap-2 px-4 py-8 text-center">
                                    <p className="text-[13px] text-ink-soft">
                                        No registered repositories match{' '}
                                        <span className="font-mono text-ink">&ldquo;{searchQuery}&rdquo;</span>.
                                    </p>
                                    <Button size="sm" variant="ghost" onClick={() => setSearchQuery('')}>
                                        Clear filter
                                    </Button>
                                </div>
                            ) : (
                                <ul className="divide-y divide-border-subtle" aria-label="Registered repositories">
                                    {filteredRegistered.map((repo) => {
                                        const isToggling = Boolean(togglingIds[repo.id]);
                                        return (
                                            <li
                                                key={repo.id}
                                                className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 transition-colors duration-120 hover:bg-elevated/40"
                                            >
                                                <div className="flex min-w-0 flex-1 flex-col gap-1.5">
                                                    <div className="flex min-w-0 items-center gap-2">
                                                        <span
                                                            className="min-w-0 truncate font-mono text-[13px] leading-[18px] font-medium text-ink"
                                                            title={repo.full_name}
                                                        >
                                                            {repo.full_name}
                                                        </span>
                                                        <MonoChip>{repo.default_branch}</MonoChip>
                                                        <MonoChip tone={repo.is_private ? 'warn' : 'muted'}>
                                                            {repo.is_private ? 'private' : 'public'}
                                                        </MonoChip>
                                                        {!repo.enabled ? (
                                                            <MonoChip tone="muted">paused</MonoChip>
                                                        ) : null}
                                                    </div>

                                                    <div className="flex flex-wrap items-center gap-1.5">
                                                        {repo.labels.map((label) => (
                                                            <MonoChip key={label}>{label}</MonoChip>
                                                        ))}
                                                        <span
                                                            data-status={
                                                                repo.docker_enabled ? 'docker_enabled' : 'docker_off'
                                                            }
                                                            data-tone={repo.docker_enabled ? 'info' : 'muted'}
                                                            className={
                                                                repo.docker_enabled
                                                                    ? 'inline-flex items-center gap-1 rounded-chip border border-info-border bg-info-bg px-1.5 py-0.5 font-mono text-[10.5px] leading-4 text-info'
                                                                    : 'inline-flex items-center gap-1 rounded-chip border border-muted-border bg-muted-bg px-1.5 py-0.5 font-mono text-[10.5px] leading-4 text-muted'
                                                            }
                                                        >
                                                            <svg
                                                                width="10"
                                                                height="10"
                                                                viewBox="0 0 16 16"
                                                                fill="none"
                                                                aria-hidden="true"
                                                            >
                                                                <rect
                                                                    x="2"
                                                                    y="4"
                                                                    width="12"
                                                                    height="8"
                                                                    rx="1.5"
                                                                    stroke="currentColor"
                                                                    strokeWidth="1.5"
                                                                />
                                                                <path
                                                                    d="M5.5 4V12M10.5 4V12"
                                                                    stroke="currentColor"
                                                                    strokeWidth="1.2"
                                                                />
                                                            </svg>
                                                            {repo.docker_enabled ? 'Docker' : 'No Docker'}
                                                        </span>
                                                        <MonoChip
                                                            title={`${repo.extra_env_keys.length} redacted environment variable${repo.extra_env_keys.length === 1 ? '' : 's'}`}
                                                        >
                                                            {repo.extra_env_keys.length} env
                                                        </MonoChip>
                                                    </div>
                                                </div>

                                                <div className="flex shrink-0 items-center gap-4">
                                                    <div className="hidden items-center gap-4 sm:flex">
                                                        <div className="text-right">
                                                            <div className="text-[10.5px] leading-3.5 text-ink-faint">
                                                                Concurrency
                                                            </div>
                                                            <div className="font-mono text-[12.5px] leading-4 font-medium text-ink t-tabular">
                                                                {repo.max_concurrency}
                                                            </div>
                                                        </div>
                                                        <div className="text-right">
                                                            <div className="text-[10.5px] leading-3.5 text-ink-faint">
                                                                Timeout
                                                            </div>
                                                            <div className="font-mono text-[12.5px] leading-4 font-medium text-ink t-tabular">
                                                                {formatDurationMs(repo.timeout_seconds * 1000)}
                                                            </div>
                                                        </div>
                                                    </div>

                                                    <div className="flex items-center gap-2.5">
                                                        <Switch
                                                            checked={repo.enabled}
                                                            disabled={isToggling}
                                                            aria-label={
                                                                repo.enabled
                                                                    ? `Pause ${repo.full_name}`
                                                                    : `Enable ${repo.full_name}`
                                                            }
                                                            onCheckedChange={(checked) =>
                                                                void handleToggleRepo(repo, checked)
                                                            }
                                                        >
                                                            <SwitchThumb />
                                                        </Switch>
                                                        <Button
                                                            size="sm"
                                                            onClick={() => handleOpenSettings(repo)}
                                                            aria-label={`Configure ${repo.full_name}`}
                                                        >
                                                            Configure
                                                        </Button>
                                                    </div>
                                                </div>
                                            </li>
                                        );
                                    })}
                                </ul>
                            )}
                        </TabsPanel>

                        {/* Available on GitHub Tab */}
                        <TabsPanel value="available">
                            {availableLoading && availableRepos.length === 0 ? (
                                <div className="flex flex-col divide-y divide-border-subtle">
                                    {[0, 1, 2].map((index) => (
                                        <div
                                            key={index}
                                            className="flex items-center justify-between gap-4 px-4 py-3.5"
                                        >
                                            <div className="h-4 w-52 rounded-chip bg-elevated" />
                                            <div className="h-7 w-20 rounded-control bg-elevated" />
                                        </div>
                                    ))}
                                </div>
                            ) : availableError ? (
                                <div className="flex flex-col items-center justify-center gap-2.5 px-4 py-10 text-center">
                                    <p className="text-[13px] font-medium text-err">{availableError.message}</p>
                                    <div className="mt-1 flex items-center gap-2">
                                        {availableError.isUnconfigured ? (
                                            <Button size="sm" variant="primary" onClick={() => setManifestOpen(true)}>
                                                Pair with Manifest
                                            </Button>
                                        ) : null}
                                        <Button size="sm" onClick={() => void syncAvailableRepositories()}>
                                            Retry Sync
                                        </Button>
                                    </div>
                                </div>
                            ) : !githubStatus?.configured && !availableFetchedOnce ? (
                                <div className="flex flex-col items-center justify-center gap-2.5 px-4 py-10 text-center">
                                    <p className="text-[13px] font-medium text-ink">GitHub App not paired</p>
                                    <p className="max-w-md text-[12px] leading-4 text-ink-soft">
                                        Pair a GitHub App before discovering available repositories from GitHub.
                                    </p>
                                    <Button size="sm" variant="primary" onClick={() => setManifestOpen(true)}>
                                        Pair with Manifest
                                    </Button>
                                </div>
                            ) : availableRepos.length === 0 ? (
                                <div className="flex flex-col items-center justify-center gap-2.5 px-4 py-10 text-center">
                                    <p className="text-[13px] font-medium text-ink">
                                        {availableFetchedOnce
                                            ? 'No available repositories returned by GitHub'
                                            : 'Sync repositories from GitHub'}
                                    </p>
                                    <p className="max-w-md text-[12px] leading-4 text-ink-soft">
                                        Ensure your GitHub App is installed on at least one account or organization.
                                    </p>
                                    <Button size="sm" onClick={() => void syncAvailableRepositories()}>
                                        Sync from GitHub
                                    </Button>
                                </div>
                            ) : filteredAvailable.length === 0 ? (
                                <div className="flex flex-col items-center justify-center gap-2 px-4 py-8 text-center">
                                    <p className="text-[13px] text-ink-soft">
                                        No available repositories match{' '}
                                        <span className="font-mono text-ink">&ldquo;{searchQuery}&rdquo;</span>.
                                    </p>
                                    <Button size="sm" variant="ghost" onClick={() => setSearchQuery('')}>
                                        Clear filter
                                    </Button>
                                </div>
                            ) : (
                                <ul
                                    className="divide-y divide-border-subtle"
                                    aria-label="Available GitHub repositories"
                                >
                                    {filteredAvailable.map((repo) => {
                                        const isRegistered =
                                            repo.registered || registeredGithubIds.has(repo.github_repo_id);
                                        const isRegistering = Boolean(registeringIds[repo.github_repo_id]);

                                        return (
                                            <li
                                                key={repo.github_repo_id}
                                                className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 transition-colors duration-120 hover:bg-elevated/40"
                                            >
                                                <div className="flex min-w-0 flex-1 items-center gap-2">
                                                    <span
                                                        className="min-w-0 truncate font-mono text-[13px] leading-[18px] font-medium text-ink"
                                                        title={repo.full_name}
                                                    >
                                                        {repo.full_name}
                                                    </span>
                                                    <MonoChip>{repo.default_branch}</MonoChip>
                                                    <MonoChip tone={repo.is_private ? 'warn' : 'muted'}>
                                                        {repo.is_private ? 'private' : 'public'}
                                                    </MonoChip>
                                                </div>

                                                <div className="flex shrink-0 items-center gap-2">
                                                    {isRegistered ? (
                                                        <span
                                                            data-status="registered"
                                                            data-tone="ok"
                                                            className="inline-flex items-center gap-1.5 rounded-chip border border-ok-border bg-ok-bg px-2 py-0.5 text-[11.5px] leading-4 font-medium text-ok"
                                                        >
                                                            <svg
                                                                width="11"
                                                                height="11"
                                                                viewBox="0 0 16 16"
                                                                fill="none"
                                                                aria-hidden="true"
                                                            >
                                                                <circle
                                                                    cx="8"
                                                                    cy="8"
                                                                    r="6"
                                                                    stroke="currentColor"
                                                                    strokeWidth="1.5"
                                                                />
                                                                <path
                                                                    d="M5.25 8.15L7.1 10L10.85 6.25"
                                                                    stroke="currentColor"
                                                                    strokeWidth="1.5"
                                                                    strokeLinecap="round"
                                                                    strokeLinejoin="round"
                                                                />
                                                            </svg>
                                                            Registered
                                                        </span>
                                                    ) : (
                                                        <Button
                                                            size="sm"
                                                            variant="primary"
                                                            disabled={isRegistering}
                                                            onClick={() => void handleRegisterAvailable(repo)}
                                                            aria-label={`Enable ${repo.full_name}`}
                                                        >
                                                            {isRegistering ? 'Enabling…' : 'Enable'}
                                                        </Button>
                                                    )}
                                                </div>
                                            </li>
                                        );
                                    })}
                                </ul>
                            )}
                        </TabsPanel>
                    </Tabs>
                </section>
            </div>

            <RepoSettingsDrawer
                repo={editingRepo}
                open={drawerOpen}
                onOpenChange={(nextOpen) => {
                    setDrawerOpen(nextOpen);
                    if (!nextOpen) {
                        setEditingRepoId(null);
                    }
                }}
                onUpdated={handleRepoUpdated}
                onDeleted={handleRepoDeleted}
            />
        </>
    );
}
