use std::io::Write;

use clap::{Parser, Subcommand};
use tachyon_shared::HealthResponse;
use thiserror::Error;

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
}

#[derive(Debug, Error)]
pub enum CliError {
    #[error("invalid server URL `{url}`: {reason}")]
    InvalidUrl { url: String, reason: String },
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
            // Reuse the workspace's `ring` provider (shared with `laravel-rust`) instead of pulling in `aws-lc-sys`.
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
            let endpoint = build_health_url(&url)?;
            let response = reqwest::get(&endpoint)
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
    }
}

fn build_health_url(base_url: &str) -> Result<String, CliError> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(CliError::InvalidUrl {
            url: base_url.to_owned(),
            reason: "expected an http:// or https:// URL".to_owned(),
        });
    }
    Ok(format!("{trimmed}/api/v1/health"))
}
