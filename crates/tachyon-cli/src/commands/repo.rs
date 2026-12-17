use std::collections::BTreeMap;
use std::io::Write;

use clap::{Args, Subcommand};
use serde::Serialize;
use tachyon_shared::{AvailableRepositoryResponse, RegisterRepositoryRequest, RepositoryResponse};

use crate::client::TachyonClient;
use crate::commands::doctor::RepoDoctorArgs;
use crate::error::CliError;
use crate::output::{OutputStyle, Tone, write_json, write_table};

#[derive(Debug, Subcommand)]
pub enum RepoCommand {
    /// List registered repositories (or `--available` GitHub App installation candidates).
    List {
        /// Reconcile with GitHub and list all repositories reachable through installed GitHub Apps.
        #[arg(long)]
        available: bool,
    },
    /// Opt a repository in to Tachyon by `owner/name` or numeric GitHub repository ID.
    Add(RepoAddArgs),
    /// Remove a registered repository by local ID or `owner/name`.
    Remove {
        /// Local repository ID or `owner/name`.
        target: String,
    },
    /// Pause job admission for a repository by local ID or `owner/name`.
    Pause {
        /// Local repository ID or `owner/name`.
        target: String,
    },
    /// Resume job admission for a paused repository by local ID or `owner/name`.
    Resume {
        /// Local repository ID or `owner/name`.
        target: String,
    },
    /// Analyze and safely migrate `.github/workflows/*.y(a)ml` jobs to Tachyon runners.
    Doctor(RepoDoctorArgs),
}

#[derive(Debug, Args)]
pub struct RepoAddArgs {
    /// Repository `owner/name` or numeric GitHub repository ID.
    pub target: String,

    /// Runner labels to assign (repeatable).
    #[arg(long = "label")]
    pub labels: Vec<String>,

    /// Maximum concurrent jobs for this repository.
    #[arg(long)]
    pub max_concurrency: Option<i32>,

    /// Enable or disable Docker support for this repository.
    #[arg(long)]
    pub docker_enabled: Option<bool>,

    /// Default job timeout in seconds.
    #[arg(long)]
    pub timeout_seconds: Option<i32>,

    /// Extra write-only environment variables (`KEY=VALUE`, repeatable).
    #[arg(long = "env")]
    pub extra_env: Vec<String>,
}

#[derive(Debug, Serialize)]
struct RepoRemovedResponse {
    id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_name: Option<String>,
    removed: bool,
}

pub async fn run(
    cmd: RepoCommand,
    client: &TachyonClient,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    match cmd {
        RepoCommand::List { available } => {
            if available {
                let repos: Vec<AvailableRepositoryResponse> = client
                    .get_json("/api/v1/repos", &[("available", "true".to_owned())])
                    .await?;
                render_available_list(&repos, style, out)
            } else {
                let repos: Vec<RepositoryResponse> = client.get_json("/api/v1/repos", &[]).await?;
                render_repo_list(&repos, style, out)
            }
        }
        RepoCommand::Add(args) => {
            let request = build_register_request(args)?;
            let repo: RepositoryResponse = client.post_json("/api/v1/repos", &request).await?;
            render_repo_detail("Registered", &repo, style, out)
        }
        RepoCommand::Remove { target } => {
            let (id, full_name) = resolve_local_repo_id(client, &target).await?;
            client.delete_no_content(&format!("/api/v1/repos/{id}")).await?;
            if style.json {
                write_json(
                    out,
                    &RepoRemovedResponse {
                        id,
                        full_name,
                        removed: true,
                    },
                )
            } else {
                match full_name {
                    Some(name) => writeln!(out, "Removed repository {name} (id {id})")?,
                    None => writeln!(out, "Removed repository {id}")?,
                }
                Ok(())
            }
        }
        RepoCommand::Pause { target } => {
            let (id, _) = resolve_local_repo_id(client, &target).await?;
            let repo: RepositoryResponse = client.post_empty(&format!("/api/v1/repos/{id}/pause")).await?;
            render_repo_detail("Paused", &repo, style, out)
        }
        RepoCommand::Resume { target } => {
            let (id, _) = resolve_local_repo_id(client, &target).await?;
            let repo: RepositoryResponse = client.post_empty(&format!("/api/v1/repos/{id}/resume")).await?;
            render_repo_detail("Resumed", &repo, style, out)
        }
        RepoCommand::Doctor(_) => Err(CliError::Usage(
            "internal dispatch error: `repo doctor` must be handled via offline-capable entry point".to_owned(),
        )),
    }
}

