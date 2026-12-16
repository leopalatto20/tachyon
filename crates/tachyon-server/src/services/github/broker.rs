use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use laravel::crypt::Encrypter;
use laravel::model::update;
use laravel::time::Timestamp;
use tokio::sync::watch;

use crate::models::{GITHUB_APP_SINGLETON_KEY, GithubApp, GithubInstallation};
use crate::services::github::client::{
    ConditionalResponse, GenerateJitConfigRequest, GitHubClient, GitHubInstallationSummary, GitHubRepositorySummary,
    JitRunnerConfig, TokenScope,
};
use crate::services::github::error::GitHubError;
use crate::services::github::jwt::sign_app_jwt;
use crate::support::{
    AAD_GITHUB_PRIVATE_KEY_PEM, AAD_GITHUB_WEBHOOK_SECRET, SecretString, decrypt_envelope, encrypt_envelope,
};

/// Shared, hot-reloadable handle to the active GitHub App's envelope-encrypted webhook secret.
///
/// Updated in-place whenever the Control Plane pairs or re-pairs the GitHub App so Webhook
/// Ingress resolves the live secret without restarting.
#[derive(Clone, Default)]
pub struct LiveWebhookSecret {
    encrypted_envelope: Arc<RwLock<Option<String>>>,
}

impl LiveWebhookSecret {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_encrypted_envelope(&self, envelope: String) {
        let mut guard = self
            .encrypted_envelope
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(envelope);
    }

    pub fn clear(&self) {
        let mut guard = self
            .encrypted_envelope
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = None;
    }

    #[must_use]
    pub fn current_envelope(&self) -> Option<String> {
        self.encrypted_envelope
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Synchronize the in-memory live webhook secret from the singleton `github_apps` row.
    pub async fn reload_from_database(&self) -> Result<(), GitHubError> {
        let app = load_singleton_github_app().await?;
        match app {
            Some(record) => self.set_encrypted_envelope(record.webhook_secret_enc),
            None => self.clear(),
        }
        Ok(())
    }
}

/// Cache key combining `installation_id` with its least-privilege attenuation scope.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TokenCacheKey {
    pub installation_id: i64,
    pub scope: TokenScope,
}

#[derive(Clone)]
struct CachedToken {
    token: SecretString,
    expires_at: Timestamp,
}

#[derive(Clone)]
enum FlightError {
    AppNotConfigured,
    EncryptionUnavailable,
    InstallationSuspended { installation_id: i64, status: u16 },
    RateLimited { retry_after: Option<Duration> },
    ApiStatus { status: u16, message: String },
    Other(String),
}

impl FlightError {
    fn from_github_error(err: &GitHubError) -> Self {
        match err {
            GitHubError::AppNotConfigured => Self::AppNotConfigured,
            GitHubError::EncryptionUnavailable => Self::EncryptionUnavailable,
            GitHubError::InstallationSuspended {
                installation_id,
                status,
            } => Self::InstallationSuspended {
                installation_id: *installation_id,
                status: *status,
            },
            GitHubError::RateLimited { retry_after } => Self::RateLimited {
                retry_after: *retry_after,
            },
            GitHubError::ApiStatus { status, message } => Self::ApiStatus {
                status: *status,
                message: message.clone(),
            },
            other => Self::Other(other.to_string()),
        }
    }

    fn into_github_error(self) -> GitHubError {
        match self {
            Self::AppNotConfigured => GitHubError::AppNotConfigured,
            Self::EncryptionUnavailable => GitHubError::EncryptionUnavailable,
            Self::InstallationSuspended {
                installation_id,
                status,
            } => GitHubError::InstallationSuspended {
                installation_id,
                status,
            },
            Self::RateLimited { retry_after } => GitHubError::RateLimited { retry_after },
            Self::ApiStatus { status, message } => GitHubError::ApiStatus { status, message },
            Self::Other(message) => GitHubError::HttpTransport(message),
        }
    }
}

type InFlightSlot = watch::Receiver<Option<Result<CachedToken, FlightError>>>;

