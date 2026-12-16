use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Redacted view of a registered repository returned by the `/api/v1/repos` endpoints.
///
/// `extra_env_keys` lists the configured variable names; plaintext values are write-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryResponse {
    pub id: i64,
    pub github_repo_id: i64,
    pub github_installation_id: i64,
    pub owner: String,
    pub name: String,
    pub full_name: String,
    pub default_branch: String,
    pub is_private: bool,
    pub enabled: bool,
    pub docker_enabled: bool,
    pub timeout_seconds: i32,
    pub max_concurrency: i32,
    pub labels: Vec<String>,
    pub extra_env_keys: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// A repository reachable through an active GitHub App installation, annotated with its local registration state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailableRepositoryResponse {
    pub github_repo_id: i64,
    pub github_installation_id: i64,
    pub owner: String,
    pub name: String,
    pub full_name: String,
    pub default_branch: String,
    pub is_private: bool,
    pub registered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// Request payload for `POST /api/v1/repos` (opt a repository in to Tachyon).
///
/// Identify the repository with `github_repo_id` or `full_name` (`owner/name`).
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterRepositoryRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_repo_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrency: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docker_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_env: Option<BTreeMap<String, String>>,
}

impl std::fmt::Debug for RegisterRepositoryRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisterRepositoryRequest")
            .field("github_repo_id", &self.github_repo_id)
            .field("full_name", &self.full_name)
            .field("labels", &self.labels)
            .field("max_concurrency", &self.max_concurrency)
            .field("docker_enabled", &self.docker_enabled)
            .field("timeout_seconds", &self.timeout_seconds)
            .field(
                "extra_env_keys",
                &self.extra_env.as_ref().map(|env| env.keys().collect::<Vec<_>>()),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{AvailableRepositoryResponse, RegisterRepositoryRequest};

    #[test]
    fn register_request_debug_redacts_extra_env_values() {
        let request = RegisterRepositoryRequest {
            full_name: Some("acme/tachyon".to_owned()),
            extra_env: Some(BTreeMap::from([("API_TOKEN".to_owned(), "s3cr3t".to_owned())])),
            ..RegisterRepositoryRequest::default()
        };

        let debug = format!("{request:?}");
        assert!(debug.contains("API_TOKEN"));
        assert!(!debug.contains("s3cr3t"));
    }

    #[test]
    fn register_request_rejects_unknown_fields() {
        let result: Result<RegisterRepositoryRequest, _> =
            serde_json::from_str(r#"{"full_name":"acme/tachyon","enabled":false}"#);
        assert!(result.is_err());
    }

    #[test]
    fn available_repository_omits_registration_details_when_unregistered() {
        let available = AvailableRepositoryResponse {
            github_repo_id: 501,
            github_installation_id: 1001,
            owner: "acme".to_owned(),
            name: "tachyon".to_owned(),
            full_name: "acme/tachyon".to_owned(),
            default_branch: "main".to_owned(),
            is_private: true,
            registered: false,
            repository_id: None,
            enabled: None,
        };

        let json = serde_json::to_value(&available).unwrap();
        assert!(json.get("repository_id").is_none());
        assert!(json.get("enabled").is_none());
        assert_eq!(json["registered"], false);
    }
}
