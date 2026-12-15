# Tachyon Workspace Guide

Tachyon is a 3-crate Rust workspace built around a strict dependency DAG and mechanical architectural fitness functions.

## Workspace Map

```text
tachyon-server  ──▶  tachyon-shared  ◀──  tachyon-cli (bin: `tachyon`)
```

- `crates/tachyon-shared` — Minimal **shared kernel** of pure API and error DTOs (`serde`, `thiserror` only). No web, DB, or async runtime dependencies.
- `crates/tachyon-server` — Full-stack **Laravel for Rust** (`laravel-rust 0.x`) server. Follow its native conventions (see `crates/tachyon-server/AGENTS.md` and `crates/tachyon-server/.agents/skills/`).
- `crates/tachyon-cli` — CLI binary (`tachyon`) that talks to the server over HTTP using `tachyon-shared` DTOs. **Never** depends on `tachyon-server`.
- `docs/adr/0001-workspace-and-boundaries.md` — Architectural Decision Record detailing crate boundaries, conventions, and fitness functions.

## Single Verification Command

Run this before finishing any change:

```sh
./scripts/verify.sh
```

(Or `just verify` if `just` is installed.) It runs `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo deny check`, and `cargo test --workspace`.

## Non-Negotiable Rules

1. **Strict DAG:** `tachyon-server -> tachyon-shared <- tachyon-cli`. Never introduce `tachyon-cli -> tachyon-server` or pull web/DB/async crates into `tachyon-shared`.
2. **Pinned workspace deps & inherited lints:** Declare dependency versions once in root `Cargo.toml` under `[workspace.dependencies]` and inherit `[lints] workspace = true` in every crate.
3. **No panicking shortcuts in production code:** `.unwrap()`, `.expect()`, `panic!()`, `todo!()`, `unimplemented!()`, `dbg!()`, `std::process::exit`, and `std::env::set_var`/`remove_var` are denied by root lints and `clippy.toml`. (Tests may use `.unwrap()`/`.expect()`/`panic!()`.)
4. **Convention over configuration & YAGNI:** In `tachyon-server`, use Laravel Rust's native routing, encryption, storage, queues, scheduler, and Inertia primitives directly. Do not add speculative repository traits, generic service layers, or extra crates.
5. **Dual black-box testing:**
   - `tachyon-server`: parallel-safe ephemeral-port HTTP tests via `tests/common/mod.rs` (`spawn_app()`) plus native `#[laravel::test]` feature tests.
   - `tachyon-cli`: black-box binary tests via `assert_cmd` in `crates/tachyon-cli/tests/`.
   - `tachyon-shared`: pure unit tests for DTO serialization and invariants.
