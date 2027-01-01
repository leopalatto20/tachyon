use std::collections::{BTreeMap, HashMap, HashSet};

use http::StatusCode;
use laravel::db::{self, Json};
use laravel::model::{create, update};
use serde_json::{Map, Value};
use tachyon_shared::{ApiErrorCode, AvailableRepositoryResponse, RegisterRepositoryRequest, RepositoryResponse};
use thiserror::Error;

use crate::actions::installations::{InstallationSnapshot, suspend_installation, upsert_installation};
use crate::models::{GithubInstallation, Repository, WorkflowJob, WorkflowJobStatus};
use crate::services::github::{GitHubCredentialBroker, GitHubError, GitHubRepositorySummary};
use crate::support::{
    GitHubInstallationId, GitHubRepoId, LocalInstallationId, NonEmptyString, RunnerLabels, lock_repository_row,
    write_transaction,
};

const MAX_CONCURRENCY_RANGE: std::ops::RangeInclusive<i32> = 1..=64;
const TIMEOUT_SECONDS_RANGE: std::ops::RangeInclusive<i32> = 60..=432_000;
const MAX_EXTRA_ENV_VARS: usize = 100;
const MAX_EXTRA_ENV_KEY_LENGTH: usize = 256;
const MAX_EXTRA_ENV_VALUE_BYTES: usize = 32 * 1024;
const RESERVED_ENV_PREFIXES: [&str; 3] = ["GITHUB_", "RUNNER_", "ACTIONS_"];
const DEFAULT_TIMEOUT_SECONDS: i32 = 3600;
const DEFAULT_MAX_CONCURRENCY: i32 = 2;

/// Domain errors returned by the repository control API.
#[derive(Debug, Error)]
pub enum RepositoryError {
    #[error("repository not found")]
    NotFound,
    #[error("{0}")]
    MalformedBody(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("GitHub App is not configured; pair it via /api/v1/github/setup or /api/v1/github/manifest first")]
    AppNotConfigured,
    #[error("GitHub API error: {0}")]
    Upstream(String),
    #[error("internal repository error: {0}")]
    Internal(String),
}

impl laravel::http::IntoResponse for RepositoryError {
    fn into_response(self) -> laravel::http::Response {
        let (status, code) = match &self {
            Self::NotFound => (StatusCode::NOT_FOUND, ApiErrorCode::NotFound),
            Self::MalformedBody(_) => (StatusCode::BAD_REQUEST, ApiErrorCode::InvalidRequest),
            Self::Invalid(_) => (StatusCode::UNPROCESSABLE_ENTITY, ApiErrorCode::InvalidRequest),
            Self::Conflict(_) | Self::AppNotConfigured => (StatusCode::CONFLICT, ApiErrorCode::Conflict),
            Self::Upstream(_) => (StatusCode::BAD_GATEWAY, ApiErrorCode::Internal),
            Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, ApiErrorCode::Internal),
        };
        crate::http::api::ApiError::new(status, code, self.to_string()).into_response()
    }
}

