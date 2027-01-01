use laravel::model::{create, update};
use laravel::time::Timestamp;

use crate::models::{AccountType, GithubInstallation, Repository};
use crate::services::github::{GitHubCredentialBroker, GitHubInstallationSummary};
use crate::support::{GitHubInstallationId, LocalInstallationId, write_transaction};

/// Observed state of a GitHub App installation, from a webhook payload or `GET /app/installations`.
#[derive(Debug, Clone)]
pub struct InstallationSnapshot {
    pub github_installation_id: GitHubInstallationId,
    pub account_login: String,
    pub account_type: AccountType,
    pub target_id: i64,
    pub app_slug: Option<String>,
    pub access_tokens_url: Option<String>,
    pub permissions: serde_json::Value,
    pub suspended_at: Option<Timestamp>,
}

impl InstallationSnapshot {
    #[must_use]
    pub fn from_summary(summary: &GitHubInstallationSummary) -> Self {
        Self {
            github_installation_id: GitHubInstallationId::new(summary.id),
            account_login: summary.account.login.clone(),
            account_type: account_type_from_github(&summary.account.account_type),
            target_id: summary.account.id,
            app_slug: summary.app_slug.clone(),
            access_tokens_url: summary.access_tokens_url.clone(),
            permissions: serde_json::to_value(&summary.permissions).unwrap_or_else(|_| serde_json::json!({})),
            suspended_at: summary.suspended_at.as_deref().and_then(parse_github_timestamp),
        }
    }
}

/// Insert or refresh a `github_installations` row so it mirrors the observed GitHub state.
///
/// A snapshot that turns an installation suspended also disables its repositories.
pub async fn upsert_installation(
    snapshot: InstallationSnapshot,
    broker: &GitHubCredentialBroker,
) -> laravel::Result<GithubInstallation> {
    let is_suspended = snapshot.suspended_at.is_some();
    let external_id = snapshot.github_installation_id;

    let installation = write_transaction(async move |_| {
        let existing = GithubInstallation::query()
            .filter(GithubInstallation::github_installation_id.eq(snapshot.github_installation_id.get()))
            .first()
            .await?;

        let installation = match existing {
            Some(mut installation) => {
                update!(installation {
                    account_login: snapshot.account_login.clone(),
                    account_type: snapshot.account_type,
                    target_id: snapshot.target_id,
                    app_slug: snapshot.app_slug.clone(),
                    access_tokens_url: snapshot.access_tokens_url.clone(),
                    permissions_json: snapshot.permissions.clone(),
                    suspended_at: snapshot.suspended_at,
                })
                .await?;
                installation
            }
            None => {
                create!(GithubInstallation {
                    github_installation_id: snapshot.github_installation_id.get(),
                    account_login: snapshot.account_login.clone(),
                    account_type: snapshot.account_type,
                    target_id: snapshot.target_id,
                    app_slug: snapshot.app_slug.clone(),
                    access_tokens_url: snapshot.access_tokens_url.clone(),
                    permissions_json: snapshot.permissions.clone(),
                    suspended_at: snapshot.suspended_at,
                })
                .await?
            }
        };

        if is_suspended {
            disable_installation_repositories(installation.local_id()).await?;
        }

        Ok(installation)
    })
    .await?;

    if is_suspended {
        broker.evict_installation(external_id);
    }

    Ok(installation)
}

/// Soft-suspend an installation: stamp `suspended_at`, disable its repositories, and evict cached tokens.
///
/// Rows are never deleted, so repositories keep their configuration and job history.
pub async fn suspend_installation(
    github_installation_id: GitHubInstallationId,
    broker: &GitHubCredentialBroker,
) -> laravel::Result<()> {
    write_transaction(async move |_| {
        let Some(mut installation) = GithubInstallation::query()
            .filter(GithubInstallation::github_installation_id.eq(github_installation_id.get()))
            .first()
            .await?
        else {
            return Ok(());
        };

        if installation.suspended_at.is_none() {
            update!(installation {
                suspended_at: Some(laravel::now().timestamp()),
            })
            .await?;
        }

        disable_installation_repositories(installation.local_id()).await
    })
    .await?;

    broker.evict_installation(github_installation_id);
    Ok(())
}

/// Disable every registered repository of a local installation without touching their history.
pub async fn disable_installation_repositories(installation_id: LocalInstallationId) -> laravel::Result<()> {
    update!(
        Repository::query()
            .filter(Repository::github_installation_id.eq(installation_id.get()))
            .filter(Repository::enabled.eq(true))
        { enabled: false }
    )
    .await?;
    Ok(())
}

#[must_use]
pub fn account_type_from_github(raw: &str) -> AccountType {
    if raw.eq_ignore_ascii_case("user") {
        AccountType::User
    } else {
        AccountType::Organization
    }
}

#[must_use]
pub fn parse_github_timestamp(raw: &str) -> Option<Timestamp> {
    raw.trim().parse().ok()
}