fn build_register_request(args: RepoAddArgs) -> Result<RegisterRepositoryRequest, CliError> {
    let trimmed = args.target.trim();
    let (github_repo_id, full_name) = if let Ok(id) = trimmed.parse::<i64>() {
        (Some(id), None)
    } else if is_owner_name(trimmed) {
        (None, Some(trimmed.to_owned()))
    } else {
        return Err(CliError::Usage(format!(
            "repository target must be `owner/name` or a numeric GitHub repository ID, got `{trimmed}`"
        )));
    };

    let extra_env = if args.extra_env.is_empty() {
        None
    } else {
        let mut map = BTreeMap::new();
        for pair in args.extra_env {
            let Some((key, value)) = pair.split_once('=') else {
                return Err(CliError::Usage(format!(
                    "invalid `--env` value `{pair}`: expected `KEY=VALUE`"
                )));
            };
            let key = key.trim();
            if key.is_empty() {
                return Err(CliError::Usage(format!(
                    "invalid `--env` value `{pair}`: variable name cannot be empty"
                )));
            }
            map.insert(key.to_owned(), value.to_owned());
        }
        Some(map)
    };

    Ok(RegisterRepositoryRequest {
        github_repo_id,
        full_name,
        labels: if args.labels.is_empty() {
            None
        } else {
            Some(args.labels)
        },
        max_concurrency: args.max_concurrency,
        docker_enabled: args.docker_enabled,
        timeout_seconds: args.timeout_seconds,
        extra_env,
    })
}

async fn resolve_local_repo_id(client: &TachyonClient, target: &str) -> Result<(i64, Option<String>), CliError> {
    let trimmed = target.trim();
    if let Ok(id) = trimmed.parse::<i64>() {
        return Ok((id, None));
    }
    if !is_owner_name(trimmed) {
        return Err(CliError::Usage(format!(
            "repository target must be a local ID or `owner/name`, got `{trimmed}`"
        )));
    }

    let repos: Vec<RepositoryResponse> = client.get_json("/api/v1/repos", &[]).await?;
    let found = repos
        .into_iter()
        .find(|repo| repo.full_name.eq_ignore_ascii_case(trimmed))
        .ok_or_else(|| CliError::Api {
            status: 404,
            code: tachyon_shared::ApiErrorCode::NotFound,
            message: format!("repository `{trimmed}` not found"),
            details: None,
        })?;
    Ok((found.id, Some(found.full_name)))
}

fn is_owner_name(raw: &str) -> bool {
    matches!(
        raw.split_once('/'),
        Some((owner, name)) if !owner.is_empty() && !name.is_empty() && !name.contains('/')
    )
}

fn render_repo_list(repos: &[RepositoryResponse], style: OutputStyle, out: &mut impl Write) -> Result<(), CliError> {
    if style.json {
        return write_json(out, repos);
    }

    if repos.is_empty() {
        writeln!(out, "No repositories registered.")?;
        return Ok(());
    }

    let rows: Vec<Vec<String>> = repos
        .iter()
        .map(|repo| {
            let status = if repo.enabled { "enabled" } else { "paused" };
            vec![
                repo.id.to_string(),
                repo.full_name.clone(),
                repo.default_branch.clone(),
                status.to_owned(),
                repo.max_concurrency.to_string(),
                format!("{}s", repo.timeout_seconds),
                repo.labels.join(","),
            ]
        })
        .collect();

    write_table(
        out,
        style,
        &[
            "ID",
            "REPOSITORY",
            "BRANCH",
            "STATUS",
            "CONCURRENCY",
            "TIMEOUT",
            "LABELS",
        ],
        &rows,
    )
}

fn render_available_list(
    repos: &[AvailableRepositoryResponse],
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    if style.json {
        return write_json(out, repos);
    }

    if repos.is_empty() {
        writeln!(out, "No available repositories found.")?;
        return Ok(());
    }

    let rows: Vec<Vec<String>> = repos
        .iter()
        .map(|repo| {
            let visibility = if repo.is_private { "private" } else { "public" };
            let state = match (repo.registered, repo.enabled) {
                (true, Some(true)) => "registered",
                (true, Some(false)) => "paused",
                (true, None) => "registered",
                (false, _) => "available",
            };
            vec![
                repo.github_repo_id.to_string(),
                repo.full_name.clone(),
                repo.default_branch.clone(),
                visibility.to_owned(),
                state.to_owned(),
            ]
        })
        .collect();

    write_table(
        out,
        style,
        &["GITHUB_ID", "REPOSITORY", "BRANCH", "VISIBILITY", "STATE"],
        &rows,
    )
}

fn render_repo_detail(
    verb: &str,
    repo: &RepositoryResponse,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    if style.json {
        return write_json(out, repo);
    }

    let state = if repo.enabled {
        style.tone("enabled", Tone::Green)
    } else {
        style.tone("paused", Tone::Yellow)
    };
    writeln!(
        out,
        "{verb} {} (id {}, status {}, concurrency {}, timeout {}s)",
        repo.full_name, repo.id, state, repo.max_concurrency, repo.timeout_seconds
    )?;
    Ok(())
}
