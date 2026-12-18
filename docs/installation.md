# Installation & Setup Guide

This guide walks through setting up a complete, working **Tachyon** instance from scratch: building the server daemon, CLI, and Web Control Plane UI; building and verifying the ephemeral Docker runner image; configuring environment and networking; pairing a GitHub App; registering repositories; migrating workflows; and verifying your first live CI job end-to-end.

> [!NOTE]
> Looking for a deep dive after setup? See the [Architecture](architecture.md), [Configuration Reference](configuration.md), [Web Control Plane UI](web-ui.md), and [CLI & API Reference](cli-and-api.md) guides.

---

## Prerequisites

Before you begin, ensure the host machine (Linux x86_64/arm64 recommended for production; macOS supported for local development) has:

- **Rust `1.99+`** (Edition 2024 MSRV from [`Cargo.toml`](../Cargo.toml)) and `cargo`
- **Docker** with **BuildKit** (`docker buildx`) enabled and a running Docker daemon
- **Node.js `22.18+`, `24.11+`, or `26+`** with `npm` (per [`crates/tachyon-server/package.json`](../crates/tachyon-server/package.json) `engines.node`) to build the Inertia/React Web Control Plane UI assets
- **Tailscale** (recommended for production to expose Webhook Ingress via Tailscale Funnel and protect the Control Plane via Tailscale Serve; optional for local development)
- **Database:** SQLite (WAL mode) is built in and enabled by default; PostgreSQL is supported optionally via `DB_CONNECTION=postgres`
- **Git** and **OpenSSL** (standard system packages)

Verify your toolchain versions:

```bash
rustc --version
docker buildx version
node --version
```

---

## 1. Clone & Build Tachyon

Clone the repository and build the workspace binaries (`tachyon-server` and `tachyon`) plus the Web Control Plane UI frontend assets.

### Build Rust binaries

```bash
git clone https://github.com/your-org/tachyon.git
cd tachyon

# Build release binaries: target/release/tachyon-server and target/release/tachyon
cargo build --release --workspace
```

Optionally install the `tachyon` CLI onto your `PATH` (for example `~/.cargo/bin/tachyon`):

```bash
cargo install --path crates/tachyon-cli
```

