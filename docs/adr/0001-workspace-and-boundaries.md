# ADR-0001: 3-Crate Cargo Workspace, Boundary Rules, and Harness Engineering

- **Status:** Accepted
- **Date:** 2026-12-15
- **Issue:** `LEO-46` (`[T-01] Cargo workspace & Laravel Rust server scaffold`)

## Context

Tachyon combines a full-stack web/API server (`tachyon-server`) with a standalone CLI (`tachyon-cli`, binary `tachyon`). Both need to agree on wire-level API contracts without coupling the CLI to the server's web framework, database drivers, or internal implementation.

Because future features will be implemented iteratively by both humans and coding agents, architectural boundaries must be **mechanically enforced** rather than relying solely on code review or prose conventions.

## Decision

### 1. Strict 3-Crate DAG

We organize the repository as a single Cargo workspace (`resolver = "3"`, Rust 2024 edition, MSRV `1.99`) with exactly three crates:

```text
tachyon-server ──▶ tachyon-shared ◀── tachyon-cli
```

| Crate | Role | Allowed Internal Deps | Forbidden Deps |
| --- | --- | --- | --- |
| `tachyon-shared` | Pure shared kernel of API & error DTOs | None | Web frameworks, DB drivers, async runtimes (`laravel-rust`, `axum`, `tokio`, `reqwest`, `rusqlite`, `tokio-postgres`, etc.) |
| `tachyon-server` | Laravel for Rust (`0.x`) web/API server (`[lib] name = "app"`) | `tachyon-shared` | `tachyon-cli` |
| `tachyon-cli` | Standalone CLI (`[[bin]] name = "tachyon"`) | `tachyon-shared` | `tachyon-server`, `laravel-rust` |

All dependency versions are pinned centrally in root `[workspace.dependencies]`, and all crates inherit `[lints] workspace = true`.

### 2. Convention Over Configuration & YAGNI

`tachyon-server` is scaffolded with `laravel new tachyon-server --rust` and follows native `laravel-rust` conventions:

- Keep `[lib] name = "app"` and the standard `src/app.rs`, `src/routes/`, `src/http/`, `src/models/`, `src/config/`, `database/migrations/`, and `resources/` layout.
- Use Laravel Rust's built-in subsystems (routing, encryption, storage, queues, scheduler, Inertia) directly.
- Do not introduce speculative repository traits, generic service layers, or additional workspace crates until a concrete requirement justifies them.

### 3. Mechanical Architectural Fitness Functions

Responsibility boundaries and reliability invariants are enforced automatically on every verification run:

- **Root `[workspace.lints]`** (`Cargo.toml`): forbids `unsafe_code`, denies `unused_must_use`, `clippy::all`, `clippy::unwrap_used`, `clippy::expect_used`, `clippy::panic`, `clippy::dbg_macro`, `clippy::todo`, `clippy::unimplemented`, `clippy::disallowed_methods`, and `clippy::disallowed_types`.
- **`clippy.toml`**: permits `.unwrap()`/`.expect()`/`panic!()` inside tests while globally banning `std::process::exit`, `std::env::set_var`, `std::env::remove_var`, `std::sync::Once`, and `std::collections::LinkedList`.
- **`deny.toml` (`cargo-deny`)**: enforces license policy, advisory checks, source restrictions, duplicate-version checks (`multiple-versions = "deny"`), and explicit crate bans (`tachyon-server` and `tachyon-cli` cannot be depended on by any crate; `laravel-rust` is restricted to `tachyon-server`).

### 4. Dual Black-Box Test Harness (Fresh-Checkout Safe)

`cargo test --workspace` must pass on a fresh checkout with zero external services running:

- **`tachyon-shared`**: pure unit tests verifying DTO wire format, round-trip serialization, and error display.
- **`tachyon-server`**:
  - Parallel-safe black-box HTTP harness (`tests/common/mod.rs` exposing `spawn_app()`) that boots an isolated `Application` on `127.0.0.1:0` (ephemeral port) and serves `application.into_router()` over real TCP for `reqwest` clients, shutting down cleanly on drop.
  - Native `#[laravel::test]` feature tests in `tests/api.rs` and `tests/welcome.rs`.
  - Test configuration in `src/testing.rs` defaults to SQLite (`database-sqlite` feature alongside `database-postgres`) with `.refresh_database()`, keeping tests parallel-safe and hermetic while preserving PostgreSQL support for production.
- **`tachyon-cli`**: black-box entrypoint tests using `assert_cmd` and `predicates` against the compiled `tachyon` binary.

### 5. Single Deterministic Verification Gate

`./scripts/verify.sh` (also exposed as `just verify`) runs the full verification pipeline in order:

1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo deny check`
4. `cargo test --workspace`

## Consequences

- **Positive:** Future coding agents get immediate, machine-checked feedback on formatting, panic-safety, dependency hygiene, and crate boundaries from a single command.
- **Positive:** Fresh checkouts pass `cargo check --workspace` and `cargo test --workspace` without needing local Postgres or Redis instances.
- **Trade-off:** Enabling `database-sqlite` alongside `database-postgres` adds `rusqlite`/`libsqlite3-sys` to the server's compile graph, which is an acceptable cost for hermetic zero-setup testing.
- **Trade-off:** Upstream transitive duplicates inside `laravel-rust 0.x` (if any) must be explicitly reviewed and documented in `deny.toml` `skip` entries rather than silently ignored.
