pub mod client;
pub mod commands;
pub mod config;
pub mod doctor;
pub mod error;
pub mod output;
pub mod sse;

use std::io::Write;

use clap::{Parser, Subcommand};
use serde::Serialize;
use tachyon_shared::{HealthResponse, HealthStatus};

use crate::client::TachyonClient;
use crate::commands::cache::CacheCommand;
use crate::commands::github::GithubCommand;
use crate::commands::host::HostCommand;
use crate::commands::logs::LogsArgs;
use crate::commands::poll::PollArgs;
use crate::commands::repo::RepoCommand;
use crate::commands::runs::RunsCommand;
use crate::config::{CliEnv, ServerUrl, resolve_host, save_host_atomically};
use crate::error::{CliError, EXIT_SUCCESS};
use crate::output::{OutputStyle, Tone, write_json};

/// Dual-audience control-plane CLI for Tachyon (humans + coding agents).
#[derive(Debug, Parser)]
#[command(name = "tachyon", version, about = "Tachyon Control Plane CLI")]
pub struct Cli {
    /// Base URL of the Tachyon Control Plane (overrides `TACHYON_HOST` and XDG config).
    #[arg(long, global = true)]
    pub host: Option<String>,

    /// Emit machine-readable JSON (or JSON Lines for streaming commands) on stdout.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print CLI metadata and version information (offline).
    Version,

    /// Probe the Tachyon Control Plane `/api/v1/health` endpoint.
    Health,

    /// Verify `/api/v1/health` on `<url>` and persist it to the XDG config file (`0600`).
    Connect {
        /// Base URL of the Tachyon Control Plane (e.g. `https://tachyon.tailnet.ts.net`).
        url: String,
    },

    /// Inspect or pair the GitHub App installation.
    Github {
        #[command(subcommand)]
        command: GithubCommand,
    },

    /// Manage Tachyon repositories.
    Repo {
        #[command(subcommand)]
        command: RepoCommand,
    },

    /// Watch workflow runs with a client-side blocking query loop (exit codes: 0=ok, 1=failed, 3=timeout).
    Poll(PollArgs),

    /// Inspect, cancel, or re-run workflow runs and jobs.
    Runs {
        #[command(subcommand)]
        command: RunsCommand,
    },

    /// Fetch step-indexed NVMe job logs or follow live logs over resumable SSE (`--follow`).
    Logs(LogsArgs),

    /// Inspect local runner host telemetry or cordon/uncordon admission.
    Host {
        #[command(subcommand)]
        command: HostCommand,
    },

    /// Inspect or prune the local NVMe build cache.
    Cache {
        #[command(subcommand)]
        command: CacheCommand,
    },
}

#[derive(Debug, Serialize)]
struct VersionOutput<'a> {
    name: &'a str,
    version: &'a str,
}

#[derive(Debug, Serialize)]
struct ConnectOutput {
    host: String,
    config_path: String,
    health: HealthResponse,
}

/// Execute the parsed CLI command, writing primary output exclusively to `out`.
///
/// Returns the semantic process exit code (`0` success, `1` operational/failed-CI error,
/// `2` usage/config error, `3` poll timeout).
pub async fn run(cli: Cli, env: &CliEnv, style: OutputStyle, out: &mut impl Write) -> Result<u8, CliError> {
    match cli.command {
        Command::Version => {
            if style.json {
                write_json(
                    out,
                    &VersionOutput {
                        name: "tachyon",
                        version: env!("CARGO_PKG_VERSION"),
                    },
                )?;
            } else {
                writeln!(out, "tachyon {}", env!("CARGO_PKG_VERSION"))?;
            }
            Ok(EXIT_SUCCESS)
        }
        Command::Connect { url } => {
            let server = ServerUrl::parse(&url)?;
            let config_path = env.config_path().ok_or(CliError::MissingConfigDir)?;
            let client = TachyonClient::new(server.clone())?;
            let health: HealthResponse = client.get_json("/api/v1/health", &[]).await?;
            save_host_atomically(&config_path, &server)?;

            if style.json {
                write_json(
                    out,
                    &ConnectOutput {
                        host: server.as_str().to_owned(),
                        config_path: config_path.display().to_string(),
                        health,
                    },
                )?;
            } else {
                writeln!(
                    out,
                    "Connected to {} ({} {}, {})",
                    server.as_str(),
                    health.service,
                    health.version,
                    health_status_label(health.status, style)
                )?;
                writeln!(out, "Saved host to {}", config_path.display())?;
            }
            Ok(EXIT_SUCCESS)
        }
        Command::Health => {
            let client = build_configured_client(cli.host.as_deref(), env)?;
            let health: HealthResponse = client.get_json("/api/v1/health", &[]).await?;
            if style.json {
                write_json(out, &health)?;
            } else {
                writeln!(
                    out,
                    "{} {} ({})",
                    health.service,
                    health.version,
                    health_status_label(health.status, style)
                )?;
            }
            Ok(EXIT_SUCCESS)
        }
        Command::Github { command } => {
            let client = build_configured_client(cli.host.as_deref(), env)?;
            commands::github::run(command, &client, style, out).await?;
            Ok(EXIT_SUCCESS)
        }
        Command::Repo { command } => match command {
            RepoCommand::Doctor(args) => {
                commands::doctor::run(args, cli.host.as_deref(), env, style, out).await?;
                Ok(EXIT_SUCCESS)
            }
            other => {
                let client = build_configured_client(cli.host.as_deref(), env)?;
                commands::repo::run(other, &client, style, out).await?;
                Ok(EXIT_SUCCESS)
            }
        },
        Command::Poll(args) => {
            let client = build_configured_client(cli.host.as_deref(), env)?;
            commands::poll::run(args, &client, style, out).await
        }
        Command::Runs { command } => {
            let client = build_configured_client(cli.host.as_deref(), env)?;
            commands::runs::run(command, &client, style, out).await?;
            Ok(EXIT_SUCCESS)
        }
        Command::Logs(args) => {
            let client = build_configured_client(cli.host.as_deref(), env)?;
            commands::logs::run(args, &client, style, out).await?;
            Ok(EXIT_SUCCESS)
        }
        Command::Host { command } => {
            let client = build_configured_client(cli.host.as_deref(), env)?;
            commands::host::run(command, &client, style, out).await?;
            Ok(EXIT_SUCCESS)
        }
        Command::Cache { command } => {
            let client = build_configured_client(cli.host.as_deref(), env)?;
            commands::cache::run(command, &client, style, out).await?;
            Ok(EXIT_SUCCESS)
        }
    }
}

fn build_configured_client(cli_host: Option<&str>, env: &CliEnv) -> Result<TachyonClient, CliError> {
    let server = resolve_host(cli_host, env)?.ok_or(CliError::MissingHost)?;
    TachyonClient::new(server)
}

fn health_status_label(status: HealthStatus, style: OutputStyle) -> String {
    match status {
        HealthStatus::Ok => style.tone("ok", Tone::Green),
        HealthStatus::Degraded => style.tone("degraded", Tone::Yellow),
    }
}
