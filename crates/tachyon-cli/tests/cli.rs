use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use assert_cmd::Command;
use predicates::prelude::*;
use tachyon_shared::{HealthResponse, HealthStatus};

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
