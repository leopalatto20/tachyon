use laravel::model::model;
use laravel::time::Timestamp;
use tachyon_shared::GithubAppConfiguredVia;

/// Singleton key enforcing that at most one GitHub App record exists in `github_apps`.
pub const GITHUB_APP_SINGLETON_KEY: i32 = 1;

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
    pub configured_via: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl GithubApp {
    #[must_use]
    pub fn configured_via_enum(&self) -> GithubAppConfiguredVia {
        match self.configured_via.as_str() {
            "manifest" => GithubAppConfiguredVia::Manifest,
            _ => GithubAppConfiguredVia::Manual,
        }
    }
}

#[model]
pub struct GithubManifestState {
    pub id: i64,
    pub state_hash: String,
    pub webhook_url: String,
    pub expires_at: Timestamp,
    pub consumed_at: Option<Timestamp>,
    pub conversion_code_hash: Option<String>,
    pub created_app_id: Option<i64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
