use std::collections::BTreeMap;

use http::StatusCode;
use laravel::db;
use laravel::model::{create, update};
use laravel::time::Timestamp;
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};
use tachyon_shared::{
    ApiErrorCode, GithubAppManifest, GithubAppSetupRequest, GithubAppStatusResponse, GithubManifestCallbackRequest,
    GithubManifestHookAttributes, GithubManifestStartRequest, GithubManifestStartResponse,
};
use thiserror::Error;

use crate::config::github::GitHubConfig;
use crate::models::{ConfiguredVia, GithubInstallation, GithubManifestState};
use crate::services::github::{
    AppPairingCredentials, GitHubCredentialBroker, GitHubError, LiveWebhookSecret, ValidatedRsaPrivateKeyPem,
    load_singleton_github_app,
};
use crate::support::{GitHubAppId, HttpUrl, NonEmptyString, SecretString, trim_non_empty};

const DEFAULT_APP_NAME: &str = "Tachyon CI";
const STATE_TOKEN_BYTES: usize = 32;

/// Request origin metadata extracted from Tailscale Serve headers for auto-populating
/// the Manifest webhook URL and callback redirect URL.
#[derive(Debug, Clone, Default)]
pub struct RequestOriginHint {
    pub host: Option<String>,
    pub proto: Option<String>,
}

/// Domain errors returned by GitHub App pairing and status actions.
#[derive(Debug, Error)]
pub enum PairingError {
    #[error("{0}")]
    InvalidInput(String),
    #[error("manifest CSRF state is invalid")]
    InvalidState,
    #[error("manifest CSRF state has expired")]
    ExpiredState,
    #[error("manifest CSRF state was already consumed by a different conversion code")]
    StateAlreadyConsumed,
    #[error("GitHub API error: {0}")]
    Upstream(String),
    #[error("internal pairing error: {0}")]
    Internal(String),
}

impl laravel::http::IntoResponse for PairingError {
    fn into_response(self) -> laravel::http::Response {
        let (status, code) = match &self {
            Self::InvalidInput(_) | Self::InvalidState | Self::ExpiredState => {
                (StatusCode::BAD_REQUEST, ApiErrorCode::InvalidRequest)
            }
            Self::StateAlreadyConsumed => (StatusCode::CONFLICT, ApiErrorCode::Conflict),
            Self::Upstream(_) => (StatusCode::BAD_GATEWAY, ApiErrorCode::Internal),
            Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, ApiErrorCode::Internal),
        };
        crate::http::api::ApiError::new(status, code, self.to_string()).into_response()
    }
}

/// Load the live webhook secret from `github_apps` during application boot if migrations have run.
pub async fn reload_live_webhook_secret_if_ready(live_secret: &LiveWebhookSecret) -> laravel::Result<()> {
    let connection = db::default_connection()?;
    if !connection.schema().has_table("github_apps").await? {
        tracing::debug!("Skipping GitHub App webhook secret load before migrations have run");
        return Ok(());
    }

    live_secret
        .reload_from_database()
        .await
        .map_err(|err| laravel::Error::msg(err.to_string()))?;

    Ok(())
}

/// Return redacted GitHub App configuration status without exposing any secret material.
pub async fn github_app_status() -> Result<GithubAppStatusResponse, PairingError> {
    let installation_count = GithubInstallation::query()
        .count()
        .await
        .map_err(|err| PairingError::Internal(err.to_string()))?;

    let Some(app) = load_singleton_github_app()
        .await
        .map_err(|err| PairingError::Internal(err.to_string()))?
    else {
        return Ok(GithubAppStatusResponse::unconfigured(installation_count));
    };

    Ok(GithubAppStatusResponse {
        configured: true,
        app_id: Some(app.app_id),
        slug: Some(app.slug.clone()),
        name: app.name.clone(),
        html_url: app.html_url.clone(),
        webhook_url: Some(app.webhook_url.clone()),
        configured_via: Some(app.configured_via.into()),
        has_private_key: !app.private_key_pem_enc.trim().is_empty(),
        has_webhook_secret: !app.webhook_secret_enc.trim().is_empty(),
        installation_count,
        updated_at: Some(app.updated_at.to_string()),
    })
}

/// Validate, envelope-encrypt, persist, and hot-reload manually imported GitHub App credentials.
pub async fn import_manual_credentials(
    broker: &GitHubCredentialBroker,
    input: GithubAppSetupRequest,
) -> Result<GithubAppStatusResponse, PairingError> {
    let credentials = parse_manual_credentials(input)?;

    let session = broker.begin_pairing().await;
    session
        .commit_credentials(credentials, async |_, _| Ok(()))
        .await
        .map_err(|err| PairingError::Internal(err.to_string()))?;

    github_app_status().await
}