struct InFlightGuard {
    map: Arc<Mutex<HashMap<TokenCacheKey, InFlightSlot>>>,
    key: TokenCacheKey,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut guard = self.map.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(&self.key);
    }
}

/// Single-App, multi-installation GitHub credential broker with singleflight token coalescing,
/// refresh-ahead expiry handling, least-privilege token attenuation, and hot-reloadable secrets.
#[derive(Clone)]
pub struct GitHubCredentialBroker {
    client: GitHubClient,
    encrypter: Option<Arc<Encrypter>>,
    live_webhook_secret: LiveWebhookSecret,
    refresh_ahead: Duration,
    token_cache: Arc<Mutex<HashMap<TokenCacheKey, CachedToken>>>,
    cache_generation: Arc<AtomicU64>,
    in_flight: Arc<Mutex<HashMap<TokenCacheKey, InFlightSlot>>>,
    pairing_lock: Arc<tokio::sync::Mutex<()>>,
    listings: Arc<Mutex<ListingCache>>,
}

/// Last `ETag`-validated listing snapshots, replayed when GitHub answers `304 Not Modified`.
#[derive(Default)]
struct ListingCache {
    installations: Option<(String, Vec<GitHubInstallationSummary>)>,
    repositories: HashMap<i64, (String, Vec<GitHubRepositorySummary>)>,
}

impl GitHubCredentialBroker {
    #[must_use]
    pub fn new(
        client: GitHubClient,
        encrypter: Option<Encrypter>,
        live_webhook_secret: LiveWebhookSecret,
        refresh_ahead: Duration,
    ) -> Self {
        Self {
            client,
            encrypter: encrypter.map(Arc::new),
            live_webhook_secret,
            refresh_ahead,
            token_cache: Arc::new(Mutex::new(HashMap::new())),
            cache_generation: Arc::new(AtomicU64::new(0)),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            pairing_lock: Arc::new(tokio::sync::Mutex::new(())),
            listings: Arc::new(Mutex::new(ListingCache::default())),
        }
    }

    #[must_use]
    pub fn client(&self) -> &GitHubClient {
        &self.client
    }

    #[must_use]
    pub fn live_webhook_secret(&self) -> LiveWebhookSecret {
        self.live_webhook_secret.clone()
    }

    #[must_use]
    pub fn pairing_lock(&self) -> &tokio::sync::Mutex<()> {
        &self.pairing_lock
    }

    pub fn encrypt_private_key(&self, pem: &SecretString) -> Result<String, GitHubError> {
        let encrypter = self.encrypter.as_deref().ok_or(GitHubError::EncryptionUnavailable)?;
        encrypt_envelope(encrypter, AAD_GITHUB_PRIVATE_KEY_PEM, pem).map_err(GitHubError::from)
    }

    pub fn encrypt_webhook_secret(&self, secret: &SecretString) -> Result<String, GitHubError> {
        let encrypter = self.encrypter.as_deref().ok_or(GitHubError::EncryptionUnavailable)?;
        encrypt_envelope(encrypter, AAD_GITHUB_WEBHOOK_SECRET, secret).map_err(GitHubError::from)
    }

    /// Hot-reload the live webhook secret and purge any cached installation tokens from a prior App.
    pub fn reload_app_credentials(&self, webhook_secret_enc: String) {
        self.live_webhook_secret.set_encrypted_envelope(webhook_secret_enc);
        self.invalidate_all_tokens();
    }

    pub fn invalidate_all_tokens(&self) {
        self.cache_generation.fetch_add(1, Ordering::AcqRel);
        let mut cache = self
            .token_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.clear();
        drop(cache);
        *self.listings.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = ListingCache::default();
    }

    /// Evict every cached token and listing snapshot belonging to `installation_id` across all attenuation scopes.
    pub fn evict_installation(&self, installation_id: i64) {
        let mut cache = self
            .token_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.retain(|key, _| key.installation_id != installation_id);
        drop(cache);
        self.listings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .repositories
            .remove(&installation_id);
    }

