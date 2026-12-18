use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Duration;

use http::header::{ACCEPT, AUTHORIZATION, ETAG, IF_NONE_MATCH, LINK, RETRY_AFTER, USER_AGENT};
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::config::github::{DEFAULT_GITHUB_API_BASE_URL, GITHUB_API_VERSION};
use crate::services::github::error::GitHubError;
use crate::support::{GitHubInstallationId, GitHubRepoId, SecretString};

const GITHUB_API_VERSION_HEADER: &str = "x-github-api-version";
const GITHUB_RATELIMIT_REMAINING_HEADER: &str = "x-ratelimit-remaining";
const GITHUB_RATELIMIT_RESET_HEADER: &str = "x-ratelimit-reset";
const MAX_PAGINATION_PAGES: usize = 100;

/// Result of a conditional (`If-None-Match` / `ETag`) GitHub API request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConditionalResponse<T> {
    Modified { data: T, etag: Option<String> },
    NotModified,
}

/// Optional least-privilege attenuation scope for an installation access token.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct TokenScope {
    pub repository_ids: BTreeSet<GitHubRepoId>,
    pub permissions: BTreeMap<String, String>,
}

impl TokenScope {
    #[must_use]
    pub fn for_repository_permissions(
        repository_id: Option<GitHubRepoId>,
        permissions: impl IntoIterator<Item = (&'static str, &'static str)>,
    ) -> Self {
        let mut repository_ids = BTreeSet::new();
        if let Some(id) = repository_id {
            repository_ids.insert(id);
        }
        let permissions = permissions
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        Self {
            repository_ids,
            permissions,
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.repository_ids.is_empty() && self.permissions.is_empty()
    }
}

/// Minted GitHub App installation access token wrapped in a redacting zeroized type.
#[derive(Clone, Debug)]
pub struct InstallationAccessToken {
    pub token: SecretString,
    pub expires_at: Timestamp,
    pub permissions: BTreeMap<String, String>,
    pub repository_selection: Option<String>,
}

/// Response returned by GitHub's one-time App Manifest conversion endpoint.
pub struct ManifestConversionResponse {
    pub id: i64,
    pub slug: String,
    pub name: String,
    pub html_url: String,
    pub client_id: Option<String>,
    pub pem: SecretString,
    pub webhook_secret: SecretString,
}

impl fmt::Debug for ManifestConversionResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManifestConversionResponse")
            .field("id", &self.id)
            .field("slug", &self.slug)
            .field("name", &self.name)
            .field("html_url", &self.html_url)
            .field("client_id", &self.client_id)
            .field("pem", &"[REDACTED]")
            .field("webhook_secret", &"[REDACTED]")
            .finish()
    }
}

/// Summary of an installation returned by `GET /app/installations`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GitHubInstallationSummary {
    pub id: i64,
    pub account: GitHubAccountSummary,
    pub app_slug: Option<String>,
    pub access_tokens_url: Option<String>,
    #[serde(default)]
    pub permissions: BTreeMap<String, String>,
    pub suspended_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GitHubAccountSummary {
    pub id: i64,
    pub login: String,
    #[serde(rename = "type")]
    pub account_type: String,
}

/// Summary of a repository returned by `GET /installation/repositories`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GitHubRepositorySummary {
    pub id: i64,
    pub name: String,
    pub full_name: String,
    pub owner: GitHubRepoOwner,
    pub private: bool,
    pub default_branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GitHubRepoOwner {
    pub login: String,
}

/// Request body for `POST /repos/{owner}/{repo}/actions/runners/generate-jitconfig`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GenerateJitConfigRequest {
    pub name: String,
    pub runner_group_id: i64,
    pub labels: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_folder: Option<String>,
}

/// Runner metadata returned alongside an encoded JIT ephemeral runner config.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct JitRunnerSummary {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub os: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub busy: bool,
}

/// Minted JIT ephemeral runner configuration with redacted zeroized `encoded_jit_config`.
#[derive(Debug, Clone)]
pub struct JitRunnerConfig {
    pub runner: JitRunnerSummary,
    pub encoded_jit_config: SecretString,
}

