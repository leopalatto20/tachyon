export interface RepositoryResponse {
    id: number;
    github_repo_id: number;
    github_installation_id: number;
    owner: string;
    name: string;
    full_name: string;
    default_branch: string;
    is_private: boolean;
    enabled: boolean;
    docker_enabled: boolean;
    timeout_seconds: number;
    max_concurrency: number;
    labels: string[];
    extra_env_keys: string[];
    created_at: string;
    updated_at: string;
}

export interface AvailableRepositoryResponse {
    github_repo_id: number;
    github_installation_id: number;
    owner: string;
    name: string;
    full_name: string;
    default_branch: string;
    is_private: boolean;
    registered: boolean;
    repository_id?: number;
    enabled?: boolean;
}

export interface RegisterRepositoryRequest {
    github_repo_id?: number;
    full_name?: string;
    labels?: string[];
    max_concurrency?: number;
    docker_enabled?: boolean;
    timeout_seconds?: number;
    extra_env?: Record<string, string>;
}
