use laravel::model::{Faker, HasMany, IntoCreate, create, factory, model};
use laravel::prelude::Enum;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::Repository;
use crate::support::{GitHubInstallationId, LocalInstallationId};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum AccountType {
    Organization,
    User,
}

#[model]
pub struct GithubInstallation {
    pub id: i64,
    pub github_installation_id: i64,
    pub account_login: String,
    pub account_type: AccountType,
    pub target_id: i64,
    pub app_slug: Option<String>,
    pub access_tokens_url: Option<String>,
    #[default]
    pub permissions_json: serde_json::Value,
    pub suspended_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[has_many]
    pub repositories: HasMany<Repository>,
}

impl GithubInstallation {
    #[must_use]
    pub const fn local_id(&self) -> LocalInstallationId {
        LocalInstallationId::new(self.id)
    }

    #[must_use]
    pub const fn external_id(&self) -> GitHubInstallationId {
        GitHubInstallationId::new(self.github_installation_id)
    }
}

#[factory(GithubInstallation)]
pub struct GithubInstallationFactory;

impl GithubInstallationFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<GithubInstallation> {
        let installation_id = fake.unique().number(1_000_i64..=9_999_999_i64);

        create!(GithubInstallation {
            github_installation_id: installation_id,
            account_login: fake.unique().slug(),
            account_type: AccountType::Organization,
            target_id: fake.number(1_000_i64..=9_999_999_i64),
            app_slug: Some("tachyon-ci".to_string()),
            access_tokens_url: Some(format!(
                "https://api.github.com/app/installations/{installation_id}/access_tokens"
            )),
            permissions_json: serde_json::json!({ "actions": "write", "checks": "write" }),
        })
    }

    pub fn suspended(self) -> Self {
        self.state(|installation, _| installation.suspended_at(laravel::now()))
    }
}
