#!/usr/bin/env bash
set -euo pipefail

echo "==> [1/5] Checking formatting (cargo fmt)"
cargo fmt --all -- --check

echo "==> [2/5] Running Clippy fitness checks (cargo clippy)"
cargo clippy --workspace --all-targets -- -D warnings

echo "==> [3/5] Verifying strict workspace DAG boundaries (server -> shared <- cli)"
if cargo tree -p tachyon-cli -e normal --prefix none | grep -Eq '^(tachyon-server|laravel-rust) '; then
    echo "ERROR: tachyon-cli must never depend on tachyon-server or laravel-rust" >&2
    exit 1
fi
if cargo tree -p tachyon-shared -e normal --prefix none | grep -Eq '^(tachyon-server|tachyon-cli|laravel-rust|axum|tokio|reqwest|rusqlite|tokio-postgres) '; then
    echo "ERROR: tachyon-shared must remain a pure shared kernel with no web, DB, or async runtime deps" >&2
    exit 1
fi

echo "==> [4/5] Running dependency & license checks (cargo deny)"
cargo deny check

echo "==> [5/5] Running workspace tests (cargo test)"
cargo test --workspace

echo "All verification checks passed."
