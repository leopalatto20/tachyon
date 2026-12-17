use std::io::Write;
use std::time::Duration;

use clap::{Parser, Subcommand};
use tachyon_shared::{HealthResponse, JobLogsResponse};
use thiserror::Error;
use url::Url;

const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// Command-line interface for interacting with Tachyon.
#[derive(Debug, Parser)]
#[command(name = "tachyon", version, about = "Tachyon CLI")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print CLI metadata and version information.
    Version {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Probe a running Tachyon server's `/api/v1/health` endpoint.
    Health {
        /// Base URL of the Tachyon Control Plane (Tailscale Serve URL, or loopback URL when dev bypass is enabled).
        #[arg(long, default_value = "http://127.0.0.1:8000")]
        url: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Fetch persisted NVMe step-indexed logs for a workflow job (`GET /api/v1/jobs/:id/logs`).
    Logs {
        /// Tachyon workflow job ID.
        job_id: i64,
        /// Base URL of the Tachyon Control Plane.
        #[arg(long, default_value = "http://127.0.0.1:8000")]
        url: String,
        /// Filter logs to a single step number.
        #[arg(long)]
        step: Option<i64>,
        /// Show only logs belonging to failed steps.
        #[arg(long)]
        failed_only: bool,
        /// Return only the last N matching lines.
        #[arg(long)]
        tail: Option<usize>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Error)]
pub enum CliError {
    #[error("invalid server URL `{url}`: {reason}")]
    InvalidUrl { url: String, reason: String },
    #[error("failed to build HTTP client: {0}")]
    HttpClient(#[source] reqwest::Error),
    #[error("request to `{url}` failed: {source}")]
    RequestFailed {
        url: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("server returned HTTP {status} from `{url}`")]
    UnexpectedStatus { url: String, status: u16 },
    #[error("failed to decode server response from `{url}`: {source}")]
    InvalidResponse {
        url: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("failed to serialize output: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("failed to write output: {0}")]
    Io(#[from] std::io::Error),
}

/// Parsed Control Plane base URL guaranteed to use `http://` or `https://`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ServerUrl(String);

impl ServerUrl {
    fn parse(raw: &str) -> Result<Self, CliError> {
        let trimmed = raw.trim().trim_end_matches('/');
        let parsed = Url::parse(trimmed).map_err(|err| CliError::InvalidUrl {
            url: raw.to_owned(),
            reason: err.to_string(),
        })?;
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(CliError::InvalidUrl {
                url: raw.to_owned(),
                reason: "expected an http:// or https:// URL".to_owned(),
            });
        }
        Ok(Self(trimmed.to_owned()))
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}{path}", self.0)
    }
}

/// Execute the parsed CLI command, writing output to `out`.
pub async fn run(cli: Cli, out: &mut impl Write) -> Result<(), CliError> {
    match cli.command {
        Command::Version { json } => {
            if json {
                let payload = serde_json::json!({
                    "name": "tachyon",
                    "version": env!("CARGO_PKG_VERSION"),
                });
                writeln!(out, "{}", serde_json::to_string(&payload)?)?;
            } else {
                writeln!(out, "tachyon {}", env!("CARGO_PKG_VERSION"))?;
            }
            Ok(())
        }
        Command::Health { url, json } => {
            let server = ServerUrl::parse(&url)?;
            let endpoint = server.endpoint("/api/v1/health");
            let client = build_http_client()?;
            let response = client
                .get(&endpoint)
                .send()
                .await
                .map_err(|source| CliError::RequestFailed {
                    url: endpoint.clone(),
                    source,
                })?;

            if !response.status().is_success() {
                return Err(CliError::UnexpectedStatus {
                    url: endpoint,
                    status: response.status().as_u16(),
                });
            }

            let health: HealthResponse = response
                .json()
                .await
                .map_err(|source| CliError::InvalidResponse { url: endpoint, source })?;

            if json {
                writeln!(out, "{}", serde_json::to_string(&health)?)?;
            } else {
                writeln!(out, "{} {} ({:?})", health.service, health.version, health.status)?;
            }
            Ok(())
        }
        Command::Logs {
            job_id,
            url,
            step,
            failed_only,
            tail,
            json,
        } => {
            let server = ServerUrl::parse(&url)?;
            let mut query_parts = Vec::new();
            if let Some(step_num) = step {
                query_parts.push(format!("step={step_num}"));
            }
            if failed_only {
                query_parts.push("failed_only=true".to_owned());
            }
            if let Some(tail_lines) = tail {
                query_parts.push(format!("tail={tail_lines}"));
            }
            let path = if query_parts.is_empty() {
                format!("/api/v1/jobs/{job_id}/logs")
            } else {
                format!("/api/v1/jobs/{job_id}/logs?{}", query_parts.join("&"))
            };
            let endpoint = server.endpoint(&path);
            let client = build_http_client()?;
            let response = client
                .get(&endpoint)
                .send()
                .await
                .map_err(|source| CliError::RequestFailed {
                    url: endpoint.clone(),
                    source,
                })?;

            if !response.status().is_success() {
                return Err(CliError::UnexpectedStatus {
                    url: endpoint,
                    status: response.status().as_u16(),
                });
            }

            let logs: JobLogsResponse = response
                .json()
                .await
                .map_err(|source| CliError::InvalidResponse { url: endpoint, source })?;

            if json {
                writeln!(out, "{}", serde_json::to_string(&logs)?)?;
            } else {
                for entry in &logs.lines {
                    if let Some(step_num) = entry.step_number {
                        writeln!(out, "[step {step_num}] {}", entry.line)?;
                    } else {
                        writeln!(out, "{}", entry.line)?;
                    }
                }
            }
            Ok(())
        }
    }
}

fn build_http_client() -> Result<reqwest::Client, CliError> {
    reqwest::Client::builder()
        .timeout(DEFAULT_HTTP_TIMEOUT)
        .user_agent(format!("tachyon-cli/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(CliError::HttpClient)
}