/// Persisted GitHub App Manifest payload ready to be rendered into a browser POST form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingManifestForm {
    pub action_url: String,
    pub manifest_json: String,
}

/// Start a GitHub App Manifest dynamic client registration flow with server-side CSRF `state`
/// binding and auto-populated Tailscale Funnel webhook URL.
pub async fn start_manifest_flow(
    config: &GitHubConfig,
    request: GithubManifestStartRequest,
    origin_hint: &RequestOriginHint,
) -> Result<GithubManifestStartResponse, PairingError> {
    let webhook_url = resolve_manifest_webhook_url(config, request.webhook_url.as_deref(), origin_hint)?;
    let control_plane_origin = resolve_control_plane_origin(origin_hint, &webhook_url)?;

    let redirect_url = match trim_non_empty(request.redirect_url.as_deref()) {
        Some(explicit) => parse_http_url(explicit, "redirect_url")?.into_string(),
        None => format!("{control_plane_origin}/api/v1/github/manifest/callback"),
    };

    let app_name = trim_non_empty(request.app_name.as_deref())
        .unwrap_or(DEFAULT_APP_NAME)
        .to_owned();

    let state = generate_csrf_state()?;
    let state_hash = sha256_hex(&state);

    let ttl_secs = config.manifest_state_ttl_seconds.max(60);
    let now_secs = laravel::now().timestamp().as_second();
    let expires_at = Timestamp::from_second(now_secs + ttl_secs)
        .map_err(|err| PairingError::Internal(format!("failed to compute manifest expiry: {err}")))?;

    let mut default_permissions = BTreeMap::new();
    default_permissions.insert("actions".to_owned(), "write".to_owned());
    default_permissions.insert("administration".to_owned(), "write".to_owned());
    default_permissions.insert("checks".to_owned(), "write".to_owned());
    default_permissions.insert("contents".to_owned(), "read".to_owned());
    default_permissions.insert("metadata".to_owned(), "read".to_owned());

    let webhook_url_str = webhook_url.into_string();
    let manifest = GithubAppManifest {
        name: app_name,
        url: control_plane_origin.clone(),
        hook_attributes: GithubManifestHookAttributes {
            url: webhook_url_str.clone(),
            active: true,
        },
        redirect_url: redirect_url.clone(),
        public: false,
        default_permissions,
        // GitHub automatically delivers `installation` and `installation_repositories`
        // to every GitHub App and rejects manifests that list them in `default_events`.
        default_events: vec!["workflow_job".to_owned()],
    };

    let web_base = config.normalized_web_base_url();
    let action_url = match trim_non_empty(request.organization.as_deref()) {
        Some(org) => {
            let encoded_org: String = url::form_urlencoded::byte_serialize(org.as_bytes()).collect();
            format!("{web_base}/organizations/{encoded_org}/settings/apps/new?state={state}")
        }
        None => format!("{web_base}/settings/apps/new?state={state}"),
    };

    let manifest_json = serde_json::to_string(&manifest)
        .map_err(|err| PairingError::Internal(format!("failed to serialize GitHub App manifest: {err}")))?;

    create!(GithubManifestState {
        state_hash,
        webhook_url: webhook_url_str.clone(),
        action_url: Some(action_url.clone()),
        manifest_json: Some(manifest_json),
        expires_at,
    })
    .await
    .map_err(|err| PairingError::Internal(err.to_string()))?;

    let launch_url = format!("{control_plane_origin}/api/v1/github/manifest/{state}/form");

    Ok(GithubManifestStartResponse {
        state,
        action_url,
        launch_url: Some(launch_url),
        webhook_url: webhook_url_str,
        redirect_url,
        manifest,
        expires_at: expires_at.to_string(),
    })
}

/// Load a pending, unconsumed, non-expired manifest form payload by its raw CSRF `state` token.
pub async fn load_pending_manifest_form(state: &str) -> Result<PendingManifestForm, PairingError> {
    let Some(state) = NonEmptyString::parse(state) else {
        return Err(PairingError::InvalidState);
    };

    let state_hash = sha256_hex(state.as_str());
    let manifest_state = GithubManifestState::query()
        .filter(GithubManifestState::state_hash.eq(&state_hash))
        .first()
        .await
        .map_err(|err| PairingError::Internal(err.to_string()))?
        .ok_or(PairingError::InvalidState)?;

    if manifest_state.consumed_at.is_some() {
        return Err(PairingError::StateAlreadyConsumed);
    }

    let now = laravel::now().timestamp();
    if manifest_state.expires_at <= now {
        return Err(PairingError::ExpiredState);
    }

    let (Some(action_url), Some(manifest_json)) = (manifest_state.action_url, manifest_state.manifest_json) else {
        return Err(PairingError::InvalidState);
    };

    Ok(PendingManifestForm {
        action_url,
        manifest_json,
    })
}

