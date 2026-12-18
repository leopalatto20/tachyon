#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use assert_cmd::Command;
use tachyon_shared::doctor::{DiagnosticCode, DiagnosticSeverity, DoctorReport, FixApplicability, LabelSource};
use tachyon_shared::{
    HostCacheRatio, HostNodeResponse, HostSaturation, HostStatusResponse, HostUtilization, NodeStatus,
};

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

fn tachyon_bin() -> Command {
    Command::new(assert_cmd::cargo::cargo_bin!("tachyon"))
}

fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/doctor")
        .join(name)
}

struct TempRepo {
    path: PathBuf,
    xdg_dir: PathBuf,
}

impl TempRepo {
    fn new(prefix: &str) -> Self {
        let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!("tachyon-doctor-{prefix}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let path = base.join("repo");
        let xdg_dir = base.join("xdg");
        fs::create_dir_all(path.join(".github/workflows")).expect("create workflows dir");
        fs::create_dir_all(&xdg_dir).expect("create xdg dir");
        Self { path, xdg_dir }
    }

    fn write_workflow(&self, filename: &str, contents: &str) -> PathBuf {
        let target = self.path.join(".github/workflows").join(filename);
        fs::write(&target, contents).expect("write workflow");
        target
    }

    fn cmd(&self) -> Command {
        let mut cmd = tachyon_bin();
        cmd.env_remove("TACHYON_HOST")
            .env("XDG_CONFIG_HOME", &self.xdg_dir)
            .env("HOME", &self.xdg_dir);
        cmd
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }
}

fn run_doctor_json(repo: &TempRepo, extra_args: &[&str]) -> DoctorReport {
    let output = repo
        .cmd()
        .arg("--json")
        .arg("repo")
        .arg("doctor")
        .arg("--path")
        .arg(&repo.path)
        .args(extra_args)
        .output()
        .expect("run tachyon repo doctor");

    assert!(
        output.status.success(),
        "expected exit 0, got {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "expected empty stderr, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    serde_json::from_slice(&output.stdout).expect("parse DoctorReport JSON")
}

fn spawn_host_status_server(node_os: &str, node_labels: Vec<String>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let base_url = format!("http://{addr}");

    let status = HostStatusResponse {
        node: HostNodeResponse {
            id: 1,
            node_key: "local".to_owned(),
            name: "test-node".to_owned(),
            hostname: "test-node.local".to_owned(),
            status: NodeStatus::Online,
            os: node_os.to_owned(),
            arch: "aarch64".to_owned(),
            cpu_cores: 8,
            total_memory_bytes: 16_000_000_000,
            max_slots: 4,
            labels: node_labels,
            last_heartbeat_at: None,
        },
        utilization: HostUtilization {
            cpu_percent: 10.0,
            memory_percent: 25.0,
            memory_used_bytes: 4_000_000_000,
            memory_total_bytes: 16_000_000_000,
            disk_percent: 20.0,
            disk_used_bytes: 20_000_000_000,
            disk_total_bytes: 100_000_000_000,
            slots_busy: 0,
            slots_total: 4,
            slot_percent: 0.0,
        },
        saturation: HostSaturation::default(),
        cache: HostCacheRatio {
            hits: 0,
            misses: 0,
            hit_ratio: None,
        },
        slots: Vec::new(),
    };
    let body = serde_json::to_vec(&status).expect("serialize host status");

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(resp.as_bytes()).expect("write header");
        stream.write_all(&body).expect("write body");
    });

    (base_url, handle)
}

