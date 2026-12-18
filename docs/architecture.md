# Tachyon Architecture

Tachyon is a single-binary, self-hosted GitHub Actions runner orchestrator built in Rust (`laravel-rust` + Axum + Tokio + Bollard) with an embedded Inertia/React Control Plane Web UI and a companion CLI (`tachyon`).

---

## 1. System Overview

A single supervised daemon (`tachyon-server serve`) owns three isolated HTTP listeners, the embedded queue worker pool, the minute-aligned scheduler, and background maintenance tasks (`BootFencer`, `OrphanReaper`, the NVMe cache LRU evictor, and the log retention pruner), backed by SQLite (WAL mode by default) or PostgreSQL and local NVMe storage.

```mermaid
flowchart LR
  Operator["Operator / Browser / CLI"] -->|"Tailscale Serve IAP\n(Tailscale-User-Login)"| CP["Control Plane\n127.0.0.1:8000\n(API + Inertia Web UI)"]
  GitHub["GitHub Webhooks"] -->|"HMAC-SHA256\nFast-ACK"| WH["Webhook Ingress\n127.0.0.1:8001"]

  subgraph Daemon["tachyon-server serve (Supervised Daemon)"]
    CP
    WH
    CI["Container Ingress\n172.17.0.1:8002\n(HTTPS CONNECT Proxy + Blob API)"]
    DB[("SQLite WAL / Postgres")]
    NVMe[("Local NVMe Storage\nactions/cache blobs and step logs")]
    Workers["Embedded Queue Worker Pool\nand Scheduler"]
    Maint["Maintenance Tasks\nBootFencer, OrphanReaper,\nCache LRU Evictor, Log Pruner"]

    CP <--> DB
    CP --> NVMe
    WH --> DB
    CI <--> NVMe
    CI --> DB
    Workers <--> DB
    Maint <--> DB
    Maint --> NVMe
  end

  Workers -->|"Bollard (Docker API)\nSingle-use JIT config + CA mount"| Runners["Ephemeral Runner Containers\n(Ubuntu 24.04, non-root UID 1001)"]
  Runners -->|"HTTPS_PROXY (CONNECT + L7 hooks)\nSigned Job Token + Blob Capabilities"| CI
  WarmCache[("Host Warm NVMe Caches\ntoolcache, cargo, sccache,\npnpm, npm, uv, composer, gomod")] -.->|"Arch-scoped bind mounts"| Runners
```

---

## 2. Three Isolated HTTP Trust Zones

Control plane administration, GitHub webhook ingestion, and container-to-host proxy/cache traffic are separated onto three non-overlapping Axum routers and TCP listeners (`crates/tachyon-server/src/http/surfaces.rs`) with independent authentication models:

| Surface | Default Bind | Purpose | Authentication |
| --- | --- | --- | --- |
| **Control Plane** | `127.0.0.1:8000` (loopback-only) | REST API (`/api/v1/*`), resumable SSE log streaming, List-Watch blocking poll (`/api/v1/poll`), and Inertia/React Web UI (`/`, `/runs`, `/repos`, `/host`) | Tailscale Serve IAP (`Tailscale-User-Login` allowlist; explicit `TACHYON_TAILSCALE_DEV_BYPASS` for local development) |
| **Webhook Ingress** | `127.0.0.1:8001` | `POST /webhooks/github` fast-ACK intake for GitHub events | Constant-time `X-Hub-Signature-256` HMAC-SHA256 verification + body size limit |
| **Container Ingress** | `172.17.0.1:8002` (fallback `127.0.0.1`) | Multiplexes explicit forward HTTPS `CONNECT` proxy (with L7 `actions/cache` & log wiretap hooks and SSRF egress ACLs), `/v1/cache/health`, and `/v1/cache/blobs/{entry_id}` | Per-job signed `CacheJobToken` (proxy & health) and constant-time HMAC capability URLs (blob transfers) |

> **Security invariant:** The Control Plane explicitly refuses to bind to non-loopback addresses so trusted-header IAP authentication (`Tailscale-User-Login`) can never be accidentally exposed off-host.

---

## 3. Core Subsystems

### Ephemeral JIT Runner Containers & Arch-Scoped Warm Build Caches

