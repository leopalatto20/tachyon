<div align="center">
  <img src="assets/icon.svg" width="96" height="96" alt="Tachyon logo" />

  <h1>Tachyon</h1>

  <p>
    <strong>Faster-than-light self-hosted GitHub Actions runners in a single Rust binary.</strong>
  </p>

  <p>
    Ephemeral, JIT-provisioned Docker runner containers with transparent local NVMe <code>actions/cache</code>,
    arch-scoped warm caches, live step-indexed SSE logs, three isolated HTTP trust zones, and a dual-audience CLI.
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
- **Warm local NVMe speed (bind caches + `actions/cache`):** Architecture-scoped host caches (`cargo`, `sccache`, `pnpm`, `npm`, `uv`, `composer`, `gomod`, and `/opt/hostedtoolcache`) are bind-mounted into each container, while standard `actions/cache` calls (v2 Twirp & v1 REST) are transparently intercepted and served from local NVMe storage with LRU eviction.
- **Live observability & control for humans and agents:** Stream secret-masked, step-indexed job logs over resumable SSE, watch runs with List-Watch blocking polls, inspect host telemetry, cancel or re-run workflows, and migrate `.github/workflows/*.yml` files safely with `tachyon repo doctor`.
- **Security by network topology:** Control plane administration, GitHub webhook ingestion, and container-to-host proxy/cache traffic are separated onto **three non-overlapping HTTP listeners** with independent authentication models and SSRF egress ACLs.
- **Single-binary simplicity:** One supervised daemon (`tachyon-server serve`) owns all three HTTP surfaces, the embedded queue worker pool, the scheduler, `OrphanReaper`, the NVMe cache LRU evictor, and the log retention pruner—backed by SQLite (WAL mode) by default or PostgreSQL.

---

## Highlights

- **Ephemeral JIT Runner Containers** — Built on a digest-pinned Ubuntu 24.04 LTS OCI image (`linux/amd64` & `linux/arm64`) shipping stock `actions/runner`, `tini`, static `docker` CLI, `gh`, and `sccache`—all SHA-256 verified and running as non-root UID `1001`.
- **Transparent Local NVMe `actions/cache` Server** — Intercepts both `actions/cache` v2 Twirp and v1 REST calls over the Container Ingress HTTPS proxy with zero workflow changes, serving blobs from local NVMe via HMAC capability-authenticated URLs (`/v1/cache/blobs/{entry_id}`) with automatic LRU eviction and manual `cache prune`.
- **Persistent Warm Build Caches** — Built-in `<os>-<arch>` host cache directories mounted automatically into every runner container:
  - `/opt/hostedtoolcache` (Actions toolcache)
  - `~/.cargo` & `~/.cache/sccache` (Rust / C / C++)
  - `~/.cache/pnpm` & `~/.npm` (Node.js)
  - `~/.cache/uv` (Python)
  - `~/.cache/composer` (PHP)
  - `~/go/pkg/mod` (Go)