#[test]
fn golden_single_job_dry_run_fix_and_idempotency() {
    let fdir = fixture_dir("single_job");
    let input = fs::read_to_string(fdir.join("input.yml")).expect("read input");
    let expected = fs::read_to_string(fdir.join("expected.yml")).expect("read expected");
    let expected_diff = fs::read_to_string(fdir.join("expected.diff")).expect("read expected diff");

    let repo = TempRepo::new("single-job");
    let workflow_path = repo.write_workflow("ci.yml", &input);

    // 1. Offline dry-run preview (read-only)
    let dry = run_doctor_json(&repo, &[]);
    assert!(!dry.fix_applied);
    assert_eq!(dry.label_source, LabelSource::OfflineFallback);
    assert_eq!(dry.target_labels, vec!["self-hosted", "tachyon"]);
    assert_eq!(dry.target_os.as_deref(), Some("linux"));
    assert_eq!(dry.summary.files_scanned, 1);
    assert_eq!(dry.summary.jobs_inspected, 1);
    assert_eq!(dry.summary.jobs_already_compatible, 0);
    assert_eq!(dry.summary.safe_fixes, 1);
    assert_eq!(dry.summary.warnings, 0);
    assert_eq!(dry.summary.errors, 0);
    assert_eq!(dry.summary.files_modified, 0);

    assert_eq!(dry.diagnostics.len(), 1);
    let diag = &dry.diagnostics[0];
    assert_eq!(diag.file, ".github/workflows/ci.yml");
    assert_eq!(diag.job_id.as_deref(), Some("build"));
    assert_eq!(diag.code, DiagnosticCode::GithubHostedRunner);
    assert_eq!(diag.severity, DiagnosticSeverity::Warning);
    assert_eq!(diag.applicability, FixApplicability::Safe);
    assert_eq!(diag.current_runs_on.as_deref(), Some("ubuntu-latest"));
    let span = diag.span.expect("span");
    assert_eq!(span.start_line, 9);
    assert_eq!(span.start_column, 14);
    assert_eq!(&input[span.start_byte..span.end_byte], "ubuntu-latest");

    assert_eq!(dry.diffs.len(), 1);
    assert!(!dry.diffs[0].applied);
    assert_eq!(dry.diffs[0].diff, expected_diff);

    // Dry-run must NOT modify file on disk.
    assert_eq!(fs::read_to_string(&workflow_path).unwrap(), input);

    // Human dry-run preview contains unified diff and no ANSI codes when piped.
    let human_out = repo
        .cmd()
        .args(["repo", "doctor", "--path"])
        .arg(&repo.path)
        .output()
        .expect("human dry-run");
    assert!(human_out.status.success());
    let human_stdout = String::from_utf8(human_out.stdout).expect("utf8");
    assert!(!human_stdout.contains('\x1b'));
    assert!(human_stdout.contains(&expected_diff));
    assert!(human_stdout.contains("Summary (dry-run):"));

    // 2. Apply atomic --fix
    let fixed = run_doctor_json(&repo, &["--fix"]);
    assert!(fixed.fix_applied);
    assert_eq!(fixed.summary.files_modified, 1);
    assert_eq!(fixed.summary.safe_fixes, 1);
    assert_eq!(fixed.diffs.len(), 1);
    assert!(fixed.diffs[0].applied);
    assert_eq!(fixed.diffs[0].diff, expected_diff);

    // Disk contents match golden expected.yml byte-for-byte (comments + embedded script preserved).
    assert_eq!(fs::read_to_string(&workflow_path).unwrap(), expected);

    // 3. Second-pass idempotency (strict fixed-point)
    let second = run_doctor_json(&repo, &["--fix"]);
    assert!(second.fix_applied);
    assert_eq!(second.summary.files_scanned, 1);
    assert_eq!(second.summary.jobs_inspected, 1);
    assert_eq!(second.summary.jobs_already_compatible, 1);
    assert_eq!(second.summary.safe_fixes, 0);
    assert_eq!(second.summary.warnings, 0);
    assert_eq!(second.summary.errors, 0);
    assert_eq!(second.summary.files_modified, 0);
    assert!(second.diagnostics.is_empty());
    assert!(second.diffs.is_empty());
    assert_eq!(fs::read_to_string(&workflow_path).unwrap(), expected);
}

#[test]
fn golden_multi_job_flow_block_quoting_and_reusable_preservation() {
    let fdir = fixture_dir("multi_job_styles");
    let input = fs::read_to_string(fdir.join("input.yml")).expect("read input");
    let expected = fs::read_to_string(fdir.join("expected.yml")).expect("read expected");
    let expected_diff = fs::read_to_string(fdir.join("expected.diff")).expect("read expected diff");

    let repo = TempRepo::new("multi-job");
    let workflow_path = repo.write_workflow("ci.yml", &input);

    let dry = run_doctor_json(&repo, &[]);
    assert_eq!(dry.summary.jobs_inspected, 4);
    assert_eq!(dry.summary.jobs_already_compatible, 1);
    assert_eq!(dry.summary.safe_fixes, 3);
    assert_eq!(dry.summary.warnings, 0);
    assert_eq!(dry.summary.errors, 0);
    assert_eq!(dry.diffs.len(), 1);
    assert_eq!(dry.diffs[0].diff, expected_diff);

    let fixed = run_doctor_json(&repo, &["--fix"]);
    assert_eq!(fixed.summary.files_modified, 1);
    assert_eq!(fs::read_to_string(&workflow_path).unwrap(), expected);

    // Second pass is strictly idempotent.
    let second = run_doctor_json(&repo, &["--fix"]);
    assert_eq!(second.summary.jobs_inspected, 4);
    assert_eq!(second.summary.jobs_already_compatible, 4);
    assert_eq!(second.summary.safe_fixes, 0);
    assert_eq!(second.summary.files_modified, 0);
    assert!(second.diagnostics.is_empty());
    assert!(second.diffs.is_empty());
}

