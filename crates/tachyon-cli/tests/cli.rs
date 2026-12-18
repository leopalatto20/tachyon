#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use assert_cmd::Command;
use predicates::prelude::*;
use tachyon_cli::commands::logs::LogStreamRecord;
use tachyon_shared::{
    ApiErrorCode, ApiErrorResponse, AvailableRepositoryResponse, CachePruneResponse, CacheStatsResponse, CancelOutcome,
    FailedStepResponse, GithubAppConfiguredVia, GithubAppManifest, GithubAppStatusResponse,
    GithubManifestHookAttributes, GithubManifestStartResponse, HealthResponse, HealthStatus, HostAdmissionResponse,
    HostCacheRatio, HostNodeResponse, HostSaturation, HostStatusResponse, HostUtilization, JobCancelResponse,
    JobConclusion, JobEventKind, JobEventLevel, JobLogLine, JobLogStreamComplete, JobLogsResponse, JobStatus,
    LogSource, NodeStatus, PollEvent, PollResponse, PollSummary, RepositoryResponse, RerunOutcome, RunJobCounts,
    RunJobResponse, RunListResponse, RunLookupResponse, RunRerunResponse, RunResponse, RunStatus,
};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

fn tachyon_bin() -> Command {
    Command::new(assert_cmd::cargo::cargo_bin!("tachyon"))
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Debug)]
struct CapturedRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct ScriptedResponse {
    status_line: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
    raw_override: Option<Vec<u8>>,
}

impl ScriptedResponse {
    fn json(status_line: &'static str, payload: &impl serde::Serialize) -> Self {
        Self {
            status_line,
            content_type: "application/json",
            body: serde_json::to_vec(payload).expect("serialize JSON"),
            raw_override: None,
        }
    }

    fn no_content() -> Self {
        Self {
            status_line: "204 No Content",
            content_type: "application/json",
            body: Vec::new(),
            raw_override: None,
        }
    }

    fn raw_sse(frames: &str) -> Self {
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n{frames}"
        );
        Self {
            status_line: "200 OK",
            content_type: "text/event-stream",
            body: Vec::new(),
            raw_override: Some(raw.into_bytes()),
        }
    }
}

fn spawn_scripted_server(responses: Vec<ScriptedResponse>) -> (String, thread::JoinHandle<Vec<CapturedRequest>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let base_url = format!("http://{addr}");

    let handle = thread::spawn(move || {
        let mut captured = Vec::with_capacity(responses.len());
        for resp in responses {
            let (mut stream, _) = listener.accept().expect("accept connection");
            let req = read_http_request(&mut stream);
            captured.push(req);

            if let Some(raw) = resp.raw_override {
                stream.write_all(&raw).expect("write raw response");
            } else {
                let header = format!(
                    "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resp.status_line,
                    resp.content_type,
                    resp.body.len()
                );
                stream.write_all(header.as_bytes()).expect("write header");
                if !resp.body.is_empty() {
                    stream.write_all(&resp.body).expect("write body");
                }
            }
            let _ = stream.flush();
        }
        captured
    });

    (base_url, handle)
}

fn read_http_request(stream: &mut impl Read) -> CapturedRequest {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut chunk).expect("read request");
        assert!(n > 0, "unexpected EOF while reading HTTP headers");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }

    let head = String::from_utf8_lossy(&buf[..header_end - 4]);
    let mut lines = head.split("\r\n");
    let request_line = lines.next().expect("request line");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().expect("method").to_owned();
    let target = parts.next().expect("target").to_owned();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    let content_length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk).expect("read body");
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);

    CapturedRequest {
        method,
        target,
        headers,
        body,
    }
}

fn sample_repo(id: i64, full_name: &str, enabled: bool) -> RepositoryResponse {
    let (owner, name) = full_name.split_once('/').expect("owner/name");
    RepositoryResponse {
        id,
        github_repo_id: 500 + id,
        github_installation_id: 1001,
        owner: owner.to_owned(),
        name: name.to_owned(),
        full_name: full_name.to_owned(),
        default_branch: "main".to_owned(),
        is_private: true,
        enabled,
        docker_enabled: true,
        timeout_seconds: 1800,
        max_concurrency: 2,
        labels: vec!["self-hosted".to_owned(), "tachyon".to_owned()],
        extra_env_keys: vec!["FOO".to_owned()],
        created_at: "2026-12-17T08:00:00Z".to_owned(),
        updated_at: "2026-12-17T08:05:00Z".to_owned(),
    }
}

fn sample_run(run_id: i64, status: RunStatus, conclusion: Option<JobConclusion>) -> RunResponse {
    RunResponse {
        run_id,
        run_attempt: 1,
        repository_id: 7,
        repository: "acme/tachyon".to_owned(),
        workflow_name: Some("CI".to_owned()),
        head_sha: Some("deadbeef".to_owned()),
        head_branch: Some("main".to_owned()),
        status,
        conclusion,
        jobs: RunJobCounts {
            total: 1,
            queued: 0,
            in_progress: u64::from(status == RunStatus::InProgress),
            succeeded: u64::from(conclusion == Some(JobConclusion::Success)),
            failed: u64::from(conclusion == Some(JobConclusion::Failure)),
            cancelled: 0,
            skipped: 0,
        },
        queued_at: Some("2026-12-17T08:00:00Z".to_owned()),
        started_at: Some("2026-12-17T08:00:02Z".to_owned()),
        completed_at: (status == RunStatus::Completed).then(|| "2026-12-17T08:01:00Z".to_owned()),
    }
}

