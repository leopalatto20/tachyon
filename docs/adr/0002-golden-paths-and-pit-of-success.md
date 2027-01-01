# ADR-0002: Golden Paths, Pit of Success, and Mechanical Architectural Ratchets

- **Status:** Accepted
- **Date:** 2026-12-16
- **Related:** `ADR-0001` (`docs/adr/0001-workspace-and-boundaries.md`)

## Context

After landing the initial server surfaces, GitHub App credential broker, webhook ingestion, and repository control API, a preparatory refactoring audit identified recurring boilerplate, leaky call protocols, ambiguous primitive IDs, and framework workarounds that future coding agents could copy as precedent:

1. **Competing HTTP handler dialects:** Handlers manually extracted `axum::body::Bytes`, called `serde_json::from_slice`, and matched domain errors via per-error `.status_and_payload()` helpers (with `repositories.rs` introducing local `respond()`/`error_response()` wrappers).
2. **Leaky GitHub pairing protocol:** `GitHubCredentialBroker::pairing_lock()` leaked an internal `tokio::sync::Mutex`, forcing `actions/github_pairing.rs` to manually coordinate lock acquisition, AAD-bound encryption, singleton upsert, and live webhook-secret hot-reload. `FlightError` also duplicated `GitHubError` solely because `EnvelopeError`/`JwtError` did not derive `Clone`.
3. **Duplicated domain logic & stringly-typed state:** Runner label logic was split across `github_webhooks.rs` and `repositories.rs`; `GithubApp.configured_via` was stored as a raw `String` with a lossy fallback; local (`github_installations.id`) and external (`github_installations.github_installation_id`) `i64` IDs were interchangeable at call sites.
4. **Copyable workarounds ("broken windows"):** SQLite deferred-`BEGIN` no-op `UPDATE` workarounds appeared in feature modules, and `tachyon-cli` carried an obsolete `rustls` dependency with `#[allow(deprecated)] rustls::crypto::ring::default_provider().install_default()`.

## Decision

Establish a single **Golden Path** for every recurring pattern and ratchet each invariant mechanically:

### 1. HTTP API Golden Path (`src/http/api.rs`)
- Extract JSON request bodies exclusively via `ApiJson<T>` (accepts `application/json` and `application/merge-patch+json`) or `OptionalApiJson<T>` (empty/whitespace body defaults to `T::default()`).
- Map all domain and middleware HTTP errors via `IntoResponse` backed by `http::api::ApiError` (no `.status_and_payload()` methods or per-handler error wrappers).

### 2. Deep Broker Pairing Protocol (`src/services/github/broker.rs`)
- `pairing_lock`, `encrypt_private_key`, `encrypt_webhook_secret`, `reload_app_credentials`, and `client()` are private to `GitHubCredentialBroker`.
- Callers pair exclusively via `broker.begin_pairing().await -> PairingSession<'_>`, whose `commit_credentials(AppPairingCredentials, after_upsert)` atomically encrypts secrets with their bound AADs, runs the singleton DB upsert and callback in one transaction, hot-reloads `LiveWebhookSecret`, and invalidates cached tokens/listings.
- `GitHubError`, `EnvelopeError`, and `JwtError` derive `Clone`, eliminating `FlightError`.

### 3. Parse, Don't Validate & Typed IDs (`src/support/`)
- Distinct newtypes prevent ID confusion at compile time: `LocalInstallationId`, `GitHubInstallationId`, `GitHubAppId`, and `GitHubRepoId` (`src/support/ids.rs`).
- Parsed domain types replace repeated trim/non-empty/URL checks: `NonEmptyString`, `HttpUrl`, `trim_non_empty` (`src/support/types.rs`), `ValidatedRsaPrivateKeyPem` (`src/services/github/jwt.rs`), and `ConfiguredVia` (`src/models/github_app.rs`).
- All runner label canonicalization, matching, and repository label validation live in one module: `src/support/labels.rs` (`RunnerLabels`, `canonical_label`, `labels_satisfied`).

### 4. Audited Database & CLI Primitives
- Because `laravel-rust 0.3.0` opens SQLite transactions with deferred `BEGIN`, write-lock acquisition is hidden inside `src/support/db.rs` (`write_transaction`, `write_transaction_with_attempts`, `lock_repository_row`) and covered by a concurrent SQLite regression test. Feature modules never inline `UPDATE ... SET updated_at = updated_at`.
- `tachyon-cli` relies on `reqwest`'s native `rustls` provider via a configured `reqwest::Client` with explicit timeout (no direct `rustls` dependency, no `#[allow(deprecated)]`, no unbounded `reqwest::get`).

### 5. Mechanical Enforcement
- `clippy.toml`: bans `reqwest::get` alongside process-exit and env-mutation APIs.
- `crates/tachyon-server/tests/integration/architecture.rs` (run by `./scripts/verify.sh`): enforces zero `#[allow(...)]` in production `src/`, the `ApiJson` + `IntoResponse` handler Golden Path, confinement of SQLite write-lock SQL to `support/db.rs`, confinement of broker pairing internals to `broker.rs`, confinement of label logic to `support/labels.rs`, and zero manual `install_default()` calls.

## Consequences

- **Positive:** Future agents have one unambiguous, compiler-verified pattern for handlers, errors, pairing, typed IDs, labels, and write transactions.
- **Positive:** Regressions fail fast during `cargo clippy` or `cargo test --workspace` inside `./scripts/verify.sh`.
- **Trade-off:** Internal Rust call sites passing installation/repo IDs wrap values in `GitHubInstallationId` / `LocalInstallationId` / `GitHubRepoId`, trading minor verbosity for compile-time safety.
