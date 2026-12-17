use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// How the single paired GitHub App was configured on Tachyon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GithubAppConfiguredVia {
    Manifest,
    Manual,
}

/// Redacted status payload returned by `GET /api/v1/github/status` and pairing endpoints.
///
/// Never contains private keys, webhook secrets, or ciphertext.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubAppStatusResponse {
    pub configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_via: Option<GithubAppConfiguredVia>,
    pub has_private_key: bool,
    pub has_webhook_secret: bool,
    pub installation_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

impl GithubAppStatusResponse {
    #[must_use]
    pub fn unconfigured(installation_count: u64) -> Self {
        Self {
            configured: false,
            app_id: None,
            slug: None,
            name: None,
            html_url: None,
            webhook_url: None,
            configured_via: None,
            has_private_key: false,
            has_webhook_secret: false,
            installation_count,
            updated_at: None,
        }
    }
}

/// Request payload for manual GitHub App credential import (`POST /api/v1/github/setup`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubAppSetupRequest {
    pub app_id: i64,
    pub slug: String,
    pub webhook_url: String,
    pub private_key_pem: String,
    pub webhook_secret: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_url: Option<String>,
}

impl std::fmt::Debug for GithubAppSetupRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GithubAppSetupRequest")
            .field("app_id", &self.app_id)
            .field("slug", &self.slug)
            .field("webhook_url", &self.webhook_url)
            .field("private_key_pem", &"[REDACTED]")
            .field("webhook_secret", &"[REDACTED]")
            .field("name", &self.name)
            .field("html_url", &self.html_url)
            .finish()
    }
}

/// Optional request body to initiate dynamic client registration (`POST /api/v1/github/manifest`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubManifestStartRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_url: Option<String>,
}

/// GitHub App Manifest `hook_attributes` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubManifestHookAttributes {
    pub url: String,
    pub active: bool,
}

/// GitHub App Manifest JSON document submitted to GitHub's manifest registration endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubAppManifest {
    pub name: String,
    pub url: String,
    pub hook_attributes: GithubManifestHookAttributes,
    pub redirect_url: String,
    pub public: bool,
    pub default_permissions: BTreeMap<String, String>,
    pub default_events: Vec<String>,
}

/// Response from `POST /api/v1/github/manifest` containing the CSRF-bound state and manifest payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubManifestStartResponse {
    pub state: String,
    pub action_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_url: Option<String>,
    pub webhook_url: String,
    pub redirect_url: String,
    pub manifest: GithubAppManifest,
    pub expires_at: String,
}

/// Request payload / query parameters for completing GitHub App Manifest conversion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubManifestCallbackRequest {
    pub code: String,
    pub state: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_request_debug_redacts_secrets() {
        let req = GithubAppSetupRequest {
            app_id: 12345,
            slug: "tachyon-ci".to_owned(),
            webhook_url: "https://tachyon.tailnet.ts.net/webhooks/github".to_owned(),
            private_key_pem: "-----BEGIN RSA PRIVATE KEY-----\nSECRET\n-----END RSA PRIVATE KEY-----".to_owned(),
            webhook_secret: "super-secret-webhook".to_owned(),
            name: Some("Tachyon CI".to_owned()),
            html_url: None,
        };

        let formatted = format!("{req:?}");
        assert!(!formatted.contains("SECRET"));
        assert!(!formatted.contains("super-secret-webhook"));
        assert!(formatted.contains("[REDACTED]"));
    }

    #[test]
    fn status_response_unconfigured_omits_optional_fields() {
        let status = GithubAppStatusResponse::unconfigured(0);
        let value = serde_json::to_value(&status).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "configured": false,
                "has_private_key": false,
                "has_webhook_secret": false,
                "installation_count": 0
            })
        );
    }
}
