use std::collections::HashMap;

use laravel::crypt::Encrypted;
use laravel::db::Json;
use laravel::model::{BelongsTo, Faker, HasMany, IntoCreate, create, factory, model};
use laravel::time::Timestamp;

use crate::models::{CacheEntry, GithubInstallation, WorkflowJob};
use crate::support::{GitHubRepoId, LocalInstallationId};

#[model]
pub struct Repository {
    pub id: i64,
    pub github_installation_id: i64,
    pub github_repo_id: i64,
    pub owner: String,
    pub name: String,
    pub full_name: String,
    #[default]
    pub default_branch: String,
    #[default]
    pub is_private: bool,
    #[default]
    pub enabled: bool,
    #[default]
    pub docker_enabled: bool,
    #[default]
    pub timeout_seconds: i32,
    #[default]
    pub max_concurrency: i32,
    #[default]
    pub labels_json: Json<Vec<String>>,
    #[serde(skip)]
    pub extra_env_enc: Option<Encrypted<HashMap<String, String>>>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub github_installation: BelongsTo<GithubInstallation>,
    #[has_many]
    pub workflow_jobs: HasMany<WorkflowJob>,
    #[has_many]
    pub cache_entries: HasMany<CacheEntry>,
}

impl Repository {
    #[must_use]
    pub const fn local_installation_id(&self) -> LocalInstallationId {
        LocalInstallationId::new(self.github_installation_id)
    }

    #[must_use]
    pub const fn external_repo_id(&self) -> GitHubRepoId {
        GitHubRepoId::new(self.github_repo_id)
    }
}

#[factory(Repository)]
pub struct RepositoryFactory;

impl RepositoryFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Repository> {
        let owner = fake.unique().slug();
        let name = fake.unique().slug();
        let full_name = format!("{owner}/{name}");

        create!(Repository {
            github_installation: GithubInstallation::factory(),
            github_repo_id: fake.unique().number(1_000_i64..=9_999_999_i64),
            owner,
            name,
            full_name,
        })
    }

    pub fn with_docker(self) -> Self {
        self.state(|repo, _| repo.docker_enabled(true))
    }

    pub fn disabled(self) -> Self {
        self.state(|repo, _| repo.enabled(false))
    }
}