#[test]
fn help_lists_all_operational_subcommands_and_global_flags() {
    tachyon_bin()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("--host"))
        .stdout(predicate::str::contains("--json"))
        .stdout(predicate::str::contains("version"))
        .stdout(predicate::str::contains("health"))
        .stdout(predicate::str::contains("connect"))
        .stdout(predicate::str::contains("github"))
        .stdout(predicate::str::contains("repo"))
        .stdout(predicate::str::contains("poll"))
        .stdout(predicate::str::contains("runs"))
        .stdout(predicate::str::contains("logs"))
        .stdout(predicate::str::contains("host"))
        .stdout(predicate::str::contains("cache"));
}

#[test]
fn version_works_offline_without_config_and_supports_json() {
    let xdg = TempDir::new("tachyon-version");

    tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env_remove("TACHYON_HOST")
        .arg("version")
        .assert()
        .code(0)
        .stdout(predicate::str::contains(format!(
            "tachyon {}",
            env!("CARGO_PKG_VERSION")
        )))
        .stderr(predicate::str::is_empty());

    let output = tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env_remove("TACHYON_HOST")
        .args(["--json", "version"])
        .assert()
        .code(0)
        .stderr(predicate::str::is_empty())
        .get_output()
        .stdout
        .clone();

    let decoded: serde_json::Value = serde_json::from_slice(&output).expect("valid single JSON doc");
    assert_eq!(decoded["name"], "tachyon");
    assert_eq!(decoded["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn missing_host_and_usage_errors_exit_with_code_2_on_stderr_only() {
    let xdg = TempDir::new("tachyon-unconfigured");

    // Unconfigured host -> exit 2
    tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env_remove("TACHYON_HOST")
        .arg("health")
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("no Tachyon host configured"));

    // Invalid URL -> exit 2
    tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env_remove("TACHYON_HOST")
        .args(["--host", "ftp://127.0.0.1:8000", "health"])
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("invalid server URL"));

    // Missing required scope group on poll -> exit 2
    tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .args(["--host", "http://127.0.0.1:8000", "poll", "--repo", "acme/tachyon"])
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty());

    // Invalid flag combination: logs --follow --failed-only -> exit 2
    tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .args([
            "--host",
            "http://127.0.0.1:8000",
            "logs",
            "42",
            "--follow",
            "--failed-only",
        ])
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("--failed-only"));
}