- **Scoped HTTPS `CONNECT` Proxy & Local Root CA** — Container Ingress multiplexes direct HTTP endpoints with an explicit forward HTTPS `CONNECT` proxy backed by a persistent `APP_KEY`-encrypted local Root CA and on-the-fly leaf certificate minting. Only allowlisted GitHub Actions hosts (`TACHYON_PROXY_INTERCEPT_HOSTS`) undergo TLS interception; all other hosts are blindly TCP-spliced, and egress is restricted to publicly routable IPs (SSRF protection).
- **Live Step-Indexed Logs & Resumable SSE** — Combines L7 runner wiretap step projection with demultiplexed Docker stdout/stderr, masks secrets, persists append-only `<job_id>.log` / `<job_id>.idx` files on NVMe with retention pruning, and streams live updates over resumable SSE (`Last-Event-ID`).
- **Control-Plane Read-and-Act & Host Telemetry** — Query keyset-paginated workflow runs, watch run completion via List-Watch blocking polls (`/api/v1/poll`), cancel jobs or re-run workflows idempotently, inspect `sysinfo`-backed CPU/memory/disk/slot/cache metrics, and cordon/uncordon job admission (`drain` / `resume`).
- **Dual-Audience `tachyon` CLI & `repo doctor` Codemod** — Built for both humans and coding agents with `--json` (and JSON Lines for live streaming), `NO_COLOR` support, XDG host config (`tachyon connect`), semantic exit codes (`0`/`1`/`2`/`3`), and a format-preserving YAML analyzer/codemod (`tachyon repo doctor [--fix]`) for migrating `.github/workflows/*.y(a)ml` files to Tachyon runners.
- **Three Isolated HTTP Trust Zones** — Separate Axum routers and TCP listeners for Control Plane (loopback-only behind Tailscale Serve IAP), Webhook Ingress (`POST /webhooks/github` only, constant-time HMAC-SHA256), and Container Ingress (Docker bridge `172.17.0.1`, per-job signed tokens + HMAC blob capabilities).
- **One-Click GitHub App Pairing** — Pair via the GitHub App Manifest flow or manual credentials. Private keys and webhook secrets are encrypted at rest with AAD binding and hot-reloaded live without restarting the server.
- **Crash-Resilient Supervised Daemon** — `BootFencer` and `OrphanReaper` perform level-triggered crash reconciliation on startup and periodic sweeps to clean up abandoned containers, reset stale runner slots, and settle orphaned jobs. `SIGTERM`/`SIGINT` triggers graceful draining within a configurable shutdown budget.
- **Mechanically Enforced Rust Engineering** — `unsafe_code = "forbid"`, zero `.unwrap()`/`.expect()`/`panic!()` in production code, strict 3-crate dependency DAG, and a single deterministic verification gate (`./scripts/verify.sh`).

---

## Architecture

```mermaid
flowchart LR
  Operator["Operator / CLI / Agent"] -->|"Tailscale Serve IAP<br/>(Tailscale-User-Login)"| CP["Control Plane<br/>127.0.0.1:8000"]
  GitHub["GitHub Webhooks"] -->|"HMAC-SHA256<br/>Fast-ACK"| WH["Webhook Ingress<br/>127.0.0.1:8001"]

  subgraph Daemon["tachyon-server serve (Supervised Daemon)"]
    CP
    WH
    CI["Container Ingress<br/>172.17.0.1:8002<br/>(HTTPS CONNECT Proxy + Blob API)"]
    DB[("SQLite WAL / Postgres")]
    NVMe[("Local NVMe Storage<br/>actions/cache blobs · step logs")]
    Workers["Embedded Queue Worker Pool<br/>& Scheduler"]
    Maint["BootFencer · OrphanReaper<br/>Cache LRU Evictor · Log Pruner"]

    CP <--> DB
    CP --> NVMe
    WH --> DB
    CI <--> NVMe
    CI --> DB
    Workers <--> DB
    Maint <--> DB
    Maint --> NVMe
  end

  Workers -->|"Bollard (Docker API)<br/>Single-use JIT config + CA mount"| Runners["Ephemeral Runner Containers<br/>(Ubuntu 24.04 · non-root)"]
  Runners -->|"HTTPS_PROXY (CONNECT + L7 hooks)<br/>Signed Job Token & Blob Capabilities"| CI
  WarmCache[("Host Warm NVMe Caches<br/>toolcache · cargo · sccache<br/>pnpm · npm · uv · gomod")] -.->|"Arch-scoped bind mounts"| Runners
```

### Trust-Zone Surfaces

| Surface | Default Bind | Purpose | Authentication |
| --- | --- | --- | --- |
| **Control Plane** | `127.0.0.1:8000` (loopback-only) | Admin API (`/api/v1/*`), SSE log streaming, & web UI | Tailscale Serve IAP (`Tailscale-User-Login` allowlist; explicit loopback dev bypass for local dev) |
| **Webhook Ingress** | `127.0.0.1:8001` | `POST /webhooks/github` fast-ACK intake | Constant-time `X-Hub-Signature-256` HMAC verification + body size limit |
| **Container Ingress** | `172.17.0.1:8002` (fallback `127.0.0.1`) | Multiplexed explicit HTTPS `CONNECT` proxy (L7 `actions/cache` & log wiretap hooks with SSRF egress ACLs), `/v1/cache/health`, and `/v1/cache/blobs/{entry_id}` | Per-job signed `CacheJobToken` (proxy & health) and constant-time HMAC capability URLs (blob transfers) |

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

