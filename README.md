<div align="center">
  <img src="assets/icon.svg" width="96" height="96" alt="Tachyon logo" />

  <h1>Tachyon</h1>

  <p>
    <strong>Faster-than-light self-hosted GitHub Actions runners in a single Rust binary.</strong>
  </p>

  <p>
    Ephemeral, JIT-provisioned Docker runner containers with transparent local NVMe <code>actions/cache</code>,
    arch-scoped warm build caches, live step-indexed SSE logs, a built-in Web Control Plane UI,
    three isolated HTTP trust zones, and a dual-audience CLI.
  </p>

  <p>
    <img src="https://img.shields.io/badge/Rust-2024%20(MSRV%201.99)-orange?logo=rust" alt="Rust 2024" />
    <img src="https://img.shields.io/badge/unsafe__code-forbid-brightgreen" alt="Zero unsafe code" />
    <img src="https://img.shields.io/badge/License-MIT-blue" alt="MIT License" />
  </p>

  <p>
    <a href="docs/installation.md">Installation</a> ·
    <a href="docs/web-ui.md">Web UI</a> ·
    <a href="docs/cli-and-api.md">CLI &amp; API</a> ·
    <a href="docs/configuration.md">Configuration</a> ·
    <a href="docs/architecture.md">Architecture</a>
  </p>
</div>

---

## Why Tachyon?

GitHub-hosted runners are slow to cold-start and throw away build state, while traditional self-hosted runners leak files, credentials, and environment drift across jobs. Tachyon delivers bare-metal speed without shared state:

- **Zero-state ephemeral JIT isolation:** Every `workflow_job` runs in a fresh, non-root Docker container with a single-use GitHub Actions JIT token and is destroyed immediately on exit.
- **Local NVMe `actions/cache` + warm build caches:** Standard `actions/cache` (v2 Twirp & v1 REST) is transparently intercepted onto local NVMe with LRU eviction, alongside arch-scoped host mounts (`/opt/hostedtoolcache`, `cargo`, `sccache`, `pnpm`, `npm`, `uv`, `composer`, `gomod`).
- **Web Control Plane UI + Dual-Audience CLI:** Inspect live jobs, stream step-indexed logs, analyze run latency, pair GitHub Apps, and manage caches from the browser UI or the `tachyon` CLI (`--json` / JSONL for agents).
- **Three isolated HTTP trust zones:** Control Plane (loopback-only behind Tailscale Serve IAP), Webhook Ingress (`HMAC-SHA256`), and Container Ingress (`172.17.0.1` proxy + capability URLs) run on separate listeners with distinct auth boundaries.
- **Single-binary daemon:** One supervised process (`tachyon-server serve`) owns all three HTTP surfaces, the embedded queue worker pool, scheduler, `OrphanReaper`, cache LRU evictor, and log retention pruner—backed by SQLite WAL or PostgreSQL.

---

## Key Features

- **Web Control Plane UI** — Built-in Inertia + React interface served from the Control Plane:
  - **Live Run Board (`/`)**: Resizable split view with per-slot runner telemetry (`S1`, `S2`, …), virtualized ANSI-aware SSE log inspector, source/step filtering, and one-click `Re-run` / `Cancel`.
  - **Run History & Speed Analytics (`/runs`)**: P50/P95 latency strips, interactive duration trend chart, keyset-paginated filtering, and slide-over log inspection.
  - **Repositories & GitHub App Pairing (`/repos`)**: One-click GitHub App Manifest pairing or manual import, repo discovery, runner label/concurrency policies, and write-only redacted env vars.
  - **Host & NVMe Cache Console (`/host`)**: CPU/RAM/NVMe meters, node drain/resume cordoning, per-repository cache breakdown, and interactive `Prune Cache` controls.
  - **Command Palette (`⌘K` / `Ctrl+K`)**: Keyboard-first navigation, theme switching (`dark` / `light`), and contextual page actions.
