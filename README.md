<div align="center">
  <img src="assets/icon.svg" width="96" height="96" alt="Tachyon logo" />

  <h1>Tachyon</h1>

  <p>
    <strong>Faster-than-light self-hosted GitHub Actions runners in a single Rust binary.</strong>
  </p>

  <p>
    Ephemeral, JIT-provisioned Docker runner containers with persistent arch-scoped NVMe warm caches,
    three isolated HTTP trust zones, and automatic crash recovery.
  </p>

  <p>
    <img src="https://img.shields.io/badge/Rust-2024%20(MSRV%201.99)-orange?logo=rust" alt="Rust 2024" />
    <img src="https://img.shields.io/badge/unsafe__code-forbid-brightgreen" alt="Zero unsafe code" />
    <img src="https://img.shields.io/badge/License-MIT-blue" alt="MIT License" />
  </p>

  <p>
    <a href="#why-tachyon">Why Tachyon</a> ·
    <a href="#highlights">Highlights</a> ·
    <a href="#architecture">Architecture</a> ·
    <a href="#quick-start">Quick Start</a> ·
    <a href="#cli--api">CLI &amp; API</a> ·
    <a href="#configuration">Configuration</a> ·
    <a href="#development">Development</a>
  </p>
</div>

---

## Why Tachyon?

GitHub-hosted runners are convenient, but they are slow to cold-start, expensive at scale, and throw away local build state between runs. Traditional self-hosted runners solve the cost problem, but introduce a worse one: **long-lived, stateful machines** that leak files, credentials, and environment drift from one workflow job to the next.

**Tachyon** gives you the best of both worlds on your own hardware:

- **Zero-state isolation per job:** Every `workflow_job` runs in a brand-new, non-root, ephemeral Docker container provisioned with a single-use GitHub Actions JIT runner token, then immediately destroyed on completion.
- **Warm local NVMe speed:** Architecture-scoped host caches (`cargo`, `sccache`, `pnpm`, `npm`, `uv`, `composer`, `gomod`, and `/opt/hostedtoolcache`) are bind-mounted into each container so incremental builds stay blazing fast without persisting job state.
- **Security by network topology:** Control plane administration, GitHub webhook ingestion, and container-to-host cache traffic are separated onto **three non-overlapping HTTP listeners** with independent authentication models.
- **Single-binary simplicity:** One supervised daemon (`tachyon-server serve`) owns all three HTTP surfaces, the embedded queue worker pool, the scheduler, and the orphan container reaper—backed by SQLite (WAL mode) by default or PostgreSQL.

---

## Highlights

- **Ephemeral JIT Runner Containers** — Built on a digest-pinned Ubuntu 24.04 LTS OCI image (`linux/amd64` & `linux/arm64`) shipping stock `actions/runner`, `tini`, static `docker` CLI, `gh`, and `sccache`—all SHA-256 verified and running as non-root UID `1001`.
- **Persistent Warm Build Caches** — Built-in `<os>-<arch>` host cache directories mounted automatically into every runner container:
  - `/opt/hostedtoolcache` (Actions toolcache)
  - `~/.cargo` & `~/.cache/sccache` (Rust / C / C++)
  - `~/.cache/pnpm` & `~/.npm` (Node.js)
  - `~/.cache/uv` (Python)
  - `~/.cache/composer` (PHP)
  - `~/go/pkg/mod` (Go)
- **Three Isolated HTTP Trust Zones** — Separate Axum routers and TCP listeners for Control Plane (loopback-only behind Tailscale Serve IAP), Webhook Ingress (`POST /webhooks/github` only, constant-time HMAC-SHA256), and Container Ingress (Docker bridge `172.17.0.1`, per-job signed tokens).
- **One-Click GitHub App Pairing** — Pair via the GitHub App Manifest flow or manual credentials. Private keys and webhook secrets are encrypted at rest with AAD binding and hot-reloaded live without restarting the server.
- **Per-Repository Admission Controls** — Register repositories, configure runner labels and `max_concurrency`, and `pause` or `resume` job admission per repo.
- **Crash-Resilient Supervised Daemon** — `BootFencer` and `OrphanReaper` perform level-triggered crash reconciliation on startup and periodic sweeps to clean up abandoned containers, reset stale runner slots, and settle orphaned jobs. `SIGTERM`/`SIGINT` triggers graceful draining within a configurable shutdown budget.
- **Mechanically Enforced Rust Engineering** — `unsafe_code = "forbid"`, zero `.unwrap()`/`.expect()`/`panic!()` in production code, strict 3-crate dependency DAG, and a single deterministic verification gate (`./scripts/verify.sh`).

---

## Architecture