*(You can also copy `target/release/tachyon` and `target/release/tachyon-server` to `/usr/local/bin/`, keeping in mind the working directory requirement noted in [Step 3](#3-configure-the-server-environment).)*

### Build the Web Control Plane UI assets

`tachyon-server` serves an Inertia + React + Tailwind frontend from `crates/tachyon-server/public/build/`. Build these static assets before starting the server:

```bash
cd crates/tachyon-server
npm ci
npm run build
cd ../..
```

This generates `crates/tachyon-server/public/build/manifest.json` and the compiled JS/CSS bundles.

---

## 2. Build & Verify the Ephemeral Runner Image

Tachyon runs every `workflow_job` inside a fresh, non-root, single-use Docker container built from [`docker/Dockerfile`](../docker/Dockerfile). Build and smoke-test the image for your host architecture from the repository root:

```bash
./scripts/build-runner-image.sh
```

By default, [`scripts/build-runner-image.sh`](../scripts/build-runner-image.sh) tags the image `tachyon-runner:local` (matching `TACHYON_RUNNER_IMAGE`), loads it into your local Docker daemon, and runs [`docker/verify.sh`](../docker/verify.sh) to verify five container contract invariants:

1. **Non-root privilege drop & mountpoints:** Runs as `runner` (`UID 1001` / `GID 1001`) with no `sudo`, verifies expected runner environment variables (`RUNNER_MANUALLY_TRAP_SIG=1`, `ACTIONS_RUNNER_PRINT_LOG_TO_STDOUT=1`, `ImageOS=ubuntu24`, `RUNNER_TOOL_CACHE=/opt/hostedtoolcache`), checks cache directory ownership, and confirms no-op CA behavior when no proxy CA is mounted.
2. **Required CI binaries & stock runner:** Confirms `git`, `curl`, `jq`, `zstd`, `docker`, `gh`, `sccache`, `python3`, `openssl`, `/usr/bin/tini`, `./run.sh`, and `./bin/Runner.Listener` are present and executable.
3. **Fail-fast JIT guard:** Ensures the entrypoint aborts immediately when `JIT_CONFIG` is empty.
4. **Dynamic proxy Root CA trust:** Injects an ephemeral CA both via read-only mount (`/run/tachyon/ca.crt`) and via `TACHYON_CA_CERT_PEM`, verifying TLS trust in `curl`, OpenSSL, Python, and the bundled `actions/runner` Node.js runtime.
5. **Clean `SIGTERM` handling:** Confirms `tini` forwards `SIGTERM` cleanly so job cancellation exits promptly without hanging.

> [!TIP]
> To build and push a multi-architecture image (`linux/amd64,linux/arm64`) to a registry, run:
> ```bash
> ./scripts/build-runner-image.sh --tag ghcr.io/your-org/tachyon-runner:latest --multi-arch --push
> ```
> If you use a custom tag, set `TACHYON_RUNNER_IMAGE` in `.env` accordingly.

---

## 3. Configure the Server Environment

> [!IMPORTANT]
> **Working Directory Requirement:** `tachyon-server` reads `.env`, serves Vite assets from `public/build/`, and resolves default relative `storage/` paths (`storage/app/tachyon.sqlite`, `storage/app/warm-cache`, `storage/app/proxy-ca`, `storage/app/caches`, `storage/app/logs`) from its **current working directory**. Always run `tachyon-server` from `crates/tachyon-server` (or set `WorkingDirectory=` to that path in `systemd` / configure absolute paths in `.env`).

Enter `crates/tachyon-server`, copy [`.env.example`](../crates/tachyon-server/.env.example), and generate `APP_KEY`:

```bash
cd crates/tachyon-server
cp .env.example .env
../../target/release/tachyon-server key:generate
```

`APP_KEY` is a 32-byte encryption key used to encrypt GitHub App private keys and webhook secrets in the database (with AAD binding), encrypt the local proxy Root CA private key (`storage/app/proxy-ca/ca.key.enc`), and derive fallback HMAC signing keys for `CacheJobToken` and NVMe cache capability URLs.

Now review `crates/tachyon-server/.env` and configure the settings below.

### Database: SQLite WAL (default) vs PostgreSQL

- **SQLite WAL (default):** No extra services needed. `.env.example` configures:
  ```env
  DB_CONNECTION=sqlite
  DATABASE_URL=sqlite://storage/app/tachyon.sqlite?mode=rwc&journal_mode=wal&synchronous=normal&busy_timeout=5000
  ```
  Tachyon automatically creates `storage/app/` on startup if it does not exist.
- **PostgreSQL (optional):**
  ```env
  DB_CONNECTION=postgres
  DATABASE_URL=postgres://tachyon:password@127.0.0.1:5432/tachyon
  ```

### Runner concurrency

Set the maximum concurrent ephemeral containers on this host:

```env
TACHYON_LOCAL_SLOTS=2
TACHYON_RUNNER_IMAGE=tachyon-runner:local
```

### Authentication mode: Local Development vs Production

Tachyon's Control Plane (`127.0.0.1:8000`) uses fail-closed Tailscale Identity-Aware Proxy (IAP) authentication (`Tailscale-User-Login` header). Choose one of the two profiles below:

#### Profile A: Local Development (loopback / SSH tunnel)

```env
APP_ENV=local
APP_URL=http://localhost:8000
TACHYON_TAILSCALE_DEV_BYPASS=true
TACHYON_TAILSCALE_DEV_LOGIN=dev@local
TACHYON_CORS_ALLOWED_ORIGINS=http://localhost:8000
```

> [!NOTE]
> `TACHYON_TAILSCALE_DEV_BYPASS=true` is honored **only** when `APP_ENV` is not `production`, the TCP peer IP is loopback, and the HTTP `Host` header is `localhost`, `127.0.0.1`, or `[::1]`.

#### Profile B: Production (behind Tailscale Serve)

```env
APP_ENV=production
APP_DEBUG=false
APP_URL=https://tachyon.your-tailnet.ts.net
TACHYON_TAILSCALE_DEV_BYPASS=false
TACHYON_TAILSCALE_ALLOWED_LOGINS=you@example.com
TACHYON_CORS_ALLOWED_ORIGINS=https://tachyon.your-tailnet.ts.net
```

Replace `you@example.com` with your comma-separated Tailscale login(s). An empty `TACHYON_TAILSCALE_ALLOWED_LOGINS` fails closed with `403 Forbidden`.

See [Configuration Reference](configuration.md) for all environment variables (NVMe cache limits, log retention, proxy intercept hosts, Docker memory headroom, and BuildKit endpoints).

---

## 4. Run Migrations & Start the Daemon

From `crates/tachyon-server`, run database migrations and launch the supervised daemon:

```bash
# Apply database migrations
../../target/release/tachyon-server migrate

# Start all three HTTP trust-zone surfaces + embedded workers/maintenance loops
../../target/release/tachyon-server serve
```

*(During development, you can also run `cargo run -p tachyon-server -- migrate` and `cargo run -p tachyon-server -- serve`.)*

On startup, `tachyon-server serve` boots the local proxy Root CA, reconciles any orphaned containers from a previous crash (`BootFencer` + `OrphanReaper`), starts the embedded database-backed queue worker pool, minute-aligned scheduler, cache LRU evictor, and log retention pruner, and logs all three bound listeners:

```text
Tachyon surfaces running: control_plane=http://127.0.0.1:8000, webhook=http://127.0.0.1:8001, container=http://172.17.0.1:8002
```

*(On macOS / Docker Desktop or hosts without a `172.17.0.1` interface, `container` automatically falls back to `http://127.0.0.1:8002`.)*

Verify the Control Plane is alive (with `TACHYON_TAILSCALE_DEV_BYPASS=true` in local mode):

```bash
curl -fsS http://127.0.0.1:8000/api/v1/health
```

---

## 5. Network & Access Setup (Tailscale Serve & Funnel)

Tachyon enforces security through **three isolated HTTP trust zones**:

| Surface | Default Bind | Exposure | Purpose |
| --- | --- | --- | --- |
| **Control Plane** | `127.0.0.1:8000` | **Private only** (loopback / tailnet / SSH tunnel) | Web UI, REST API (`/api/v1/*`), SSE log streaming |
| **Webhook Ingress** | `127.0.0.1:8001` | **Public HTTPS** (`POST /webhooks/github` only) | GitHub `workflow_job` HMAC-SHA256 webhook receiver |
| **Container Ingress** | `172.17.0.1:8002` (or `127.0.0.1:8002`) | **Docker bridge only** | HTTPS `CONNECT` proxy, L7 `actions/cache` & log hooks |

> [!CAUTION]
> **Loopback-Only Control Plane Security Invariant:** `tachyon-server` explicitly refuses to bind `TACHYON_CONTROL_PLANE_HOST` to any non-loopback IP address (`bind_loopback_listener`). Never bypass this invariant or forward public traffic to port `8000` without an authenticating Tailscale Serve IAP proxy in front of it.

### Expose Webhook Ingress (`127.0.0.1:8001`) over Public HTTPS

GitHub needs a public HTTPS URL to deliver `workflow_job` webhooks.

- **Option A — Tailscale Funnel (recommended):**

  If you also plan to run `tailscale serve` for the Control Plane on this same machine, bind Funnel to a **separate Funnel-supported HTTPS port** (`8443` or `10000`) so it does not collide with Serve on port `443`:

  ```bash
  # Recommended when running alongside `tailscale serve` on :443:
  tailscale funnel --bg --https=8443 http://127.0.0.1:8001
  ```

  Your public webhook URL will be `https://<your-node>.<your-tailnet>.ts.net:8443/webhooks/github`.

  *(If you are only using Tachyon locally on `http://127.0.0.1:8000` with `TACHYON_TAILSCALE_DEV_BYPASS=true` and do not need `tailscale serve`, you can omit `--https=8443` and run `tailscale funnel --bg 8001` on port `443` instead.)*

- **Option B — Reverse Proxy (Caddy / Nginx):**

  Point a public HTTPS endpoint (for example `https://hooks.ci.example.com`) at `http://127.0.0.1:8001`, forwarding **only** `POST /webhooks/github` and preserving the raw request body and `X-Hub-Signature-256` / `X-GitHub-*` headers.

### Expose Control Plane (`127.0.0.1:8000`) Privately *(Optional for Local-Only Dev)*

If you only access the Web UI and CLI from the same machine via `http://127.0.0.1:8000` (`TACHYON_TAILSCALE_DEV_BYPASS=true`), you can skip this step. To access Tachyon from other devices on your tailnet or enforce Tailscale IAP authentication:

- **Option A — Tailscale Serve (tailnet-only HTTPS + IAP):**

  ```bash
  tailscale serve --bg --https=443 http://127.0.0.1:8000
  ```

  Tailscale Serve restricts access to your tailnet ACLs and injects the `Tailscale-User-Login` header verified against `TACHYON_TAILSCALE_ALLOWED_LOGINS`. Verify both listeners are active without overriding each other:

  ```bash
  tailscale serve status
  ```

  You should see `:443` proxying `http://127.0.0.1:8000` (tailnet only) and `:8443` proxying `http://127.0.0.1:8001` (Funnel on).

  > [!WARNING]
  > Running both `tailscale funnel --bg 8001` and `tailscale serve --bg 8000` without distinct `--https=` ports causes the second command to overwrite port `443` and disable Funnel.

- **Option B — SSH Port Forwarding (single operator / headless dev):**

  ```bash
  ssh -L 8000:127.0.0.1:8000 <user>@<server>
  ```

  Keep `TACHYON_TAILSCALE_DEV_BYPASS=true` (`APP_ENV=local`) and access `http://127.0.0.1:8000` from your laptop.

---

## 6. Connect the CLI & Open the Web UI

Verify connectivity from your workstation (or the server itself) and save the Control Plane URL to your XDG config (`~/.config/tachyon/config.toml` with `0600` permissions):

```bash
# Local or SSH-forwarded Control Plane:
tachyon connect http://127.0.0.1:8000

# Or behind Tailscale Serve:
# tachyon connect https://tachyon.your-tailnet.ts.net

tachyon health
```

*(You can also override the host per command with `--host <url>` or `TACHYON_HOST=<url>`.)*

Open the **Web Control Plane UI** in your browser at the same Control Plane URL (`http://127.0.0.1:8000` or `https://tachyon.your-tailnet.ts.net`):

- `/` — **Live** (active jobs, runner slots, step progress, and live log streaming)
- `/runs` — **History** (keyset-paginated workflow run history, cancel, and re-run)
- `/repos` — **Repos** (GitHub App pairing, available repo sync, and repo registration)
- `/host` — **Host & Cache** (CPU/memory/disk telemetry, slot utilization, admission drain/resume, and NVMe cache stats)

See the [Web Control Plane UI Guide](web-ui.md) for a full tour.

---

## 7. Pair Your GitHub App

Tachyon pairs with a dedicated GitHub App so it can mint single-use JIT runner tokens, fetch repository lists, and verify webhook signatures.

### Option A: Manifest Flow via CLI (recommended)

Run `tachyon github login`, passing your public HTTPS webhook URL from [Step 5](#5-network--access-setup-tailscale-serve--funnel):

```bash
tachyon github login --webhook-url https://<your-webhook-host>/webhooks/github
```

Optional flags: `--app-name <name>`, `--organization <org>` (or `--org <org>`) to register under a GitHub organization instead of your personal account.

The CLI calls `POST /api/v1/github/manifest`, opens the server's `Launch URL` (`/api/v1/github/manifest/{state}/form`) in your browser, submits the pre-configured App Manifest to GitHub, handles the OAuth callback automatically, encrypts the private key and webhook secret with `APP_KEY`, and hot-reloads the live webhook secret without restarting `tachyon-server`.

- **Headless / SSH sessions:** The CLI automatically detects SSH sessions; you can also pass `--no-open` to print the `Launch URL` without launching a browser, then open it on your local machine (over Tailscale Serve or `ssh -L 8000:127.0.0.1:8000 <server>`). If you prefer not to wait in the terminal, pass `--no-wait` and later run `tachyon github login --callback-code <CODE> --callback-state <STATE>`.

### Option B: Manifest Flow via Web UI

1. Open `/repos` in the Web Control Plane UI.
2. In the **Pair a GitHub App** card, click **Pair with Manifest** (or trigger it from the Command Palette).
3. Optionally enter an **App Name** and **GitHub Organization**, enter your public **Webhook URL** (`https://<your-webhook-host>/webhooks/github`), and click **Create Manifest**.
4. Follow the generated GitHub link to confirm creation of the App and return to Tachyon.

### Option C: Manual Credential Import (existing GitHub App)

If you already created a GitHub App manually:

```bash
tachyon github login --manual \
  --app-id 123456 \
  --slug your-tachyon-app \
  --webhook-url https://<your-webhook-host>/webhooks/github \
  --private-key-file /path/to/private-key.pem \
  --webhook-secret your-webhook-secret
```

*(You can also enter these credentials in the manual setup modal on `/repos`.)*

### Install the GitHub App on Your Repositories

Once pairing succeeds, open the printed **Install App** URL (`https://github.com/apps/<slug>/installations/new`)—or click the **Manage on GitHub** link in the GitHub App card on `/repos`—and install the App on your personal account or organization repositories.

Verify pairing and installation count:

```bash
tachyon github status
```

---

## 8. Register Repositories & Migrate Workflows

### Register a repository

Discover repositories visible to your installed GitHub App and opt one in:

```bash
# List repositories reachable by the paired GitHub App
tachyon repo list --available

# Register a repository (with optional overrides)
tachyon repo add owner/repo
# Example with overrides:
# tachyon repo add owner/repo --label tachyon --max-concurrency 2 --timeout-seconds 3600

# Confirm registered repositories
tachyon repo list
```

*(Alternatively, on `/repos` in the Web UI, switch to the **Available on GitHub** tab and click **Enable** next to any repository.)*

### Migrate `.github/workflows/*.yml` with `repo doctor`

Run Tachyon's format-preserving workflow analyzer inside your local checkout of `owner/repo`. By default it performs a read-only dry-run and prints a unified diff:

```bash
tachyon repo doctor --path /path/to/repo
```

Apply safe migrations (`runs-on` label updates, compatibility checks) atomically in place:

```bash
tachyon repo doctor --path /path/to/repo --fix
```

Commit and push the updated workflow files to GitHub.

---

## 9. Run Your First Job & Verify End-to-End

1. Push a commit (or trigger `workflow_dispatch`) on the registered repository to emit a `workflow_job` webhook.
2. Watch the job execute live:
   - **Web UI:** Open `/` (Live Run Board) to watch slot acquisition, step-by-step progress, and streaming logs.
   - **CLI:**
     ```bash
     # Block until the branch's latest run completes (exit 0=ok, 1=failed, 3=timeout)
     tachyon poll --repo owner/repo --branch main

     # List recent runs and inspect job IDs
     tachyon runs list --repo owner/repo

     # Stream live step-indexed logs over resumable SSE
     tachyon logs <job_id> --follow
     ```
3. Verify host telemetry and local NVMe `actions/cache` usage:

   ```bash
   tachyon host status
   tachyon cache list
   ```

   You can also inspect CPU, memory, disk, runner slots, and cache hit ratios on `/host` in the Web UI.

---

## 10. Running in Production

### Sample `systemd` service unit

Run `tachyon-server serve` as a supervised service under `systemd`. Ensure the service user belongs to the `docker` group (`SupplementaryGroups=docker`) and `WorkingDirectory` points to your `crates/tachyon-server` directory (or deployment directory containing `.env`, `public/`, `resources/`, and `storage/`):

```ini
[Unit]
Description=Tachyon Self-Hosted GitHub Actions Runner Daemon
After=network-online.target docker.service
Wants=network-online.target
Requires=docker.service

[Service]
Type=simple
User=tachyon
Group=tachyon
SupplementaryGroups=docker
WorkingDirectory=/opt/tachyon/crates/tachyon-server
ExecStart=/opt/tachyon/target/release/tachyon-server serve
KillSignal=SIGTERM
TimeoutStopSec=45s
Restart=on-failure
RestartSec=5s

# Hardening
NoNewPrivileges=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

Enable and start the service:

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now tachyon
sudo journalctl -u tachyon -f
```

### Graceful `SIGTERM` draining

When `tachyon-server` receives `SIGTERM` or `SIGINT`, it immediately flips local host admission to `draining` (stopping new job leases), waits for in-flight jobs to finish within its shutdown budget (`SERVER_SHUTDOWN_TIMEOUT`, defaulting to `30s`), and then cooperatively cancels any still-running jobs before exiting. Keep `systemd`'s `TimeoutStopSec` slightly higher than the shutdown drain budget so cleanup completes cleanly. On the next boot, `BootFencer` and `OrphanReaper` reconcile any interrupted containers and stale slots.

### Backups

Back up these three stateful assets regularly:

1. **`APP_KEY`** (in `.env` or your secrets manager) — **Critical:** without the original `APP_KEY`, encrypted GitHub App credentials in the database and the proxy Root CA key cannot be decrypted.
2. **Database:**
   - SQLite WAL: use SQLite's online backup API rather than copying raw files while `tachyon-server` is running:
     ```bash
     sqlite3 storage/app/tachyon.sqlite ".backup /var/backups/tachyon/tachyon-$(date +%F).sqlite"
     ```
   - PostgreSQL: `pg_dump` your `DATABASE_URL` database.
3. **Proxy Root CA (`storage/app/proxy-ca/`):** Contains `ca.crt` and `ca.key.enc`. (Note that `storage/app/caches/`, `storage/app/warm-cache/`, and `storage/app/logs/` are disposable/ephemeral NVMe caches and logs unless you need long-term log archives.)

### Upgrading

1. Cordon job admission and wait for active jobs to drain (or rely on `SIGTERM` drain):
   ```bash
   tachyon host drain
   tachyon host status
   ```
2. Stop the daemon: `sudo systemctl stop tachyon`
3. Pull the updated source, rebuild binaries, rebuild Web UI assets, and rebuild the runner image:
   ```bash
   git pull
   cargo build --release --workspace
   (cd crates/tachyon-server && npm ci && npm run build)
   ./scripts/build-runner-image.sh
   ```
4. Run database migrations and start the service:
   ```bash
   (cd crates/tachyon-server && ../../target/release/tachyon-server migrate)
   sudo systemctl start tachyon
   tachyon host resume
   ```

---

## Troubleshooting

### Docker socket permissions (`Permission denied`)

**Symptom:** `tachyon-server` logs `Docker daemon unreachable at startup` or job launch fails with permission denied on `/var/run/docker.sock`.

**Fix:**
- Add the user running `tachyon-server` to the `docker` group and restart your session / `systemd` unit:
  ```bash
  sudo usermod -aG docker <user>
  ```
- For rootless Docker, set `TACHYON_DOCKER_SOCKET_PATH=/run/user/<uid>/docker.sock` in `.env`.

### `172.17.0.1` fallback on Docker Desktop / macOS

**Symptom:** Startup logs `Docker bridge IP unavailable; falling back to loopback for Container Ingress` and binds `container=http://127.0.0.1:8002`.

**Explanation:** Linux hosts usually expose Docker's `docker0` bridge at `172.17.0.1`, whereas macOS (Docker Desktop) and some rootless setups do not expose `172.17.0.1` on the host network stack. Tachyon automatically falls back to `127.0.0.1:8002` and injects `host.docker.internal:host-gateway` into every runner container so containers reach the proxy and NVMe cache at `host.docker.internal:8002`.

If you run a custom Linux bridge IP where containers cannot reach `127.0.0.1` or `172.17.0.1`, set `TACHYON_CACHE_BIND=<your-bridge-ip>` explicitly in `.env`.

### Tailscale IAP `401 Unauthorized` or `403 Forbidden`

**Symptom:** Requests to the Control Plane return `401` (`missing Tailscale-User-Login header`) or `403` (`Tailscale identity is not authorized`).

**Fix:**
- **`401 missing Tailscale-User-Login header`:** You are hitting `127.0.0.1:8000` directly without Tailscale Serve and dev bypass is disabled. For local development/SSH tunneling, set `APP_ENV=local` and `TACHYON_TAILSCALE_DEV_BYPASS=true`, and ensure your request uses a loopback `Host` header (`localhost:8000` or `127.0.0.1:8000`). In production, access the Control Plane through `tailscale serve`.
- **`403 Tailscale identity is not authorized`:** Add your exact Tailscale login (for example `you@example.com`) to `TACHYON_TAILSCALE_ALLOWED_LOGINS` in `.env` and restart `tachyon-server`. Remember that an empty allowlist always fails closed.

### Missing Vite frontend build assets

**Symptom:** API routes work, but opening `/` in a browser fails to render the Web UI or errors loading the Vite manifest (`public/build/manifest.json`).

**Fix:**
1. Build the frontend assets:
   ```bash
   cd crates/tachyon-server
   npm ci && npm run build
   ```
2. Verify `crates/tachyon-server/public/build/manifest.json` exists.
3. Verify `tachyon-server` was launched with `crates/tachyon-server` as its working directory (otherwise it looks for `public/build/` in the wrong folder).

### Webhook signature mismatch (`401` / `503` on Webhook Ingress)

**Symptom:** GitHub webhook deliveries show `401 invalid webhook signature` or `503 webhook secret is not configured` on `POST /webhooks/github`.

**Fix:**
- **`503 webhook secret is not configured`:** Either no GitHub App is paired yet, or `APP_KEY` in `.env` changed after pairing so the stored encrypted webhook secret can no longer be decrypted. Restore the original `APP_KEY` or re-pair the GitHub App.
- **`401 invalid webhook signature`:** The secret configured on GitHub's App settings page does not match Tachyon's stored secret, or a reverse proxy in front of `127.0.0.1:8001` altered the raw JSON payload. Ensure your proxy forwards raw bytes verbatim and re-save the credentials via `tachyon github login --manual` (or `/repos`) if needed.
