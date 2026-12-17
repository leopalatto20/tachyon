use std::fs;
use std::io::Write;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use tachyon_shared::{
    GithubAppConfiguredVia, GithubAppSetupRequest, GithubAppStatusResponse, GithubManifestCallbackRequest,
    GithubManifestStartRequest, GithubManifestStartResponse,
};

use crate::client::TachyonClient;
use crate::error::CliError;
use crate::output::{OutputStyle, Tone, write_json};

#[derive(Debug, Subcommand)]
pub enum GithubCommand {
    /// Inspect the paired GitHub App configuration status.
    Status,
    /// Pair a GitHub App via Manifest registration (default) or manual credential import (`--manual`).
    Login(Box<GithubLoginArgs>),
}

#[derive(Debug, Args)]
pub struct GithubLoginArgs {
    /// Use manual credential import (`POST /api/v1/github/setup`) instead of Manifest flow.
    #[arg(long)]
    pub manual: bool,

    /// Optional GitHub App name for Manifest registration.
    #[arg(long)]
    pub app_name: Option<String>,

    /// Optional GitHub organization login to register the App under (Manifest flow).
    #[arg(long, alias = "org")]
    pub organization: Option<String>,

    /// Webhook URL for GitHub App delivery (optional for Manifest, required for `--manual`).
    #[arg(long)]
    pub webhook_url: Option<String>,

    /// Optional redirect URL override for Manifest registration.
    #[arg(long)]
    pub redirect_url: Option<String>,

    /// Complete a pending Manifest flow by submitting the callback `code` (requires `--callback-state`).
    #[arg(long)]
    pub callback_code: Option<String>,

    /// CSRF `state` token returned by `POST /api/v1/github/manifest` (requires `--callback-code`).
    #[arg(long)]
    pub callback_state: Option<String>,

    /// GitHub App numeric ID (required for `--manual`).
    #[arg(long)]
    pub app_id: Option<i64>,

    /// GitHub App URL slug (required for `--manual`).
    #[arg(long)]
    pub slug: Option<String>,

    /// Path to the RSA private key PEM file (for `--manual`).
    #[arg(long)]
    pub private_key_file: Option<PathBuf>,

    /// Inline RSA private key PEM (for `--manual`; prefer `--private-key-file`).
    #[arg(long)]
    pub private_key_pem: Option<String>,

    /// Webhook HMAC secret (required for `--manual`).
    #[arg(long)]
    pub webhook_secret: Option<String>,

    /// Optional display name for manual setup.
    #[arg(long)]
    pub name: Option<String>,

    /// Optional GitHub App HTML URL for manual setup.
    #[arg(long)]
    pub html_url: Option<String>,
}

pub async fn run(
    cmd: GithubCommand,
    client: &TachyonClient,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    match cmd {
        GithubCommand::Status => {
            let status: GithubAppStatusResponse = client.get_json("/api/v1/github/status", &[]).await?;
            render_status(&status, style, out)
        }
        GithubCommand::Login(args) => run_login(*args, client, style, out).await,
    }
}