#[test]
fn golden_mixed_warnings_only_rewrites_safe_job() {
    let fdir = fixture_dir("mixed_warnings");
    let input = fs::read_to_string(fdir.join("input.yml")).expect("read input");
    let expected = fs::read_to_string(fdir.join("expected.yml")).expect("read expected");
    let expected_diff = fs::read_to_string(fdir.join("expected.diff")).expect("read expected diff");

    let repo = TempRepo::new("mixed-warnings");
    let workflow_path = repo.write_workflow("ci.yml", &input);

    let dry = run_doctor_json(&repo, &[]);
    assert_eq!(dry.summary.jobs_inspected, 7);
    assert_eq!(dry.summary.jobs_already_compatible, 0);
    assert_eq!(dry.summary.safe_fixes, 1);
    assert_eq!(dry.summary.warnings, 6);
    assert_eq!(dry.summary.errors, 0);

    let codes: Vec<(Option<&str>, DiagnosticCode, FixApplicability)> = dry
        .diagnostics
        .iter()
        .map(|d| (d.job_id.as_deref(), d.code, d.applicability))
        .collect();

    assert_eq!(
        codes,
        vec![
            (
                Some("linux_safe"),
                DiagnosticCode::GithubHostedRunner,
                FixApplicability::Safe
            ),
            (
                Some("matrix_dynamic"),
                DiagnosticCode::DynamicRunsOn,
                FixApplicability::WarningOnly
            ),
            (
                Some("macos_incompatible"),
                DiagnosticCode::IncompatibleRunnerOs,
                FixApplicability::WarningOnly
            ),
            (
                Some("windows_incompatible"),
                DiagnosticCode::IncompatibleRunnerOs,
                FixApplicability::WarningOnly
            ),
            (
                Some("object_selector"),
                DiagnosticCode::ObjectRunsOn,
                FixApplicability::WarningOnly
            ),
            (
                Some("alias_selector"),
                DiagnosticCode::AliasRunsOn,
                FixApplicability::WarningOnly
            ),
            (
                Some("custom_gpu"),
                DiagnosticCode::UnsatisfiedCustomLabels,
                FixApplicability::WarningOnly
            ),
        ]
    );

    // Apply --fix: only `linux_safe` is rewritten; all 6 WarningOnly jobs remain untouched.
    let fixed = run_doctor_json(&repo, &["--fix"]);
    assert_eq!(fixed.summary.files_modified, 1);
    assert_eq!(fixed.diffs[0].diff, expected_diff);
    assert_eq!(fs::read_to_string(&workflow_path).unwrap(), expected);

    // Second pass: 0 safe fixes, 0 files modified, same 6 warnings remain.
    let second = run_doctor_json(&repo, &["--fix"]);
    assert_eq!(second.summary.jobs_already_compatible, 1);
    assert_eq!(second.summary.safe_fixes, 0);
    assert_eq!(second.summary.warnings, 6);
    assert_eq!(second.summary.files_modified, 0);
    assert!(second.diffs.is_empty());
    assert_eq!(fs::read_to_string(&workflow_path).unwrap(), expected);
}

#[test]
fn golden_reusable_only_is_clean_noop() {
    let input = fs::read_to_string(fixture_dir("reusable_only").join("input.yml")).expect("read input");
    let repo = TempRepo::new("reusable-only");
    let workflow_path = repo.write_workflow("deploy.yaml", &input);

    let report = run_doctor_json(&repo, &["--fix"]);
    assert_eq!(report.summary.files_scanned, 1);
    assert_eq!(report.summary.jobs_inspected, 0);
    assert_eq!(report.summary.safe_fixes, 0);
    assert_eq!(report.summary.warnings, 0);
    assert_eq!(report.summary.errors, 0);
    assert_eq!(report.summary.files_modified, 0);
    assert!(report.diagnostics.is_empty());
    assert!(report.diffs.is_empty());
    assert_eq!(fs::read_to_string(&workflow_path).unwrap(), input);
}

