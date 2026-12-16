use std::collections::BTreeMap;

use http::StatusCode;
use laravel::db;
use laravel::model::{create, update};
use laravel::time::Timestamp;
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};
use tachyon_shared::{
    ApiErrorCode, ApiErrorResponse, GithubAppManifest, GithubAppSetupRequest, GithubAppStatusResponse,
    GithubManifestCallbackRequest, GithubManifestHookAttributes, GithubManifestStartRequest,
    GithubManifestStartResponse,
};
use thiserror::Error;
use url::Url;

use crate::config::github::GitHubConfig;
use crate::models::{GITHUB_APP_SINGLETON_KEY, GithubApp, GithubInstallation, GithubManifestState};
use crate::services::github::{
    GitHubCredentialBroker, GitHubError, LiveWebhookSecret, load_singleton_github_app, validate_rsa_private_key_pem,
};
use crate::support::SecretString;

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

impl PairingError {
    #[must_use]
    pub fn status_and_payload(&self) -> (StatusCode, ApiErrorResponse) {
        match self {
            Self::InvalidInput(message) => (
                StatusCode::BAD_REQUEST,
                ApiErrorResponse::new(ApiErrorCode::InvalidRequest, message.clone()),
            ),
            Self::InvalidState | Self::ExpiredState => (
                StatusCode::BAD_REQUEST,
                ApiErrorResponse::new(ApiErrorCode::InvalidRequest, self.to_string()),
            ),
            Self::StateAlreadyConsumed => (
                StatusCode::CONFLICT,
                ApiErrorResponse::new(ApiErrorCode::Conflict, self.to_string()),
            ),
            Self::Upstream(message) => (
                StatusCode::BAD_GATEWAY,
                ApiErrorResponse::new(ApiErrorCode::Internal, message.clone()),
            ),
            Self::Internal(message) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                ApiErrorResponse::new(ApiErrorCode::Internal, message.clone()),
            ),
        }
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
        configured_via: Some(app.configured_via_enum()),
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
    if input.app_id <= 0 {
        return Err(PairingError::InvalidInput(
            "app_id must be a positive integer".to_owned(),
        ));
    }

    let slug = input.slug.trim().to_owned();
    if slug.is_empty() {
        return Err(PairingError::InvalidInput("slug is required".to_owned()));
    }

    let webhook_url = validate_http_url(&input.webhook_url, "webhook_url")?;

    let pem = SecretString::new(input.private_key_pem);
    validate_rsa_private_key_pem(pem.expose_secret())
        .map_err(|err| PairingError::InvalidInput(format!("invalid private_key_pem: {err}")))?;

    let webhook_secret = SecretString::new(input.webhook_secret);
    if webhook_secret.expose_secret().trim().is_empty() {
        return Err(PairingError::InvalidInput("webhook_secret is required".to_owned()));
    }

