import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vite-plus/test';

import { CommandPaletteProvider, CommandPaletteTrigger } from '@/components/CommandPalette';
import { OverlayHost, toast } from '@/components/ui';
import * as api from '@/lib/api';
import Repos from '@/pages/Repos';
import type {
    AvailableRepositoryResponse,
    GithubAppStatusResponse,
    GithubManifestStartResponse,
    RepositoryResponse,
    SharedPageProps,
} from '@/types';

const mockPage = vi.hoisted(() => ({
    url: '/repos',
    props: {
        name: 'Tachyon',
        status: null,
        tailscaleUser: {
            login: 'alice@tailnet.ts.net',
            bypassed: false,
        },
        nodeStatus: {
            status: 'online' as const,
            bootstrapped: true,
            node_key: 'node-local-1',
            name: 'build-node-1',
            hostname: 'mac-studio.tailnet.ts.net',
            max_slots: 4,
            slots_busy: 1,
            slots_total: 4,
        },
    } satisfies SharedPageProps,
}));

vi.mock('@inertiajs/react', () => ({
    Head: ({ title }: { title?: string }) => {
        if (title) {
            document.title = title;
        }
        return null;
    },
    usePage: () => mockPage,
    router: {
        visit: vi.fn(),
    },
}));

const CONFIGURED_APP_STATUS: GithubAppStatusResponse = {
    configured: true,
    app_id: 987654,
    slug: 'tachyon-ci',
    name: 'Tachyon CI',
    html_url: 'https://github.com/apps/tachyon-ci',
    webhook_url: 'https://ci.tailnet.ts.net/webhooks/github',
    configured_via: 'manifest',
    has_private_key: true,
    has_webhook_secret: true,
    installation_count: 2,
    updated_at: '2026-12-18T02:00:00Z',
};

const UNCONFIGURED_APP_STATUS: GithubAppStatusResponse = {
    configured: false,
    has_private_key: false,
    has_webhook_secret: false,
    installation_count: 0,
};

const REPO_ONE: RepositoryResponse = {
    id: 11,
    github_repo_id: 1001,
    github_installation_id: 5001,
    owner: 'acme',
    name: 'core-api',
    full_name: 'acme/core-api',
    default_branch: 'main',
    is_private: true,
    enabled: true,
    docker_enabled: true,
    timeout_seconds: 3600,
    max_concurrency: 4,
    labels: ['self-hosted', 'linux', 'x64'],
    extra_env_keys: ['NPM_TOKEN', 'CARGO_REG_TOKEN'],
    created_at: '2026-12-01T10:00:00Z',
    updated_at: '2026-12-18T01:00:00Z',
};

const REPO_TWO: RepositoryResponse = {
    id: 12,
    github_repo_id: 1002,
    github_installation_id: 5001,
    owner: 'acme',
    name: 'docs-site',
    full_name: 'acme/docs-site',
    default_branch: 'main',
    is_private: false,
    enabled: false,
    docker_enabled: false,
    timeout_seconds: 900,
    max_concurrency: 2,
    labels: ['self-hosted', 'docs'],
    extra_env_keys: [],
    created_at: '2026-12-02T10:00:00Z',
    updated_at: '2026-12-18T01:30:00Z',
};

const AVAILABLE_REPOS: AvailableRepositoryResponse[] = [
    {
        github_repo_id: 1001,
        github_installation_id: 5001,
        owner: 'acme',
        name: 'core-api',
        full_name: 'acme/core-api',
        default_branch: 'main',
        is_private: true,
        registered: true,
        repository_id: 11,
        enabled: true,
    },
    {
        github_repo_id: 1003,
        github_installation_id: 5001,
        owner: 'acme',
        name: 'web-client',
        full_name: 'acme/web-client',
        default_branch: 'develop',
        is_private: true,
        registered: false,
    },
];