async fn run_login(
    args: GithubLoginArgs,
    client: &TachyonClient,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    if args.callback_code.is_some() || args.callback_state.is_some() {
        let code = args
            .callback_code
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| CliError::Usage("`--callback-code` is required with `--callback-state`".to_owned()))?;
        let state = args
            .callback_state
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| CliError::Usage("`--callback-state` is required with `--callback-code`".to_owned()))?;

        let status: GithubAppStatusResponse = client
            .post_json(
                "/api/v1/github/manifest/callback",
                &GithubManifestCallbackRequest { code, state },
            )
            .await?;
        return render_status(&status, style, out);
    }

    if args.manual {
        let app_id = args
            .app_id
            .ok_or_else(|| CliError::Usage("`--app-id` is required with `--manual`".to_owned()))?;
        let slug = args
            .slug
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| CliError::Usage("`--slug` is required with `--manual`".to_owned()))?;
        let webhook_url = args
            .webhook_url
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| CliError::Usage("`--webhook-url` is required with `--manual`".to_owned()))?;
        let webhook_secret = args
            .webhook_secret
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| CliError::Usage("`--webhook-secret` is required with `--manual`".to_owned()))?;
        let private_key_pem = match (args.private_key_file, args.private_key_pem) {
            (Some(path), None) => fs::read_to_string(&path).map_err(|source| CliError::FileRead { path, source })?,
            (None, Some(pem)) if !pem.trim().is_empty() => pem,
            (Some(_), Some(_)) => {
                return Err(CliError::Usage(
                    "specify only one of `--private-key-file` or `--private-key-pem`".to_owned(),
                ));
            }
            _ => {
                return Err(CliError::Usage(
                    "`--private-key-file` (or `--private-key-pem`) is required with `--manual`".to_owned(),
                ));
            }
        };

        let request = GithubAppSetupRequest {
            app_id,
            slug,
            webhook_url,
            private_key_pem,
            webhook_secret,
            name: args.name,
            html_url: args.html_url,
        };

        let status: GithubAppStatusResponse = client.post_json("/api/v1/github/setup", &request).await?;
        return render_status(&status, style, out);
    }

    let request = GithubManifestStartRequest {
        app_name: args.app_name,
        organization: args.organization,
        webhook_url: args.webhook_url,
        redirect_url: args.redirect_url,
    };

    let manifest: GithubManifestStartResponse = client.post_json("/api/v1/github/manifest", &request).await?;
    render_manifest_start(&manifest, style, out)
}

fn render_status(status: &GithubAppStatusResponse, style: OutputStyle, out: &mut impl Write) -> Result<(), CliError> {
    if style.json {
        return write_json(out, status);
    }

    let configured_label = if status.configured {
        style.tone("configured", Tone::Green)
    } else {
        style.tone("unconfigured", Tone::Yellow)
    };
    writeln!(out, "GitHub App: {configured_label}")?;
    if let Some(app_id) = status.app_id {
        writeln!(out, "  App ID:          {app_id}")?;
    }
    if let Some(slug) = &status.slug {
        writeln!(out, "  Slug:            {slug}")?;
    }
    if let Some(name) = &status.name {
        writeln!(out, "  Name:            {name}")?;
    }
    if let Some(via) = status.configured_via {
        let via_str = match via {
            GithubAppConfiguredVia::Manifest => "manifest",
            GithubAppConfiguredVia::Manual => "manual",
        };
        writeln!(out, "  Configured Via:  {via_str}")?;
    }
    if let Some(webhook_url) = &status.webhook_url {
        writeln!(out, "  Webhook URL:     {webhook_url}")?;
    }
    if let Some(html_url) = &status.html_url {
        writeln!(out, "  URL:             {html_url}")?;
    }
    writeln!(
        out,
        "  Credentials:     private_key={} webhook_secret={}",
        if status.has_private_key { "present" } else { "missing" },
        if status.has_webhook_secret {
            "present"
        } else {
            "missing"
        }
    )?;
    writeln!(out, "  Installations:   {}", status.installation_count)?;
    if let Some(updated_at) = &status.updated_at {
        writeln!(out, "  Updated At:      {updated_at}")?;
    }

    Ok(())
}

fn render_manifest_start(
    manifest: &GithubManifestStartResponse,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    if style.json {
        return write_json(out, manifest);
    }

    writeln!(out, "{}", style.bold("GitHub App Manifest registration started"))?;
    writeln!(out, "  Action URL:    {}", manifest.action_url)?;
    writeln!(out, "  Webhook URL:   {}", manifest.webhook_url)?;
    writeln!(out, "  Redirect URL:  {}", manifest.redirect_url)?;
    writeln!(out, "  State:         {}", manifest.state)?;
    writeln!(out, "  Expires At:    {}", manifest.expires_at)?;
    writeln!(
        out,
        "  Next Step:     submit the manifest to GitHub or run `tachyon github login --callback-code <CODE> --callback-state {}`",
        manifest.state
    )?;
    Ok(())
}