/// GitHub REST API client (`X-GitHub-Api-Version: 2022-11-28`) with configurable base URL,
/// `Link`-header pagination, conditional `ETag` requests, and `Retry-After` rate-limit backoff.
#[derive(Clone, Debug)]
pub struct GitHubClient {
    http: reqwest::Client,
    api_base_url: Url,
    max_rate_limit_retries: u32,
    max_retry_after: Duration,
}

impl GitHubClient {
    pub fn new(
        api_base_url: &str,
        max_rate_limit_retries: u32,
        max_retry_after: Duration,
    ) -> Result<Self, GitHubError> {
        let normalized = api_base_url.trim().trim_end_matches('/');
        let base_str = if normalized.is_empty() {
            DEFAULT_GITHUB_API_BASE_URL
        } else {
            normalized
        };
        let parsed = Url::parse(base_str).map_err(|err| GitHubError::InvalidApiUrl(err.to_string()))?;
        if parsed.scheme() != "https" && parsed.scheme() != "http" {
            return Err(GitHubError::InvalidApiUrl(format!(
                "unsupported scheme `{}`",
                parsed.scheme()
            )));
        }

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|err| GitHubError::HttpTransport(err.to_string()))?;

        Ok(Self {
            http,
            api_base_url: parsed,
            max_rate_limit_retries,
            max_retry_after,
        })
    }

    #[must_use]
    pub fn api_base_url(&self) -> &Url {
        &self.api_base_url
    }

    /// Exchange a one-time GitHub App Manifest `code` for the newly created App's credentials.
    pub async fn convert_app_manifest(&self, code: &str) -> Result<ManifestConversionResponse, GitHubError> {
        let encoded_code = url::form_urlencoded::byte_serialize(code.as_bytes()).collect::<String>();
        let url = self.endpoint(&format!("/app-manifests/{encoded_code}/conversions"))?;

        let response = self.send_with_retry(Method::POST, &url, None, None, None).await?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(GitHubError::ApiStatus {
                status: status.as_u16(),
                message: truncate_error_body(&body),
            });
        }

        let raw: RawManifestConversionResponse = response
            .json()
            .await
            .map_err(|err| GitHubError::InvalidResponse(err.to_string()))?;

        let webhook_secret = raw
            .webhook_secret
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| GitHubError::InvalidResponse("manifest conversion omitted webhook_secret".to_owned()))?;

        if raw.pem.trim().is_empty() {
            return Err(GitHubError::InvalidResponse(
                "manifest conversion omitted pem".to_owned(),
            ));
        }

        Ok(ManifestConversionResponse {
            id: raw.id,
            slug: raw.slug,
            name: raw.name,
            html_url: raw.html_url,
            client_id: raw.client_id,
            pem: SecretString::new(raw.pem),
            webhook_secret: SecretString::new(webhook_secret),
        })
    }

    /// Mint an installation access token using an RS256 App JWT, with optional least-privilege attenuation.
    pub async fn create_installation_access_token(
        &self,
        app_jwt: &SecretString,
        installation_id: GitHubInstallationId,
        scope: &TokenScope,
    ) -> Result<InstallationAccessToken, GitHubError> {
        let url = self.endpoint(&format!("/app/installations/{installation_id}/access_tokens"))?;
        let body = if scope.is_empty() {
            None
        } else {
            let payload = AccessTokenRequest {
                repository_ids: (!scope.repository_ids.is_empty())
                    .then(|| scope.repository_ids.iter().map(|id| id.get()).collect()),
                permissions: (!scope.permissions.is_empty()).then(|| scope.permissions.clone()),
            };
            Some(serde_json::to_vec(&payload).map_err(|err| GitHubError::InvalidResponse(err.to_string()))?)
        };

        let response = self
            .send_with_retry(Method::POST, &url, Some(app_jwt), None, body.as_deref())
            .await?;

        let status = response.status();
        if status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND {
            let text = response.text().await.unwrap_or_default();
            if status == StatusCode::FORBIDDEN && text.to_ascii_lowercase().contains("rate limit") {
                return Err(GitHubError::RateLimited { retry_after: None });
            }
            return Err(GitHubError::InstallationSuspended {
                installation_id,
                status: status.as_u16(),
            });
        }
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(GitHubError::ApiStatus {
                status: status.as_u16(),
                message: truncate_error_body(&text),
            });
        }

        let raw: RawInstallationTokenResponse = response
            .json()
            .await
            .map_err(|err| GitHubError::InvalidResponse(err.to_string()))?;

        let expires_at: Timestamp = raw
            .expires_at
            .parse()
            .map_err(|err| GitHubError::InvalidResponse(format!("invalid expires_at timestamp: {err}")))?;

        Ok(InstallationAccessToken {
            token: SecretString::new(raw.token),
            expires_at,
            permissions: raw.permissions,
            repository_selection: raw.repository_selection,
        })
    }

    /// List all installations of the paired GitHub App, following `Link` pagination and supporting `ETag`.
    pub async fn list_installations(
        &self,
        app_jwt: &SecretString,
        etag: Option<&str>,
    ) -> Result<ConditionalResponse<Vec<GitHubInstallationSummary>>, GitHubError> {
        let first_url = self.endpoint("/app/installations?per_page=100")?;
        self.collect_paginated(first_url, app_jwt, etag, |body: Vec<GitHubInstallationSummary>| body)
            .await
    }

    /// List all repositories accessible to an installation, following `Link` pagination and supporting `ETag`.
    pub async fn list_installation_repositories(
        &self,
        installation_token: &SecretString,
        etag: Option<&str>,
    ) -> Result<ConditionalResponse<Vec<GitHubRepositorySummary>>, GitHubError> {
        let first_url = self.endpoint("/installation/repositories?per_page=100")?;
        self.collect_paginated(
            first_url,
            installation_token,
            etag,
            |body: RawInstallationRepositoriesPage| body.repositories,
        )
        .await
    }

    /// Mint a repository-level JIT ephemeral runner configuration via `generate-jitconfig`.
    pub async fn generate_repo_jit_config(
        &self,
        installation_token: &SecretString,
        owner: &str,
        repo: &str,
        request: &GenerateJitConfigRequest,
    ) -> Result<JitRunnerConfig, GitHubError> {
        let path = format!(
            "/repos/{}/{}/actions/runners/generate-jitconfig",
            encode_segment(owner),
            encode_segment(repo)
        );
        let url = self.endpoint(&path)?;
        let body = serde_json::to_vec(request).map_err(|err| GitHubError::InvalidResponse(err.to_string()))?;

        let response = self
            .send_with_retry(
                Method::POST,
                &url,
                Some(installation_token),
                None,
                Some(body.as_slice()),
            )
            .await?;

        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(GitHubError::ApiStatus {
                status: status.as_u16(),
                message: truncate_error_body(&text),
            });
        }

        let raw: RawJitConfigResponse = response
            .json()
            .await
            .map_err(|err| GitHubError::InvalidResponse(err.to_string()))?;

        Ok(JitRunnerConfig {
            runner: raw.runner,
            encoded_jit_config: SecretString::new(raw.encoded_jit_config),
        })
    }

    /// Cancel an in-progress workflow run (`POST /repos/{owner}/{repo}/actions/runs/{run_id}/cancel`).
    pub async fn cancel_workflow_run(
        &self,
        installation_token: &SecretString,
        owner: &str,
        repo: &str,
        run_id: i64,
    ) -> Result<(), GitHubError> {
        let path = format!(
            "/repos/{}/{}/actions/runs/{run_id}/cancel",
            encode_segment(owner),
            encode_segment(repo)
        );
        let url = self.endpoint(&path)?;
        let response = self
            .send_with_retry(Method::POST, &url, Some(installation_token), None, None)
            .await?;

        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(GitHubError::ApiStatus {
                status: status.as_u16(),
                message: truncate_error_body(&text),
            });
        }

        Ok(())
    }

    /// Rerun a workflow run (either all jobs or `--failed-only` via `/rerun-failed-jobs`).
    pub async fn rerun_workflow(
        &self,
        installation_token: &SecretString,
        owner: &str,
        repo: &str,
        run_id: i64,
        failed_only: bool,
    ) -> Result<(), GitHubError> {
        let suffix = if failed_only { "rerun-failed-jobs" } else { "rerun" };
        let path = format!(
            "/repos/{}/{}/actions/runs/{run_id}/{suffix}",
            encode_segment(owner),
            encode_segment(repo)
        );
        let url = self.endpoint(&path)?;
        let response = self
            .send_with_retry(Method::POST, &url, Some(installation_token), None, None)
            .await?;

        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(GitHubError::ApiStatus {
                status: status.as_u16(),
                message: truncate_error_body(&text),
            });
        }

        Ok(())
    }

    async fn collect_paginated<P, T>(
        &self,
        first_url: Url,
        bearer: &SecretString,
        etag: Option<&str>,
        extract: impl Fn(P) -> Vec<T>,
    ) -> Result<ConditionalResponse<Vec<T>>, GitHubError>
    where
        P: serde::de::DeserializeOwned,
    {
        let mut next_url = Some(first_url);
        let mut items = Vec::new();
        let mut response_etag: Option<String> = None;
        let mut page_count = 0_usize;

        while let Some(url) = next_url.take() {
            page_count += 1;
            if page_count > MAX_PAGINATION_PAGES {
                return Err(GitHubError::InvalidResponse(format!(
                    "pagination exceeded {MAX_PAGINATION_PAGES} pages"
                )));
            }

            let conditional_etag = if page_count == 1 { etag } else { None };
            let response = self
                .send_with_retry(Method::GET, &url, Some(bearer), conditional_etag, None)
                .await?;

            let status = response.status();
            if page_count == 1 && status == StatusCode::NOT_MODIFIED {
                return Ok(ConditionalResponse::NotModified);
            }

            if !status.is_success() {
                let text = response.text().await.unwrap_or_default();
                return Err(GitHubError::ApiStatus {
                    status: status.as_u16(),
                    message: truncate_error_body(&text),
                });
            }

            if page_count == 1 {
                response_etag = response
                    .headers()
                    .get(ETAG)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
            } else {
                // Page-1 ETag does not cover changes on subsequent pages; suppress it for multi-page results.
                response_etag = None;
            }

            let link_next = response
                .headers()
                .get(LINK)
                .and_then(|value| value.to_str().ok())
                .and_then(parse_next_link);

            let page: P = response
                .json()
                .await
                .map_err(|err| GitHubError::InvalidResponse(err.to_string()))?;
            items.extend(extract(page));

            if let Some(raw_next) = link_next {
                let parsed_next = self.resolve_same_origin_link(&raw_next)?;
                next_url = Some(parsed_next);
            }
        }

        Ok(ConditionalResponse::Modified {
            data: items,
            etag: response_etag,
        })
    }

    async fn send_with_retry(
        &self,
        method: Method,
        url: &Url,
        bearer: Option<&SecretString>,
        if_none_match: Option<&str>,
        json_body: Option<&[u8]>,
    ) -> Result<reqwest::Response, GitHubError> {
        let mut attempt = 0_u32;

        loop {
            let mut request = self
                .http
                .request(method.clone(), url.clone())
                .header(ACCEPT, "application/vnd.github+json")
                .header(GITHUB_API_VERSION_HEADER, GITHUB_API_VERSION)
                .header(USER_AGENT, format!("tachyon-server/{}", env!("CARGO_PKG_VERSION")));

            if let Some(token) = bearer {
                let auth_value = HeaderValue::from_str(&format!("Bearer {}", token.expose_secret()))
                    .map_err(|err| GitHubError::InvalidResponse(err.to_string()))?;
                request = request.header(AUTHORIZATION, auth_value);
            }

            if let Some(etag) = if_none_match {
                let etag_value =
                    HeaderValue::from_str(etag).map_err(|err| GitHubError::InvalidResponse(err.to_string()))?;
                request = request.header(IF_NONE_MATCH, etag_value);
            }

            if let Some(body) = json_body {
                request = request
                    .header(http::header::CONTENT_TYPE, "application/json")
                    .body(body.to_vec());
            }

            let response = request
                .send()
                .await
                .map_err(|err| GitHubError::HttpTransport(err.to_string()))?;

            if let Some(delay) = extract_rate_limit_delay(response.status(), response.headers()) {
                if attempt >= self.max_rate_limit_retries || delay > self.max_retry_after {
                    return Err(GitHubError::RateLimited {
                        retry_after: Some(delay),
                    });
                }
                attempt += 1;
                tokio::time::sleep(delay).await;
                continue;
            }

            return Ok(response);
        }
    }

    fn endpoint(&self, path_and_query: &str) -> Result<Url, GitHubError> {
        let base = self.api_base_url.as_str().trim_end_matches('/');
        let full = format!("{base}{path_and_query}");
        Url::parse(&full).map_err(|err| GitHubError::InvalidApiUrl(err.to_string()))
    }

    fn resolve_same_origin_link(&self, raw_link: &str) -> Result<Url, GitHubError> {
        let parsed = self
            .api_base_url
            .join(raw_link)
            .map_err(|err| GitHubError::InvalidResponse(format!("invalid Link URL: {err}")))?;

        let same_origin = parsed.scheme() == self.api_base_url.scheme()
            && parsed.host_str() == self.api_base_url.host_str()
            && parsed.port_or_known_default() == self.api_base_url.port_or_known_default();

        if !same_origin {
            return Err(GitHubError::InvalidResponse(
                "refusing cross-origin Link pagination URL".to_owned(),
            ));
        }

        Ok(parsed)
    }
}

