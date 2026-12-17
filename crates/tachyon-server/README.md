# `tachyon-server`

The core server and supervised daemon for **Tachyon**—a self-hosted, ephemeral GitHub Actions runner orchestrator built on [Laravel for Rust](https://laravel.com/rust) (`laravel-rust`).

See the [root README](../../README.md) for the full project overview, architecture diagram, and quick start.

## What `tachyon-server` Owns

- **Three Isolated HTTP Trust-Zone Surfaces (`src/http/surfaces.rs`):**
  - **Control Plane** (`127.0.0.1:8000`, loopback-only) — Admin REST API (`/api/v1/*`) and Inertia web UI guarded by fail-closed Tailscale Serve IAP (`Tailscale-User-Login`).
  - **Webhook Ingress** (`127.0.0.1:8001`) — `POST /webhooks/github` fast-ACK endpoint guarded by constant-time HMAC-SHA256 signature verification and strict body size limits.
  - **Container Ingress** (`172.17.0.1:8002`, fallback `127.0.0.1`) — Ephemeral job-container endpoints (`/v1/cache/health`) guarded by per-job signed cache tokens.
- **Supervised All-in-One Daemon (`src/services/daemon.rs`):**
  - Runs all three HTTP surfaces, the embedded database-backed queue worker pool, the minute-aligned scheduler, and `OrphanReaper` under a shared `CancellationToken` and `TaskTracker`.
  - Performs level-triggered boot crash reconciliation (`BootFencer`) and graceful `SIGTERM`/`SIGINT` draining.
- **GitHub App Broker (`src/services/github/`):**
  - Atomic pairing via GitHub App Manifest flow or manual setup, AAD-bound encrypted secret storage, live webhook-secret hot-reload, and single-use JIT runner token minting.
- **Ephemeral Docker Driver & Warm Caches (`src/services/docker/`):**
  - Bollard-powered container lifecycle with resource limits, arch-scoped host warm NVMe cache bind mounts, and periodic orphan cleanup.

## Running Locally

```bash
# 1. Configure environment and generate APP_KEY
cp .env.example .env
cargo run -p tachyon-server -- key:generate

# 2. Apply SQLite (default) or Postgres migrations
cargo run -p tachyon-server -- migrate

# 3. Start the supervised daemon
cargo run -p tachyon-server -- serve
```

## Testing & Verification

From the repository root:

```bash
./scripts/verify.sh
```

Tests run hermetically against ephemeral loopback ports (`127.0.0.1:0`) and SQLite with zero external services required.

## License

Licensed under the [MIT License](LICENSE.md).
