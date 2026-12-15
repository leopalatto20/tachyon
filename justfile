set shell := ["bash", "-euo", "pipefail", "-c"]

# Deterministic full verification gate for humans and coding agents.
verify:
    ./scripts/verify.sh

fmt:
    cargo fmt --all

check:
    cargo check --workspace --all-targets

test:
    cargo test --workspace