/// Parse an RFC 8288 `Link` header and return the target URL with `rel="next"`, if present.
#[must_use]
pub fn parse_next_link(header: &str) -> Option<String> {
    for part in header.split(',') {
        let mut segments = part.split(';');
        let Some(raw_url) = segments.next().map(str::trim) else {
            continue;
        };
        let Some(url) = raw_url
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .map(str::trim)
        else {
            continue;
        };
        if url.is_empty() {
            continue;
        }

        for param in segments {
            let param = param.trim();
            if let Some(value) = param.strip_prefix("rel=") {
                let unquoted = value.trim().trim_matches('"');
                if unquoted.split_whitespace().any(|token| token == "next") {
                    return Some(url.to_owned());
                }
            }
        }
    }
    None
}

fn extract_rate_limit_delay(status: StatusCode, headers: &HeaderMap) -> Option<Duration> {
    if status != StatusCode::TOO_MANY_REQUESTS && status != StatusCode::FORBIDDEN {
        return None;
    }

    if let Some(retry_after) = headers
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| raw.trim().parse::<u64>().ok())
    {
        return Some(Duration::from_secs(retry_after));
    }

    // Secondary or primary rate limit signaled via `x-ratelimit-remaining: 0`.
    let remaining_zero = headers
        .get(GITHUB_RATELIMIT_REMAINING_HEADER)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|raw| raw.trim() == "0");

    if !remaining_zero {
        return if status == StatusCode::TOO_MANY_REQUESTS {
            Some(Duration::from_secs(1))
        } else {
            None
        };
    }

    let now_secs = laravel::now().timestamp().as_second();
    let reset_secs = headers
        .get(GITHUB_RATELIMIT_RESET_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| raw.trim().parse::<i64>().ok());

    let wait_secs = reset_secs.map(|reset| (reset - now_secs).max(1) as u64).unwrap_or(1);
    Some(Duration::from_secs(wait_secs))
}

