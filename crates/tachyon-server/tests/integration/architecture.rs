//! Mechanical architectural fitness functions enforcing Tachyon's Golden Paths.
//!
//! Runs automatically under `cargo test --workspace` and `./scripts/verify.sh` so eliminated
//! anti-patterns and broken windows cannot silently return in future PRs.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn collect_rs_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return files;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(collect_rs_files(&path));
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            files.push(path);
        }
    }
    files.sort();
    files
}

fn production_source_files() -> Vec<PathBuf> {
    let root = workspace_root();
    ["tachyon-shared", "tachyon-server", "tachyon-cli"]
        .into_iter()
        .flat_map(|crate_name| collect_rs_files(&root.join("crates").join(crate_name).join("src")))
        .collect()
}

fn rel_path(path: &Path) -> String {
    let root = workspace_root();
    path.strip_prefix(&root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[test]
fn production_code_has_zero_lint_suppressions() {
    let mut violations = Vec::new();
    for path in production_source_files() {
        let contents = fs::read_to_string(&path).expect("read source");
        for (idx, line) in contents.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("#[allow(") || trimmed.starts_with("#![allow(") {
                violations.push(format!("{}:{}: {trimmed}", rel_path(&path), idx + 1));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Production code must not contain `#[allow(...)]` suppressions:\n{}",
        violations.join("\n")
    );
}

#[test]
fn http_handlers_follow_api_json_and_into_response_golden_path() {
    let handlers_dir = workspace_root().join("crates/tachyon-server/src/http/handlers");
    let forbidden = [
        (
            "axum::body::Bytes",
            "use `ApiJson<T>` or `OptionalApiJson<T>` instead of raw `Bytes`",
        ),
        (
            "serde_json::from_slice",
            "use `ApiJson<T>` or `OptionalApiJson<T>` instead of manual JSON parsing",
        ),
        (
            "status_and_payload",
            "return `Result<..., DomainError>` via `IntoResponse`",
        ),
    ];

    let mut violations = Vec::new();
    for path in collect_rs_files(&handlers_dir) {
        let contents = fs::read_to_string(&path).expect("read handler");
        for (pattern, guidance) in forbidden {
            if contents.contains(pattern) {
                violations.push(format!("{} contains `{pattern}` ({guidance})", rel_path(&path)));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "HTTP handlers must follow the ApiJson + IntoResponse Golden Path:\n{}",
        violations.join("\n")
    );
}

#[test]
fn single_error_to_http_dialect_across_server() {
    let server_src = workspace_root().join("crates/tachyon-server/src");
    let mut violations = Vec::new();
    for path in collect_rs_files(&server_src) {
        let contents = fs::read_to_string(&path).expect("read server source");
        if contents.contains("status_and_payload(") {
            violations.push(rel_path(&path));
        }
    }
    assert!(
        violations.is_empty(),
        "HTTP errors must implement `IntoResponse` via `http::api::ApiError`, not `status_and_payload()`:\n{}",
        violations.join("\n")
    );
}

#[test]
fn sqlite_write_lock_workaround_is_confined_to_support_db() {
    let server_src = workspace_root().join("crates/tachyon-server/src");
    let mut violations = Vec::new();
    for path in collect_rs_files(&server_src) {
        let relative = rel_path(&path);
        if relative == "crates/tachyon-server/src/support/db.rs" {
            continue;
        }
        let contents = fs::read_to_string(&path).expect("read server source");
        if contents.contains("updated_at = updated_at") {
            violations.push(relative);
        }
    }
    assert!(
        violations.is_empty(),
        "SQLite write-lock acquisition must only live in `support/db.rs` (use `write_transaction` / `lock_repository_row`):\n{}",
        violations.join("\n")
    );
}

#[test]
fn github_broker_pairing_internals_are_not_leaked() {
    let server_src = workspace_root().join("crates/tachyon-server/src");
    let forbidden = [
        "pairing_lock",
        "encrypt_private_key",
        "encrypt_webhook_secret",
        "reload_app_credentials",
    ];
    let mut violations = Vec::new();
    for path in collect_rs_files(&server_src) {
        let relative = rel_path(&path);
        if relative == "crates/tachyon-server/src/services/github/broker.rs" {
            continue;
        }
        let contents = fs::read_to_string(&path).expect("read server source");
        for pattern in forbidden {
            if contents.contains(pattern) {
                violations.push(format!("{relative} references `{pattern}`"));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "GitHub pairing lock/encryption/reload choreography must stay inside `services/github/broker.rs` via `PairingSession`:\n{}",
        violations.join("\n")
    );
}

#[test]
fn runner_label_domain_logic_lives_only_in_support_labels() {
    let server_src = workspace_root().join("crates/tachyon-server/src");
    let mut violations = Vec::new();
    for path in collect_rs_files(&server_src) {
        let relative = rel_path(&path);
        if relative == "crates/tachyon-server/src/support/labels.rs" {
            continue;
        }
        let contents = fs::read_to_string(&path).expect("read server source");
        if contents.contains("fn canonical_label(") || contents.contains("fn normalize_labels(") {
            violations.push(relative);
        }
    }
    assert!(
        violations.is_empty(),
        "Runner label canonicalization and validation must live only in `support/labels.rs`:\n{}",
        violations.join("\n")
    );
}

#[test]
fn production_code_never_manually_installs_rustls_crypto_provider() {
    let mut violations = Vec::new();
    for path in production_source_files() {
        let contents = fs::read_to_string(&path).expect("read source");
        if contents.contains("install_default()") {
            violations.push(rel_path(&path));
        }
    }
    assert!(
        violations.is_empty(),
        "Production code must not manually call `rustls::crypto::...::install_default()`:\n{}",
        violations.join("\n")
    );
}

#[test]
fn integration_tests_use_testing_configure_for_isolated_storage() {
    let server_tests = workspace_root().join("crates/tachyon-server/tests");
    let mut violations = Vec::new();
    for path in collect_rs_files(&server_tests) {
        let relative = rel_path(&path);
        if relative == "crates/tachyon-server/tests/integration/architecture.rs" {
            continue;
        }
        let contents = fs::read_to_string(&path).expect("read test source");
        if contents.contains("app::configure(") {
            violations.push(relative);
        }
    }
    assert!(
        violations.is_empty(),
        "Integration tests must use `app::testing::configure()` or `app::testing::configure_without_refresh()` so `TACHYON_PROXY_CA_DIR` and other test defaults never collide with local `storage/app/`:\n{}",
        violations.join("\n")
    );
}