impl From<laravel::Error> for RepositoryError {
    fn from(error: laravel::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

impl From<GitHubError> for RepositoryError {
    fn from(error: GitHubError) -> Self {
        match error {
            GitHubError::AppNotConfigured => Self::AppNotConfigured,
            GitHubError::Database(message) => Self::Internal(message),
            other => Self::Upstream(other.to_string()),
        }
    }
}

/// List registered repositories with redacted `extra_env` metadata.
pub async fn list_repositories() -> Result<Vec<RepositoryResponse>, RepositoryError> {
    let repositories = Repository::query().order_by(Repository::full_name.asc()).get().await?;
    let installations: HashMap<LocalInstallationId, GitHubInstallationId> = GithubInstallation::query()
        .get()
        .await?
        .into_iter()
        .map(|installation| (installation.local_id(), installation.external_id()))
        .collect();

    Ok(repositories
        .iter()
        .map(|repository| {
            let github_installation_id = installations
                .get(&repository.local_installation_id())
                .copied()
                .unwrap_or(GitHubInstallationId::new(0));
            repository_response(repository, github_installation_id)
        })
        .collect())
}

/// Level-based reconciliation of installations and their accessible repositories against GitHub.
///
/// Converges `github_installations` to the App's current installation list (soft-suspending ones
/// that disappeared), refreshes renamed repository metadata, and returns every repository reachable
/// through an active installation annotated with its registration state.
pub async fn sync_available_repositories(
    broker: &GitHubCredentialBroker,
) -> Result<Vec<AvailableRepositoryResponse>, RepositoryError> {
    let summaries = broker.current_installations().await?;

    let mut active = Vec::new();
    let mut seen = HashSet::new();
    for summary in &summaries {
        seen.insert(GitHubInstallationId::new(summary.id));
        let installation = upsert_installation(InstallationSnapshot::from_summary(summary), broker).await?;
        if installation.suspended_at.is_none() {
            active.push(installation);
        }
    }

    let vanished = GithubInstallation::query()
        .filter(GithubInstallation::suspended_at.is_null())
        .get()
        .await?
        .into_iter()
        .filter(|installation| !seen.contains(&installation.external_id()));
    for installation in vanished {
        suspend_installation(installation.external_id(), broker).await?;
    }

    let mut registered: HashMap<GitHubRepoId, Repository> = Repository::query()
        .get()
        .await?
        .into_iter()
        .map(|repository| (repository.external_repo_id(), repository))
        .collect();

    let mut available = Vec::new();
    let mut listed_installations = HashSet::new();
    for installation in active {
        let repositories = match broker
            .current_installation_repositories(installation.external_id())
            .await
        {
            Ok(repositories) => repositories,
            Err(GitHubError::InstallationSuspended { installation_id, .. }) => {
                suspend_installation(installation_id, broker).await?;
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        listed_installations.insert(installation.local_id());

        for summary in repositories {
            let local = match registered.remove(&GitHubRepoId::new(summary.id)) {
                Some(repository) => {
                    Some(refresh_repository_metadata(repository, &summary, installation.local_id()).await?)
                }
                None => None,
            };
            available.push(available_repository(
                &summary,
                installation.external_id(),
                local.as_ref(),
            ));
        }
    }

    let unreachable: Vec<i64> = registered
        .into_values()
        .filter(|repository| repository.enabled && listed_installations.contains(&repository.local_installation_id()))
        .map(|repository| repository.id)
        .collect();
    if !unreachable.is_empty() {
        update!(Repository::query().filter(Repository::id.is_in(unreachable)) { enabled: false }).await?;
    }

    available.sort_by_key(|repository| repository.full_name.to_lowercase());
    Ok(available)
}

/// Opt a repository reachable through an active installation in to Tachyon.
pub async fn register_repository(
    broker: &GitHubCredentialBroker,
    input: RegisterRepositoryRequest,
) -> Result<RepositoryResponse, RepositoryError> {
    let parsed = ParsedRegisterRepository::parse(input)?;

    let available = sync_available_repositories(broker).await?;
    let target = available
        .into_iter()
        .find(|candidate| parsed.matches_candidate(candidate))
        .ok_or_else(|| {
            RepositoryError::Invalid(
                "repository is not accessible through any active GitHub App installation".to_owned(),
            )
        })?;

    if let Some(repository_id) = target.repository_id {
        return Err(RepositoryError::Conflict(format!(
            "repository `{}` is already registered (id {repository_id})",
            target.full_name
        )));
    }

    let installation = GithubInstallation::query()
        .filter(GithubInstallation::github_installation_id.eq(target.github_installation_id))
        .first()
        .await?
        .ok_or(RepositoryError::NotFound)?;

    let repository = create!(Repository {
        github_installation_id: installation.local_id().get(),
        github_repo_id: target.github_repo_id,
        owner: target.owner,
        name: target.name,
        full_name: target.full_name,
        default_branch: target.default_branch,
        is_private: target.is_private,
        enabled: true,
        docker_enabled: parsed.docker_enabled,
        timeout_seconds: parsed.timeout_seconds,
        max_concurrency: parsed.max_concurrency,
        labels_json: Json(parsed.labels.into_vec()),
        extra_env_enc: (!parsed.extra_env.is_empty()).then_some(parsed.extra_env),
    })
    .await
    .map_err(|error| {
        if db::is_unique_violation(&error) {
            RepositoryError::Conflict("repository is already registered".to_owned())
        } else {
            error.into()
        }
    })?;

    Ok(repository_response(&repository, installation.external_id()))
}

/// Apply an RFC 7396 JSON merge patch to a repository's configuration.
///
/// `extra_env` merges per key: an omitted key is preserved, a string sets it, and `null` deletes it.
pub async fn patch_repository(id: i64, patch: Value) -> Result<RepositoryResponse, RepositoryError> {
    let Value::Object(fields) = patch else {
        return Err(RepositoryError::MalformedBody(
            "merge patch must be a JSON object".to_owned(),
        ));
    };

    let repository = write_transaction(async move |_| {
        lock_repository_row(id).await?;
        let Some(mut repository) = Repository::find(id).await? else {
            return Ok(Err(RepositoryError::NotFound));
        };
        let mut current_env = fields.contains_key("extra_env").then(|| {
            repository
                .extra_env_enc
                .as_ref()
                .map(|env| (**env).clone())
                .unwrap_or_default()
        });
        let mut changes = repository.update();

        for (field, value) in fields {
            changes = match field.as_str() {
                "labels" => {
                    let labels = match value {
                        Value::Null => Vec::new(),
                        other => {
                            let raw: Vec<String> = match serde_json::from_value(other) {
                                Ok(raw) => raw,
                                Err(_) => {
                                    return Ok(Err(RepositoryError::Invalid(
                                        "`labels` must be an array of strings".to_owned(),
                                    )));
                                }
                            };
                            match RunnerLabels::parse(raw) {
                                Ok(parsed) => parsed.into_vec(),
                                Err(err) => return Ok(Err(RepositoryError::Invalid(err.to_string()))),
                            }
                        }
                    };
                    changes.labels_json(Json(labels))
                }
                "max_concurrency" => {
                    let parsed = match patch_integer(&field, &value).and_then(validate_max_concurrency) {
                        Ok(val) => val,
                        Err(err) => return Ok(Err(err)),
                    };
                    changes.max_concurrency(parsed)
                }
                "timeout_seconds" => {
                    let parsed = match patch_integer(&field, &value).and_then(validate_timeout_seconds) {
                        Ok(val) => val,
                        Err(err) => return Ok(Err(err)),
                    };
                    changes.timeout_seconds(parsed)
                }
                "docker_enabled" => {
                    let Some(enabled) = value.as_bool() else {
                        return Ok(Err(RepositoryError::Invalid(
                            "`docker_enabled` must be a boolean".to_owned(),
                        )));
                    };
                    changes.docker_enabled(enabled)
                }
                "extra_env" => {
                    let base_env = current_env.take().unwrap_or_default();
                    let merged = match merge_extra_env(base_env, value) {
                        Ok(merged) => merged,
                        Err(err) => return Ok(Err(err)),
                    };
                    if merged.is_empty() {
                        changes.extra_env_enc(None::<HashMap<String, String>>)
                    } else {
                        changes.extra_env_enc(Some(merged))
                    }
                }
                "enabled" => {
                    return Ok(Err(RepositoryError::Invalid(
                        "use POST /api/v1/repos/{id}/pause or /resume to change `enabled`".to_owned(),
                    )));
                }
                other => {
                    return Ok(Err(RepositoryError::Invalid(format!(
                        "field `{other}` cannot be patched"
                    ))));
                }
            };
        }

        changes.await?;
        Ok(Ok(repository))
    })
    .await??;

    describe(&repository).await
}

/// Pause (`enabled = false`) or resume (`enabled = true`) a repository without losing config or history.
pub async fn set_repository_enabled(id: i64, enabled: bool) -> Result<RepositoryResponse, RepositoryError> {
    let repository = write_transaction(async move |_| {
        lock_repository_row(id).await?;
        let Some(mut repository) = Repository::find(id).await? else {
            return Ok(Err(RepositoryError::NotFound));
        };

        if enabled {
            let installation = GithubInstallation::find(repository.local_installation_id().get()).await?;
            if installation.is_none_or(|installation| installation.suspended_at.is_some()) {
                return Ok(Err(RepositoryError::Conflict(
                    "repository's GitHub App installation is suspended; unsuspend it on GitHub first".to_owned(),
                )));
            }
        }

        if repository.enabled != enabled {
            update!(repository { enabled: enabled }).await?;
        }

        Ok(Ok(repository))
    })
    .await??;

    describe(&repository).await
}

/// Remove a repository registration.
///
/// Refuses with `409` while any job is `queued` or `in_progress`. Otherwise the delete cascades to
/// the repository's finished job history and cache entries; pause instead to keep them.
pub async fn remove_repository(id: i64) -> Result<(), RepositoryError> {
    let active_jobs = write_transaction(async move |_| {
        lock_repository_row(id).await?;
        let Some(repository) = Repository::find(id).await? else {
            return Ok(Err(RepositoryError::NotFound));
        };
        let active_jobs = WorkflowJob::query()
            .filter(WorkflowJob::repository_id.eq(repository.id))
            .filter(WorkflowJob::status.is_in([WorkflowJobStatus::Queued, WorkflowJobStatus::InProgress]))
            .count()
            .await?;
        if active_jobs == 0 {
            repository.delete().await?;
        }
        Ok(Ok(active_jobs))
    })
    .await??;

    if active_jobs > 0 {
        return Err(RepositoryError::Conflict(format!(
            "repository has {active_jobs} queued or in-progress job(s); pause it and wait for them to finish before removing"
        )));
    }
    Ok(())
}

/// Redacted response DTO; `github_installation_id` is GitHub's external installation ID.
#[must_use]
pub fn repository_response(
    repository: &Repository,
    github_installation_id: GitHubInstallationId,
) -> RepositoryResponse {
    let mut extra_env_keys: Vec<String> = repository
        .extra_env_enc
        .as_ref()
        .map(|env| env.keys().cloned().collect())
        .unwrap_or_default();
    extra_env_keys.sort();

    RepositoryResponse {
        id: repository.id,
        github_repo_id: repository.github_repo_id,
        github_installation_id: github_installation_id.get(),
        owner: repository.owner.clone(),
        name: repository.name.clone(),
        full_name: repository.full_name.clone(),
        default_branch: repository.default_branch.clone(),
        is_private: repository.is_private,
        enabled: repository.enabled,
        docker_enabled: repository.docker_enabled,
        timeout_seconds: repository.timeout_seconds,
        max_concurrency: repository.max_concurrency,
        labels: repository.labels_json.0.clone(),
        extra_env_keys,
        created_at: repository.created_at.to_string(),
        updated_at: repository.updated_at.to_string(),
    }
}

struct ParsedRegisterRepository {
    github_repo_id: Option<GitHubRepoId>,
    full_name: Option<NonEmptyString>,
    labels: RunnerLabels,
    max_concurrency: i32,
    timeout_seconds: i32,
    docker_enabled: bool,
    extra_env: HashMap<String, String>,
}

impl ParsedRegisterRepository {
    fn parse(input: RegisterRepositoryRequest) -> Result<Self, RepositoryError> {
        let github_repo_id = input.github_repo_id.map(GitHubRepoId::new);
        let full_name = NonEmptyString::parse_optional(input.full_name.as_deref());
        if github_repo_id.is_none() && full_name.is_none() {
            return Err(RepositoryError::Invalid(
                "either `github_repo_id` or `full_name` is required".to_owned(),
            ));
        }

        let labels = RunnerLabels::parse(input.labels.unwrap_or_default())
            .map_err(|err| RepositoryError::Invalid(err.to_string()))?;
        let max_concurrency = validate_max_concurrency(input.max_concurrency.unwrap_or(DEFAULT_MAX_CONCURRENCY))?;
        let timeout_seconds = validate_timeout_seconds(input.timeout_seconds.unwrap_or(DEFAULT_TIMEOUT_SECONDS))?;
        let extra_env = match input.extra_env {
            Some(env) => validate_extra_env(env.into_iter().collect())?,
            None => HashMap::new(),
        };

        Ok(Self {
            github_repo_id,
            full_name,
            labels,
            max_concurrency,
            timeout_seconds,
            docker_enabled: input.docker_enabled.unwrap_or(false),
            extra_env,
        })
    }

    fn matches_candidate(&self, candidate: &AvailableRepositoryResponse) -> bool {
        self.github_repo_id
            .is_none_or(|id| candidate.github_repo_id == id.get())
            && self
                .full_name
                .as_ref()
                .is_none_or(|name| candidate.full_name.eq_ignore_ascii_case(name.as_str()))
    }
}

async fn describe(repository: &Repository) -> Result<RepositoryResponse, RepositoryError> {
    let github_installation_id = GithubInstallation::find(repository.local_installation_id().get())
        .await?
        .map(|installation| installation.external_id())
        .unwrap_or(GitHubInstallationId::new(0));
    Ok(repository_response(repository, github_installation_id))
}

async fn refresh_repository_metadata(
    mut repository: Repository,
    summary: &GitHubRepositorySummary,
    installation_id: LocalInstallationId,
) -> Result<Repository, RepositoryError> {
    let default_branch = summary
        .default_branch
        .clone()
        .unwrap_or_else(|| repository.default_branch.clone());
    let unchanged = repository.owner == summary.owner.login
        && repository.name == summary.name
        && repository.full_name == summary.full_name
        && repository.default_branch == default_branch
        && repository.is_private == summary.private
        && repository.local_installation_id() == installation_id;
    if unchanged {
        return Ok(repository);
    }

    update!(repository {
        owner: &summary.owner.login,
        name: &summary.name,
        full_name: &summary.full_name,
        default_branch: default_branch,
        is_private: summary.private,
        github_installation_id: installation_id.get(),
    })
    .await?;
    Ok(repository)
}

fn available_repository(
    summary: &GitHubRepositorySummary,
    github_installation_id: GitHubInstallationId,
    local: Option<&Repository>,
) -> AvailableRepositoryResponse {
    AvailableRepositoryResponse {
        github_repo_id: summary.id,
        github_installation_id: github_installation_id.get(),
        owner: summary.owner.login.clone(),
        name: summary.name.clone(),
        full_name: summary.full_name.clone(),
        default_branch: summary.default_branch.clone().unwrap_or_else(|| "main".to_owned()),
        is_private: summary.private,
        registered: local.is_some(),
        repository_id: local.map(|repository| repository.id),
        enabled: local.map(|repository| repository.enabled),
    }
}

fn validate_max_concurrency(value: i32) -> Result<i32, RepositoryError> {
    if MAX_CONCURRENCY_RANGE.contains(&value) {
        Ok(value)
    } else {
        Err(RepositoryError::Invalid(format!(
            "`max_concurrency` must be between {} and {}",
            MAX_CONCURRENCY_RANGE.start(),
            MAX_CONCURRENCY_RANGE.end()
        )))
    }
}

fn validate_timeout_seconds(value: i32) -> Result<i32, RepositoryError> {
    if TIMEOUT_SECONDS_RANGE.contains(&value) {
        Ok(value)
    } else {
        Err(RepositoryError::Invalid(format!(
            "`timeout_seconds` must be between {} and {}",
            TIMEOUT_SECONDS_RANGE.start(),
            TIMEOUT_SECONDS_RANGE.end()
        )))
    }
}

fn patch_integer(field: &str, value: &Value) -> Result<i32, RepositoryError> {
    value
        .as_i64()
        .and_then(|number| i32::try_from(number).ok())
        .ok_or_else(|| RepositoryError::Invalid(format!("`{field}` must be an integer")))
}

fn merge_extra_env(
    mut current: HashMap<String, String>,
    patch: Value,
) -> Result<HashMap<String, String>, RepositoryError> {
    let entries: Map<String, Value> = match patch {
        Value::Null => return Ok(HashMap::new()),
        Value::Object(entries) => entries,
        _ => {
            return Err(RepositoryError::Invalid(
                "`extra_env` must be an object of string values (or `null` to clear it)".to_owned(),
            ));
        }
    };

    let mut sets = BTreeMap::new();
    for (key, value) in entries {
        match value {
            Value::Null => {
                current.remove(&key);
            }
            Value::String(value) => {
                sets.insert(key, value);
            }
            _ => {
                return Err(RepositoryError::Invalid(format!(
                    "`extra_env.{key}` must be a string or `null`"
                )));
            }
        }
    }

    current.extend(validate_extra_env(sets.into_iter().collect())?);
    if current.len() > MAX_EXTRA_ENV_VARS {
        return Err(RepositoryError::Invalid(format!(
            "at most {MAX_EXTRA_ENV_VARS} `extra_env` variables are allowed"
        )));
    }
    Ok(current)
}

fn validate_extra_env(env: HashMap<String, String>) -> Result<HashMap<String, String>, RepositoryError> {
    if env.len() > MAX_EXTRA_ENV_VARS {
        return Err(RepositoryError::Invalid(format!(
            "at most {MAX_EXTRA_ENV_VARS} `extra_env` variables are allowed"
        )));
    }

    for (key, value) in &env {
        if !is_valid_env_key(key) {
            return Err(RepositoryError::Invalid(format!(
                "`extra_env` key `{key}` must match [A-Za-z_][A-Za-z0-9_]* (max {MAX_EXTRA_ENV_KEY_LENGTH} characters)"
            )));
        }
        let upper = key.to_ascii_uppercase();
        if RESERVED_ENV_PREFIXES.iter().any(|prefix| upper.starts_with(prefix)) {
            return Err(RepositoryError::Invalid(format!(
                "`extra_env` key `{key}` uses a reserved runner prefix (GITHUB_, RUNNER_, ACTIONS_)"
            )));
        }
        if value.len() > MAX_EXTRA_ENV_VALUE_BYTES {
            return Err(RepositoryError::Invalid(format!(
                "`extra_env.{key}` exceeds {MAX_EXTRA_ENV_VALUE_BYTES} bytes"
            )));
        }
    }

    Ok(env)
}

fn is_valid_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    key.len() <= MAX_EXTRA_ENV_KEY_LENGTH
        && chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}