- `APP_KEY` — populated by `key:generate` above (32-byte key used for encrypting GitHub App credentials, encrypting the proxy Root CA key, and signing job/capability tokens)
- For local development without Tailscale Serve, set `TACHYON_TAILSCALE_DEV_BYPASS=true`
- For production behind Tailscale Serve, keep `TACHYON_TAILSCALE_DEV_BYPASS=false` and set `TACHYON_TAILSCALE_ALLOWED_LOGINS=you@example.com`

### 3. Run Migrations & Start the Daemon

From `crates/tachyon-server`:

```bash
# Run database migrations (SQLite WAL by default)
cargo run -p tachyon-server -- migrate

# Launch all three HTTP surfaces, embedded worker pool, scheduler,
# OrphanReaper, NVMe cache LRU evictor, and log retention pruner
cargo run -p tachyon-server -- serve
```

You should see all three surfaces bound and ready:

```text
Tachyon surfaces running: control_plane=http://127.0.0.1:8000, webhook=http://127.0.0.1:8001, container=http://172.17.0.1:8002
```

### 4. Connect the `tachyon` CLI

Verify connectivity and persist the Control Plane URL to your XDG config (`~/.config/tachyon/config.toml` with `0600` permissions):

```bash
cargo run -p tachyon-cli -- connect http://127.0.0.1:8000
cargo run -p tachyon-cli -- health
```

*(You can also pass `--host <url>` per command or set `TACHYON_HOST`.)*

### 5. Pair Your GitHub App, Register Repositories, & Migrate Workflows

First expose your **Webhook Ingress** (`127.0.0.1:8001`) over HTTPS so GitHub can deliver `workflow_job` webhooks (for example with Tailscale Funnel: `tailscale funnel --bg 8001`). Keep the Control Plane (`127.0.0.1:8000`) private on loopback or behind Tailscale Serve.

Then pair your GitHub App:

```bash
# Check GitHub App pairing status
tachyon github status

# Start Manifest pairing: opens the server-side Launch URL in your browser and waits for completion
tachyon github login --webhook-url https://<your-webhook-host>/webhooks/github
```

`tachyon github login` opens `/api/v1/github/manifest/{state}/form` in your browser, which submits the App manifest to GitHub and redirects back to Tachyon automatically. On a headless server over SSH, pass `--no-open` (or let the CLI detect SSH automatically), open the printed `Launch URL` on your laptop (over Tailscale Serve or `ssh -L 8000:127.0.0.1:8000 <server>`), or import an existing App with `tachyon github login --manual`.

When pairing completes, open the printed **Install App** URL (`https://github.com/apps/<slug>/installations/new`) to install the GitHub App on your repositories, then register a repo and migrate its workflows:

```bash
# Discover repositories visible to your GitHub App and opt one in
tachyon repo list --available
tachyon repo add owner/repo

# Analyze .github/workflows/*.yml (dry-run by default; add --fix to apply atomically)
tachyon repo doctor --path /path/to/repo
tachyon repo doctor --path /path/to/repo --fix
```

Push a commit and follow the run live:

```bash
tachyon poll --repo owner/repo --branch main
tachyon logs <job_id> --follow
```

---

## CLI & API

### `tachyon` CLI

The standalone CLI (`crates/tachyon-cli`) talks to the Control Plane over HTTP using shared DTOs from `tachyon-shared`. It is designed for both interactive operators and coding agents:

- **Host resolution precedence:** `--host <url>` > `TACHYON_HOST` > `$XDG_CONFIG_HOME/tachyon/config.toml` (fallback `~/.config/tachyon/config.toml`).
- **Machine-readable output:** Pass `--json` globally to emit structured JSON (or JSON Lines for `logs --follow`). Honors `NO_COLOR`.
- **Semantic exit codes:** `0` success, `1` operational or failed-CI error, `2` usage/config error, `3` `poll` timeout.

