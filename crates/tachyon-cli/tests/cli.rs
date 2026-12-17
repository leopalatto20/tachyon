use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use assert_cmd::Command;
use predicates::prelude::*;
use tachyon_shared::{HealthResponse, HealthStatus, JobLogLine, JobLogsResponse, LogSource};

fn tachyon_bin() -> Command {
    Command::new(assert_cmd::cargo::cargo_bin!("tachyon"))
}

#[test]
fn help_lists_available_subcommands() {
    tachyon_bin()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("version"))
        .stdout(predicate::str::contains("health"));
}

#[test]
fn version_subcommand_supports_human_and_json_output() {
    tachyon_bin()
        .arg("version")
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "tachyon {}",
            env!("CARGO_PKG_VERSION")
        )));

    let output = tachyon_bin()
        .args(["version", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let decoded: serde_json::Value = serde_json::from_slice(&output).expect("valid JSON output");
    assert_eq!(decoded["name"], "tachyon");
    assert_eq!(decoded["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn health_rejects_invalid_url() {
    tachyon_bin()
        .args(["health", "--url", "not-a-valid-url"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid server URL"));
}

#[test]
fn health_decodes_shared_health_response_over_http() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");

    let expected = HealthResponse::ok("tachyon-server", "0.1.0");
    let body = serde_json::to_string(&expected).expect("serialize HealthResponse");

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept connection");
        let mut request_buf = [0_u8; 1024];
        let _ = stream.read(&mut request_buf);

        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(response.as_bytes()).expect("write HTTP response");
    });

    let output = tachyon_bin()
        .args(["health", "--url", &format!("http://{addr}"), "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    handle.join().expect("mock server thread finished");

    let decoded: HealthResponse = serde_json::from_slice(&output).expect("valid HealthResponse JSON");
    assert_eq!(decoded.status, HealthStatus::Ok);
    assert_eq!(decoded, expected);
}

#[test]
fn logs_subcommand_forwards_step_failed_only_and_tail_query_params() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");

    let expected = JobLogsResponse {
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
    let body = serde_json::to_string(&expected).expect("serialize JobLogsResponse");

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept connection");
        let mut request_buf = [0_u8; 2048];
        let n = stream.read(&mut request_buf).expect("read request");
        let req_str = String::from_utf8_lossy(&request_buf[..n]).to_string();

        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(response.as_bytes()).expect("write HTTP response");
        req_str
    });

    let output = tachyon_bin()
        .args([
            "logs",
            "42",
            "--url",
            &format!("http://{addr}"),
            "--step",
            "2",
            "--failed-only",
            "--tail",
            "5",
            "--json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let raw_req = handle.join().expect("mock server thread finished");
    assert!(
        raw_req.starts_with("GET /api/v1/jobs/42/logs?step=2&failed_only=true&tail=5 HTTP/1.1"),
        "unexpected request line: {raw_req}"
    );

    let decoded: JobLogsResponse = serde_json::from_slice(&output).expect("valid JobLogsResponse JSON");
    assert_eq!(decoded, expected);
}