#[test]
fn golden_malformed_yaml_emits_error_and_leaves_file_untouched() {
    let input = fs::read_to_string(fixture_dir("malformed_yaml").join("input.yml")).expect("read input");
    let repo = TempRepo::new("malformed");
    let workflow_path = repo.write_workflow("broken.yml", &input);

    let report = run_doctor_json(&repo, &["--fix"]);
    assert_eq!(report.summary.files_scanned, 1);
    assert_eq!(report.summary.jobs_inspected, 0);
    assert_eq!(report.summary.safe_fixes, 0);
    assert_eq!(report.summary.errors, 1);
    assert_eq!(report.summary.files_modified, 0);
    assert!(report.diffs.is_empty());

    assert_eq!(report.diagnostics.len(), 1);
    let diag = &report.diagnostics[0];
    assert_eq!(diag.code, DiagnosticCode::MalformedYaml);
    assert_eq!(diag.severity, DiagnosticSeverity::Error);
    assert_eq!(diag.applicability, FixApplicability::WarningOnly);
    assert!(diag.span.is_some());
    assert_eq!(fs::read_to_string(&workflow_path).unwrap(), input);
}

#[test]
fn preserves_crlf_line_endings_across_block_and_scalar_fixes() {
    let input = "name: WinCRLF\r\non: push\r\njobs:\r\n  a:\r\n    runs-on: ubuntu-latest # crlf\r\n    steps:\r\n      - run: echo a\r\n  b:\r\n    runs-on:\r\n      - ubuntu-24.04\r\n    steps:\r\n      - run: echo b\r\n";
    let expected = "name: WinCRLF\r\non: push\r\njobs:\r\n  a:\r\n    runs-on: [self-hosted, tachyon] # crlf\r\n    steps:\r\n      - run: echo a\r\n  b:\r\n    runs-on:\r\n      - self-hosted\r\n      - tachyon\r\n    steps:\r\n      - run: echo b\r\n";

    let repo = TempRepo::new("crlf");
    let workflow_path = repo.write_workflow("crlf.yml", input);

    let fixed = run_doctor_json(&repo, &["--fix"]);
    assert_eq!(fixed.summary.safe_fixes, 2);
    assert_eq!(fixed.summary.files_modified, 1);
    assert_eq!(fs::read_to_string(&workflow_path).unwrap(), expected);
}

#[test]
fn capability_resolution_prefers_cli_labels_then_host_status_then_offline_fallback() {
    let workflow = "\
name: CrossOS
on: push
jobs:
  mac:
    runs-on: macos-15
    steps:
      - run: swift test
  linux:
    runs-on: ubuntu-latest
    steps:
      - run: cargo test
";
    let repo = TempRepo::new("cap-resolution");
    repo.write_workflow("ci.yml", workflow);

    // 1. Live GET /api/v1/host/status (macOS node) -> macos-15 is Safe, ubuntu-latest is IncompatibleRunnerOs.
    let (host_url, handle) = spawn_host_status_server(
        "macos",
        vec![
            "self-hosted".to_owned(),
            "tachyon".to_owned(),
            "macos".to_owned(),
            "arm64".to_owned(),
        ],
    );
    let live = run_doctor_json(&repo, &["--host", &host_url]);
    handle.join().expect("server thread");

    assert_eq!(live.label_source, LabelSource::HostStatus);
    assert_eq!(live.target_labels, vec!["self-hosted", "tachyon", "macos", "arm64"]);
    assert_eq!(live.target_os.as_deref(), Some("macos"));
    assert_eq!(live.summary.safe_fixes, 1);
    assert_eq!(live.summary.warnings, 1);
    assert_eq!(live.diagnostics[0].job_id.as_deref(), Some("mac"));
    assert_eq!(live.diagnostics[0].applicability, FixApplicability::Safe);
    assert_eq!(live.diagnostics[1].job_id.as_deref(), Some("linux"));
    assert_eq!(live.diagnostics[1].code, DiagnosticCode::IncompatibleRunnerOs);

    // 2. --labels CLI override takes precedence even when --host points to an unreachable server.
    let cli_override = run_doctor_json(
        &repo,
        &["--host", "http://127.0.0.1:1", "--labels", "self-hosted,tachyon,linux"],
    );
    assert_eq!(cli_override.label_source, LabelSource::CliFlag);
    assert_eq!(cli_override.target_labels, vec!["self-hosted", "tachyon", "linux"]);
    assert_eq!(cli_override.target_os.as_deref(), Some("linux"));
    assert_eq!(cli_override.diagnostics[0].code, DiagnosticCode::IncompatibleRunnerOs);
    assert_eq!(cli_override.diagnostics[1].applicability, FixApplicability::Safe);

    // 3. Unreachable host without --labels gracefully falls back to offline fallback.
    let fallback = run_doctor_json(&repo, &["--host", "http://127.0.0.1:1"]);
    assert_eq!(fallback.label_source, LabelSource::OfflineFallback);
    assert_eq!(fallback.target_labels, vec!["self-hosted", "tachyon"]);
    assert_eq!(fallback.target_os.as_deref(), Some("linux"));
}