    let name = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let html_url = match input
        .html_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(raw) => Some(validate_http_url(raw, "html_url")?),
        None => None,
    };

    let _pairing_guard = broker.pairing_lock().lock().await;

    let private_key_pem_enc = broker
        .encrypt_private_key(&pem)
        .map_err(|err| PairingError::Internal(err.to_string()))?;
    let webhook_secret_enc = broker
        .encrypt_webhook_secret(&webhook_secret)
        .map_err(|err| PairingError::Internal(err.to_string()))?;

    upsert_singleton_github_app(UpsertGithubApp {
        app_id: input.app_id,
        slug,
        name,
        html_url,
        webhook_url,
        private_key_pem_enc,
        webhook_secret_enc: webhook_secret_enc.clone(),
        client_id: None,
        configured_via: "manual".to_owned(),
    })
    .await?;

    broker.reload_app_credentials(webhook_secret_enc);
    github_app_status().await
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

    let redirect_url = match request
        .redirect_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(explicit) => validate_http_url(explicit, "redirect_url")?,
        None => format!("{control_plane_origin}/api/v1/github/manifest/callback"),
    };

    let app_name = request
        .app_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_APP_NAME)
        .to_owned();

    let state = generate_csrf_state()?;
    let state_hash = sha256_hex(&state);

    let ttl_secs = config.manifest_state_ttl_seconds.max(60);
    let now_secs = laravel::now().timestamp().as_second();
    let expires_at = Timestamp::from_second(now_secs + ttl_secs)
        .map_err(|err| PairingError::Internal(format!("failed to compute manifest expiry: {err}")))?;

    create!(GithubManifestState {
        state_hash,
        webhook_url: webhook_url.clone(),
        expires_at,
    })
    .await
    .map_err(|err| PairingError::Internal(err.to_string()))?;

    let mut default_permissions = BTreeMap::new();
    default_permissions.insert("actions".to_owned(), "write".to_owned());
    default_permissions.insert("administration".to_owned(), "write".to_owned());
    default_permissions.insert("checks".to_owned(), "write".to_owned());
    default_permissions.insert("contents".to_owned(), "read".to_owned());
    default_permissions.insert("metadata".to_owned(), "read".to_owned());

    let manifest = GithubAppManifest {
        name: app_name,
        url: control_plane_origin,
        hook_attributes: GithubManifestHookAttributes {
            url: webhook_url.clone(),
            active: true,
        },
        redirect_url: redirect_url.clone(),
        public: false,
        default_permissions,
        default_events: vec![
            "workflow_job".to_owned(),
            "workflow_run".to_owned(),
            "installation".to_owned(),
            "installation_repositories".to_owned(),
        ],
    };

    let web_base = config.normalized_web_base_url();
    let action_url = match request
        .organization
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(org) => {
            let encoded_org: String = url::form_urlencoded::byte_serialize(org.as_bytes()).collect();
            format!("{web_base}/organizations/{encoded_org}/settings/apps/new?state={state}")
        }
        None => format!("{web_base}/settings/apps/new?state={state}"),
    };

    Ok(GithubManifestStartResponse {
        state,
        action_url,
        webhook_url,
        redirect_url,
        manifest,
        expires_at: expires_at.to_string(),
    })
}

/// Complete a GitHub App Manifest callback with server-side CSRF `state` verification and
/// idempotent one-time `code` conversion.
pub async fn complete_manifest_callback(
    broker: &GitHubCredentialBroker,
    input: GithubManifestCallbackRequest,
) -> Result<GithubAppStatusResponse, PairingError> {
    let code = input.code.trim();
    let state = input.state.trim();
    if code.is_empty() || state.is_empty() {
        return Err(PairingError::InvalidInput(
            "both `code` and `state` are required".to_owned(),
        ));
    }

    let _pairing_guard = broker.pairing_lock().lock().await;

    let state_hash = sha256_hex(state);
    let code_hash = sha256_hex(code);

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

    let converted = broker
        .client()
        .convert_app_manifest(code)
        .await
        .map_err(map_upstream_error)?;

    let persist_result: Result<String, PairingError> = async {
        validate_rsa_private_key_pem(converted.pem.expose_secret())
            .map_err(|err| PairingError::Upstream(format!("GitHub returned an invalid RSA private key: {err}")))?;

        let private_key_pem_enc = broker
            .encrypt_private_key(&converted.pem)
            .map_err(|err| PairingError::Internal(err.to_string()))?;
        let webhook_secret_enc = broker
            .encrypt_webhook_secret(&converted.webhook_secret)
            .map_err(|err| PairingError::Internal(err.to_string()))?;

        let app_data = UpsertGithubApp {
            app_id: converted.id,
            slug: converted.slug.clone(),
            name: Some(converted.name.clone()),
            html_url: Some(converted.html_url.clone()),
            webhook_url: manifest_state.webhook_url.clone(),
            private_key_pem_enc,
            webhook_secret_enc: webhook_secret_enc.clone(),
            client_id: converted.client_id.clone(),
            configured_via: "manifest".to_owned(),
        };

        db::transaction(async |_| {
            upsert_singleton_github_app(app_data)
                .await
                .map_err(|err| laravel::Error::msg(err.to_string()))?;
            update!(manifest_state {
                consumed_at: Some(now),
                conversion_code_hash: Some(code_hash),
                created_app_id: Some(converted.id),
            })
            .await?;
            Ok(())
        })
        .await
        .map_err(|err| PairingError::Internal(err.to_string()))?;

        Ok(webhook_secret_enc)
    }
    .await;

    let webhook_secret_enc = match persist_result {
        Ok(enc) => enc,
        Err(err) => {
            tracing::error!(
                app_id = converted.id,
                slug = %converted.slug,
                error = %err,
                "GitHub App was created upstream via manifest conversion but local persistence failed; delete the orphaned App on GitHub or import credentials manually"
            );
            return Err(err);
        }
    };

    broker.reload_app_credentials(webhook_secret_enc);
    github_app_status().await
}