const MANIFEST_RESPONSE: GithubManifestStartResponse = {
    state: 'state-token-123',
    action_url: 'https://github.com/settings/apps/new?state=state-token-123',
    launch_url: 'https://ci.tailnet.ts.net/github/manifest/launch?state=state-token-123',
    webhook_url: 'https://ci.tailnet.ts.net/webhooks/github',
    redirect_url: 'https://ci.tailnet.ts.net/github/manifest/callback',
    manifest: {
        name: 'tachyon-acme',
        url: 'https://ci.tailnet.ts.net',
        hook_attributes: {
            url: 'https://ci.tailnet.ts.net/webhooks/github',
            active: true,
        },
        redirect_url: 'https://ci.tailnet.ts.net/github/manifest/callback',
        public: false,
        default_permissions: { actions: 'write' },
        default_events: ['workflow_job'],
    },
    expires_at: '2026-12-18T04:15:00Z',
};

function renderRepos(extra?: ReactNode) {
    return render(
        <CommandPaletteProvider>
            {extra}
            <Repos />
            <OverlayHost />
        </CommandPaletteProvider>,
    );
}

describe('Repos page (/repos)', () => {
    beforeEach(() => {
        vi.restoreAllMocks();
        toast.dismiss();
    });

    it('displays configured GitHub App status with manifest ok tone and manual muted tone', async () => {
        vi.spyOn(api, 'fetchGithubStatus').mockResolvedValueOnce(CONFIGURED_APP_STATUS);
        vi.spyOn(api, 'fetchRepositories').mockResolvedValueOnce([REPO_ONE, REPO_TWO]);

        const { unmount } = renderRepos();

        expect(await screen.findByText('Tachyon CI')).toBeTruthy();
        const manifestChip = screen.getByText('manifest');
        expect(manifestChip.getAttribute('data-tone')).toBe('ok');

        expect(screen.getByText('987654')).toBeTruthy();
        expect(screen.getByText('https://ci.tailnet.ts.net/webhooks/github')).toBeTruthy();
        const manageLink = screen.getByRole('link', { name: /Manage on GitHub/i });
        expect(manageLink.getAttribute('href')).toBe('https://github.com/apps/tachyon-ci');
        expect(manageLink.getAttribute('target')).toBe('_blank');
        expect(screen.getByRole('button', { name: 'Re-pair App' })).toBeTruthy();

        unmount();

        // Verify manual configured_via renders muted tone.
        vi.spyOn(api, 'fetchGithubStatus').mockResolvedValueOnce({
            ...CONFIGURED_APP_STATUS,
            configured_via: 'manual',
        });
        vi.spyOn(api, 'fetchRepositories').mockResolvedValueOnce([]);

        renderRepos();
        const manualChip = await screen.findByText('manual');
        expect(manualChip.getAttribute('data-tone')).toBe('muted');
    });

    it('runs the Manifest Pairing Wizard flow and checks connection status', async () => {
        const user = userEvent.setup();
        const statusSpy = vi
            .spyOn(api, 'fetchGithubStatus')
            .mockResolvedValueOnce(UNCONFIGURED_APP_STATUS)
            .mockResolvedValueOnce(CONFIGURED_APP_STATUS);
        vi.spyOn(api, 'fetchRepositories').mockResolvedValueOnce([]);
        const manifestSpy = vi.spyOn(api, 'startGithubManifest').mockResolvedValueOnce(MANIFEST_RESPONSE);

        renderRepos();

        const appCard = await screen.findByRole('region', { name: 'GitHub App status' });
        const openWizardBtn = await within(appCard).findByRole('button', { name: 'Pair with Manifest' });
        await user.click(openWizardBtn);

        const appNameInput = await screen.findByLabelText('App Name (optional)');
        const orgInput = screen.getByLabelText('GitHub Organization (optional)');
        const webhookInput = screen.getByLabelText('Webhook URL (optional)');

        await user.type(appNameInput, 'tachyon-acme');
        await user.type(orgInput, 'acme');
        await user.type(webhookInput, 'https://ci.tailnet.ts.net/webhooks/github');

        await user.click(screen.getByRole('button', { name: 'Create Manifest' }));

        expect(manifestSpy).toHaveBeenCalledWith({
            app_name: 'tachyon-acme',
            organization: 'acme',
            webhook_url: 'https://ci.tailnet.ts.net/webhooks/github',
        });

        const continueLink = await screen.findByRole('link', { name: /Continue to GitHub/i });
        expect(continueLink.getAttribute('href')).toBe(MANIFEST_RESPONSE.launch_url);
        expect(continueLink.getAttribute('target')).toBe('_blank');
        expect(screen.getByText(MANIFEST_RESPONSE.redirect_url)).toBeTruthy();

        await user.click(screen.getByRole('button', { name: 'Check connection status' }));
        expect(statusSpy).toHaveBeenCalledTimes(2);
        expect(await screen.findByText('Tachyon CI')).toBeTruthy();
    });

    it('renders registered repos, filters with / shortcut, and toggles Enable/Pause Switch', async () => {
        const user = userEvent.setup();
        vi.spyOn(api, 'fetchGithubStatus').mockResolvedValueOnce(CONFIGURED_APP_STATUS);
        vi.spyOn(api, 'fetchRepositories').mockResolvedValueOnce([REPO_ONE, REPO_TWO]);
        const pauseSpy = vi.spyOn(api, 'pauseRepository').mockResolvedValueOnce({ ...REPO_ONE, enabled: false });
        const resumeSpy = vi.spyOn(api, 'resumeRepository').mockResolvedValueOnce({ ...REPO_TWO, enabled: true });

        renderRepos();

        expect(await screen.findByText('acme/core-api')).toBeTruthy();
        expect(screen.getByText('acme/docs-site')).toBeTruthy();
        expect(screen.getByText('1h 00m')).toBeTruthy();
        expect(screen.getByText('2 env')).toBeTruthy();
        expect(screen.getByText('Docker')).toBeTruthy();

        // Pause REPO_ONE via Switch.
        const pauseSwitch = screen.getByRole('switch', { name: 'Pause acme/core-api' });
        await user.click(pauseSwitch);
        expect(pauseSpy).toHaveBeenCalledWith(11);
        await waitFor(() => {
            expect(screen.getByRole('switch', { name: 'Enable acme/core-api' })).toBeTruthy();
        });

        // Resume REPO_TWO via Switch.
        const enableSwitch = screen.getByRole('switch', { name: 'Enable acme/docs-site' });
        await user.click(enableSwitch);
        expect(resumeSpy).toHaveBeenCalledWith(12);
        await waitFor(() => {
            expect(screen.getByRole('switch', { name: 'Pause acme/docs-site' })).toBeTruthy();
        });

        // Focus search via `/` shortcut and filter by label.
        const searchInput = screen.getByRole('searchbox', { name: 'Filter repositories' });
        fireEvent.keyDown(window, { key: '/' });
        expect(document.activeElement).toBe(searchInput);

        await user.type(searchInput, 'docs');
        expect(screen.getByText('acme/docs-site')).toBeTruthy();
        expect(screen.queryByText('acme/core-api')).toBeNull();
    });

    it('edits repository settings in Drawer, queues extra_env key removal & addition, and calls patchRepository', async () => {
        const user = userEvent.setup();
        vi.spyOn(api, 'fetchGithubStatus').mockResolvedValueOnce(CONFIGURED_APP_STATUS);
        vi.spyOn(api, 'fetchRepositories').mockResolvedValueOnce([REPO_ONE]);

        const updatedRepo: RepositoryResponse = {
            ...REPO_ONE,
            labels: ['self-hosted', 'arm64'],
            max_concurrency: 5,
            docker_enabled: false,
            extra_env_keys: ['CARGO_REG_TOKEN', 'DEPLOY_KEY'],
        };
        const patchSpy = vi.spyOn(api, 'patchRepository').mockResolvedValueOnce(updatedRepo);

        renderRepos();

        const configureBtn = await screen.findByRole('button', { name: 'Configure acme/core-api' });
        await user.click(configureBtn);

        const labelsInput = await screen.findByLabelText('Runner Labels');
        await user.clear(labelsInput);
        await user.type(labelsInput, 'self-hosted, arm64');

        // Increment max concurrency from 4 -> 5.
        await user.click(screen.getByRole('button', { name: 'Increase max concurrency' }));

        // Toggle Docker switch off.
        const dockerSwitch = screen.getByRole('switch', { name: 'Docker Enabled' });
        await user.click(dockerSwitch);

        // Remove existing redacted key NPM_TOKEN.
        await user.click(screen.getByRole('button', { name: 'Remove NPM_TOKEN' }));

        // Add new redacted env var DEPLOY_KEY.
        await user.type(screen.getByLabelText('Environment variable key'), 'DEPLOY_KEY');
        await user.type(screen.getByLabelText('Environment variable value'), 'super-secret-value');
        await user.click(screen.getByRole('button', { name: 'Add' }));

        // Save Changes.
        await user.click(screen.getByRole('button', { name: 'Save Changes' }));

        expect(patchSpy).toHaveBeenCalledWith(11, {
            labels: ['self-hosted', 'arm64'],
            max_concurrency: 5,
            timeout_seconds: 3600,
            docker_enabled: false,
            extra_env: {
                NPM_TOKEN: null,
                DEPLOY_KEY: 'super-secret-value',
            },
        });

        await waitFor(() => {
            expect(screen.getByText('arm64')).toBeTruthy();
        });
    });

    it('deletes a repository via AlertDialog and surfaces 409 active-job conflicts cleanly', async () => {
        const user = userEvent.setup();
        vi.spyOn(api, 'fetchGithubStatus').mockResolvedValueOnce(CONFIGURED_APP_STATUS);
        vi.spyOn(api, 'fetchRepositories').mockResolvedValueOnce([REPO_ONE]);

        const deleteSpy = vi
            .spyOn(api, 'deleteRepository')
            .mockRejectedValueOnce(
                new api.ApiClientError('Cannot delete repository while 2 active jobs are running', 409, 'conflict'),
            )
            .mockResolvedValueOnce(undefined);

        renderRepos();

        await user.click(await screen.findByRole('button', { name: 'Configure acme/core-api' }));

        // First attempt hits 409 conflict.
        await user.click(await screen.findByRole('button', { name: 'Remove Repository' }));
        const confirmBtn = await screen.findByRole('button', { name: 'Confirm Remove' });
        await user.click(confirmBtn);

        expect(deleteSpy).toHaveBeenCalledWith(11);
        const dangerZone = screen.getByRole('region', { name: 'Danger Zone' });
        expect(
            await within(dangerZone).findByText('Cannot delete repository while 2 active jobs are running'),
        ).toBeTruthy();

        // Second attempt succeeds and removes repo from the list.
        await user.click(screen.getByRole('button', { name: 'Remove Repository' }));
        await user.click(await screen.findByRole('button', { name: 'Confirm Remove' }));

        await waitFor(() => {
            expect(screen.queryByText('acme/core-api')).toBeNull();
        });
    });

    it('syncs Available repositories, registers a new repo, and handles 409 unconfigured errors', async () => {
        const user = userEvent.setup();
        vi.spyOn(api, 'fetchGithubStatus').mockResolvedValueOnce(CONFIGURED_APP_STATUS);
        const fetchReposSpy = vi
            .spyOn(api, 'fetchRepositories')
            .mockResolvedValueOnce([REPO_ONE])
            .mockResolvedValueOnce([
                REPO_ONE,
                {
                    ...REPO_ONE,
                    id: 13,
                    github_repo_id: 1003,
                    name: 'web-client',
                    full_name: 'acme/web-client',
                    default_branch: 'develop',
                },
            ]);
        const availableSpy = vi.spyOn(api, 'fetchAvailableRepositories').mockResolvedValueOnce(AVAILABLE_REPOS);
        const registerSpy = vi.spyOn(api, 'registerRepository').mockResolvedValueOnce({
            ...REPO_ONE,
            id: 13,
            github_repo_id: 1003,
            name: 'web-client',
            full_name: 'acme/web-client',
            default_branch: 'develop',
        });

        const { unmount } = renderRepos();

        expect(await screen.findByText('acme/core-api')).toBeTruthy();

        // Switch to Available on GitHub tab -> auto-fetches available repos.
        await user.click(screen.getByRole('tab', { name: /Available on GitHub/i }));
        expect(availableSpy).toHaveBeenCalledTimes(1);

        const availableList = await screen.findByRole('list', { name: 'Available GitHub repositories' });
        expect(within(availableList).getByText('acme/web-client')).toBeTruthy();
        expect(within(availableList).getByText('Registered')).toBeTruthy();

        const enableBtn = screen.getByRole('button', { name: 'Enable acme/web-client' });
        await user.click(enableBtn);

        expect(registerSpy).toHaveBeenCalledWith({ github_repo_id: 1003 });
        await waitFor(() => {
            expect(fetchReposSpy).toHaveBeenCalledTimes(2);
        });

        unmount();

        // Verify 409 unconfigured error offers Manifest Pairing Wizard button.
        vi.spyOn(api, 'fetchGithubStatus').mockResolvedValueOnce(CONFIGURED_APP_STATUS);
        vi.spyOn(api, 'fetchRepositories').mockResolvedValueOnce([]);
        vi.spyOn(api, 'fetchAvailableRepositories').mockRejectedValueOnce(
            new api.ApiClientError('GitHub App is not configured', 409, 'github_app_not_configured'),
        );

        renderRepos();
        await screen.findByText('Tachyon CI');
        await user.click(screen.getByRole('tab', { name: /Available on GitHub/i }));

        expect(await screen.findByText('GitHub App is not configured')).toBeTruthy();
        await user.click(screen.getByRole('button', { name: 'Pair with Manifest' }));
        expect(await screen.findByText('Pair GitHub App via Manifest')).toBeTruthy();
    });

    it('imports GitHub App credentials via the Manual Credential Import dialog', async () => {
        const user = userEvent.setup();
        vi.spyOn(api, 'fetchGithubStatus').mockResolvedValueOnce(UNCONFIGURED_APP_STATUS);
        vi.spyOn(api, 'fetchRepositories').mockResolvedValueOnce([]);
        const setupSpy = vi.spyOn(api, 'setupGithubManual').mockResolvedValueOnce({
            ...CONFIGURED_APP_STATUS,
            app_id: 555001,
            slug: 'manual-runner',
            name: 'Manual Runner',
            configured_via: 'manual',
        });

        renderRepos();

        const appCard = await screen.findByRole('region', { name: 'GitHub App status' });
        await user.click(await within(appCard).findByRole('button', { name: 'Manual Import' }));

        await user.type(await screen.findByLabelText('App ID'), '555001');
        await user.type(screen.getByLabelText('App Slug'), 'manual-runner');
        await user.type(screen.getByLabelText('Display Name (optional)'), 'Manual Runner');
        await user.type(screen.getByLabelText('Webhook URL'), 'https://ci.tailnet.ts.net/webhooks/github');
        await user.type(screen.getByLabelText('Webhook Secret'), 'whsec_test_123');
        await user.type(
            screen.getByLabelText('Private Key (PEM)'),
            '-----BEGIN RSA PRIVATE KEY-----\nMIIEow==\n-----END RSA PRIVATE KEY-----',
        );

        await user.click(screen.getByRole('button', { name: 'Save Credentials' }));

        expect(setupSpy).toHaveBeenCalledWith({
            app_id: 555001,
            slug: 'manual-runner',
            name: 'Manual Runner',
            webhook_url: 'https://ci.tailnet.ts.net/webhooks/github',
            webhook_secret: 'whsec_test_123',
            private_key_pem: '-----BEGIN RSA PRIVATE KEY-----\nMIIEow==\n-----END RSA PRIVATE KEY-----',
        });

        expect(await screen.findByText('Manual Runner')).toBeTruthy();
        expect(screen.getByText('manual').getAttribute('data-tone')).toBe('muted');
    });

    it('registers Sync available repos and Pair GitHub App actions in Command Palette', async () => {
        const user = userEvent.setup();
        vi.spyOn(api, 'fetchGithubStatus').mockResolvedValueOnce(CONFIGURED_APP_STATUS);
        vi.spyOn(api, 'fetchRepositories').mockResolvedValueOnce([]);

        renderRepos(<CommandPaletteTrigger />);
        await screen.findByText('Tachyon CI');

        await user.click(screen.getByRole('button', { name: 'Open command palette' }));
        expect(await screen.findByText('Sync available repos')).toBeTruthy();
        expect(screen.getByText('Pair GitHub App')).toBeTruthy();

        await user.click(screen.getByText('Pair GitHub App'));
        expect(await screen.findByText('Pair GitHub App via Manifest')).toBeTruthy();
    });
});