fn encode_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

fn truncate_error_body(body: &str) -> String {
    const MAX_LEN: usize = 256;
    let trimmed = body.trim();
    if trimmed.len() <= MAX_LEN {
        trimmed.to_owned()
    } else {
        format!("{}...", &trimmed[..trimmed.floor_char_boundary(MAX_LEN)])
    }
}

#[derive(Serialize)]
struct AccessTokenRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    repository_ids: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    permissions: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
struct RawManifestConversionResponse {
    id: i64,
    slug: String,
    name: String,
    html_url: String,
    client_id: Option<String>,
    pem: String,
    webhook_secret: Option<String>,
}

#[derive(Deserialize)]
struct RawInstallationTokenResponse {
    token: String,
    expires_at: String,
    #[serde(default)]
    permissions: BTreeMap<String, String>,
    repository_selection: Option<String>,
}

#[derive(Deserialize)]
struct RawInstallationRepositoriesPage {
    repositories: Vec<GitHubRepositorySummary>,
}

#[derive(Deserialize)]
struct RawJitConfigResponse {
    runner: JitRunnerSummary,
    encoded_jit_config: String,
}

#[cfg(test)]
mod tests {
    use super::parse_next_link;

    #[test]
    fn parses_rfc8288_next_link_header() {
        let header = r#"<https://api.github.com/app/installations?page=2&per_page=100>; rel="next", <https://api.github.com/app/installations?page=5&per_page=100>; rel="last""#;
        assert_eq!(
            parse_next_link(header).as_deref(),
            Some("https://api.github.com/app/installations?page=2&per_page=100")
        );

        let last_page = r#"<https://api.github.com/app/installations?page=1>; rel="prev""#;
        assert_eq!(parse_next_link(last_page), None);
    }
}
