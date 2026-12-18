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
- `docs/adr/0002-golden-paths-and-pit-of-success.md` — Golden Paths for handlers, errors, pairing, typed IDs, write transactions, and mechanical fitness tests.

## Golden Paths (Mechanically Enforced)

1. **HTTP handlers & errors (`crates/tachyon-server/src/http/api.rs`):** Extract JSON bodies with `ApiJson<T>` or `OptionalApiJson<T>` (never raw `Bytes` + `serde_json::from_slice`). Return `Result<impl IntoResponse, DomainError>` where every HTTP error implements `IntoResponse` via `ApiError` (no `.status_and_payload()` helpers).
2. **GitHub App pairing (`crates/tachyon-server/src/services/github/broker.rs`):** Pair exclusively through `broker.begin_pairing().await` and `PairingSession::commit_credentials(...)` so locking, AAD-bound encryption, DB upsert, live webhook-secret hot-reload, and cache invalidation are atomic.
3. **Typed IDs & Parse, Don't Validate (`crates/tachyon-server/src/support/`):** Use `LocalInstallationId` vs. `GitHubInstallationId`, `GitHubAppId`, `GitHubRepoId`, `NonEmptyString`, `HttpUrl`, `RunnerLabels`, `ValidatedRsaPrivateKeyPem`, and `ConfiguredVia` enum instead of raw `i64`/`String` primitives.
4. **SQLite/Postgres write transactions (`crates/tachyon-server/src/support/db.rs`):** Use `write_transaction`, `write_transaction_with_attempts`, or `lock_repository_row` whenever a transaction reads before writing; never inline no-op `UPDATE`s in feature modules.
5. **CLI HTTP requests (`crates/tachyon-cli/src/lib.rs`):** Use a configured `reqwest::Client` with an explicit timeout (`reqwest::get` is disallowed by `clippy.toml`). Zero `#[allow(...)]` suppressions in production `src/`.

## Single Verification Command

Run this before finishing any change:

```sh
./scripts/verify.sh
```

(Or `just verify` if `just` is installed.) It runs `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo deny check`, and `cargo test --workspace`.

## Live End-to-End Verification

For any change that affects runtime or user-facing behavior (HTTP surfaces, routes, middleware, auth, CLI subcommands, migrations, startup bootstrap, or server config), **proactively load and run `.agents/skills/verify-tachyon/SKILL.md` before finishing—do not wait for the user to ask**:

1. Launch an isolated instance (`control-tachyon launch`) and verify health (`control-tachyon doctor`).
2. Drive every affected feature recipe listed in `.agents/skills/verify-tachyon/features/README.md` against the live instance and capture proof artifacts.
3. Run `control-tachyon cleanup` and confirm the proof artifacts survived teardown.
4. When adding or changing a user-facing surface, update the matching feature file in `.agents/skills/verify-tachyon/features/` (or run `.agents/skills/maintain-verification-skill/SKILL.md` for a full audit).

Pure documentation, comment, or formatting-only edits may skip the live pass and run `./scripts/verify.sh` alone.

## Non-Negotiable Rules

1. **Strict DAG:** `tachyon-server -> tachyon-shared <- tachyon-cli`. Never introduce `tachyon-cli -> tachyon-server` or pull web/DB/async crates into `tachyon-shared`.
2. **Pinned workspace deps & inherited lints:** Declare dependency versions once in root `Cargo.toml` under `[workspace.dependencies]` and inherit `[lints] workspace = true` in every crate.
3. **No panicking shortcuts in production code:** `.unwrap()`, `.expect()`, `panic!()`, `todo!()`, `unimplemented!()`, `dbg!()`, `std::process::exit`, and `std::env::set_var`/`remove_var` are denied by root lints and `clippy.toml`. (Tests may use `.unwrap()`/`.expect()`/`panic!()`.)
4. **Convention over configuration & YAGNI:** In `tachyon-server`, use Laravel Rust's native routing, encryption, storage, queues, scheduler, and Inertia primitives directly. Do not add speculative repository traits, generic service layers, or extra crates.
5. **Dual black-box testing:**
   - `tachyon-server`: parallel-safe ephemeral-port HTTP tests via `tests/common/mod.rs` (`spawn_app()`) plus native `#[laravel::test]` feature tests.
   - `tachyon-cli`: black-box binary tests via `assert_cmd` in `crates/tachyon-cli/tests/`.
   - `tachyon-shared`: pure unit tests for DTO serialization and invariants.
6. **Proactive live verification:** Passing `./scripts/verify.sh` alone is not enough for runtime or user-facing changes. Always run `.agents/skills/verify-tachyon/SKILL.md` on affected features without waiting to be prompted, and cite the live evidence (or any concrete unmet precondition) in your final response.
7. **Keep tracked skills:** Never delete `.agents/skills/` or `skills-lock.json` during branch or prototype cleanup unless explicitly asked.