- Every `workflow_job` runs in a fresh, non-root (`UID 1001`) ephemeral Docker container (`crates/tachyon-server/src/services/docker/`) built from a digest-pinned Ubuntu 24.04 LTS OCI image (`linux/amd64` & `linux/arm64`) shipping stock `actions/runner`, `tini`, static `docker` CLI, `gh`, and `sccache`—all SHA-256 verified.
- Containers are provisioned with a single-use GitHub Actions JIT runner configuration minted by the GitHub App broker (`crates/tachyon-server/src/services/github/`), resource limits (including `TACHYON_CONTAINER_PIDS_LIMIT`), a mounted local proxy Root CA certificate, and injected `HTTPS_PROXY` settings, then destroyed immediately upon job completion.
- Architecture-scoped (`<os>-<arch>`) host NVMe directories under `TACHYON_WARM_CACHE_ROOT` are automatically bind-mounted into every runner container for `/opt/hostedtoolcache`, `~/.cargo`, `~/.cache/sccache`, `~/.cache/pnpm`, `~/.npm`, `~/.cache/uv`, `~/.cache/composer`, and `~/go/pkg/mod`.

### Scoped HTTPS `CONNECT` Proxy, Local Root CA & SSRF Egress ACLs

- The Container Ingress listener multiplexes direct HTTP endpoints with an explicit forward HTTPS `CONNECT` proxy (`crates/tachyon-server/src/services/proxy/`).
- A persistent local Root CA (`ca.crt`, `ca.key.enc` under `TACHYON_PROXY_CA_DIR`, encrypted with `APP_KEY`) mints leaf certificates on the fly for TLS interception.
- **Selective TLS interception:** Only allowlisted GitHub Actions hosts (`TACHYON_PROXY_INTERCEPT_HOSTS`, defaulting to `results-receiver.actions.githubusercontent.com,pipelines*.actions.githubusercontent.com`) undergo TLS termination for L7 `actions/cache` and runner wiretap hooks; all other hosts are blindly TCP-spliced.
- **SSRF egress protection:** Outbound connections resolve target addresses and restrict egress to publicly routable IPs, blocking container access to private, loopback, and link-local ranges.

### Transparent Local NVMe `actions/cache` Server

- `crates/tachyon-server/src/services/cache/` intercepts both `actions/cache` **v2 Twirp** and **v1 REST** requests over the Container Ingress HTTPS proxy with zero workflow changes.
- Blobs are staged and committed on local NVMe (`TACHYON_CACHE_DIR`) and transferred directly via constant-time HMAC capability-authenticated URLs (`/v1/cache/blobs/{entry_id}`).
- Tracks per-repository cache accounting (`RepoCacheStatsResponse` in `GET /api/v1/cache` via `by_repository`: `committed_bytes`, `committed_entries`, `pending_entries`, `total_hits`), global hit/miss counters, high/low-water LRU eviction (`CACHE_MAX_BYTES` down to `CACHE_EVICTION_TARGET_RATIO`), pending-lease expiry, and manual `POST /api/v1/cache/prune` / `tachyon cache prune`.

### Live Step-Indexed Log Pipeline & Resumable SSE Hub

- `crates/tachyon-server/src/services/logs/` fuses L7 runner wiretap step updates with demultiplexed Docker `stdout`/`stderr` streams.
- Secrets are masked before persistence into append-only per-job NVMe log files (`<job_id>.log`) and sidecar step indexes (`<job_id>.idx`) under `TACHYON_LOGS_DIR`, bounded by `TACHYON_LOG_MAX_BYTES_PER_JOB` and pruned by `TACHYON_LOG_RETENTION_DAYS`.
- Serves paginated snapshots (`GET /api/v1/jobs/{id}/logs`) and live resumable Server-Sent Events (`GET /api/v1/jobs/{id}/logs/stream` supporting `Last-Event-ID`).

### Control Plane Web UI (Inertia.js + React + Tailwind v4 + `ui-sdk`)

- Served directly from the loopback Control Plane (`crates/tachyon-server/src/routes/web.rs`, `src/http/handlers/shell.rs`) using Inertia.js, React 19, TypeScript, Tailwind CSS v4, and `@ui-sdk/react` / `@ui-sdk/core` (`crates/tachyon-server/resources/js/`).
- Four top-level views inside `AppShell` (`resources/js/layouts/AppShell.tsx`) with a global keyboard Command Palette (`resources/js/components/CommandPalette.tsx`):
  - **Live (`/`, `pages/Live.tsx`):** Real-time host telemetry strip (`HostTelemetryStrip`), active run board (`RunBoard`), and interactive ANSI step-indexed log inspector (`LogInspector`).
  - **History (`/runs`, `pages/Runs.tsx`):** Keyset-paginated workflow runs, duration trend chart (`DurationTrendChart`), and run/job actions (cancel, re-run).
  - **Repos (`/repos`, `pages/Repos.tsx`):** GitHub App pairing status/card (`GitHubAppCard`), repository opt-in/pause/resume, and concurrency/label/env drawer (`RepoSettingsDrawer`).
  - **Host & Cache (`/host`, `pages/Host.tsx`):** CPU/memory/disk meters, **per-slot runner occupancy** (`HostRunnerSlot` state: `idle`, `provisioning`, `running`, `cleaning`), host `drain`/`resume` admission controls, **per-repository NVMe cache breakdown**, and manual cache prune dialog (`CachePruneDialog`).