struct UpsertGithubApp {
    app_id: i64,
    slug: String,
    name: Option<String>,
    html_url: Option<String>,
    webhook_url: String,
    private_key_pem_enc: String,
    webhook_secret_enc: String,
    client_id: Option<String>,
    configured_via: String,
}

async fn upsert_singleton_github_app(data: UpsertGithubApp) -> Result<GithubApp, PairingError> {
    if let Some(mut existing) = load_singleton_github_app()
        .await
        .map_err(|err| PairingError::Internal(err.to_string()))?
    {
        update!(existing {
            app_id: data.app_id,
            slug: data.slug,
            name: data.name,
            html_url: data.html_url,
            webhook_url: data.webhook_url,
            private_key_pem_enc: data.private_key_pem_enc,
            webhook_secret_enc: data.webhook_secret_enc,
            client_id: data.client_id,
            configured_via: data.configured_via,
        })
        .await
        .map_err(|err| PairingError::Internal(err.to_string()))?;
        return Ok(existing);
    }

    create!(GithubApp {
        singleton_key: GITHUB_APP_SINGLETON_KEY,
        app_id: data.app_id,
        slug: data.slug,
        name: data.name,
        html_url: data.html_url,
        webhook_url: data.webhook_url,
        private_key_pem_enc: data.private_key_pem_enc,
        webhook_secret_enc: data.webhook_secret_enc,
        client_id: data.client_id,
        configured_via: data.configured_via,
    })
    .await
    .map_err(|err| PairingError::Internal(err.to_string()))
}

fn resolve_manifest_webhook_url(
    config: &GitHubConfig,
    explicit: Option<&str>,
    origin_hint: &RequestOriginHint,
) -> Result<String, PairingError> {
    if let Some(raw) = explicit.map(str::trim).filter(|value| !value.is_empty()) {
        return validate_http_url(raw, "webhook_url");
    }

    if let Some(configured) = config.configured_webhook_url() {
        return validate_http_url(&configured, "webhook_url");
    }

    if let Some(host) = origin_hint
        .host
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let scheme = infer_scheme(origin_hint.proto.as_deref(), host);
        let candidate = format!("{scheme}://{host}/webhooks/github");
        return validate_http_url(&candidate, "webhook_url");
    }

    Err(PairingError::InvalidInput(
        "unable to determine Tailscale Funnel webhook URL; configure TACHYON_WEBHOOK_PUBLIC_URL or TACHYON_TAILSCALE_FUNNEL_HOST".to_owned(),
    ))
}

fn resolve_control_plane_origin(origin_hint: &RequestOriginHint, webhook_url: &str) -> Result<String, PairingError> {
    if let Some(host) = origin_hint
        .host
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let scheme = infer_scheme(origin_hint.proto.as_deref(), host);
        let candidate = format!("{scheme}://{host}");
        let parsed = Url::parse(&candidate)
            .map_err(|err| PairingError::InvalidInput(format!("invalid request host `{host}`: {err}")))?;
        return Ok(parsed.origin().ascii_serialization());
    }

    let parsed =
        Url::parse(webhook_url).map_err(|err| PairingError::InvalidInput(format!("invalid webhook_url: {err}")))?;
    Ok(parsed.origin().ascii_serialization())
}

fn infer_scheme(forwarded_proto: Option<&str>, host: &str) -> &'static str {
    if let Some(proto) = forwarded_proto.map(str::trim) {
        if proto.eq_ignore_ascii_case("https") {
            return "https";
        }
        if proto.eq_ignore_ascii_case("http") {
            return "http";
        }
    }

    let host_without_port = host.split(':').next().unwrap_or(host);
    if host_without_port.eq_ignore_ascii_case("localhost")
        || host_without_port == "127.0.0.1"
        || host_without_port == "[::1]"
    {
        "http"
    } else {
        "https"
    }
}

fn validate_http_url(raw: &str, field: &str) -> Result<String, PairingError> {
    let trimmed = raw.trim();
    let parsed =
        Url::parse(trimmed).map_err(|err| PairingError::InvalidInput(format!("{field} must be a valid URL: {err}")))?;
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return Err(PairingError::InvalidInput(format!(
            "{field} must use http or https scheme"
        )));
    }
    Ok(parsed.to_string())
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
