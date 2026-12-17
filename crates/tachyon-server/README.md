# `tachyon-server`

The core server and supervised daemon for **Tachyon**—a self-hosted, ephemeral GitHub Actions runner orchestrator built on [Laravel for Rust](https://laravel.com/rust) (`laravel-rust`).

See the [root README](../../README.md) for the full project overview, architecture diagram, CLI reference, and quick start.

## What `tachyon-server` Owns

- **Three Isolated HTTP Trust-Zone Surfaces (`src/http/surfaces.rs`):**
  - **Control Plane** (`127.0.0.1:8000`, loopback-only) — Admin REST API (`/api/v1/*`), resumable SSE log streaming, List-Watch blocking poll (`/api/v1/poll`), host telemetry/cordoning, and Inertia web UI guarded by fail-closed Tailscale Serve IAP (`Tailscale-User-Login`).
  - **Webhook Ingress** (`127.0.0.1:8001`) — `POST /webhooks/github` fast-ACK endpoint guarded by constant-time HMAC-SHA256 signature verification and strict body size limits.
  - **Container Ingress** (`172.17.0.1:8002`, fallback `127.0.0.1`) — Multiplexes `/v1/cache/health` (per-job signed `CacheJobToken`), capability-authenticated `/v1/cache/blobs/{entry_id}` transfers, and the explicit forward HTTPS `CONNECT` proxy.
- **Scoped HTTPS `CONNECT` Proxy & Local Root CA (`src/services/proxy/`):**
  - Persists an `APP_KEY`-encrypted local Root CA (`storage/app/proxy-ca`), mints leaf certificates on the fly, enforces SSRF egress ACLs (public routable IPs only), selectively intercepts allowlisted GitHub Actions hosts for L7 hooks, and blindly TCP-splices all other traffic.
- **Local NVMe `actions/cache` Server (`src/services/cache/`):**
  - Transparently intercepts `actions/cache` v2 Twirp and v1 REST requests over the Container Ingress proxy, stores blobs on local NVMe behind HMAC capability URLs, tracks hit/miss counters, and runs scheduled LRU eviction + orphan sweeps.
- **Live Step-Indexed Log Pipeline & SSE Hub (`src/services/logs/`):**
  - Projects runner wiretap step updates alongside demultiplexed Docker stdout/stderr, masks secrets, persists append-only `<job_id>.log` / `<job_id>.idx` files on NVMe with retention pruning, and serves snapshots + resumable SSE streams (`Last-Event-ID`).
- **Control-Plane Read-and-Act & Host Telemetry (`src/http/handlers/`, `src/services/host_telemetry.rs`):**
  - Keyset-paginated workflow runs, run lookup with failed-step excerpts, idempotent job cancel and workflow re-run, `sysinfo`-backed CPU/memory/disk/slot/cache metrics, and host `drain`/`resume` admission cordoning.
- **Supervised All-in-One Daemon (`src/services/daemon.rs`):**
  - Runs all three HTTP surfaces, the embedded database-backed queue worker pool, the minute-aligned scheduler, `OrphanReaper`, the periodic NVMe cache LRU evictor, and the periodic log retention pruner under a shared `CancellationToken` and `TaskTracker`.
  - Performs level-triggered boot crash reconciliation (`BootFencer`) and graceful `SIGTERM`/`SIGINT` draining.
- **GitHub App Broker (`src/services/github/`):**
  - Atomic pairing via GitHub App Manifest flow or manual setup, AAD-bound encrypted secret storage, live webhook-secret hot-reload, and single-use JIT runner token minting.
- **Ephemeral Docker Driver & Warm Caches (`src/services/docker/`):**
  - Bollard-powered container lifecycle with resource limits, proxy CA mount & `HTTPS_PROXY` injection, arch-scoped host warm NVMe cache bind mounts, and periodic orphan cleanup.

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
