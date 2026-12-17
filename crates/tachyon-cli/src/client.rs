use std::time::Duration;

use reqwest::header::{ACCEPT, HeaderValue};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tachyon_shared::ApiErrorResponse;

use crate::config::ServerUrl;
use crate::error::CliError;

/// TCP/TLS connect timeout shared across RPC and streaming clients.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Total request timeout for fast control-plane RPCs.
pub const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(30);

/// Idle read timeout for SSE streams and long-poll requests.
/// Strictly greater than both the 15s SSE keep-alive and the 60s max poll slice, with no total cap.
pub const DEFAULT_STREAM_READ_TIMEOUT: Duration = Duration::from_secs(75);

/// HTTP client with split timeout budgets for fast RPCs vs. long-poll/SSE streams.
#[derive(Debug, Clone)]
pub struct TachyonClient {
    server: ServerUrl,
    rpc: reqwest::Client,
    stream: reqwest::Client,
}

impl TachyonClient {
    pub fn new(server: ServerUrl) -> Result<Self, CliError> {
        let user_agent = format!("tachyon-cli/{}", env!("CARGO_PKG_VERSION"));
        let rpc = reqwest::Client::builder()
            .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
            .timeout(DEFAULT_RPC_TIMEOUT)
            .user_agent(&user_agent)
            .build()
            .map_err(CliError::HttpClient)?;

        let stream = reqwest::Client::builder()
            .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
            .read_timeout(DEFAULT_STREAM_READ_TIMEOUT)
            .user_agent(&user_agent)
            .build()
            .map_err(CliError::HttpClient)?;

        Ok(Self { server, rpc, stream })
    }

    #[must_use]
    pub fn server(&self) -> &ServerUrl {
        &self.server
    }

    pub async fn get_json<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<T, CliError> {
        let url = self.server.url_with_query(path, query)?;
        let response = self
            .rpc
            .get(&url)
            .send()
            .await
            .map_err(|source| CliError::RequestFailed {
                url: url.clone(),
                source,
            })?;
        decode_json_response(&url, response).await
    }

    pub async fn get_json_long_poll<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, CliError> {
        let url = self.server.url_with_query(path, query)?;
        let response = self
            .stream
            .get(&url)
            .send()
            .await
            .map_err(|source| CliError::RequestFailed {
                url: url.clone(),
                source,
            })?;
        decode_json_response(&url, response).await
    }

    pub async fn post_json<Req: Serialize, Res: DeserializeOwned>(
        &self,
        path: &str,
        body: &Req,
    ) -> Result<Res, CliError> {
        let url = self.server.endpoint(path);
        let response = self
            .rpc
            .post(&url)
            .json(body)
            .send()
            .await
            .map_err(|source| CliError::RequestFailed {
                url: url.clone(),
                source,
            })?;
        decode_json_response(&url, response).await
    }

    pub async fn post_empty<Res: DeserializeOwned>(&self, path: &str) -> Result<Res, CliError> {
        let url = self.server.endpoint(path);
        let response = self
            .rpc
            .post(&url)
            .send()
            .await
            .map_err(|source| CliError::RequestFailed {
                url: url.clone(),
                source,
            })?;
        decode_json_response(&url, response).await
    }

    pub async fn delete_no_content(&self, path: &str) -> Result<(), CliError> {
        let url = self.server.endpoint(path);
        let response = self
            .rpc
            .delete(&url)
            .send()
            .await
            .map_err(|source| CliError::RequestFailed {
                url: url.clone(),
                source,
            })?;
        if response.status().is_success() {
            return Ok(());
        }
        Err(decode_error_response(&url, response).await)
    }

    pub async fn open_sse_stream(&self, path: &str, last_event_id: Option<u64>) -> Result<reqwest::Response, CliError> {
        let url = self.server.endpoint(path);
        let mut request = self
            .stream
            .get(&url)
            .header(ACCEPT, HeaderValue::from_static("text/event-stream"));
        if let Some(seq) = last_event_id {
            request = request.header("Last-Event-ID", seq.to_string());
        }

        let response = request.send().await.map_err(|source| CliError::RequestFailed {
            url: url.clone(),
            source,
        })?;

        if !response.status().is_success() {
            return Err(decode_error_response(&url, response).await);
        }

        Ok(response)
    }
}

async fn decode_json_response<T: DeserializeOwned>(url: &str, response: reqwest::Response) -> Result<T, CliError> {
    if !response.status().is_success() {
        return Err(decode_error_response(url, response).await);
    }
    response.json().await.map_err(|source| CliError::InvalidResponse {
        url: url.to_owned(),
        source,
    })
}

async fn decode_error_response(url: &str, response: reqwest::Response) -> CliError {
    let status = response.status().as_u16();
    let bytes = response.bytes().await.unwrap_or_default();

    if let Ok(api_error) = serde_json::from_slice::<ApiErrorResponse>(&bytes) {
        return CliError::from_api_response(status, api_error);
    }

    let body = String::from_utf8_lossy(&bytes).trim().to_owned();
    let snippet = if body.is_empty() {
        None
    } else if body.chars().count() > 200 {
        let truncated: String = body.chars().take(200).collect();
        Some(format!("{truncated}..."))
    } else {
        Some(body)
    };

    CliError::UnexpectedStatus {
        url: url.to_owned(),
        status,
        body: snippet,
    }
}
