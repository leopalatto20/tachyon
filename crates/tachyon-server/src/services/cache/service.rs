use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use laravel::Application;
use laravel::config::Config;
use laravel::db;
use laravel::model::{create, update};
use laravel::time::Timestamp;
use tachyon_shared::{CachePruneRequest, CachePruneResponse, CacheStatsResponse, RepoCacheStatsResponse};
use thiserror::Error;
use tokio::fs;

use crate::config::cache::CacheConfig;
use crate::config::surfaces::SurfacesConfig;
use crate::models::{CacheCompression, CacheEntry, CacheEntryStatus, Repository, WorkflowJob};
use crate::services::DaemonRuntime;
use crate::services::cache::capability::{BlobCapabilityError, BlobCapabilityScope, BlobCapabilitySigner};
use crate::services::cache::hits::{CacheHitCoalescer, CacheLookupCounters};
use crate::services::cache::storage::{CacheStorage, CacheStorageError};
use crate::support::{trim_non_empty, write_transaction};

/// Errors returned by [`CacheService`].
#[derive(Debug, Error)]
pub enum CacheServiceError {
    #[error("workflow job {0} not found")]
    JobNotFound(i64),
    #[error("cache entry {0} not found")]
    EntryNotFound(i64),
    #[error("cache entry {0} is not in pending state")]
    EntryNotPending(i64),
    #[error("cache entry size mismatch: expected {expected} bytes, got {actual} bytes")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("invalid cache request: {0}")]
    InvalidRequest(String),
    #[error(transparent)]
    Capability(#[from] BlobCapabilityError),
    #[error(transparent)]
    Storage(#[from] CacheStorageError),
    #[error("database error: {0}")]
    Database(laravel::Error),
}

impl From<laravel::Error> for CacheServiceError {
    fn from(err: laravel::Error) -> Self {
        Self::Database(err)
    }
}

/// Resolved owning repository and optional ref metadata for a container job.
#[derive(Debug, Clone)]
pub struct JobScope {
    pub job_id: i64,
    pub repository_id: i64,
    pub scope_ref: String,
}

/// Result of attempting to reserve a new `(repository_id, key, version)` cache entry.
#[derive(Debug, Clone)]
pub enum ReserveOutcome {
    Reserved {
        entry_id: i64,
        storage_path: String,
        signed_upload_url: String,
    },
    Conflict,
}

/// Result of looking up a committed cache entry by exact key or `restore_keys` prefix.
#[derive(Debug, Clone)]
pub struct LookupHit {
    pub entry_id: i64,
    pub matched_key: String,
    pub scope_ref: String,
    pub signed_download_url: String,
}

/// Result of finalizing a staged upload into an immutable committed cache entry.
#[derive(Debug, Clone)]
pub struct FinalizeResult {
    pub entry_id: i64,
    pub size_bytes: u64,
}

/// Core NVMe `actions/cache` service shared across the proxy hook, Container Ingress blob routes,
/// Control Plane API, and scheduled LRU evictor.
#[derive(Clone)]
pub struct CacheService {
    app: Arc<OnceLock<Application>>,
    cache_config: CacheConfig,
    fallback_cache_port: u16,
    runtime: DaemonRuntime,
    storage: CacheStorage,
    signer: BlobCapabilitySigner,
    hits: CacheHitCoalescer,
    lookups: CacheLookupCounters,
}

impl CacheService {
    /// Build a [`CacheService`] from `laravel::config::Config` and shared `DaemonRuntime`.
    /// Call [`attach_app`](Self::attach_app) during application boot before handling requests.
    #[must_use]
    pub fn from_config(config: &Config, runtime: DaemonRuntime) -> Self {
        let cache_config = config.section::<CacheConfig>().clone();
        let surfaces = config.section::<SurfacesConfig>();
        let cache_root = cache_config.cache_dir_path(&config.app.base_path);
        let secret_material = trim_non_empty(surfaces.cache_token_secret.as_deref())
            .or_else(|| trim_non_empty(config.app.key.as_deref()))
            .map(str::as_bytes);

        Self {
            app: Arc::new(OnceLock::new()),
            cache_config,
            fallback_cache_port: surfaces.cache_port,
            runtime,
            storage: CacheStorage::new(cache_root),
            signer: BlobCapabilitySigner::from_secret_material(secret_material),
            hits: CacheHitCoalescer::default(),
            lookups: CacheLookupCounters::default(),
        }
    }

    /// Build a [`CacheService`] already attached to an `Application`.
    #[must_use]
    pub fn from_app(app: &Application, runtime: DaemonRuntime) -> Self {
        let service = Self::from_config(app.config(), runtime);
        service.attach_app(app.clone());
        service
    }

    /// Attach the booted [`Application`] handle so proxy/container handlers can enter `app.scope(...)`.
    pub fn attach_app(&self, app: Application) {
        let _ = self.app.set(app);
    }

    /// Run an async DB closure inside the attached [`Application`] scope when available,
    /// or directly in the caller's existing scope (e.g., Control Plane handlers / `#[laravel::test]`).
    async fn run_scoped<T, F>(&self, f: F) -> T
    where
        F: AsyncFnOnce() -> T,
    {
        if let Some(app) = self.app.get() {
            app.scope(f).await
        } else {
            f().await
        }
    }

    #[must_use]
    pub fn storage(&self) -> &CacheStorage {
        &self.storage
    }

    #[must_use]
    pub fn signer(&self) -> &BlobCapabilitySigner {
        &self.signer
    }

    #[must_use]
    pub fn hits(&self) -> &CacheHitCoalescer {
        &self.hits
    }

    #[must_use]
    pub fn lookups(&self) -> &CacheLookupCounters {
        &self.lookups
    }

    #[must_use]
    pub fn cache_config(&self) -> &CacheConfig {
        &self.cache_config
    }

    /// Resolve the live Container Ingress port (`DaemonRuntime` first, falling back to `SurfacesConfig`).
    #[must_use]
    pub fn live_container_ingress_port(&self) -> u16 {
        self.runtime
            .container_ingress_port()
            .unwrap_or(self.fallback_cache_port)
    }

    /// Mint a short-lived capability URL for `(entry_id, scope)`.
    pub fn mint_capability_url(&self, entry_id: i64, scope: BlobCapabilityScope) -> Result<String, CacheServiceError> {
        let cfg = self.cache_config();
        let host = cfg.normalized_capability_host();
        let port = self.live_container_ingress_port();
        Ok(self
            .signer
            .mint_url(&host, port, entry_id, scope, cfg.capability_url_ttl())?)
    }

    /// Resolve `InterceptContext.job_id` -> `workflow_jobs.repository_id` and branch ref scope.
    pub async fn resolve_job_scope(&self, job_id: i64) -> Result<JobScope, CacheServiceError> {
        self.run_scoped(async || {
            let job = WorkflowJob::find(job_id)
                .await?
                .ok_or(CacheServiceError::JobNotFound(job_id))?;
            let scope_ref = match job.head_branch.as_deref().and_then(|b| trim_non_empty(Some(b))) {
                Some(branch) if branch.starts_with("refs/") => branch.to_owned(),
                Some(branch) => format!("refs/heads/{branch}"),
                None => "refs/heads/main".to_owned(),
            };
            Ok(JobScope {
                job_id: job.id,
                repository_id: job.repository_id,
                scope_ref,
            })
        })
        .await
    }

    /// Reserve a new `pending` cache entry for `(repository_id, key, version)`.
    ///
    /// Enforces write-once immutability: returns [`ReserveOutcome::Conflict`] if an active
    /// (`pending` or `committed`) entry already exists for the same tuple. Previously `evicted`
    /// rows for the same tuple are atomically recycled into a fresh `pending` reservation.
    pub async fn reserve_entry(
        &self,
        repository_id: i64,
        cache_key: &str,
        cache_version: &str,
    ) -> Result<ReserveOutcome, CacheServiceError> {
        let key = cache_key.trim();
        let version = cache_version.trim();
        if key.is_empty() || version.is_empty() {
            return Err(CacheServiceError::InvalidRequest(
                "cache key and version must be non-empty".to_owned(),
            ));
        }

        let key_owned = key.to_owned();
        let version_owned = version.to_owned();
        let fresh_path = CacheStorage::allocate_storage_path();

        let reserved = self
            .run_scoped(async || {
                write_transaction(async move |_| {
                    let existing = CacheEntry::query()
                        .filter(CacheEntry::repository_id.eq(repository_id))
                        .filter(CacheEntry::cache_key.eq(&key_owned))
                        .filter(CacheEntry::cache_version.eq(&version_owned))
                        .first()
                        .await?;

                    if let Some(mut row) = existing {
                        if row.status != CacheEntryStatus::Evicted {
                            return Ok(None);
                        }
                        let old_path = row.storage_path.clone();
                        update!(row {
                            storage_path: fresh_path.clone(),
                            size_bytes: 0_i64,
                            compression: CacheCompression::Zstd,
                            status: CacheEntryStatus::Pending,
                            hit_count: 0_i64,
                            last_accessed_at: None,
                            expires_at: None,
                            created_at: laravel::now(),
                        })
                        .await?;
                        return Ok(Some((row.id, fresh_path, Some(old_path))));
                    }

                    let created = create!(CacheEntry {
                        repository_id: repository_id,
                        cache_key: key_owned,
                        cache_version: version_owned,
                        storage_path: fresh_path.clone(),
                        size_bytes: 0_i64,
                        compression: CacheCompression::Zstd,
                        status: CacheEntryStatus::Pending,
                        hit_count: 0_i64,
                    })
                    .await?;
                    Ok(Some((created.id, fresh_path, None)))
                })
                .await
            })
            .await;

        let outcome = match reserved {
            Ok(Some((entry_id, storage_path, old_path))) => {
                if let Some(old) = old_path {
                    let _ = self.storage.remove_blob(&old).await;
                    let _ = self.storage.remove_staging_dir(&old).await;
                }
                let signed_upload_url = self.mint_capability_url(entry_id, BlobCapabilityScope::Write)?;
                ReserveOutcome::Reserved {
                    entry_id,
                    storage_path,
                    signed_upload_url,
                }
            }
            Ok(None) => ReserveOutcome::Conflict,
            Err(err) if db::is_unique_violation(&err) => ReserveOutcome::Conflict,
            Err(err) => return Err(CacheServiceError::Database(err)),
        };

        Ok(outcome)
    }

    /// Look up an active `pending` entry by `entry_id` (optionally verifying `repository_id`).
    pub async fn get_pending_entry(
        &self,
        entry_id: i64,
        expected_repository_id: Option<i64>,
    ) -> Result<CacheEntry, CacheServiceError> {
        self.run_scoped(async || {
            let entry = CacheEntry::find(entry_id)
                .await?
                .ok_or(CacheServiceError::EntryNotFound(entry_id))?;
            if let Some(repo_id) = expected_repository_id
                && entry.repository_id != repo_id
            {
                return Err(CacheServiceError::EntryNotFound(entry_id));
            }
            if entry.status != CacheEntryStatus::Pending {
                return Err(CacheServiceError::EntryNotPending(entry_id));
            }
            Ok(entry)
        })
        .await
    }

    /// Look up a `committed` entry by `entry_id`.
    pub async fn get_committed_entry(&self, entry_id: i64) -> Result<CacheEntry, CacheServiceError> {
        self.run_scoped(async || {
            let entry = CacheEntry::find(entry_id)
                .await?
                .ok_or(CacheServiceError::EntryNotFound(entry_id))?;
            if entry.status != CacheEntryStatus::Committed {
                return Err(CacheServiceError::EntryNotFound(entry_id));
            }
            Ok(entry)
        })
        .await
    }

    /// Finalize a v2 Twirp upload by `(repository_id, key, version)`.
    pub async fn finalize_by_key(
        &self,
        repository_id: i64,
        cache_key: &str,
        cache_version: &str,
        expected_size: Option<u64>,
    ) -> Result<FinalizeResult, CacheServiceError> {
        let key = cache_key.trim().to_owned();
        let version = cache_version.trim().to_owned();
        let entry = self
            .run_scoped(async || {
                CacheEntry::query()
                    .filter(CacheEntry::repository_id.eq(repository_id))
                    .filter(CacheEntry::cache_key.eq(&key))
                    .filter(CacheEntry::cache_version.eq(&version))
                    .first()
                    .await
            })
            .await?
            .ok_or(CacheServiceError::EntryNotFound(0))?;

        if entry.status != CacheEntryStatus::Pending {
            return Err(CacheServiceError::EntryNotPending(entry.id));
        }

        self.finalize_entry(entry, expected_size).await
    }

    /// Finalize a v1 REST upload by `(repository_id, entry_id)`.
    pub async fn finalize_by_id(
        &self,
        repository_id: i64,
        entry_id: i64,
        expected_size: Option<u64>,
    ) -> Result<FinalizeResult, CacheServiceError> {
        let entry = self.get_pending_entry(entry_id, Some(repository_id)).await?;
        self.finalize_entry(entry, expected_size).await
    }

    async fn finalize_entry(
        &self,
        entry: CacheEntry,
        expected_size: Option<u64>,
    ) -> Result<FinalizeResult, CacheServiceError> {
        #[derive(Clone, Copy, Eq, PartialEq)]
        enum FinalizeTransition {
            Committed,
            AlreadyCommitted,
            NotPending,
        }

        if let Some(expected) = expected_size
            && expected > 0
            && let Some(staged_size) = self.storage.staged_blob_size(&entry.storage_path).await?
            && staged_size != expected
        {
            return Err(CacheServiceError::SizeMismatch {
                expected,
                actual: staged_size,
            });
        }

        let actual_size = self.storage.commit_staged_blob(&entry.storage_path).await?;
        if let Some(expected) = expected_size
            && expected > 0
            && expected != actual_size
        {
            return Err(CacheServiceError::SizeMismatch {
                expected,
                actual: actual_size,
            });
        }

        let size_i64 = i64::try_from(actual_size).unwrap_or(i64::MAX);
        let entry_id = entry.id;

        let transition = self
            .run_scoped(async || {
                write_transaction(async move |_| {
                    let Some(mut row) = CacheEntry::find(entry_id).await? else {
                        return Ok(FinalizeTransition::NotPending);
                    };
                    if row.status == CacheEntryStatus::Committed {
                        return Ok(FinalizeTransition::AlreadyCommitted);
                    }
                    if row.status != CacheEntryStatus::Pending {
                        return Ok(FinalizeTransition::NotPending);
                    }
                    update!(row {
                        size_bytes: size_i64,
                        status: CacheEntryStatus::Committed,
                        last_accessed_at: Some(laravel::now()),
                    })
                    .await?;
                    Ok(FinalizeTransition::Committed)
                })
                .await
            })
            .await?;

        match transition {
            FinalizeTransition::Committed => Ok(FinalizeResult {
                entry_id,
                size_bytes: actual_size,
            }),
            FinalizeTransition::AlreadyCommitted => Err(CacheServiceError::EntryNotPending(entry_id)),
            FinalizeTransition::NotPending => {
                let _ = self.storage.remove_blob(&entry.storage_path).await;
                Err(CacheServiceError::EntryNotPending(entry_id))
            }
        }
    }

    /// Look up a committed cache entry for `repository_id` and `cache_version`:
    /// 1. Exact match on `primary_key`.
    /// 2. Prefix match on each key in `restore_keys` in order, selecting the newest (`created_at DESC, id DESC`).
    ///
    /// Records coalesced `hit_count` and `last_accessed_at` updates on hit.
    pub async fn lookup_entry(
        &self,
        scope: &JobScope,
        primary_key: &str,
        restore_keys: &[String],
        cache_version: &str,
    ) -> Result<Option<LookupHit>, CacheServiceError> {
        let primary = primary_key.trim();
        let version = cache_version.trim();
        if primary.is_empty() || version.is_empty() {
            return Ok(None);
        }

        let repo_id = scope.repository_id;
        let version_owned = version.to_owned();
        let candidates = self
            .run_scoped(async || {
                CacheEntry::query()
                    .filter(CacheEntry::repository_id.eq(repo_id))
                    .filter(CacheEntry::status.eq(CacheEntryStatus::Committed))
                    .filter(CacheEntry::cache_version.eq(&version_owned))
                    .order_by(CacheEntry::created_at.desc())
                    .order_by(CacheEntry::id.desc())
                    .get()
                    .await
            })
            .await?;

        // 1. Exact key match (case-insensitive per GitHub Actions cache semantics).
        let mut matched = candidates
            .iter()
            .find(|entry| entry.cache_key.eq_ignore_ascii_case(primary));

        // 2. Prefix matches over restore_keys in priority order (already sorted by created_at DESC, id DESC).
        if matched.is_none() {
            for prefix in restore_keys {
                let prefix_trimmed = prefix.trim();
                if prefix_trimmed.is_empty() {
                    continue;
                }
                let prefix_lower = prefix_trimmed.to_ascii_lowercase();
                if let Some(found) = candidates
                    .iter()
                    .find(|entry| entry.cache_key.to_ascii_lowercase().starts_with(&prefix_lower))
                {
                    matched = Some(found);
                    break;
                }
            }
        }

        let Some(entry) = matched else {
            self.lookups.record_miss();
            return Ok(None);
        };

        // Ensure backing blob still exists on disk before advertising a download URL.
        if !self.storage.blob_exists(&entry.storage_path).await {
            tracing::warn!(
                entry_id = entry.id,
                storage_path = %entry.storage_path,
                "committed cache entry missing backing blob on disk; returning cache miss"
            );
            self.lookups.record_miss();
            return Ok(None);
        }

        let signed_download_url = self.mint_capability_url(entry.id, BlobCapabilityScope::Read)?;
        self.lookups.record_hit();

        // Coalesce hit_count and last_accessed_at updates to avoid SQLite write-lock contention.
        if self.hits.record_hit(entry.id, current_unix_timestamp())
            && let Some(app) = self.app.get()
        {
            let hits = self.hits.clone();
            let app = app.clone();
            tokio::spawn(async move {
                if let Err(err) = app.scope(async || hits.flush().await).await {
                    tracing::debug!(error = %err, "background cache hit flush failed");
                }
            });
        }

        Ok(Some(LookupHit {
            entry_id: entry.id,
            matched_key: entry.cache_key.clone(),
            scope_ref: scope.scope_ref.clone(),
            signed_download_url,
        }))
    }

    /// Flush any coalesced hit-count and `last_accessed_at` updates to the database.
    pub async fn flush_hits(&self) -> Result<usize, CacheServiceError> {
        let count = self.run_scoped(async || self.hits.flush().await).await?;
        Ok(count)
    }

    /// Compute Control Plane cache statistics (`GET /api/v1/cache`).
    pub async fn stats(&self) -> Result<CacheStatsResponse, CacheServiceError> {
        // Flush pending hit updates so stats reflect accurate hit_count and last_accessed_at.
        let _ = self.flush_hits().await;

        let cfg = self.cache_config();
        let max_bytes = cfg.max_bytes();
        let target_bytes = cfg.target_bytes();

        self.run_scoped(async || {
            let entries = CacheEntry::query().get().await?;
            let repo_names: HashMap<i64, String> = Repository::query()
                .get()
                .await?
                .into_iter()
                .map(|repo| (repo.id, repo.full_name))
                .collect();

            let mut total_bytes: u64 = 0;
            let mut pending_entries: u64 = 0;
            let mut committed_entries: u64 = 0;
            let mut evicted_entries: u64 = 0;
            let mut total_hits: u64 = 0;
            let mut oldest: Option<Timestamp> = None;
            let mut newest: Option<Timestamp> = None;
            let mut per_repo: HashMap<i64, RepoCacheStatsResponse> = HashMap::new();

            for entry in entries {
                let hits = u64::try_from(entry.hit_count).unwrap_or(0);
                total_hits = total_hits.saturating_add(hits);

                let repo_bucket = per_repo
                    .entry(entry.repository_id)
                    .or_insert_with(|| RepoCacheStatsResponse {
                        repository_id: entry.repository_id,
                        repository: repo_names
                            .get(&entry.repository_id)
                            .cloned()
                            .unwrap_or_else(|| format!("repo#{}", entry.repository_id)),
                        committed_bytes: 0,
                        committed_entries: 0,
                        pending_entries: 0,
                        total_hits: 0,
                    });
                repo_bucket.total_hits = repo_bucket.total_hits.saturating_add(hits);

                match entry.status {
                    CacheEntryStatus::Pending => {
                        pending_entries = pending_entries.saturating_add(1);
                        repo_bucket.pending_entries = repo_bucket.pending_entries.saturating_add(1);
                    }
                    CacheEntryStatus::Committed => {
                        let bytes = u64::try_from(entry.size_bytes).unwrap_or(0);
                        committed_entries = committed_entries.saturating_add(1);
                        total_bytes = total_bytes.saturating_add(bytes);
                        repo_bucket.committed_entries = repo_bucket.committed_entries.saturating_add(1);
                        repo_bucket.committed_bytes = repo_bucket.committed_bytes.saturating_add(bytes);
                        oldest = Some(match oldest {
                            Some(current) if current <= entry.created_at => current,
                            _ => entry.created_at,
                        });
                        newest = Some(match newest {
                            Some(current) if current >= entry.created_at => current,
                            _ => entry.created_at,
                        });
                    }
                    CacheEntryStatus::Evicted => evicted_entries = evicted_entries.saturating_add(1),
                }
            }

            let mut by_repository: Vec<RepoCacheStatsResponse> = per_repo
                .into_values()
                .filter(|bucket| bucket.committed_entries > 0 || bucket.pending_entries > 0 || bucket.total_hits > 0)
                .collect();
            by_repository.sort_by(|a, b| {
                b.committed_bytes
                    .cmp(&a.committed_bytes)
                    .then_with(|| a.repository.cmp(&b.repository))
            });

            Ok(CacheStatsResponse {
                total_bytes,
                max_bytes,
                target_bytes,
                pending_entries,
                committed_entries,
                evicted_entries,
                total_hits,
                oldest_entry_at: oldest.map(|ts| ts.to_string()),
                newest_entry_at: newest.map(|ts| ts.to_string()),
                by_repository,
            })
        })
        .await
    }

    /// Run a complete maintenance pass:
    /// 1. Flush coalesced hit-count/access-time updates.
    /// 2. Expire uncommitted `pending` rows older than `uncommitted_ttl` and delete their staging dirs.
    /// 3. Mark-and-sweep orphan reconciliation (both DB -> disk missing blobs and disk -> DB unreferenced files/dirs).
    /// 4. High-water / low-water LRU eviction when committed bytes exceed `max_bytes`.
    pub async fn run_eviction_and_sweep(
        &self,
        request: CachePruneRequest,
    ) -> Result<CachePruneResponse, CacheServiceError> {
        self.run_eviction_and_sweep_at(request, SystemTime::now()).await
    }

    /// Run eviction and orphan sweep using an explicit wall-clock `now` (for deterministic tests).
    pub async fn run_eviction_and_sweep_at(
        &self,
        request: CachePruneRequest,
        now: SystemTime,
    ) -> Result<CachePruneResponse, CacheServiceError> {
        let _ = self.flush_hits().await;

        let cfg = self.cache_config();
        let max_bytes = request.max_bytes_override.unwrap_or_else(|| cfg.max_bytes());
        let target_bytes = cfg.target_bytes_for(max_bytes);
        let uncommitted_ttl = cfg.uncommitted_ttl();
        let cutoff_ts = subtract_duration_timestamp(now, uncommitted_ttl);

        // Step 1: Expire stale `pending` entries older than uncommitted_ttl.
        let expired_paths: Vec<String> = self
            .run_scoped(async || {
                write_transaction(async move |_| {
                    let pending = CacheEntry::query()
                        .filter(CacheEntry::status.eq(CacheEntryStatus::Pending))
                        .get()
                        .await?;
                    let mut expired = Vec::new();
                    for mut entry in pending {
                        if entry.created_at <= cutoff_ts {
                            let path = entry.storage_path.clone();
                            update!(entry {
                                status: CacheEntryStatus::Evicted,
                                expires_at: Some(laravel::now()),
                            })
                            .await?;
                            expired.push(path);
                        }
                    }
                    Ok(expired)
                })
                .await
            })
            .await?;

        let expired_pending_entries = u64::try_from(expired_paths.len()).unwrap_or(0);
        for path in &expired_paths {
            let _ = self.storage.remove_staging_dir(path).await;
            let _ = self.storage.remove_blob(path).await;
        }

        // Step 2: Mark-and-sweep missing files (committed DB rows whose blob file is missing on disk).
        let committed_rows = self
            .run_scoped(async || {
                CacheEntry::query()
                    .filter(CacheEntry::status.eq(CacheEntryStatus::Committed))
                    .get()
                    .await
            })
            .await?;

        let mut missing_ids = Vec::new();
        for entry in &committed_rows {
            if !self.storage.blob_exists(&entry.storage_path).await {
                missing_ids.push(entry.id);
            }
        }
        let missing_file_entries_cleaned = u64::try_from(missing_ids.len()).unwrap_or(0);
        if !missing_ids.is_empty() {
            self.run_scoped(async || {
                write_transaction(async move |_| {
                    for id in &missing_ids {
                        if let Some(mut row) = CacheEntry::find(*id).await?
                            && row.status == CacheEntryStatus::Committed
                        {
                            update!(row {
                                status: CacheEntryStatus::Evicted,
                                expires_at: Some(laravel::now()),
                            })
                            .await?;
                        }
                    }
                    Ok(())
                })
                .await
            })
            .await?;
        }

        // Step 3: High-water / low-water LRU eviction.
        let (evicted_paths, evicted_bytes, remaining_committed_bytes, remaining_committed_entries) = self
            .run_scoped(async || {
                write_transaction(async move |_| {
                    let mut active = CacheEntry::query()
                        .filter(CacheEntry::status.eq(CacheEntryStatus::Committed))
                        .get()
                        .await?;

                    let mut total_bytes: u64 = active.iter().fold(0_u64, |acc, e| {
                        acc.saturating_add(u64::try_from(e.size_bytes).unwrap_or(0))
                    });

                    if total_bytes <= max_bytes {
                        let remaining_count = u64::try_from(active.len()).unwrap_or(0);
                        return Ok((Vec::new(), 0_u64, total_bytes, remaining_count));
                    }

                    // Sort oldest last_accessed_at (fallback created_at), tie-break by id ASC.
                    active.sort_by(|a, b| {
                        let ts_a = a.last_accessed_at.unwrap_or(a.created_at);
                        let ts_b = b.last_accessed_at.unwrap_or(b.created_at);
                        ts_a.cmp(&ts_b).then_with(|| a.id.cmp(&b.id))
                    });

                    let mut to_unlink = Vec::new();
                    let mut reclaimed_bytes: u64 = 0;
                    let mut remaining_count = u64::try_from(active.len()).unwrap_or(0);

                    for mut entry in active {
                        if total_bytes <= target_bytes {
                            break;
                        }
                        let entry_bytes = u64::try_from(entry.size_bytes).unwrap_or(0);
                        let path = entry.storage_path.clone();
                        update!(entry {
                            status: CacheEntryStatus::Evicted,
                            expires_at: Some(laravel::now()),
                        })
                        .await?;
                        total_bytes = total_bytes.saturating_sub(entry_bytes);
                        reclaimed_bytes = reclaimed_bytes.saturating_add(entry_bytes);
                        remaining_count = remaining_count.saturating_sub(1);
                        to_unlink.push(path);
                    }

                    Ok((to_unlink, reclaimed_bytes, total_bytes, remaining_count))
                })
                .await
            })
            .await?;

        let evicted_entries = u64::try_from(evicted_paths.len()).unwrap_or(0);
        // Unlink evicted files after DB commit (unlink-while-open safe for active GET readers).
        for path in &evicted_paths {
            let _ = self.storage.remove_blob(path).await;
        }

        // Step 4: Mark-and-sweep orphan files and staging directories on disk.
        let (orphan_files_removed, orphan_dirs_removed) = self.sweep_orphans_on_disk().await?;

        Ok(CachePruneResponse {
            expired_pending_entries,
            evicted_entries,
            evicted_bytes,
            orphan_files_removed,
            orphan_dirs_removed,
            missing_file_entries_cleaned,
            remaining_committed_bytes,
            remaining_committed_entries,
        })
    }

    async fn sweep_orphans_on_disk(&self) -> Result<(u64, u64), CacheServiceError> {
        // Scan disk candidates BEFORE querying active DB rows. Because `reserve_entry` commits the
        // DB row before any staging or blob file can be created, any file visible during `read_dir`
        // that belongs to a live upload is guaranteed to appear in the subsequent DB query.
        let mut blob_candidates: Vec<(String, PathBuf)> = Vec::new();
        if let Ok(mut entries) = fs::read_dir(self.storage.blobs_dir()).await {
            while let Ok(Some(item)) = entries.next_entry().await {
                let name = item.file_name().to_string_lossy().into_owned();
                blob_candidates.push((name, item.path()));
            }
        }

        let mut staging_candidates: Vec<(String, PathBuf)> = Vec::new();
        if let Ok(mut entries) = fs::read_dir(self.storage.staging_dir()).await {
            while let Ok(Some(item)) = entries.next_entry().await {
                let name = item.file_name().to_string_lossy().into_owned();
                staging_candidates.push((name, item.path()));
            }
        }

        if blob_candidates.is_empty() && staging_candidates.is_empty() {
            return Ok((0, 0));
        }

        let active_rows = self
            .run_scoped(async || {
                CacheEntry::query()
                    .filter(CacheEntry::status.ne(CacheEntryStatus::Evicted))
                    .get()
                    .await
            })
            .await?;

        let mut referenced_blob_names = HashSet::new();
        let mut referenced_staging_stems = HashSet::new();
        for entry in &active_rows {
            if let Ok(stem) = CacheStorage::entry_stem_from_storage_path(&entry.storage_path) {
                match entry.status {
                    CacheEntryStatus::Committed => {
                        referenced_blob_names.insert(format!("{stem}.blob"));
                    }
                    CacheEntryStatus::Pending => {
                        // Keep both the staging dir and the target blob name protected while
                        // `finalize_entry` renames the staged blob before committing the DB row.
                        referenced_blob_names.insert(format!("{stem}.blob"));
                        referenced_staging_stems.insert(stem);
                    }
                    CacheEntryStatus::Evicted => {}
                }
            }
        }

        let mut orphan_files_removed: u64 = 0;
        for (name, path) in blob_candidates {
            if !referenced_blob_names.contains(&name) && remove_path_best_effort(&path).await {
                orphan_files_removed = orphan_files_removed.saturating_add(1);
            }
        }

        let mut orphan_dirs_removed: u64 = 0;
        for (name, path) in staging_candidates {
            if !referenced_staging_stems.contains(&name) && remove_path_best_effort(&path).await {
                orphan_dirs_removed = orphan_dirs_removed.saturating_add(1);
            }
        }

        Ok((orphan_files_removed, orphan_dirs_removed))
    }
}

async fn remove_path_best_effort(path: &PathBuf) -> bool {
    match fs::metadata(path).await {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path).await.is_ok(),
        Ok(_) => fs::remove_file(path).await.is_ok(),
        Err(_) => false,
    }
}

fn current_unix_timestamp() -> Timestamp {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
        .unwrap_or(0);
    Timestamp::from_second(secs).unwrap_or(Timestamp::UNIX_EPOCH)
}

fn subtract_duration_timestamp(now: SystemTime, delta: Duration) -> Timestamp {
    let target = now.checked_sub(delta).unwrap_or(UNIX_EPOCH);
    let secs = target
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
        .unwrap_or(0);
    Timestamp::from_second(secs).unwrap_or(Timestamp::UNIX_EPOCH)
}
