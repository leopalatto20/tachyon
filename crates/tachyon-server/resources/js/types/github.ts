export type GithubAppConfiguredVia = 'manifest' | 'manual';

export interface GithubAppStatusResponse {
    configured: boolean;
    app_id?: number;
    slug?: string;
    name?: string;
    html_url?: string;
    webhook_url?: string;
    configured_via?: GithubAppConfiguredVia;
    has_private_key: boolean;
    has_webhook_secret: boolean;
    installation_count: number;
    updated_at?: string;
}

export interface GithubAppSetupRequest {
    app_id: number;
    slug: string;
    webhook_url: string;
    private_key_pem: string;
    webhook_secret: string;
    name?: string;
    html_url?: string;
}

export interface GithubManifestStartRequest {
    app_name?: string;
    organization?: string;
    webhook_url?: string;
    redirect_url?: string;
}

export interface GithubManifestHookAttributes {
    url: string;
    active: boolean;
}

export interface GithubAppManifest {
    name: string;
    url: string;
    hook_attributes: GithubManifestHookAttributes;
    redirect_url: string;
    public: boolean;
    default_permissions: Record<string, string>;
    default_events: string[];
}

export interface GithubManifestStartResponse {
    state: string;
    action_url: string;
    launch_url?: string;
    webhook_url: string;
    redirect_url: string;
    manifest: GithubAppManifest;
    expires_at: string;
}

export interface GithubManifestCallbackRequest {
    code: string;
    state: string;
}