    /// Whether any installation token for `installation_id` is cached (any scope).
    #[must_use]
    pub fn has_cached_tokens(&self, installation_id: i64) -> bool {
        self.token_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .any(|key| key.installation_id == installation_id)
    }

    /// Current installations of the paired App, revalidating the last snapshot with `If-None-Match`.
    pub async fn current_installations(&self) -> Result<Vec<GitHubInstallationSummary>, GitHubError> {
        let cached_etag = self
            .listings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .installations
            .as_ref()
            .map(|(etag, _)| etag.clone());

        match self.list_installations(cached_etag.as_deref()).await? {
            ConditionalResponse::Modified { data, etag } => {
                let mut listings = self.listings.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                listings.installations = etag.map(|etag| (etag, data.clone()));
                Ok(data)
            }
            ConditionalResponse::NotModified => {
                let snapshot = self
                    .listings
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .installations
                    .as_ref()
                    .filter(|(etag, _)| Some(etag) == cached_etag.as_ref())
                    .map(|(_, data)| data.clone());
                match snapshot {
                    Some(data) => Ok(data),
                    // The snapshot was invalidated mid-request; an empty list would read as "every installation removed"...
                    None => match self.list_installations(None).await? {
                        ConditionalResponse::Modified { data, .. } => Ok(data),
                        ConditionalResponse::NotModified => Err(GitHubError::InvalidResponse(
                            "unconditional installation listing returned 304".to_owned(),
                        )),
                    },
                }
            }
        }
    }

    /// Repositories accessible to `installation_id`, revalidating the last snapshot with `If-None-Match`.
    pub async fn current_installation_repositories(
        &self,
        installation_id: i64,
    ) -> Result<Vec<GitHubRepositorySummary>, GitHubError> {
        let cached_etag = self
            .listings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .repositories
            .get(&installation_id)
            .map(|(etag, _)| etag.clone());

        match self
            .list_installation_repositories(installation_id, cached_etag.as_deref())
            .await?
        {
            ConditionalResponse::Modified { data, etag } => {
                let mut listings = self.listings.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                match etag {
                    Some(etag) => {
                        listings.repositories.insert(installation_id, (etag, data.clone()));
                    }
                    None => {
                        listings.repositories.remove(&installation_id);
                    }
                }
                Ok(data)
            }
            ConditionalResponse::NotModified => {
                let snapshot = self
                    .listings
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .repositories
                    .get(&installation_id)
                    .filter(|(etag, _)| Some(etag) == cached_etag.as_ref())
                    .map(|(_, data)| data.clone());
                match snapshot {
                    Some(data) => Ok(data),
                    None => match self.list_installation_repositories(installation_id, None).await? {
                        ConditionalResponse::Modified { data, .. } => Ok(data),
                        ConditionalResponse::NotModified => Err(GitHubError::InvalidResponse(
                            "unconditional repository listing returned 304".to_owned(),
                        )),
                    },
                }
            }
        }
    }

    /// Mint a fresh RS256 App JWT using the persisted, envelope-encrypted private key.
    pub async fn mint_app_jwt(&self) -> Result<SecretString, GitHubError> {
        let app = load_singleton_github_app()
            .await?
            .ok_or(GitHubError::AppNotConfigured)?;
        let encrypter = self.encrypter.as_deref().ok_or(GitHubError::EncryptionUnavailable)?;
        let pem = decrypt_envelope(encrypter, AAD_GITHUB_PRIVATE_KEY_PEM, &app.private_key_pem_enc)?;
        let now_secs = laravel::now().timestamp().as_second();
        sign_app_jwt(app.app_id, &pem, now_secs).map_err(GitHubError::from)
    }