```mermaid
flowchart LR
  Operator["Operator / CLI"] -->|"Tailscale Serve IAP<br/>(Tailscale-User-Login)"| CP["Control Plane<br/>127.0.0.1:8000"]
  GitHub["GitHub Webhooks"] -->|"HMAC-SHA256<br/>Fast-ACK"| WH["Webhook Ingress<br/>127.0.0.1:8001"]

  subgraph Daemon["tachyon-server serve (Supervised Daemon)"]
    CP
    WH
    CI["Container Ingress<br/>172.17.0.1:8002"]
    DB[("SQLite WAL / Postgres")]
    Workers["Embedded Queue Worker Pool<br/>& Scheduler"]
    Reaper["BootFencer & OrphanReaper"]

    CP --> DB
    WH --> DB
    Workers <--> DB
    Reaper <--> DB
  end

  Workers -->|"Bollard (Docker API)<br/>Single-use JIT config"| Runners["Ephemeral Runner Containers<br/>(Ubuntu 24.04 · non-root)"]
  Runners -->|"Signed Job Token"| CI
  Cache[("Host Warm NVMe Caches<br/>toolcache · cargo · sccache<br/>pnpm · npm · uv · gomod")] -.->|"Arch-scoped bind mounts"| Runners
```

### Trust-Zone Surfaces

| Surface | Default Bind | Purpose | Authentication |
| --- | --- | --- | --- |
| **Control Plane** | `127.0.0.1:8000` (loopback-only) | Admin API (`/api/v1/*`) & web UI | Tailscale Serve IAP (`Tailscale-User-Login` allowlist; explicit dev bypass for local dev) |
| **Webhook Ingress** | `127.0.0.1:8001` | `POST /webhooks/github` fast-ACK intake | Constant-time `X-Hub-Signature-256` HMAC verification + body size limit |
| **Container Ingress** | `172.17.0.1:8002` (fallback `127.0.0.1`) | Ephemeral job-container endpoints (`/v1/cache/health`) | Per-job signed cache token |

> **Security invariant:** The Control Plane explicitly refuses to bind to non-loopback addresses so trusted-header IAP authentication can never be accidentally exposed off-host.

---

## Quick Start

### Prerequisites

- **Rust** `1.99+` (Edition 2024)
- **Docker** with BuildKit enabled (for building and running ephemeral runner containers)
- **Tailscale Serve** (recommended for production Control Plane access; optional for local development)

### 1. Build the Ephemeral Runner Image

Build and smoke-test the pinned Ubuntu 24.04 runner image for your host architecture:

```bash
./scripts/build-runner-image.sh
```

This builds `tachyon-runner:local` and runs [`docker/verify.sh`](docker/verify.sh) to validate the image (non-root `runner` user, `tini`, `actions/runner`, `docker` CLI, `gh`, `sccache`, and cache mountpoints).

### 2. Configure the Server

Enter `crates/tachyon-server` (Tachyon loads `.env` and default relative `storage/` paths from the current working directory), copy the example environment file, and generate an application key:

```bash
cd crates/tachyon-server
cp .env.example .env
cargo run -p tachyon-server -- key:generate
```

Edit `crates/tachyon-server/.env` and verify at minimum:

- `APP_KEY` — populated by `key:generate` above (32-byte key used for encrypting GitHub App credentials and signing job tokens)
- For local development without Tailscale Serve, set `TACHYON_TAILSCALE_DEV_BYPASS=true`
- For production behind Tailscale Serve, keep `TACHYON_TAILSCALE_DEV_BYPASS=false` and set `TACHYON_TAILSCALE_ALLOWED_LOGINS=you@example.com`

### 3. Run Migrations & Start the Daemon

From `crates/tachyon-server`:

```bash
# Run database migrations (SQLite WAL by default)
cargo run -p tachyon-server -- migrate

# Launch all three HTTP surfaces, embedded worker pool, scheduler, and OrphanReaper
cargo run -p tachyon-server -- serve
```

You should see all three surfaces bound and ready:

```text
Tachyon surfaces running: control_plane=http://127.0.0.1:8000, webhook=http://127.0.0.1:8001, container=http://172.17.0.1:8002
```

### 4. Verify with the `tachyon` CLI

```bash
cargo run -p tachyon-cli -- health --url http://127.0.0.1:8000
```

### 5. Pair Your GitHub App & Register Repositories

1. Check current GitHub App pairing status: `GET /api/v1/github/status`
2. Pair a GitHub App via the manifest flow (`POST /api/v1/github/manifest`) or direct credentials (`POST /api/v1/github/setup`)
3. Point your GitHub App's webhook URL at your reverse-proxied Webhook Ingress (`POST /webhooks/github`)
4. Register repositories via `POST /api/v1/repos` and start routing GitHub Actions jobs with matching `runs-on` labels.

---

## CLI & API

### `tachyon` CLI

The standalone CLI (`crates/tachyon-cli`) talks to the Control Plane over HTTP using shared DTOs from `tachyon-shared`:

```bash
# Print CLI version (supports --json)
tachyon version [--json]

# Probe the Control Plane health endpoint (supports --url and --json)
tachyon health [--url http://127.0.0.1:8000] [--json]
```

### Control Plane REST API (`/api/v1`)

