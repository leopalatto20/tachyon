use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command as ProcessCommand, Stdio};
use std::time::Duration;

use clap::{Args, Subcommand};
use tachyon_shared::{
    GithubAppConfiguredVia, GithubAppSetupRequest, GithubAppStatusResponse, GithubManifestCallbackRequest,
    GithubManifestStartRequest, GithubManifestStartResponse,
};
use url::Url;

use crate::client::TachyonClient;
use crate::config::CliEnv;
use crate::error::{CliError, EXIT_POLL_TIMEOUT, EXIT_SUCCESS};
use crate::output::{OutputStyle, Tone, write_json};

const DEFAULT_LOGIN_WAIT_SECONDS: u64 = 300;
const LOGIN_POLL_INTERVAL: Duration = Duration::from_millis(500);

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

    /// Do not automatically open the Manifest launch URL in a browser.
    #[arg(long)]
    pub no_open: bool,

    /// Print the Manifest launch URL and exit immediately instead of waiting for pairing to complete.
    #[arg(long)]
    pub no_wait: bool,

    /// Maximum seconds to wait for GitHub App Manifest pairing to complete (`0` disables waiting).
    #[arg(long, default_value_t = DEFAULT_LOGIN_WAIT_SECONDS)]
    pub wait: u64,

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

#[derive(Debug, Clone, PartialEq, Eq)]
struct StatusBaseline {
    configured: bool,
    app_id: Option<i64>,
    updated_at: Option<String>,
}

impl StatusBaseline {
    fn from_status(status: &GithubAppStatusResponse) -> Self {
        Self {
            configured: status.configured,
            app_id: status.app_id,
            updated_at: status.updated_at.clone(),
        }
    }

    fn is_newly_paired(&self, current: &GithubAppStatusResponse) -> bool {
        if !current.configured {
            return false;
        }
        if !self.configured {
            return true;
        }
        current.app_id != self.app_id || current.updated_at != self.updated_at
    }
}