/// Complete a GitHub App Manifest callback with server-side CSRF `state` verification and
/// idempotent one-time `code` conversion.
pub async fn complete_manifest_callback(
    broker: &GitHubCredentialBroker,
    input: GithubManifestCallbackRequest,
) -> Result<GithubAppStatusResponse, PairingError> {
    let (Some(code), Some(state)) = (NonEmptyString::parse(&input.code), NonEmptyString::parse(&input.state)) else {
        return Err(PairingError::InvalidInput(
            "both `code` and `state` are required".to_owned(),
        ));
    };

    let session = broker.begin_pairing().await;

    let state_hash = sha256_hex(state.as_str());
    let code_hash = sha256_hex(code.as_str());

    let mut manifest_state = GithubManifestState::query()
        .filter(GithubManifestState::state_hash.eq(&state_hash))
        .first()
        .await
        .map_err(|err| PairingError::Internal(err.to_string()))?
        .ok_or(PairingError::InvalidState)?;

    if manifest_state.consumed_at.is_some() {
        if manifest_state.conversion_code_hash.as_deref() == Some(code_hash.as_str()) {
            return github_app_status().await;
        }
        return Err(PairingError::StateAlreadyConsumed);
    }

    let now = laravel::now().timestamp();
    if manifest_state.expires_at <= now {
        return Err(PairingError::ExpiredState);
    }

    let converted = session
        .convert_app_manifest(code.as_str())
        .await
        .map_err(map_upstream_error)?;

    let converted_id = converted.id;
    let converted_slug = converted.slug.clone();

    let commit_result: Result<(), PairingError> = async {
        let app_id = GitHubAppId::parse(converted.id)
            .ok_or_else(|| PairingError::Upstream("GitHub returned a non-positive app id".to_owned()))?;
        let slug = NonEmptyString::parse(&converted.slug)
            .ok_or_else(|| PairingError::Upstream("GitHub returned a blank app slug".to_owned()))?;
        let webhook_url = HttpUrl::parse(&manifest_state.webhook_url)
            .map_err(|err| PairingError::Internal(format!("stored manifest webhook_url invalid: {err}")))?;
        let html_url = match trim_non_empty(Some(&converted.html_url)) {
            Some(raw) => Some(
                HttpUrl::parse(raw)
                    .map_err(|err| PairingError::Upstream(format!("GitHub returned an invalid html_url: {err}")))?,
            ),
            None => None,
        };
        let private_key_pem = ValidatedRsaPrivateKeyPem::parse(converted.pem)
            .map_err(|err| PairingError::Upstream(format!("GitHub returned an invalid RSA private key: {err}")))?;

        let credentials = AppPairingCredentials {
            app_id,
            slug,
            name: NonEmptyString::parse(&converted.name),
            html_url,
            webhook_url,
            private_key_pem,
            webhook_secret: converted.webhook_secret,
            client_id: converted.client_id,
            configured_via: ConfiguredVia::Manifest,
        };

        session
            .commit_credentials(credentials, async move |_, committed_app_id| {
                update!(manifest_state {
                    consumed_at: Some(now),
                    conversion_code_hash: Some(code_hash),
                    created_app_id: Some(committed_app_id.get()),
                })
                .await?;
                Ok(())
            })
            .await
            .map_err(|err| PairingError::Internal(err.to_string()))?;

        Ok(())
    }
    .await;

    if let Err(err) = commit_result {
        tracing::error!(
            app_id = converted_id,
            slug = %converted_slug,
            error = %err,
            "GitHub App was created upstream via manifest conversion but local persistence failed; delete the orphaned App on GitHub or import credentials manually"
        );
        return Err(err);
    }

    github_app_status().await
}