| Method | Endpoint | Description |
| --- | --- | --- |
| `GET` | `/api/v1/health` | Service liveness and version check |
| `GET` | `/api/v1/version` | Framework version metadata |
| `GET` | `/api/v1/github/status` | GitHub App pairing status and metadata |
| `POST` | `/api/v1/github/setup` | Pair a GitHub App using existing credentials |
| `POST` | `/api/v1/github/manifest` | Initiate GitHub App Manifest creation flow |
| `GET` / `POST` | `/api/v1/github/manifest/callback` | Complete GitHub App Manifest exchange |
| `GET` | `/api/v1/repos` | List registered repositories |
| `POST` | `/api/v1/repos` | Register a repository for runner orchestration |
| `PATCH` | `/api/v1/repos/{id}` | Update repository labels or `max_concurrency` |
| `DELETE` | `/api/v1/repos/{id}` | Remove a registered repository |
| `POST` | `/api/v1/repos/{id}/pause` | Pause job admission for a repository |
| `POST` | `/api/v1/repos/{id}/resume` | Resume job admission for a repository |

---

## Configuration

See [`crates/tachyon-server/.env.example`](crates/tachyon-server/.env.example) for the complete list. Key settings:

| Variable | Default | Description |
| --- | --- | --- |
| `DB_CONNECTION` | `sqlite` | Database driver (`sqlite` or `postgres`) |
| `DATABASE_URL` | `sqlite://storage/app/tachyon.sqlite?...` | Database connection URL |
| `TACHYON_LOCAL_NODE_KEY` | `local` | Unique key identifying this runner node |
| `TACHYON_LOCAL_SLOTS` | `2` | Maximum concurrent runner slots on this node |
| `TACHYON_RUNNER_IMAGE` | `tachyon-runner:local` | Ephemeral runner OCI image reference |
| `TACHYON_WARM_CACHE_ROOT` | `storage/app/warm-cache` | Host directory for arch-scoped warm build caches |
| `TACHYON_CONTROL_PLANE_HOST` | `127.0.0.1` | Loopback bind address for Control Plane |
| `TACHYON_WEBHOOK_PORT` | `8001` | Port for Webhook Ingress (`127.0.0.1`) |
| `TACHYON_CACHE_PORT` | `8002` | Port for Container Ingress (`172.17.0.1` or loopback) |
| `TACHYON_TAILSCALE_ALLOWED_LOGINS` | *(empty)* | Comma-separated Tailscale login allowlist |
| `TACHYON_TAILSCALE_DEV_BYPASS` | `false` | Local development bypass for Tailscale IAP (disabled in production) |
| `TACHYON_REAPER_INTERVAL_SECONDS` | `60` | Periodic `OrphanReaper` sweep interval |
| `TACHYON_CONTAINER_PIDS_LIMIT` | `4096` | Per-container PID limit |

---

## Workspace Layout

Tachyon is organized as a strict 3-crate Cargo workspace with mechanically enforced boundaries:

```text
tachyon-server  ──▶  tachyon-shared  ◀──  tachyon-cli (bin: `tachyon`)
```

| Crate | Path | Responsibility |
| --- | --- | --- |
| **`tachyon-shared`** | [`crates/tachyon-shared`](crates/tachyon-shared) | Minimal shared kernel of pure API & error DTOs (`serde`, `thiserror` only). Zero web, DB, or async runtime dependencies. |
| **`tachyon-server`** | [`crates/tachyon-server`](crates/tachyon-server) | Supervised daemon, three HTTP trust-zone surfaces, GitHub App broker, Bollard Docker driver, `OrphanReaper`, and SQLite/Postgres persistence (built with `laravel-rust`). |
| **`tachyon-cli`** | [`crates/tachyon-cli`](crates/tachyon-cli) | Standalone `tachyon` CLI communicating with the Control Plane over HTTP. Never depends on `tachyon-server`. |

---

## Development

Tachyon enforces formatting, lints, panic-safety, dependency hygiene, crate DAG boundaries, and full workspace tests via a single deterministic verification gate:

```bash
./scripts/verify.sh
# or, if `just` is installed:
just verify
```

This runs:
1. `cargo clippy --workspace --all-targets -- -D warnings`
2. `cargo test --workspace` (hermetic & parallel-safe—no external Postgres/Redis required)
3. `cargo fmt --all -- --check`
4. Workspace DAG boundary assertions (`server -> shared <- cli`)
5. `cargo deny check`

---

## Documentation

- [`docs/README.md`](docs/README.md) — Documentation index
- [`docs/adr/0001-workspace-and-boundaries.md`](docs/adr/0001-workspace-and-boundaries.md) — 3-crate workspace, boundary rules, and fitness functions
- [`docs/adr/0002-golden-paths-and-pit-of-success.md`](docs/adr/0002-golden-paths-and-pit-of-success.md) — Golden paths for handlers, errors, pairing, typed IDs, and write transactions
- [`crates/tachyon-server/README.md`](crates/tachyon-server/README.md) — Server crate guide

---

## License

Tachyon is open-sourced software licensed under the [MIT License](crates/tachyon-server/LICENSE.md).