    /// Resolve a cached or freshly minted installation access token with singleflight coalescing,
    /// refresh-ahead before expiry, and automatic eviction + `suspended_at` flagging on `403`/`404`.
    pub async fn installation_token(
        &self,
        installation_id: i64,
        scope: TokenScope,
    ) -> Result<SecretString, GitHubError> {
        let key = TokenCacheKey { installation_id, scope };

        for _ in 0..3 {
            if let Some(token) = self.cached_fresh_token(&key) {
                return Ok(token);
            }

            // Singleflight: coalesce concurrent refreshes for the same (installation_id, scope).
            let (leader_tx, mut follower_rx) = {
                let mut flights = self.in_flight.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

                // Re-check cache under flight lock to avoid racing a leader that just finished.
                if let Some(token) = self.cached_fresh_token(&key) {
                    return Ok(token);
                }

                if let Some(existing) = flights.get(&key) {
                    (None, Some(existing.clone()))
                } else {
                    let (tx, rx) = watch::channel(None);
                    flights.insert(key.clone(), rx);
                    (Some(tx), None)
                }
            };

            if let Some(mut rx) = follower_rx.take() {
                match rx.wait_for(|value| value.is_some()).await {
                    Ok(result) => {
                        return match result.as_ref() {
                            Some(Ok(cached)) => Ok(cached.token.clone()),
                            Some(Err(err)) => Err(err.clone().into_github_error()),
                            None => Err(GitHubError::SingleflightAborted),
                        };
                    }
                    // If the leader was dropped/cancelled mid-flight, retry and elect a new leader.
                    Err(_) => continue,
                }
            }

            let _guard = InFlightGuard {
                map: Arc::clone(&self.in_flight),
                key: key.clone(),
            };

            let exchange_result = self.exchange_installation_token(&key).await;

            let broadcast_payload = match &exchange_result {
                Ok(cached) => Ok(cached.clone()),
                Err(err) => Err(FlightError::from_github_error(err)),
            };

            if let Some(tx) = leader_tx {
                let _ = tx.send(Some(broadcast_payload));
            }

            return exchange_result.map(|cached| cached.token);
        }

        Err(GitHubError::SingleflightAborted)
    }

    /// List all GitHub App installations using an App JWT, with `Link` pagination and `ETag`.
    pub async fn list_installations(
        &self,
        etag: Option<&str>,
    ) -> Result<ConditionalResponse<Vec<GitHubInstallationSummary>>, GitHubError> {
        let jwt = self.mint_app_jwt().await?;
        self.client.list_installations(&jwt, etag).await
    }

    /// List repositories accessible to an installation, with `Link` pagination and `ETag`.
    pub async fn list_installation_repositories(
        &self,
        installation_id: i64,
        etag: Option<&str>,
    ) -> Result<ConditionalResponse<Vec<GitHubRepositorySummary>>, GitHubError> {
        let token = self.installation_token(installation_id, TokenScope::default()).await?;
        self.client.list_installation_repositories(&token, etag).await
    }

    /// Mint a repo-level JIT ephemeral runner configuration using an attenuated installation token
    /// scoped to `github_repo_id` (when provided) and `administration: write`.
    pub async fn generate_repo_jit_config(
        &self,
        installation_id: i64,
        github_repo_id: Option<i64>,
        owner: &str,
        repo: &str,
        request: &GenerateJitConfigRequest,
    ) -> Result<JitRunnerConfig, GitHubError> {
        let scope = TokenScope::for_repository_permissions(github_repo_id, [("administration", "write")]);
        let token = self.installation_token(installation_id, scope).await?;
        self.client.generate_repo_jit_config(&token, owner, repo, request).await
    }

    /// Cancel a workflow run using an attenuated installation token (`actions: write`).
    pub async fn cancel_workflow_run(
        &self,
        installation_id: i64,
        github_repo_id: Option<i64>,
        owner: &str,
        repo: &str,
        run_id: i64,
    ) -> Result<(), GitHubError> {
        let scope = TokenScope::for_repository_permissions(github_repo_id, [("actions", "write")]);
        let token = self.installation_token(installation_id, scope).await?;
        self.client.cancel_workflow_run(&token, owner, repo, run_id).await
    }

