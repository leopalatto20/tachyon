#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use assert_cmd::Command;
use predicates::prelude::*;
use tachyon_shared::{ApiErrorCode, ApiErrorResponse, HealthResponse, HealthStatus};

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
    target: String,
}

struct ScriptedResponse {
    status_line: &'static str,
    body: Vec<u8>,
}

impl ScriptedResponse {
    fn json(status_line: &'static str, payload: &impl serde::Serialize) -> Self {
        Self {
            status_line,
            body: serde_json::to_vec(payload).expect("serialize JSON"),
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

            let header = format!(
                "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                resp.status_line,
                resp.body.len()
            );
            stream.write_all(header.as_bytes()).expect("write header");
            if !resp.body.is_empty() {
                stream.write_all(&resp.body).expect("write body");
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
    let _method = parts.next().expect("method");
    let target = parts.next().expect("target").to_owned();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let content_length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body_len = buf.len() - header_end;
    while body_len < content_length {
        let n = stream.read(&mut chunk).expect("read body");
        if n == 0 {
            break;
        }
        body_len += n;
    }

    CapturedRequest { target }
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
fn missing_or_invalid_host_exits_with_code_2_on_stderr_only() {
    let xdg = TempDir::new("tachyon-unconfigured");

    tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env_remove("TACHYON_HOST")
        .arg("health")
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("no Tachyon host configured"));

    tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env_remove("TACHYON_HOST")
        .args(["--host", "ftp://127.0.0.1:8000", "health"])
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("invalid server URL"));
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

    tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env_remove("TACHYON_HOST")
        .args(["connect", &file_url, "--json"])
        .assert()
        .code(0)
        .stderr(predicate::str::is_empty());

    let config_path = xdg.path.join("tachyon").join("config.toml");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&config_path).expect("stat config").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let from_file = tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env_remove("TACHYON_HOST")
        .args(["health", "--json"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        serde_json::from_slice::<HealthResponse>(&from_file).unwrap().service,
        "tachyon-file"
    );

    let from_env = tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env("TACHYON_HOST", &env_url)
        .args(["health", "--json"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        serde_json::from_slice::<HealthResponse>(&from_env).unwrap().service,
        "tachyon-env"
    );

    let from_flag = tachyon_bin()
        .env("XDG_CONFIG_HOME", &xdg.path)
        .env("TACHYON_HOST", &env_url)
        .args(["--host", &flag_url, "health", "--json"])
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let health_flag: HealthResponse = serde_json::from_slice(&from_flag).unwrap();
    assert_eq!(health_flag.service, "tachyon-flag");
    assert_eq!(health_flag.status, HealthStatus::Ok);

    assert_eq!(file_handle.join().unwrap().len(), 2);
    assert_eq!(env_handle.join().unwrap().len(), 1);
    assert_eq!(flag_handle.join().unwrap().len(), 1);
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

    assert_eq!(handle.join().unwrap()[0].target, "/api/v1/health");
}