### Crash-Resilient Supervised Daemon

- `tachyon-server serve` (`crates/tachyon-server/src/services/daemon.rs`) supervises all three HTTP listeners, the embedded database-backed queue worker pool, the minute-aligned scheduler, and periodic maintenance tasks under a shared `CancellationToken` and `TaskTracker`.
- **`BootFencer`:** Runs level-triggered boot-time crash reconciliation before accepting new work, cleaning up containers from prior crashed daemon lifetimes, resetting stale runner slots, and settling orphaned jobs.
- **`OrphanReaper`:** Runs on a periodic sweep (`TACHYON_REAPER_INTERVAL_SECONDS`) to reconcile live Docker containers against database slot and job state.
- **Graceful shutdown:** On `SIGTERM`/`SIGINT`, cancels background loops and drains in-flight tasks within the configured shutdown budget.

---

## 4. Workspace Layout

Tachyon is organized as a strict 3-crate Cargo workspace with mechanically enforced boundaries:

```text
tachyon-server  ──▶  tachyon-shared  ◀──  tachyon-cli (bin: `tachyon`)
```

| Crate | Path | Responsibility |
| --- | --- | --- |
| **`tachyon-shared`** | [`crates/tachyon-shared`](../crates/tachyon-shared) | Minimal shared kernel of pure API, doctor, host, cache, and error DTOs plus label-matching helpers (`serde`, `thiserror` only). Zero web, DB, or async runtime dependencies. |
| **`tachyon-server`** | [`crates/tachyon-server`](../crates/tachyon-server) | Supervised daemon, three HTTP trust-zone surfaces, Inertia/React Web UI, HTTPS `CONNECT` proxy & Root CA, NVMe `actions/cache` server, live SSE log pipeline, host telemetry, GitHub App broker, Bollard Docker driver, `BootFencer` / `OrphanReaper`, and SQLite/Postgres persistence (built with `laravel-rust`). |
| **`tachyon-cli`** | [`crates/tachyon-cli`](../crates/tachyon-cli) | Standalone dual-audience `tachyon` CLI communicating with the Control Plane over HTTP plus offline/live `repo doctor` workflow codemod. Never depends on `tachyon-server`. |

---

## 5. Development & Verification

### Rust Workspace Gate

Run the single deterministic verification gate from the repository root before finishing any change:

```bash
./scripts/verify.sh
# or, if `just` is installed:
just verify
```

`scripts/verify.sh` runs five checks:

1. `cargo clippy --workspace --all-targets -- -D warnings` — workspace-wide lints and fitness checks (`unsafe_code = "forbid"`, no panicking shortcuts in production code)
2. `cargo test --workspace` — hermetic, parallel-safe tests across all three crates (no external Postgres/Redis required)
3. `cargo fmt --all -- --check` — formatting verification
4. Workspace DAG boundary assertions (`cargo tree` checks enforcing `tachyon-server -> tachyon-shared <- tachyon-cli` and keeping `tachyon-shared` free of web/DB/async dependencies)
5. `cargo deny check` (using `--offline` locally when cached advisory DBs exist) — dependency, advisory, and license hygiene

### Frontend Verification (`crates/tachyon-server`)

When modifying the Inertia/React Web UI under `crates/tachyon-server/resources/`:

```bash
cd crates/tachyon-server
npm run check         # Format & lint via Vite+ (vp check)
npm run types:check   # TypeScript type-checking (tsc --noEmit)
npm run test          # Frontend unit & component tests (vp test)
```

### Architecture Decision Records

- [ADR-0001: 3-Crate Cargo Workspace, Boundary Rules, and Harness Engineering](adr/0001-workspace-and-boundaries.md)
- [ADR-0002: Golden Paths & Pit of Success](adr/0002-golden-paths-and-pit-of-success.md)