    /// Rerun a workflow run (or failed jobs only) using an attenuated installation token (`actions: write`).
    pub async fn rerun_workflow(
        &self,
        installation_id: i64,
        github_repo_id: Option<i64>,
        owner: &str,
        repo: &str,
        run_id: i64,
        failed_only: bool,
    ) -> Result<(), GitHubError> {
        let scope = TokenScope::for_repository_permissions(github_repo_id, [("actions", "write")]);
        let token = self.installation_token(installation_id, scope).await?;
        self.client
            .rerun_workflow(&token, owner, repo, run_id, failed_only)
            .await
    }

    fn cached_fresh_token(&self, key: &TokenCacheKey) -> Option<SecretString> {
        let now_secs = laravel::now().timestamp().as_second();
        let lead_secs = i64::try_from(self.refresh_ahead.as_secs()).unwrap_or(i64::MAX);
        let refresh_cutoff = now_secs.saturating_add(lead_secs);

        let cache = self
            .token_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = cache.get(key)?;
        if entry.expires_at.as_second() > refresh_cutoff {
            Some(entry.token.clone())
        } else {
            None
        }
    }

    async fn exchange_installation_token(&self, key: &TokenCacheKey) -> Result<CachedToken, GitHubError> {
        let generation_before = self.cache_generation.load(Ordering::Acquire);
        let app_jwt = self.mint_app_jwt().await?;
        match self
            .client
            .create_installation_access_token(&app_jwt, key.installation_id, &key.scope)
            .await
        {
            Ok(issued) => {
                let cached = CachedToken {
                    token: issued.token,
                    expires_at: issued.expires_at,
                };
                {
                    let mut cache = self
                        .token_cache
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if self.cache_generation.load(Ordering::Acquire) == generation_before {
                        cache.insert(key.clone(), cached.clone());
                    }
                }
                if let Err(db_err) = clear_installation_suspended_if_set(key.installation_id).await {
                    tracing::warn!(
                        installation_id = key.installation_id,
                        error = %db_err,
                        "failed to clear suspended_at for GitHub installation"
                    );
                }
                Ok(cached)
            }
            Err(err @ GitHubError::InstallationSuspended { installation_id, .. }) => {
                self.evict_installation(installation_id);
                if let Err(db_err) = mark_installation_suspended(installation_id).await {
                    tracing::warn!(
                        installation_id,
                        error = %db_err,
                        "failed to persist suspended_at for GitHub installation"
                    );
                }
                Err(err)
            }
            Err(err) => Err(err),
        }
    }
}

/// Load the single configured `GithubApp` record, if paired.
pub async fn load_singleton_github_app() -> Result<Option<GithubApp>, GitHubError> {
    GithubApp::query()
        .filter(GithubApp::singleton_key.eq(GITHUB_APP_SINGLETON_KEY))
        .first()
        .await
        .map_err(|err| GitHubError::Database(err.to_string()))
}

async fn mark_installation_suspended(github_installation_id: i64) -> Result<(), GitHubError> {
    let installation = GithubInstallation::query()
        .filter(GithubInstallation::github_installation_id.eq(github_installation_id))
        .first()
        .await
        .map_err(|err| GitHubError::Database(err.to_string()))?;

    if let Some(mut record) = installation {
        update!(record {
            suspended_at: Some(laravel::now().timestamp()),
        })
        .await
        .map_err(|err| GitHubError::Database(err.to_string()))?;
    }

    Ok(())
}

async fn clear_installation_suspended_if_set(github_installation_id: i64) -> Result<(), GitHubError> {
    let installation = GithubInstallation::query()
        .filter(GithubInstallation::github_installation_id.eq(github_installation_id))
        .first()
        .await
        .map_err(|err| GitHubError::Database(err.to_string()))?;

    if let Some(mut record) = installation
        && record.suspended_at.is_some()
    {
        update!(record {
            suspended_at: None::<Timestamp>,
        })
        .await
        .map_err(|err| GitHubError::Database(err.to_string()))?;
    }

    Ok(())
}
