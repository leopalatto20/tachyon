#!/usr/bin/env bash
set -euo pipefail

tmpdir="$(mktemp -d)"
trap 'rm -rf "$tmpdir"' EXIT

# Run checks that do not contend on Cargo's target/ build lock concurrently with
# clippy and test so their latency is completely hidden behind compilation/testing.
(
    cargo fmt --all -- --check
) >"$tmpdir/fmt.log" 2>&1 &
pid_fmt=$!

(
    cli_tree="$(cargo tree -q -p tachyon-cli -e normal --prefix none)"
    if grep -Eq '^(tachyon-server|laravel-rust) ' <<<"$cli_tree"; then
        echo "ERROR: tachyon-cli must never depend on tachyon-server or laravel-rust" >&2
        exit 1
    fi
    shared_tree="$(cargo tree -q -p tachyon-shared -e normal --prefix none)"
    if grep -Eq '^(tachyon-server|tachyon-cli|laravel-rust|axum|tokio|reqwest|rusqlite|tokio-postgres) ' <<<"$shared_tree"; then
        echo "ERROR: tachyon-shared must remain a pure shared kernel with no web, DB, or async runtime deps" >&2
        exit 1
    fi
) >"$tmpdir/dag.log" 2>&1 &
pid_dag=$!

# Track failures across both foreground and background lanes without losing output.
failed=0

echo "==> [1/5] Running Clippy fitness checks (cargo clippy)"
if ! cargo clippy --workspace --all-targets -- -D warnings; then
    failed=1
fi

# Start cargo deny after clippy has populated Cargo's crate cache so --offline
# does not race cold downloads, while still hiding its latency behind cargo test.
(
    advisory_dir="${CARGO_HOME:-$HOME/.cargo}/advisory-dbs"
    if [[ -z "${CI:-}" && -z "${VERIFY_ONLINE:-}" ]] \
        && compgen -G "$advisory_dir/advisory-db-*" >/dev/null \
        && cargo metadata --offline --format-version 1 >/dev/null 2>&1; then
        cargo deny --offline check
    else
        cargo deny check
    fi
) >"$tmpdir/deny.log" 2>&1 &
pid_deny=$!

echo "==> [2/5] Running workspace tests (cargo test)"
if ! cargo test --workspace; then
    failed=1
fi

echo "==> [3/5] Checking formatting (cargo fmt)"
if ! wait "$pid_fmt"; then
    failed=1
fi
cat "$tmpdir/fmt.log"

echo "==> [4/5] Verifying strict workspace DAG boundaries (server -> shared <- cli)"
if ! wait "$pid_dag"; then
    failed=1
fi
cat "$tmpdir/dag.log"

echo "==> [5/5] Running dependency & license checks (cargo deny)"
if ! wait "$pid_deny"; then
    failed=1
fi
cat "$tmpdir/deny.log"

if [[ "$failed" -ne 0 ]]; then
    exit 1
fi

echo "All verification checks passed."