```bash
# Connection & health
tachyon connect <url>                         # Verify /api/v1/health and save host to XDG config (0600)
tachyon health                                # Probe Control Plane health
tachyon version                               # Print CLI version (offline)

# GitHub App pairing
tachyon github status                         # Inspect paired GitHub App metadata
tachyon github login [--no-open] [--no-wait] [--wait N]  # Open Manifest launch URL & wait for pairing (or --manual)

# Repository management & workflow migration
tachyon repo list [--available]               # List registered repos (or GitHub App candidates)
tachyon repo add <owner/name|id> [--label L] [--max-concurrency N] [--docker-enabled BOOL] [--timeout-seconds N] [--env K=V]
tachyon repo remove <id|owner/name>           # Unregister a repository
tachyon repo pause <id|owner/name>            # Pause job admission for a repository
tachyon repo resume <id|owner/name>           # Resume job admission for a repository
tachyon repo doctor [--fix] [--labels L,...] [--path DIR]  # Format-preserving workflow analyzer & codemod (works offline or live)

# Workflow runs, blocking poll, & live logs
tachyon poll --repo <repo> (--sha SHA | --branch BR | --run-id ID) [--wait 300] [--since 0] [--fail-fast]
tachyon runs list [--repo R] [--branch B] [--sha S] [--cursor C] [--limit N]
tachyon runs status --repo <repo> (--sha SHA | --branch BR | --run-id ID)
tachyon runs cancel <job_id>                  # Cancel upstream GitHub run & local container
tachyon runs rerun <run_id> [--failed-only]   # Trigger a GitHub workflow re-run
tachyon logs <job_id> [--step N] [--failed-only] [--tail N]
tachyon logs <job_id> --follow [--step N]     # Resumable SSE live log stream (JSONL with --json)

# Host telemetry, admission cordoning, & NVMe cache
tachyon host status                           # CPU, memory, disk, runner slots, queue depth, cache hit ratio
tachyon host drain                            # Cordon local host (stop admitting/leasing new jobs)
tachyon host resume                           # Uncordon draining host
tachyon cache list                            # Inspect NVMe actions/cache usage, entry counts, and hits
tachyon cache prune [--max-bytes N]           # Expire pending leases, run LRU eviction, & sweep orphans
```

### Control Plane REST API (`/api/v1`)

| Method | Endpoint | Description |
| --- | --- | --- |
| `GET` | `/api/v1/health` | Service liveness and version check |
| `GET` | `/api/v1/version` | Framework version metadata |
| `GET` | `/api/v1/github/status` | GitHub App pairing status and metadata |
| `POST` | `/api/v1/github/setup` | Pair a GitHub App using existing credentials |
| `POST` | `/api/v1/github/manifest` | Initiate GitHub App Manifest creation flow (returns `launch_url`) |
| `GET` | `/api/v1/github/manifest/{state}/form` | Auto-submitting HTML form that POSTs the stored Manifest to GitHub |
| `GET` / `POST` | `/api/v1/github/manifest/callback` | Complete GitHub App Manifest exchange (HTML confirmation for browsers, JSON for API) |
| `GET` | `/api/v1/repos` | List registered repositories (`?available=true` reconciles GitHub App installations) |
| `POST` | `/api/v1/repos` | Register a repository for runner orchestration |
| `PATCH` | `/api/v1/repos/{id}` | Update repository labels or `max_concurrency` |
| `DELETE` | `/api/v1/repos/{id}` | Remove a registered repository |
| `POST` | `/api/v1/repos/{id}/pause` | Pause job admission for a repository |
| `POST` | `/api/v1/repos/{id}/resume` | Resume job admission for a repository |
| `GET` | `/api/v1/runs` | Keyset-paginated workflow runs (`repo`, `branch`, `sha`, `cursor`, `limit`) |
| `GET` | `/api/v1/runs/lookup` | Latest run attempt for a repo + scope with jobs and failed-step excerpts |
| `POST` | `/api/v1/runs/{id}/rerun` | Re-run a GitHub workflow run (`failed_only`) |
| `GET` | `/api/v1/poll` | List-Watch blocking poll over `job_events` (`repo`, `sha`/`branch`/`run_id`, `since`, `wait`, `fail_fast`) |
| `GET` | `/api/v1/jobs/{id}/logs` | Step-indexed NVMe job logs (`step`, `failed_only`, `tail`, `after_seq`) |
| `GET` | `/api/v1/jobs/{id}/logs/stream` | Resumable SSE live job log stream (`Last-Event-ID` / `last_event_id`) |
| `POST` | `/api/v1/jobs/{id}/cancel` | Idempotent job cancellation (upstream GitHub run + local container) |
| `GET` | `/api/v1/host/status` | Local runner host telemetry (CPU, memory, disk, slots, queue saturation, cache hit ratio) |
| `POST` | `/api/v1/host/drain` | Cordon local runner host so no new jobs are admitted or leased |
| `POST` | `/api/v1/host/resume` | Uncordon a draining runner host |
| `GET` | `/api/v1/cache` | NVMe `actions/cache` utilization, entry counts, and hit totals |
| `POST` | `/api/v1/cache/prune` | Trigger pending-lease expiry, LRU eviction, and orphan sweep |