- **Ephemeral JIT Runners** — Digest-pinned Ubuntu 24.04 OCI image (`linux/amd64` & `linux/arm64`) with stock `actions/runner`, `tini`, `docker` CLI, `gh`, and `sccache` running as non-root UID `1001`.
- **Transparent Local NVMe `actions/cache`** — Zero-workflow-change cache server with HMAC capability-authenticated blob URLs, configurable byte ceilings, and automatic/manual LRU eviction.
- **Scoped HTTPS `CONNECT` Proxy** — Persistent `APP_KEY`-encrypted Root CA with on-the-fly leaf certs for allowlisted GitHub Actions hosts, blind TCP splicing elsewhere, and public-IP SSRF egress ACLs.
- **Live Step-Indexed Logs** — L7 wiretap step projection merged with demultiplexed stdout/stderr, secret masking, append-only NVMe persistence, and resumable `Last-Event-ID` SSE streams.
- **Dual-Audience `tachyon` CLI & `repo doctor`** — XDG host config (`tachyon connect`), blocking `poll`, `logs --follow`, `host drain`, `cache prune`, and a format-preserving `.github/workflows/*.yml` codemod (`tachyon repo doctor [--fix]`).
- **Crash-Resilient Daemon** — `BootFencer` and `OrphanReaper` reconcile abandoned containers, stale slots, and orphaned jobs on startup and periodic sweeps, with graceful `SIGTERM` draining.

---

## Quick Start

For prerequisites, Tailscale Serve/Funnel networking, GitHub App pairing, workflow migration, and production `systemd` deployment, follow the complete **[Installation Guide](docs/installation.md)**.

```bash
# 1. Build the ephemeral runner image
./scripts/build-runner-image.sh

# 2. Build the Web Control Plane UI assets
cd crates/tachyon-server && npm ci && npm run build

# 3. Configure .env and generate APP_KEY (enable local bypass for loopback dev)
cp .env.example .env
cargo run -p tachyon-server -- key:generate
# Set TACHYON_TAILSCALE_DEV_BYPASS=true in crates/tachyon-server/.env for local dev

# 4. Run database migrations and start the supervised daemon
cargo run -p tachyon-server -- migrate
cargo run -p tachyon-server -- serve

# 5. Connect the CLI (in a new terminal) and open http://127.0.0.1:8000
cargo run -p tachyon-cli -- connect http://127.0.0.1:8000
cargo run -p tachyon-cli -- health
```

---

## Documentation

| Guide | Covers |
| --- | --- |
| **[Installation Guide](docs/installation.md)** | End-to-end setup, Tailscale Serve & Funnel, GitHub App pairing, `repo doctor`, and production `systemd` deployment |
| **[Web Control Plane UI](docs/web-ui.md)** | Live Run Board, Run History & Speed Analytics, Repos & Pairing, Host & NVMe Cache Console, `⌘K` Command Palette |
| **[CLI & REST API Reference](docs/cli-and-api.md)** | `tachyon` CLI subcommands, `repo doctor`, exit codes, and Control Plane `/api/v1/*` endpoints |
| **[Configuration Reference](docs/configuration.md)** | Server `.env` variables, CLI config precedence, and production security hardening |
| **[Architecture](docs/architecture.md)** | System diagram, three HTTP trust zones, core subsystems, 3-crate workspace layout, and verification |
| **[Documentation Hub](docs/README.md)** | Full documentation index and Architecture Decision Records (ADRs) |

---

## Development & License

Tachyon enforces `unsafe_code = "forbid"`, zero panicking shortcuts in production code, crate DAG boundaries (`tachyon-server -> tachyon-shared <- tachyon-cli`), formatting, dependency hygiene, and workspace tests via a single deterministic gate:

```bash
./scripts/verify.sh
```

See [Development & Verification](docs/architecture.md#5-development--verification) for Rust and frontend check commands, and [crates/tachyon-server/LICENSE.md](crates/tachyon-server/LICENSE.md) for the **MIT License**.