#[test]
fn connect_persists_0600_config_atomically_and_honors_host_precedence() {
    let xdg = TempDir::new("tachyon-connect");

    let (file_url, file_handle) = spawn_scripted_server(vec![
        ScriptedResponse::json("200 OK", &HealthResponse::ok("tachyon-file", "0.1.0")),
        ScriptedResponse::json("200 OK", &HealthResponse::ok("tachyon-file", "0.1.0")),
    ]);
    let (env_url, env_handle) = spawn_scripted_server(vec![ScriptedResponse::json(
        "200 OK",
        &HealthResponse::ok("tachyon-env", "0.1.0"),
    )]);
    let (flag_url, flag_handle) = spawn_scripted_server(vec![ScriptedResponse::json(
        "200 OK",
        &HealthResponse::ok("tachyon-flag", "0.1.0"),
    )]);

    // 1. connect <file_url> --json verifies /api/v1/health and writes config.toml with 0600 perms.
    let connect_out = tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env_remove("TACHYON_HOST")
        .args(["connect", &file_url, "--json"])
        .assert()
        .code(0)
        .stderr(predicate::str::is_empty())
        .get_output()
        .stdout
        .clone();

    let connect_json: serde_json::Value = serde_json::from_slice(&connect_out).expect("connect JSON");
    assert_eq!(connect_json["host"], file_url);
    assert_eq!(connect_json["health"]["service"], "tachyon-file");

    let config_path = xdg.path.join("tachyon").join("config.toml");
    assert!(config_path.exists(), "config.toml must exist after connect");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&config_path).expect("stat config").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "config.toml must have 0600 permissions");
    }

    // No leftover temp files in config dir.
    let entries: Vec<_> = fs::read_dir(xdg.path.join("tachyon"))
        .expect("read config dir")
        .flatten()
        .collect();
    assert_eq!(entries.len(), 1, "atomic write-temp-rename must leave only config.toml");

    // 2. health without --host or TACHYON_HOST uses config.toml.
    let from_file = tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env_remove("TACHYON_HOST")
        .args(["health", "--json"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let health_file: HealthResponse = serde_json::from_slice(&from_file).expect("health JSON");
    assert_eq!(health_file.service, "tachyon-file");

    // 3. TACHYON_HOST overrides config.toml.
    let from_env = tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env("TACHYON_HOST", &env_url)
        .args(["health", "--json"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let health_env: HealthResponse = serde_json::from_slice(&from_env).expect("health JSON");
    assert_eq!(health_env.service, "tachyon-env");

    // 4. --host overrides both TACHYON_HOST and config.toml.
    let from_flag = tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env("TACHYON_HOST", &env_url)
        .args(["--host", &flag_url, "health", "--json"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let health_flag: HealthResponse = serde_json::from_slice(&from_flag).expect("health JSON");
    assert_eq!(health_flag.service, "tachyon-flag");
    assert_eq!(health_flag.status, HealthStatus::Ok);

    assert_eq!(file_handle.join().expect("file server").len(), 2);
    assert_eq!(env_handle.join().expect("env server").len(), 1);
    assert_eq!(flag_handle.join().expect("flag server").len(), 1);
}

#[test]
fn non_2xx_decodes_api_error_response_on_stderr_with_exit_code_1() {
    let api_err = ApiErrorResponse::new(ApiErrorCode::Unauthenticated, "Tailscale identity required")
        .with_details("missing Tailscale-User-Login header");
    let (base_url, handle) = spawn_scripted_server(vec![ScriptedResponse::json("401 Unauthorized", &api_err)]);

    tachyon_bin()
        .args(["--host", &base_url, "health"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "unauthenticated: Tailscale identity required (missing Tailscale-User-Login header)",
        ));

    let reqs = handle.join().expect("server");
    assert_eq!(reqs[0].target, "/api/v1/health");
}

#[test]
fn github_status_and_login_manifest_and_manual() {
    let status_resp = GithubAppStatusResponse {
        configured: true,
        app_id: Some(12345),
        slug: Some("tachyon-ci".to_owned()),
        name: Some("Tachyon CI".to_owned()),
        html_url: Some("https://github.com/apps/tachyon-ci".to_owned()),
        webhook_url: Some("https://tachyon.ts.net/webhooks/github".to_owned()),
        configured_via: Some(GithubAppConfiguredVia::Manifest),
        has_private_key: true,
        has_webhook_secret: true,
        installation_count: 1,
        updated_at: Some("2026-12-17T08:00:00Z".to_owned()),
    };
    let manifest_resp = GithubManifestStartResponse {
        state: "csrf-state-123".to_owned(),
        action_url: "https://github.com/settings/apps/new?state=csrf-state-123".to_owned(),
        launch_url: Some("https://tachyon.ts.net/api/v1/github/manifest/csrf-state-123/form".to_owned()),
        webhook_url: "https://tachyon.ts.net/webhooks/github".to_owned(),
        redirect_url: "https://tachyon.ts.net/api/v1/github/manifest/callback".to_owned(),
        manifest: GithubAppManifest {
            name: "Tachyon CI".to_owned(),
            url: "https://tachyon.ts.net".to_owned(),
            hook_attributes: GithubManifestHookAttributes {
                url: "https://tachyon.ts.net/webhooks/github".to_owned(),
                active: true,
            },
            redirect_url: "https://tachyon.ts.net/api/v1/github/manifest/callback".to_owned(),
            public: false,
            default_permissions: BTreeMap::from([("actions".to_owned(), "write".to_owned())]),
            default_events: vec!["workflow_job".to_owned()],
        },
        expires_at: "2026-12-17T08:15:00Z".to_owned(),
    };

    let (base_url, handle) = spawn_scripted_server(vec![
        ScriptedResponse::json("200 OK", &status_resp),
        ScriptedResponse::json("200 OK", &manifest_resp),
        ScriptedResponse::json("200 OK", &status_resp),
    ]);

    // 1. github status --json
    let out = tachyon_bin()
        .args(["--host", &base_url, "--json", "github", "status"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let decoded: GithubAppStatusResponse = serde_json::from_slice(&out).expect("status JSON");
    assert_eq!(decoded, status_resp);

    // 2. github login (Manifest start) --json
    let out = tachyon_bin()
        .args(["--host", &base_url, "--json", "github", "login", "--org", "acme"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let decoded_manifest: GithubManifestStartResponse = serde_json::from_slice(&out).expect("manifest JSON");
    assert_eq!(decoded_manifest, manifest_resp);

    // 3. github login --manual with --private-key-file
    let tmp = TempDir::new("tachyon-pem");
    let pem_path = tmp.path.join("app.pem");
    fs::write(
        &pem_path,
        "-----BEGIN RSA PRIVATE KEY-----\nTEST\n-----END RSA PRIVATE KEY-----\n",
    )
    .expect("write pem");

    let out = tachyon_bin()
        .args([
            "--host",
            &base_url,
            "--json",
            "github",
            "login",
            "--manual",
            "--app-id",
            "12345",
            "--slug",
            "tachyon-ci",
            "--webhook-url",
            "https://tachyon.ts.net/webhooks/github",
            "--private-key-file",
            pem_path.to_str().expect("utf8 path"),
            "--webhook-secret",
            "whsec_test",
        ])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let decoded_manual: GithubAppStatusResponse = serde_json::from_slice(&out).expect("manual status JSON");
    assert_eq!(decoded_manual, status_resp);

    let reqs = handle.join().expect("server");
    assert_eq!(reqs[0].target, "/api/v1/github/status");
    assert_eq!(reqs[1].target, "/api/v1/github/manifest");
    assert_eq!(reqs[2].target, "/api/v1/github/setup");
}

#[test]
fn github_login_manifest_polls_until_paired_and_handles_headless_ssh_and_timeout() {
    let unconfigured = GithubAppStatusResponse::unconfigured(0);
    let configured = GithubAppStatusResponse {
        configured: true,
        app_id: Some(12345),
        slug: Some("tachyon-ci".to_owned()),
        name: Some("Tachyon CI".to_owned()),
        html_url: Some("https://github.com/apps/tachyon-ci".to_owned()),
        webhook_url: Some("https://tachyon.ts.net/webhooks/github".to_owned()),
        configured_via: Some(GithubAppConfiguredVia::Manifest),
        has_private_key: true,
        has_webhook_secret: true,
        installation_count: 0,
        updated_at: Some("2026-12-17T08:05:00Z".to_owned()),
    };
    let manifest_loopback = GithubManifestStartResponse {
        state: "csrf-state-loopback".to_owned(),
        action_url: "https://github.com/settings/apps/new?state=csrf-state-loopback".to_owned(),
        launch_url: Some("http://127.0.0.1:8000/api/v1/github/manifest/csrf-state-loopback/form".to_owned()),
        webhook_url: "https://tachyon.ts.net/webhooks/github".to_owned(),
        redirect_url: "http://127.0.0.1:8000/api/v1/github/manifest/callback".to_owned(),
        manifest: GithubAppManifest {
            name: "Tachyon CI".to_owned(),
            url: "http://127.0.0.1:8000".to_owned(),
            hook_attributes: GithubManifestHookAttributes {
                url: "https://tachyon.ts.net/webhooks/github".to_owned(),
                active: true,
            },
            redirect_url: "http://127.0.0.1:8000/api/v1/github/manifest/callback".to_owned(),
            public: false,
            default_permissions: BTreeMap::from([("actions".to_owned(), "write".to_owned())]),
            default_events: vec!["workflow_job".to_owned()],
        },
        expires_at: "2026-12-17T08:15:00Z".to_owned(),
    };

    // 1. Poll mode: baseline status -> manifest start -> poll returns configured -> prints Install App URL
    let (base_url, handle) = spawn_scripted_server(vec![
        ScriptedResponse::json("200 OK", &unconfigured),
        ScriptedResponse::json("200 OK", &manifest_loopback),
        ScriptedResponse::json("200 OK", &configured),
    ]);
    let out = tachyon_bin()
        .env("NO_COLOR", "1")
        .env("SSH_CONNECTION", "10.0.0.2 54321 10.0.0.1 22")
        .args(["--host", &base_url, "github", "login", "--no-open", "--wait", "5"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(out).expect("utf8 stdout");
    assert!(stdout.contains("Launch URL:    http://127.0.0.1:8000/api/v1/github/manifest/csrf-state-loopback/form"));
    assert!(stdout.contains("ssh -L 8000:127.0.0.1:8000"));
    assert!(stdout.contains("GitHub App: configured"));
    assert!(stdout.contains("Install App:     https://github.com/apps/tachyon-ci/installations/new"));
    let reqs = handle.join().expect("server");
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[0].target, "/api/v1/github/status");
    assert_eq!(reqs[1].target, "/api/v1/github/manifest");
    assert_eq!(reqs[2].target, "/api/v1/github/status");

    // 2. --no-wait exits immediately without polling
    let (base_url, handle) = spawn_scripted_server(vec![ScriptedResponse::json("200 OK", &manifest_loopback)]);
    let out = tachyon_bin()
        .env("NO_COLOR", "1")
        .args(["--host", &base_url, "github", "login", "--no-open", "--no-wait"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(out).expect("utf8 stdout");
    assert!(stdout.contains("Launch URL:"));
    assert!(stdout.contains("--callback-code"));
    let reqs = handle.join().expect("server");
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].target, "/api/v1/github/manifest");

    // 3. Timeout exits with code 3 (EXIT_POLL_TIMEOUT)
    let (base_url, handle) = spawn_scripted_server(vec![
        ScriptedResponse::json("200 OK", &unconfigured),
        ScriptedResponse::json("200 OK", &manifest_loopback),
        ScriptedResponse::json("200 OK", &unconfigured),
        ScriptedResponse::json("200 OK", &unconfigured),
        ScriptedResponse::json("200 OK", &unconfigured),
    ]);
    let out = tachyon_bin()
        .env("NO_COLOR", "1")
        .args(["--host", &base_url, "github", "login", "--no-open", "--wait", "1"])
        .assert()
        .code(3)
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(out).expect("utf8 stdout");
    assert!(stdout.contains("Timed out waiting for GitHub App pairing"));
    drop(handle);
}

#[test]
fn repo_commands_support_human_tables_zero_ansi_and_owner_name_resolution() {
    let repo = sample_repo(7, "acme/tachyon", true);
    let paused_repo = sample_repo(7, "acme/tachyon", false);
    let available = vec![AvailableRepositoryResponse {
        github_repo_id: 507,
        github_installation_id: 1001,
        owner: "acme".to_owned(),
        name: "tachyon".to_owned(),
        full_name: "acme/tachyon".to_owned(),
        default_branch: "main".to_owned(),
        is_private: true,
        registered: true,
        repository_id: Some(7),
        enabled: Some(true),
    }];

    let (base_url, handle) = spawn_scripted_server(vec![
        // repo list (human)
        ScriptedResponse::json("200 OK", &vec![repo.clone()]),
        // repo list --available --json
        ScriptedResponse::json("200 OK", &available),
        // repo add acme/tachyon --json
        ScriptedResponse::json("201 Created", &repo),
        // repo pause acme/tachyon -> GET /api/v1/repos then POST /api/v1/repos/7/pause
        ScriptedResponse::json("200 OK", &vec![repo.clone()]),
        ScriptedResponse::json("200 OK", &paused_repo),
        // repo resume 7 -> POST /api/v1/repos/7/resume
        ScriptedResponse::json("200 OK", &repo),
        // repo remove acme/tachyon -> GET /api/v1/repos then DELETE /api/v1/repos/7
        ScriptedResponse::json("200 OK", &vec![repo.clone()]),
        ScriptedResponse::no_content(),
    ]);

    // Human table with NO_COLOR=1 and piped stdout must contain ZERO ANSI escape sequences.
    let human_out = tachyon_bin()
        .env("NO_COLOR", "1")
        .args(["--host", &base_url, "repo", "list"])
        .assert()
        .code(0)
        .stderr(predicate::str::is_empty())
        .get_output()
        .stdout
        .clone();
    let human_str = String::from_utf8(human_out).expect("utf8");
    assert!(
        !human_str.contains('\x1b'),
        "must contain zero ANSI escapes: {human_str:?}"
    );
    assert!(human_str.contains("REPOSITORY"));
    assert!(human_str.contains("acme/tachyon"));

    // repo list --available --json
    let avail_out = tachyon_bin()
        .args(["--host", &base_url, "--json", "repo", "list", "--available"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let decoded_avail: Vec<AvailableRepositoryResponse> = serde_json::from_slice(&avail_out).expect("avail JSON");
    assert_eq!(decoded_avail, available);

    // repo add
    tachyon_bin()
        .args([
            "--host",
            &base_url,
            "--json",
            "repo",
            "add",
            "acme/tachyon",
            "--label",
            "self-hosted",
            "--env",
            "FOO=bar",
        ])
        .assert()
        .code(0);

    // repo pause by owner/name
    let pause_out = tachyon_bin()
        .args(["--host", &base_url, "--json", "repo", "pause", "acme/tachyon"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let decoded_paused: RepositoryResponse = serde_json::from_slice(&pause_out).expect("paused JSON");
    assert!(!decoded_paused.enabled);

    // repo resume by numeric ID
    tachyon_bin()
        .args(["--host", &base_url, "--json", "repo", "resume", "7"])
        .assert()
        .code(0);

    // repo remove by owner/name
    let rm_out = tachyon_bin()
        .args(["--host", &base_url, "--json", "repo", "remove", "acme/tachyon"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let rm_json: serde_json::Value = serde_json::from_slice(&rm_out).expect("remove JSON");
    assert_eq!(rm_json["id"], 7);
    assert_eq!(rm_json["removed"], true);

    let reqs = handle.join().expect("server");
    assert_eq!(reqs[1].target, "/api/v1/repos?available=true");
    assert_eq!(reqs[2].method, "POST");
    assert_eq!(reqs[4].target, "/api/v1/repos/7/pause");
    assert_eq!(reqs[5].target, "/api/v1/repos/7/resume");
    assert_eq!(reqs[7].method, "DELETE");
    assert_eq!(reqs[7].target, "/api/v1/repos/7");
}

#[test]
fn poll_loops_across_cursor_slices_and_maps_exit_codes_0_1_3() {
    let ev1 = PollEvent {
        id: 10,
        job_id: 42,
        job_name: "test".to_owned(),
        run_id: 9001,
        sequence: 1,
        kind: JobEventKind::JobStarted,
        level: JobEventLevel::Info,
        message: "started".to_owned(),
        occurred_at: "2026-12-17T08:00:00Z".to_owned(),
        step_number: None,
        step_name: None,
        conclusion: None,
        error_tail: Vec::new(),
    };
    let ev2 = PollEvent {
        id: 11,
        job_id: 42,
        job_name: "test".to_owned(),
        run_id: 9001,
        sequence: 2,
        kind: JobEventKind::JobCompleted,
        level: JobEventLevel::Info,
        message: "completed".to_owned(),
        occurred_at: "2026-12-17T08:00:05Z".to_owned(),
        step_number: None,
        step_name: None,
        conclusion: Some("success".to_owned()),
        error_tail: Vec::new(),
    };

    let slice1 = PollResponse {
        cursor: 10,
        done: false,
        failed: false,
        timed_out: false,
        events: vec![ev1],
        summary: PollSummary {
            jobs: RunJobCounts {
                total: 1,
                in_progress: 1,
                ..RunJobCounts::default()
            },
            runs: vec![sample_run(9001, RunStatus::InProgress, None)],
        },
    };
    let slice2 = PollResponse {
        cursor: 11,
        done: true,
        failed: false,
        timed_out: false,
        events: vec![ev2],
        summary: PollSummary {
            jobs: RunJobCounts {
                total: 1,
                succeeded: 1,
                ..RunJobCounts::default()
            },
            runs: vec![sample_run(9001, RunStatus::Completed, Some(JobConclusion::Success))],
        },
    };
    let failed_resp = PollResponse {
        cursor: 20,
        done: false,
        failed: true,
        timed_out: false,
        events: Vec::new(),
        summary: PollSummary {
            jobs: RunJobCounts {
                total: 1,
                failed: 1,
                ..RunJobCounts::default()
            },
            runs: vec![sample_run(9002, RunStatus::Completed, Some(JobConclusion::Failure))],
        },
    };
    let timeout_resp = PollResponse {
        cursor: 30,
        done: false,
        failed: false,
        timed_out: true,
        events: Vec::new(),
        summary: PollSummary::default(),
    };

    let (base_url, handle) = spawn_scripted_server(vec![
        ScriptedResponse::json("200 OK", &slice1),
        ScriptedResponse::json("200 OK", &slice2),
        ScriptedResponse::json("200 OK", &failed_resp),
        ScriptedResponse::json("200 OK", &timeout_resp),
    ]);

    // 1. Multi-slice success -> exit code 0, cursor advances from 0 -> 10 -> 11, both events merged.
    let ok_out = tachyon_bin()
        .args([
            "--host",
            &base_url,
            "--json",
            "poll",
            "--repo",
            "acme/tachyon",
            "--sha",
            "deadbeef",
            "--wait",
            "10",
        ])
        .assert()
        .code(0)
        .stderr(predicate::str::is_empty())
        .get_output()
        .stdout
        .clone();
    let decoded_ok: PollResponse = serde_json::from_slice(&ok_out).expect("poll ok JSON");
    assert_eq!(decoded_ok.cursor, 11);
    assert!(decoded_ok.done);
    assert_eq!(decoded_ok.events.len(), 2);
    assert_eq!(decoded_ok.events[0].id, 10);
    assert_eq!(decoded_ok.events[1].id, 11);

    // 2. Fail-fast failure -> exit code 1.
    let fail_out = tachyon_bin()
        .args([
            "--host",
            &base_url,
            "--json",
            "poll",
            "--repo",
            "acme/tachyon",
            "--branch",
            "main",
            "--fail-fast",
            "--wait",
            "10",
        ])
        .assert()
        .code(1)
        .stderr(predicate::str::is_empty())
        .get_output()
        .stdout
        .clone();
    let decoded_fail: PollResponse = serde_json::from_slice(&fail_out).expect("poll fail JSON");
    assert!(decoded_fail.failed);

    // 3. Timeout -> exit code 3.
    let timeout_out = tachyon_bin()
        .args([
            "--host",
            &base_url,
            "--json",
            "poll",
            "--repo",
            "acme/tachyon",
            "--run-id",
            "9003",
            "--wait",
            "0",
        ])
        .assert()
        .code(3)
        .stderr(predicate::str::is_empty())
        .get_output()
        .stdout
        .clone();
    let decoded_timeout: PollResponse = serde_json::from_slice(&timeout_out).expect("poll timeout JSON");
    assert!(decoded_timeout.timed_out);

    let reqs = handle.join().expect("server");
    assert!(
        reqs[0].target.contains("since=0"),
        "first slice starts at 0: {}",
        reqs[0].target
    );
    assert!(
        reqs[1].target.contains("since=10"),
        "second slice advances cursor to 10: {}",
        reqs[1].target
    );
    assert!(
        reqs[2].target.contains("fail_fast=true"),
        "fail_fast propagated: {}",
        reqs[2].target
    );
}

#[test]
fn runs_list_status_cancel_and_rerun() {
    let run_list = RunListResponse {
        runs: vec![sample_run(9001, RunStatus::Completed, Some(JobConclusion::Success))],
        next_cursor: Some("cur_next".to_owned()),
    };
    let lookup = RunLookupResponse {
        run: sample_run(9002, RunStatus::Completed, Some(JobConclusion::Failure)),
        jobs: vec![RunJobResponse {
            id: 42,
            github_job_id: 5001,
            name: "test".to_owned(),
            status: JobStatus::Failed,
            conclusion: Some(JobConclusion::Failure),
            labels: vec!["self-hosted".to_owned()],
            started_at: Some("2026-12-17T08:00:00Z".to_owned()),
            completed_at: Some("2026-12-17T08:00:12Z".to_owned()),
            duration_ms: Some(12_000),
            failed_steps: vec![FailedStepResponse {
                number: 3,
                name: "Cargo test".to_owned(),
                conclusion: "failure".to_owned(),
                error_tail: vec!["assertion left == right failed".to_owned()],
            }],
        }],
    };
    let cancel = JobCancelResponse {
        job_id: 42,
        run_id: 9002,
        status: JobStatus::Cancelled,
        conclusion: Some(JobConclusion::Cancelled),
        outcome: CancelOutcome::Cancelled,
        upstream_run_cancelled: true,
        executor_signalled: true,
    };
    let rerun = RunRerunResponse {
        run_id: 9002,
        run_attempt: 2,
        failed_only: true,
        outcome: RerunOutcome::Requested,
    };

    let (base_url, handle) = spawn_scripted_server(vec![
        ScriptedResponse::json("200 OK", &run_list),
        ScriptedResponse::json("200 OK", &lookup),
        ScriptedResponse::json("200 OK", &cancel),
        ScriptedResponse::json("200 OK", &rerun),
    ]);

    // runs list (human table, zero ANSI)
    let list_out = tachyon_bin()
        .args([
            "--host",
            &base_url,
            "runs",
            "list",
            "--repo",
            "acme/tachyon",
            "--limit",
            "5",
        ])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let list_str = String::from_utf8(list_out).expect("utf8");
    assert!(!list_str.contains('\x1b'));
    assert!(list_str.contains("RUN_ID"));
    assert!(list_str.contains("9001"));
    assert!(list_str.contains("cur_next"));

    // runs status (human with failed_steps excerpt)
    tachyon_bin()
        .args([
            "--host",
            &base_url,
            "runs",
            "status",
            "--repo",
            "acme/tachyon",
            "--sha",
            "deadbeef",
        ])
        .assert()
        .code(0)
        .stdout(predicate::str::contains("Cargo test"))
        .stdout(predicate::str::contains("assertion left == right failed"));

    // runs cancel --json
    let cancel_out = tachyon_bin()
        .args(["--host", &base_url, "--json", "runs", "cancel", "42"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let decoded_cancel: JobCancelResponse = serde_json::from_slice(&cancel_out).expect("cancel JSON");
    assert_eq!(decoded_cancel, cancel);

    // runs rerun --failed-only --json
    let rerun_out = tachyon_bin()
        .args(["--host", &base_url, "--json", "runs", "rerun", "9002", "--failed-only"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let decoded_rerun: RunRerunResponse = serde_json::from_slice(&rerun_out).expect("rerun JSON");
    assert_eq!(decoded_rerun, rerun);

    let reqs = handle.join().expect("server");
    assert_eq!(reqs[2].target, "/api/v1/jobs/42/cancel");
    assert_eq!(reqs[3].target, "/api/v1/runs/9002/rerun");
    let rerun_body: serde_json::Value = serde_json::from_slice(&reqs[3].body).expect("rerun body");
    assert_eq!(rerun_body["failed_only"], true);
}

#[test]
fn logs_snapshot_and_follow_sse_jsonl_with_last_event_id_resume() {
    let snapshot = JobLogsResponse {
        job_id: 42,
        total_lines: 1,
        truncated: false,
        steps: Vec::new(),
        lines: vec![JobLogLine {
            seq: 10,
            step_number: Some(2),
            step_name: Some("Test".to_owned()),
            source: LogSource::Wiretap,
            timestamp: "2026-12-17T08:00:00Z".to_owned(),
            line: "assertion failed".to_owned(),
        }],
    };

    let line1 = JobLogLine {
        seq: 1,
        step_number: Some(1),
        step_name: Some("Build".to_owned()),
        source: LogSource::Wiretap,
        timestamp: "2026-12-17T08:00:00Z".to_owned(),
        line: "compiling crate".to_owned(),
    };
    let line2 = JobLogLine {
        seq: 2,
        step_number: Some(1),
        step_name: Some("Build".to_owned()),
        source: LogSource::ContainerStdout,
        timestamp: "2026-12-17T08:00:01Z".to_owned(),
        line: "finished release".to_owned(),
    };
    let complete = JobLogStreamComplete {
        job_id: 42,
        status: "completed".to_owned(),
        conclusion: Some("success".to_owned()),
        last_seq: 2,
    };

    // Connection 1 sends a keep-alive + seq 1, then closes prematurely without `complete`.
    let sse_part_1 = format!(
        ":keep-alive\n\nevent: log\nid: 1\ndata: {}\n\n",
        serde_json::to_string(&line1).expect("line1 json")
    );
    // Connection 2 replays seq 2 and terminates with `event: complete`.
    let sse_part_2 = format!(
        "event: log\nid: 2\ndata: {}\n\nevent: complete\nid: 2\ndata: {}\n\n",
        serde_json::to_string(&line2).expect("line2 json"),
        serde_json::to_string(&complete).expect("complete json")
    );

    let (base_url, handle) = spawn_scripted_server(vec![
        ScriptedResponse::json("200 OK", &snapshot),
        ScriptedResponse::raw_sse(&sse_part_1),
        ScriptedResponse::raw_sse(&sse_part_2),
    ]);

    // 1. Snapshot mode with query params -> single JSON document.
    let snap_out = tachyon_bin()
        .args([
            "--host",
            &base_url,
            "--json",
            "logs",
            "42",
            "--step",
            "2",
            "--failed-only",
            "--tail",
            "5",
        ])
        .assert()
        .code(0)
        .stderr(predicate::str::is_empty())
        .get_output()
        .stdout
        .clone();
    let decoded_snap: JobLogsResponse = serde_json::from_slice(&snap_out).expect("snapshot JSON");
    assert_eq!(decoded_snap, snapshot);

    // 2. Live follow mode with `--json` -> JSON Lines + automatic `Last-Event-ID: 1` resume!
    let follow_out = tachyon_bin()
        .args(["--host", &base_url, "--json", "logs", "42", "--follow"])
        .assert()
        .code(0)
        .stderr(predicate::str::is_empty())
        .get_output()
        .stdout
        .clone();

    let follow_str = String::from_utf8(follow_out).expect("utf8 jsonl");
    let records: Vec<LogStreamRecord> = follow_str
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid JSONL record"))
        .collect();
    assert_eq!(
        records,
        vec![
            LogStreamRecord::Log(line1),
            LogStreamRecord::Log(line2),
            LogStreamRecord::Complete(complete),
        ]
    );

    let reqs = handle.join().expect("server");
    assert_eq!(reqs[0].target, "/api/v1/jobs/42/logs?step=2&failed_only=true&tail=5");
    assert_eq!(reqs[1].target, "/api/v1/jobs/42/logs/stream");
    assert!(
        !reqs[1].headers.contains_key("last-event-id"),
        "initial SSE connection should not send Last-Event-ID"
    );
    assert_eq!(reqs[2].target, "/api/v1/jobs/42/logs/stream");
    assert_eq!(
        reqs[2].headers.get("last-event-id").map(String::as_str),
        Some("1"),
        "reconnect must send Last-Event-ID: 1"
    );
}

#[test]
fn host_and_cache_commands_render_human_and_json() {
    let host_status = HostStatusResponse {
        node: HostNodeResponse {
            id: 1,
            node_key: "local".to_owned(),
            name: "mac-mini".to_owned(),
            hostname: "mac-mini.local".to_owned(),
            status: NodeStatus::Online,
            os: "macos".to_owned(),
            arch: "aarch64".to_owned(),
            cpu_cores: 10,
            total_memory_bytes: 17_179_869_184,
            max_slots: 2,
            labels: vec!["self-hosted".to_owned(), "tachyon".to_owned()],
            last_heartbeat_at: None,
        },
        utilization: HostUtilization {
            cpu_percent: 12.5,
            memory_percent: 50.0,
            memory_used_bytes: 8_589_934_592,
            memory_total_bytes: 17_179_869_184,
            disk_percent: 25.0,
            disk_used_bytes: 100_000_000,
            disk_total_bytes: 400_000_000,
            slots_busy: 1,
            slots_total: 2,
            slot_percent: 50.0,
        },
        saturation: HostSaturation {
            queued_jobs: 0,
            in_progress_jobs: 1,
        },
        cache: HostCacheRatio {
            hits: 3,
            misses: 1,
            hit_ratio: Some(0.75),
        },
        slots: Vec::new(),
    };
    let drain = HostAdmissionResponse {
        node_id: 1,
        status: NodeStatus::Draining,
        changed: true,
    };
    let resume = HostAdmissionResponse {
        node_id: 1,
        status: NodeStatus::Online,
        changed: true,
    };
    let cache_stats = CacheStatsResponse {
        total_bytes: 2048,
        max_bytes: 8192,
        target_bytes: 6963,
        pending_entries: 0,
        committed_entries: 2,
        evicted_entries: 1,
        total_hits: 5,
        oldest_entry_at: Some("2026-12-17T00:00:00Z".to_owned()),
        newest_entry_at: Some("2026-12-17T01:00:00Z".to_owned()),
        by_repository: Vec::new(),
    };
    let cache_prune = CachePruneResponse {
        expired_pending_entries: 0,
        evicted_entries: 1,
        evicted_bytes: 1024,
        orphan_files_removed: 0,
        orphan_dirs_removed: 0,
        missing_file_entries_cleaned: 0,
        remaining_committed_bytes: 1024,
        remaining_committed_entries: 1,
    };

    let (base_url, handle) = spawn_scripted_server(vec![
        ScriptedResponse::json("200 OK", &host_status),
        ScriptedResponse::json("200 OK", &drain),
        ScriptedResponse::json("200 OK", &resume),
        ScriptedResponse::json("200 OK", &cache_stats),
        ScriptedResponse::json("200 OK", &cache_prune),
    ]);

    // host status (human, zero ANSI)
    let host_out = tachyon_bin()
        .args(["--host", &base_url, "host", "status"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let host_str = String::from_utf8(host_out).expect("utf8");
    assert!(!host_str.contains('\x1b'));
    assert!(host_str.contains("mac-mini"));
    assert!(host_str.contains("75.0%"));

    // host drain & resume --json
    let drain_out = tachyon_bin()
        .args(["--host", &base_url, "--json", "host", "drain"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        serde_json::from_slice::<HostAdmissionResponse>(&drain_out).unwrap(),
        drain
    );

    let resume_out = tachyon_bin()
        .args(["--host", &base_url, "--json", "host", "resume"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        serde_json::from_slice::<HostAdmissionResponse>(&resume_out).unwrap(),
        resume
    );

    // cache list --json
    let cache_out = tachyon_bin()
        .args(["--host", &base_url, "--json", "cache", "list"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        serde_json::from_slice::<CacheStatsResponse>(&cache_out).unwrap(),
        cache_stats
    );

    // cache prune --max-bytes 1024 --json
    let prune_out = tachyon_bin()
        .args(["--host", &base_url, "--json", "cache", "prune", "--max-bytes", "1024"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        serde_json::from_slice::<CachePruneResponse>(&prune_out).unwrap(),
        cache_prune
    );

    let reqs = handle.join().expect("server");
    assert_eq!(reqs[0].target, "/api/v1/host/status");
    assert_eq!(reqs[1].target, "/api/v1/host/drain");
    assert_eq!(reqs[2].target, "/api/v1/host/resume");
    assert_eq!(reqs[3].target, "/api/v1/cache");
    assert_eq!(reqs[4].target, "/api/v1/cache/prune");
    let prune_req: serde_json::Value = serde_json::from_slice(&reqs[4].body).expect("prune body");
    assert_eq!(prune_req["max_bytes_override"], 1024);
}