---

## Configuration

See [`crates/tachyon-server/.env.example`](crates/tachyon-server/.env.example) and `crates/tachyon-server/src/config/` for the complete list. Key settings:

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
| `TACHYON_POLL_MAX_WAIT_SECONDS` | `60` | Server-side cap on `GET /api/v1/poll` blocking wait duration |
| `TACHYON_PROXY_CA_DIR` | `storage/app/proxy-ca` | Directory storing the local proxy Root CA (`ca.crt`, `ca.key.enc`) |
| `TACHYON_PROXY_INTERCEPT_HOSTS` | `results-receiver.actions.githubusercontent.com,pipelines*.actions.githubusercontent.com` | Comma-separated allowlist of hosts subject to TLS interception |
| `TACHYON_CACHE_DIR` | `storage/app/caches` | Directory for local NVMe `actions/cache` blobs and staging |
| `CACHE_MAX_BYTES` | `10737418240` (10 GiB) | High-water mark byte ceiling before LRU eviction triggers |
| `CACHE_EVICTION_TARGET_RATIO` | `0.85` | Low-water ratio LRU eviction drains down to |
| `CACHE_EVICTOR_INTERVAL_SECONDS` | `900` | Periodic NVMe cache LRU eviction & orphan sweep interval |
| `TACHYON_LOGS_DIR` | `storage/app/logs` | Directory for per-job append-only NVMe logs and sidecar indexes |
| `TACHYON_LOG_MAX_BYTES_PER_JOB` | `52428800` (50 MiB) | Per-job persisted log size cap before emitting a truncation marker |
| `TACHYON_LOG_RETENTION_DAYS` | `14` | Retention window before scheduled log pruning deletes old job logs |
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
| **`tachyon-shared`** | [`crates/tachyon-shared`](crates/tachyon-shared) | Minimal shared kernel of pure API, doctor, and error DTOs plus label-matching helpers (`serde`, `thiserror` only). Zero web, DB, or async runtime dependencies. |
| **`tachyon-server`** | [`crates/tachyon-server`](crates/tachyon-server) | Supervised daemon, three HTTP trust-zone surfaces, HTTPS `CONNECT` proxy & Root CA, NVMe `actions/cache` server, live SSE log pipeline, host telemetry, GitHub App broker, Bollard Docker driver, `OrphanReaper`, and SQLite/Postgres persistence (built with `laravel-rust`). |
| **`tachyon-cli`** | [`crates/tachyon-cli`](crates/tachyon-cli) | Standalone dual-audience `tachyon` CLI communicating with the Control Plane over HTTP plus offline/live `repo doctor` workflow codemod. Never depends on `tachyon-server`. |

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