fn parse_manual_credentials(input: GithubAppSetupRequest) -> Result<AppPairingCredentials, PairingError> {
    let app_id = GitHubAppId::parse(input.app_id)
        .ok_or_else(|| PairingError::InvalidInput("app_id must be a positive integer".to_owned()))?;
    let slug =
        NonEmptyString::parse(&input.slug).ok_or_else(|| PairingError::InvalidInput("slug is required".to_owned()))?;
    let webhook_url = parse_http_url(&input.webhook_url, "webhook_url")?;
    let private_key_pem = ValidatedRsaPrivateKeyPem::parse(SecretString::new(input.private_key_pem))
        .map_err(|err| PairingError::InvalidInput(format!("invalid private_key_pem: {err}")))?;

    let webhook_secret = SecretString::new(input.webhook_secret);
    if webhook_secret.expose_secret().trim().is_empty() {
        return Err(PairingError::InvalidInput("webhook_secret is required".to_owned()));
    }

    let name = NonEmptyString::parse_optional(input.name.as_deref());
    let html_url = match trim_non_empty(input.html_url.as_deref()) {
        Some(raw) => Some(parse_http_url(raw, "html_url")?),
        None => None,
    };

    Ok(AppPairingCredentials {
        app_id,
        slug,
        name,
        html_url,
        webhook_url,
        private_key_pem,
        webhook_secret,
        client_id: None,
        configured_via: ConfiguredVia::Manual,
    })
}

fn resolve_manifest_webhook_url(
    config: &GitHubConfig,
    explicit: Option<&str>,
    origin_hint: &RequestOriginHint,
) -> Result<HttpUrl, PairingError> {
    if let Some(raw) = trim_non_empty(explicit) {
        return parse_http_url(raw, "webhook_url");
    }

    if let Some(configured) = config.configured_webhook_url() {
        return parse_http_url(&configured, "webhook_url");
    }

    if let Some(host) = trim_non_empty(origin_hint.host.as_deref()) {
        let scheme = infer_scheme(origin_hint.proto.as_deref(), host);
        let candidate = format!("{scheme}://{host}/webhooks/github");
        return parse_http_url(&candidate, "webhook_url");
    }

    Err(PairingError::InvalidInput(
        "unable to determine Tailscale Funnel webhook URL; configure TACHYON_WEBHOOK_PUBLIC_URL or TACHYON_TAILSCALE_FUNNEL_HOST".to_owned(),
    ))
}

fn resolve_control_plane_origin(
    origin_hint: &RequestOriginHint,
    webhook_url: &HttpUrl,
) -> Result<String, PairingError> {
    if let Some(host) = trim_non_empty(origin_hint.host.as_deref()) {
        let scheme = infer_scheme(origin_hint.proto.as_deref(), host);
        let candidate = format!("{scheme}://{host}");
        let parsed = HttpUrl::parse(&candidate)
            .map_err(|err| PairingError::InvalidInput(format!("invalid request host `{host}`: {err}")))?;
        return Ok(parsed.origin());
    }

    Ok(webhook_url.origin())
}

fn infer_scheme(forwarded_proto: Option<&str>, host: &str) -> &'static str {
    if let Some(proto) = trim_non_empty(forwarded_proto) {
        if proto.eq_ignore_ascii_case("https") {
            return "https";
        }
        if proto.eq_ignore_ascii_case("http") {
            return "http";
        }
    }

    let host_without_port = if host.starts_with('[') {
        host.find(']').map_or(host, |end| &host[..=end])
    } else {
        host.split(':').next().unwrap_or(host)
    };
    if host_without_port.eq_ignore_ascii_case("localhost")
        || host_without_port == "127.0.0.1"
        || host_without_port == "[::1]"
    {
        "http"
    } else {
        "https"
    }
}

fn parse_http_url(raw: &str, field: &str) -> Result<HttpUrl, PairingError> {
    HttpUrl::parse(raw).map_err(|err| PairingError::InvalidInput(format!("{field} {err}")))
}

fn generate_csrf_state() -> Result<String, PairingError> {
    let rng = SystemRandom::new();
    let mut bytes = [0_u8; STATE_TOKEN_BYTES];
    rng.fill(&mut bytes)
        .map_err(|_| PairingError::Internal("failed to generate CSRF state randomness".to_owned()))?;
    Ok(hex::encode(bytes))
}

fn sha256_hex(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

fn map_upstream_error(err: GitHubError) -> PairingError {
    PairingError::Upstream(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::infer_scheme;

    #[test]
    fn infer_scheme_recognizes_loopback_hosts_including_bracketed_ipv6() {
        assert_eq!(infer_scheme(None, "localhost:8000"), "http");
        assert_eq!(infer_scheme(None, "127.0.0.1:8000"), "http");
        assert_eq!(infer_scheme(None, "[::1]"), "http");
        assert_eq!(infer_scheme(None, "[::1]:8000"), "http");
        assert_eq!(infer_scheme(None, "tachyon.tailnet.ts.net"), "https");
        assert_eq!(infer_scheme(Some("https"), "[::1]:8000"), "https");
    }
}