pub async fn run(
    cmd: GithubCommand,
    client: &TachyonClient,
    env: &CliEnv,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<u8, CliError> {
    match cmd {
        GithubCommand::Status => {
            let status: GithubAppStatusResponse = client.get_json("/api/v1/github/status", &[]).await?;
            render_status(&status, style, out)?;
            Ok(EXIT_SUCCESS)
        }
        GithubCommand::Login(args) => run_login(*args, client, env, style, out).await,
    }
}

async fn run_login(
    args: GithubLoginArgs,
    client: &TachyonClient,
    env: &CliEnv,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<u8, CliError> {
    if args.manual && (args.callback_code.is_some() || args.callback_state.is_some()) {
        return Err(CliError::Usage(
            "`--manual` cannot be combined with `--callback-code` or `--callback-state`".to_owned(),
        ));
    }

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
        render_status(&status, style, out)?;
        render_install_hint(&status, style, out)?;
        return Ok(EXIT_SUCCESS);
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
            (Some(path), None) => {
                let pem = fs::read_to_string(&path).map_err(|source| CliError::FileRead { path, source })?;
                if pem.trim().is_empty() {
                    return Err(CliError::Usage("`--private-key-file` must not be empty".to_owned()));
                }
                pem
            }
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
        render_status(&status, style, out)?;
        render_install_hint(&status, style, out)?;
        return Ok(EXIT_SUCCESS);
    }

    let should_wait = !style.json && !args.no_wait && args.wait > 0;
    let baseline = if should_wait {
        let status: GithubAppStatusResponse = client.get_json("/api/v1/github/status", &[]).await?;
        Some(StatusBaseline::from_status(&status))
    } else {
        None
    };

    let request = GithubManifestStartRequest {
        app_name: args.app_name,
        organization: args.organization,
        webhook_url: args.webhook_url,
        redirect_url: args.redirect_url,
    };

    let manifest: GithubManifestStartResponse = client.post_json("/api/v1/github/manifest", &request).await?;
    if style.json {
        write_json(out, &manifest)?;
        return Ok(EXIT_SUCCESS);
    }

    render_manifest_start(&manifest, style, out)?;

    if let Some(launch_url) = manifest.launch_url.as_deref() {
        if env.is_ssh_session() && is_loopback_url(launch_url) {
            let port = Url::parse(launch_url)
                .ok()
                .and_then(|u| u.port_or_known_default())
                .unwrap_or(8000);
            writeln!(
                out,
                "  Note:          SSH session with a loopback Control Plane URL detected. Forward port {port} (`ssh -L {port}:127.0.0.1:{port} <server>`) or connect via Tailscale Serve, then open the Launch URL in your browser (or use `tachyon github login --manual`)."
            )?;
        } else if env.is_headless() {
            writeln!(
                out,
                "  Note:          Headless session detected; open the Launch URL above in your browser to continue."
            )?;
        } else if !args.no_open {
            match open_in_browser(launch_url) {
                Ok(()) => writeln!(out, "  Browser:       opened Launch URL")?,
                Err(_) => writeln!(
                    out,
                    "  Note:          Could not open browser automatically; open the Launch URL above manually."
                )?,
            }
        }
    }

    let Some(baseline) = baseline else {
        writeln!(
            out,
            "  Next Step:     open the Launch URL above (or run `tachyon github login --callback-code <CODE> --callback-state {}`)",
            manifest.state
        )?;
        return Ok(EXIT_SUCCESS);
    };

    writeln!(
        out,
        "Waiting up to {}s for GitHub App pairing to complete (Ctrl-C to cancel)...",
        args.wait
    )?;
    out.flush()?;

    let deadline = tokio::time::Instant::now()
        .checked_add(Duration::from_secs(args.wait))
        .ok_or_else(|| CliError::Usage("`--wait` duration is too large".to_owned()))?;
    loop {
        if tokio::time::Instant::now() >= deadline {
            writeln!(
                out,
                "Timed out waiting for GitHub App pairing. Finish in your browser or run `tachyon github login --callback-code <CODE> --callback-state {}`.",
                manifest.state
            )?;
            return Ok(EXIT_POLL_TIMEOUT);
        }

        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        tokio::time::sleep(LOGIN_POLL_INTERVAL.min(remaining)).await;

        let status: GithubAppStatusResponse = client.get_json("/api/v1/github/status", &[]).await?;
        if baseline.is_newly_paired(&status) {
            writeln!(out)?;
            render_status(&status, style, out)?;
            render_install_hint(&status, style, out)?;
            return Ok(EXIT_SUCCESS);
        }
    }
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

fn render_install_hint(
    status: &GithubAppStatusResponse,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    if style.json || !status.configured {
        return Ok(());
    }
    if let Some(html_url) = status.html_url.as_deref() {
        let install_url = format!("{}/installations/new", html_url.trim_end_matches('/'));
        writeln!(out, "  Install App:     {install_url}")?;
    }
    writeln!(
        out,
        "  Next Step:       install the GitHub App on your repositories, then run `tachyon repo list --available`"
    )?;
    Ok(())
}

fn render_manifest_start(
    manifest: &GithubManifestStartResponse,
    style: OutputStyle,
    out: &mut impl Write,
) -> Result<(), CliError> {
    writeln!(out, "{}", style.bold("GitHub App Manifest registration started"))?;
    if let Some(launch_url) = &manifest.launch_url {
        writeln!(out, "  Launch URL:    {launch_url}")?;
    }
    writeln!(out, "  Action URL:    {}", manifest.action_url)?;
    writeln!(out, "  Webhook URL:   {}", manifest.webhook_url)?;
    writeln!(out, "  Redirect URL:  {}", manifest.redirect_url)?;
    writeln!(out, "  State:         {}", manifest.state)?;
    writeln!(out, "  Expires At:    {}", manifest.expires_at)?;
    Ok(())
}

fn is_loopback_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw) else {
        return false;
    };
    matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "::1" | "[::1]"))
}

fn open_in_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = ProcessCommand::new("open");
        c.arg(url);
        c
    };

    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = ProcessCommand::new("xdg-open");
        c.arg(url);
        c
    };

    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = ProcessCommand::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    };

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}
