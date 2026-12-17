use laravel::model::model;
use laravel::prelude::Enum;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use tachyon_shared::GithubAppConfiguredVia;

/// Singleton key enforcing that at most one GitHub App record exists in `github_apps`.
pub const GITHUB_APP_SINGLETON_KEY: i32 = 1;

/// Persisted pairing mechanism for the singleton `github_apps` row.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum ConfiguredVia {
    #[default]
    Manual,
    Manifest,
}

impl From<ConfiguredVia> for GithubAppConfiguredVia {
    fn from(value: ConfiguredVia) -> Self {
        match value {
            ConfiguredVia::Manual => Self::Manual,
            ConfiguredVia::Manifest => Self::Manifest,
        }
    }
}

impl From<GithubAppConfiguredVia> for ConfiguredVia {
    fn from(value: GithubAppConfiguredVia) -> Self {
        match value {
            GithubAppConfiguredVia::Manual => Self::Manual,
            GithubAppConfiguredVia::Manifest => Self::Manifest,
        }
    }
}

#[model]
pub struct GithubApp {
    pub id: i64,
    #[default]
    pub singleton_key: i32,
    pub app_id: i64,
    pub slug: String,
    pub name: Option<String>,
    pub html_url: Option<String>,
    pub webhook_url: String,
    #[serde(skip)]
    pub private_key_pem_enc: String,
    #[serde(skip)]
    pub webhook_secret_enc: String,
    pub client_id: Option<String>,
    #[default]
    pub configured_via: ConfiguredVia,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct GithubManifestState {
    pub id: i64,
    pub state_hash: String,
    pub webhook_url: String,
    pub action_url: Option<String>,
    pub manifest_json: Option<String>,
    pub expires_at: Timestamp,
    pub consumed_at: Option<Timestamp>,
    pub conversion_code_hash: Option<String>,
    pub created_app_id: Option<i64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
