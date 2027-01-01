# Configuration Reference

Complete reference for configuring `tachyon-server`, the `tachyon` CLI, and production security hardening.

> **Related Documentation:** [Installation & Deployment](installation.md) · [Architecture & Trust Zones](architecture.md) · [CLI & REST API Reference](cli-and-api.md) · [Web UI](web-ui.md)

---

## Overview & Working Directory

`tachyon-server` is built on `laravel-rust` (`Application::configure()`). On startup, it loads `.env` from the **current working directory** (`app.base_path`) and resolves all relative storage paths against `app.base_path`:

- `DATABASE_URL` default relative SQLite path (`storage/app/tachyon.sqlite`) — on boot, Tachyon automatically creates missing parent directories when a writable `mode=rwc` file-based SQLite connection is configured.
- `TACHYON_CACHE_DIR` (`storage/app/caches`) — committed cache blobs (`blobs/`) and in-flight staging (`staging/`).
- `TACHYON_LOGS_DIR` (`storage/app/logs`) — per-job `<job_id>.log` and `<job_id>.idx` files.
- `TACHYON_PROXY_CA_DIR` (`storage/app/proxy-ca`) — local proxy Root CA (`ca.crt` and `ca.key.enc`).
- `TACHYON_WARM_CACHE_ROOT` (`storage/app/warm-cache`) — `<os>-<arch>/<cache>` bind-mount directories for runner containers (normalized as configured relative to the working directory, or absolute if an absolute path is given).

For local development from the repository, run `tachyon-server` commands from `crates/tachyon-server` (or from a dedicated working directory containing your `.env` file). The embedded scheduler also invokes `schedule:run` with `current_dir` set to `app.base_path`.

### How `APP_KEY` Is Used

Generate `APP_KEY` once with `cargo run -p tachyon-server -- key:generate` (which writes a 32-byte encryption key into `.env`). Tachyon relies on `APP_KEY` for:

1. **AAD-bound AES-256-GCM envelope encryption** (`laravel::crypt::Encrypter`) of:
   - Paired GitHub App private key PEM (`tachyon.github_app.private_key_pem.v1`)
   - Paired GitHub App webhook secret (`tachyon.github_app.webhook_secret.v1`)
   - Local HTTPS proxy Root CA private key (`ca.key.enc`, bound to `tachyon.proxy_ca.private_key_pem.v1`)
   - `TACHYON_GITHUB_WEBHOOK_SECRET_ENCRYPTED` (when supplied via environment instead of database pairing)
2. **Fallback HMAC key derivation** for per-job `CacheJobToken` credentials and single-entry `actions/cache` blob capability URLs when `TACHYON_CACHE_TOKEN_SECRET` is omitted.

> [!IMPORTANT]
> If `APP_KEY` is missing or invalid at boot, the local proxy Root CA remains uninitialized, GitHub App pairing/decryption fails closed, and `CacheJobToken` / blob capability signing fails closed unless `TACHYON_CACHE_TOKEN_SECRET` is explicitly configured.

---

## Server Configuration (`tachyon-server`)

### Core Application, Logging & Tracing

| Variable | Default | Description |
| --- | --- | --- |
| `APP_NAME` | `Laravel` | Application name exposed in Inertia shared props and mail defaults (`.env.example` sets `Laravel`). |
| `APP_ENV` | `local` | Runtime environment (`local`, `testing`, `production`, etc.). Setting `APP_ENV=production` unconditionally disables `TACHYON_TAILSCALE_DEV_BYPASS`. |
| `APP_KEY` | *(unset)* | 32-byte secret key generated via `key:generate`. Required for envelope encryption, proxy Root CA initialization, and fallback token signing. |
| `APP_DEBUG` | `true` | Enables framework debug behavior in local environments. Set to `false` in production. |
| `APP_URL` | `http://localhost:8000` | Public base URL for the Control Plane; also used as the fallback origin for `TACHYON_CORS_ALLOWED_ORIGINS` when unset. |
| `PORT` | `8000` | TCP port for the Control Plane HTTP listener (`serve --port` overrides). |
| `SERVER_SHUTDOWN_TIMEOUT` | `30` | Graceful shutdown timeout in seconds for the server and embedded daemon workers. |
| `LOG_CHANNEL` | `stderr` | Framework log output channel. |
| `LOG_LEVEL` | `info` | Minimum log/tracing filter level (`trace`, `debug`, `info`, `warn`, `error`). |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | *(unset)* | Optional OTLP trace ingestion URL (for example, Sentry OTLP traces endpoint). |
| `OTEL_EXPORTER_OTLP_TRACES_HEADERS` | *(unset)* | Optional HTTP headers sent with OTLP trace exports (for example, `"x-sentry-auth=..."`). |
| `OTEL_SDK_DISABLED` | *(unset)* | Set to `true` to disable OpenTelemetry SDK initialization (used by hermetic test harnesses). |
| `INERTIA_SSR` | `false` | Enables or disables Inertia server-side rendering for the [Web UI](web-ui.md). |

---

### Database (SQLite WAL & PostgreSQL)

| Variable | Default | Description |
| --- | --- | --- |
| `DB_CONNECTION` | `sqlite` | Active database driver (`sqlite` or `postgres`). |
| `DATABASE_URL` | `sqlite://storage/app/tachyon.sqlite?mode=rwc&journal_mode=wal&synchronous=normal&busy_timeout=5000` | Database connection URI. For SQLite, Tachyon executes `PRAGMA foreign_keys = ON` on initialization and automatically creates missing parent directories when `mode=rwc` is set. For PostgreSQL, set `DB_CONNECTION=postgres` and supply a `postgres://...` URI. |

---

### Local Runner Node & Concurrency

| Variable | Default | Description |
| --- | --- | --- |
| `TACHYON_LOCAL_NODE_KEY` | `local` | Stable unique `node_key` identifying the local runner node row in `runner_nodes`. |
| `TACHYON_LOCAL_NODE_NAME` | *(unset)* | Optional display name override for the local runner node. Defaults to the host's `HOSTNAME` / detected system hostname. |
| `TACHYON_LOCAL_SLOTS` | `2` | Target number of concurrent runner slots provisioned on the local node. |
| `TACHYON_WORKER_CONCURRENCY` | *(unset)* | Optional embedded queue worker pool concurrency override; clamped to at least `max(TACHYON_LOCAL_SLOTS, 1)`. |
| `TACHYON_WORKER_POLL_INTERVAL_MS` | `500` | Idle polling interval in milliseconds (minimum `10`) for the embedded queue worker pool. |
| `TACHYON_SLOT_BUSY_BACKOFF_BASE_MS` | `1000` | Base backoff delay in milliseconds (minimum `10`) when releasing a queued job because all slots or repository `max_concurrency` are busy. |
| `TACHYON_SLOT_BUSY_BACKOFF_MAX_MS` | `10000` | Maximum capped backoff delay in milliseconds (always `>=` base backoff) when releasing a busy job. |
| `TACHYON_DEFAULT_JOB_TIMEOUT_SECONDS` | `3600` | Default per-job execution timeout in seconds (60 minutes; minimum `1`) when a repository's `timeout_seconds` is unset or non-positive. |
| `TACHYON_STANDALONE_CANCEL_POLL_MS` | `2000` | Database cancellation polling interval in milliseconds (minimum `50`) used by standalone `queue:work` workers outside `serve`. |

---

### Docker Driver, Warm Caches & Resource Limits

| Variable | Default | Description |
| --- | --- | --- |
| `TACHYON_DOCKER_SOCKET_PATH` | *(unset)* | Optional explicit path to the Docker daemon Unix socket. When unset, Bollard uses its local default (and `/var/run/docker.sock` if raw host socket mode is enabled). |
| `TACHYON_RUNNER_IMAGE` | `tachyon-runner:local` | Default OCI image used for ephemeral CI job containers. |
| `TACHYON_WARM_CACHE_ROOT` | `storage/app/warm-cache` | Host directory root storing `<os>-<arch>/<cache>` bind-mount caches (`toolcache`, `cargo`, `sccache`, `pnpm`, `npm`, `uv`, `composer`, `gomod`). |
| `TACHYON_BUILDKIT_HOST` | *(unset)* | Optional BuildKit daemon endpoint (e.g., `tcp://127.0.0.1:1234` or `unix:///run/buildkit/buildkitd.sock`). When set and a repository enables `docker_enabled`, injected as `BUILDKIT_HOST` without mounting the host Docker socket—unless `TACHYON_DOCKER_USE_HOST_SOCKET=true`. |
| `TACHYON_DOCKER_USE_HOST_SOCKET` | `false` | When `true` and a repository enables `docker_enabled`, bind-mounts the raw host Docker socket into `/var/run/docker.sock` and sets `DOCKER_HOST` even if `TACHYON_BUILDKIT_HOST` is set. See [Security & Production Hardening Checklist](#security--production-hardening-checklist). |
| `TACHYON_CONTAINER_STOP_GRACE_SECONDS` | `10` | Grace period in seconds between `SIGTERM` and `SIGKILL` (minimum `1`) when stopping a job container. |
| `TACHYON_CONTAINER_HOST_MEMORY_HEADROOM_MB` | `1024` | Host RAM headroom in MiB excluded from container hard memory ceilings to protect `tachyon-server`, `dockerd`, and the host OS. |
| `TACHYON_CONTAINER_PIDS_LIMIT` | `4096` | Per-container cgroup `pids_limit` ceiling to prevent fork bombs from exhausting host PIDs. |
| `TACHYON_CONTAINER_CPU_SHARES` | `1024` | Soft relative cgroup CPU weight (`cpu_shares`) allowing jobs to burst across idle host cores. |
| `TACHYON_REAPER_INTERVAL_SECONDS` | `60` | Interval in seconds (minimum `1`) between periodic `OrphanReaper` container reconciliation sweeps. |
| `TACHYON_REAPER_LAUNCH_GRACE_SECONDS` | `30` | Launch grace window in seconds protecting newly started containers matching the current boot fencing token from premature reaping. |

---

### HTTP Trust Zones, CORS, Polling & Tailscale IAP

See [Architecture & Trust Zones](architecture.md) for listener isolation and authentication boundaries.

| Variable | Default | Description |
| --- | --- | --- |
| `TACHYON_CONTROL_PLANE_HOST` | `127.0.0.1` | Bind address for the Control Plane listener (`serve --host` overrides). Must resolve to a loopback IP (`127.0.0.1`, `::1`, or `localhost`); non-loopback addresses are rejected at startup. |
| `TACHYON_WEBHOOK_PORT` | `8001` | Port for the Webhook Ingress listener bound on `127.0.0.1` (`serve --webhook-port` overrides). |
| `TACHYON_WEBHOOK_MAX_BODY_BYTES` | `1048576` | Maximum raw payload size in bytes (1 MiB) accepted by `POST /webhooks/github` before HMAC verification. |
| `TACHYON_CACHE_BIND` | *(unset)* | Explicit bind IP for the Container Ingress listener (`serve --cache-bind` overrides). When unset, prefers the Docker bridge IP (`172.17.0.1`) and falls back to `127.0.0.1` when unavailable. |
| `TACHYON_CACHE_PORT` | `8002` | Port for the Container Ingress listener (`serve --cache-port` overrides). |
| `TACHYON_CORS_ALLOWED_ORIGINS` | *(falls back to `APP_URL`; `.env.example` sets `http://localhost:8000`)* | Comma-separated list of allowed CORS origins for `/api/v1/*` routes (`credentials: false`; trailing slashes are stripped and `*` wildcards are ignored). |
| `TACHYON_TAILSCALE_ALLOWED_LOGINS` | `""` *(empty)* | Comma-separated allowlist of `Tailscale-User-Login` identities (trimmed and lowercased) permitted on the Control Plane. An empty allowlist fails closed. |
| `TACHYON_TAILSCALE_DEV_BYPASS` | `false` | Opt-in local development bypass when `Tailscale-User-Login` is absent. Honored only if `true`, `APP_ENV != production`, peer address is loopback, and the HTTP `Host` header is `localhost`, `127.0.0.1`, or `[::1]` (with optional port). |
| `TACHYON_TAILSCALE_DEV_LOGIN` | `dev@local` | Identity recorded for requests authenticated under the loopback dev bypass (lowercased; defaults to `dev@local` if blank). |
| `TACHYON_POLL_MAX_WAIT_SECONDS` | `60` | Server-side upper bound in seconds clamping the `wait` query parameter on `GET /api/v1/poll`. |

---

### Scoped HTTPS `CONNECT` Proxy & Local Root CA

| Variable | Default | Description |
| --- | --- | --- |
| `TACHYON_PROXY_CA_DIR` | `storage/app/proxy-ca` | Directory persisting `ca.crt` (public Root CA PEM) and `ca.key.enc` (`APP_KEY`-encrypted private key). Relative paths resolve against `app.base_path`. |
| `TACHYON_PROXY_INTERCEPT_HOSTS` | `results-receiver.actions.githubusercontent.com,pipelines*.actions.githubusercontent.com` | Comma-separated hostnames or single-label `*` wildcard patterns eligible for TLS bumping and L7 `actions/cache` / log wiretap hooks. Non-matching `CONNECT` targets are blindly TCP-spliced without TLS termination. |
| `TACHYON_PROXY_LEAF_CACHE_CAPACITY` | `256` | Maximum number of on-the-fly minted leaf TLS `ServerConfig` entries cached in memory (minimum `1`). |
| `TACHYON_PROXY_LEAF_TTL_SECONDS` | `86400` | Validity duration in seconds (24 hours; minimum `60`) for minted leaf TLS certificates. |

---

### Local NVMe `actions/cache`

| Variable | Default | Description |
| --- | --- | --- |
| `TACHYON_CACHE_DIR` | `storage/app/caches` | Directory storing committed NVMe cache blobs (`blobs/`) and upload staging (`staging/`). Relative paths resolve against `app.base_path`. |
| `TACHYON_CACHE_TOKEN_SECRET` | *(unset)* | Optional explicit secret material for signing `CacheJobToken` and HMAC blob capability URLs. When unset, a domain-separated key is derived from `APP_KEY`. Fails closed if neither is set. |
| `TACHYON_CACHE_CAPABILITY_HOST` | `host.docker.internal` | Hostname embedded in minted HMAC blob capability URLs (`http://<host>:<port>/v1/cache/blobs/<entry_id>?...`) for container-to-host transfers. |
| `CACHE_MAX_BYTES` | `10737418240` | Maximum total committed cache bytes on disk (10 GiB) before LRU eviction triggers. |
| `CACHE_EVICTION_TARGET_RATIO` | `0.85` | Low-water ratio in `(0.0..=1.0]` that LRU eviction drains down to once `CACHE_MAX_BYTES` is exceeded. |
| `CACHE_UNCOMMITTED_TTL_SECONDS` | `7200` | Lease TTL in seconds (2 hours; minimum `1`) for uncommitted `pending` cache entries before expiration. |
| `CACHE_EVICTOR_INTERVAL_SECONDS` | `900` | Interval in seconds (15 minutes; minimum `1`) between scheduled LRU eviction and orphan-sweep runs. |
| `CACHE_CAPABILITY_URL_TTL_SECONDS` | `3600` | Validity lifetime in seconds (1 hour; minimum `10`) for HMAC-signed single-entry blob capability URLs. |

---

### Live Step-Indexed Logs & Retention

| Variable | Default | Description |
| --- | --- | --- |
| `TACHYON_LOGS_DIR` | `storage/app/logs` | Directory storing append-only `<job_id>.log` and sparse `<job_id>.idx` files. Relative paths resolve against `app.base_path`. |
| `TACHYON_LOG_MAX_BYTES_PER_JOB` | `52428800` | Maximum persisted bytes per job log (50 MiB; clamped to at least `4096` bytes) before emitting a truncation marker. |
| `TACHYON_LOG_RETENTION_DAYS` | `14` | Retention window in days before scheduled pruning deletes completed job log files from NVMe. |
| `TACHYON_LOG_PRUNE_INTERVAL_SECONDS` | `3600` | Interval in seconds (1 hour; minimum `1`) between periodic in-process log retention pruning passes. |

---

### GitHub App & Webhooks

| Variable | Default | Description |
| --- | --- | --- |
| `TACHYON_GITHUB_API_BASE_URL` | `https://api.github.com` | Base URL for GitHub REST API requests (overridable for GitHub Enterprise Server or mock test servers). |
| `TACHYON_GITHUB_WEB_BASE_URL` | `https://github.com` | Base URL for GitHub web endpoints (Manifest flow auto-submit form target). |
| `TACHYON_GITHUB_WEBHOOK_SECRET_ENCRYPTED` | *(unset)* | Optional `APP_KEY`-encrypted webhook secret fallback (created via `laravel::crypt::encrypt_string`). In normal operation, Webhook Ingress hot-reloads the paired GitHub App's secret from the database; if neither is valid, Webhook Ingress fails closed. |
| `TACHYON_WEBHOOK_PUBLIC_URL` | *(unset)* | Explicit public HTTPS webhook URL (e.g., `https://host.ts.net/webhooks/github`) advertised during GitHub App Manifest registration. |
| `TACHYON_TAILSCALE_FUNNEL_HOST` | *(unset)* | Tailscale Funnel hostname used to auto-populate `https://<host>/webhooks/github` when `TACHYON_WEBHOOK_PUBLIC_URL` is unset. |
| `TACHYON_GITHUB_TOKEN_REFRESH_AHEAD_SECONDS` | `300` | Lead time in seconds (5 minutes) before expiry to proactively refresh cached installation access tokens. |
| `TACHYON_GITHUB_MAX_RATE_LIMIT_RETRIES` | `3` | Maximum retries on GitHub API rate-limit (`429` or `403` with `Retry-After`) responses. |
| `TACHYON_GITHUB_MAX_RETRY_AFTER_SECONDS` | `60` | Maximum `Retry-After` sleep duration in seconds before returning a rate-limit error. |
| `TACHYON_GITHUB_MANIFEST_STATE_TTL_SECONDS` | `900` | Validity window in seconds (15 minutes) for a CSRF `state` token issued during GitHub App Manifest registration. |

> [!NOTE]
> [`crates/tachyon-server/.env.example`](../crates/tachyon-server/.env.example) also defines standard `laravel-rust` scaffold defaults (`SESSION_*`, `REDIS_*`, `CACHE_STORE`, `DB_CACHE_*`, `QUEUE_CONNECTION`, `DB_QUEUE_*`, `BCRYPT_ROUNDS`, `BROADCAST_CONNECTION`, `REVERB_*`, `VITE_REVERB_*`, `FILESYSTEM_DISK`, `MAIL_*`, `SMS_*`, `SLACK_*`, `AWS_*`). Keep `QUEUE_CONNECTION=database` and `SESSION_DRIVER=database` when running the single-binary SQLite/Postgres deployment.

---

## CLI Configuration (`tachyon`)

See [CLI & REST API Reference](cli-and-api.md) for the full command reference and exit codes.

### Host Resolution Precedence

The `tachyon` CLI resolves the Control Plane base URL using strict precedence:

1. **`--host <url>`** (global CLI flag)
2. **`TACHYON_HOST`** (environment variable)
3. **XDG config file**: `$XDG_CONFIG_HOME/tachyon/config.toml` if `XDG_CONFIG_HOME` is non-empty, otherwise `$HOME/.config/tachyon/config.toml`

URLs must use `http://` or `https://` with a valid host (trailing slashes are normalized away). Offline commands (`tachyon version`, `tachyon repo doctor`) work even when no host is configured.

Running `tachyon connect <url>` verifies `GET /api/v1/health` and atomically writes `config.toml` (temp file + `fsync` + rename) with **`0600` permissions** on Unix:

```toml
host = "https://tachyon.tailnet.ts.net"
```

Only the top-level `host` key is read; keys under `[section]` headers are ignored.

### Output Formatting & Environment Flags

| Flag / Variable | Behavior |
| --- | --- |
| `--json` | Global flag. Emits machine-readable JSON on `stdout` (or JSON Lines for `tachyon logs <job_id> --follow`) and disables ANSI color output. |
| `NO_COLOR` | When set to any non-empty value (per [no-color.org](https://no-color.org/)), disables ANSI colors in human-readable terminal output. |
| `SSH_CONNECTION` / `SSH_TTY` | When non-empty, `tachyon` treats the session as headless and skips auto-opening a local desktop browser during `tachyon github login` (equivalent to `--no-open`). |
| `DISPLAY` / `WAYLAND_DISPLAY` | On non-macOS Unix systems, absence of both variables also marks the session as headless so browser launch is skipped automatically. |

---

## Security & Production Hardening Checklist

Before exposing Tachyon to real repositories or production traffic, verify every control below:

- [ ] **Enforce the loopback-only Control Plane invariant:** Leave `TACHYON_CONTROL_PLANE_HOST=127.0.0.1` (or `::1`). `tachyon-server` refuses to bind the Control Plane to non-loopback interfaces so `Tailscale-User-Login` header authentication can never be reached directly over the LAN or internet. Expose it exclusively through Tailscale Serve.
- [ ] **Disable dev bypass in production:** Keep `TACHYON_TAILSCALE_DEV_BYPASS=false` and set `APP_ENV=production`. Even if `TACHYON_TAILSCALE_DEV_BYPASS=true` is left set by mistake, `TailscaleAuth` rejects bypass attempts whenever `APP_ENV=production`, whenever the peer TCP address is non-loopback, or whenever the HTTP `Host` header is not `localhost`, `127.0.0.1`, or `[::1]` (blocking Tailscale Serve and DNS-rebinding bypasses).
- [ ] **Restrict `TACHYON_TAILSCALE_ALLOWED_LOGINS`:** Populate `TACHYON_TAILSCALE_ALLOWED_LOGINS` with the exact comma-separated Tailscale user logins (e.g., `alice@example.com,ops@example.com`) permitted to administer runners, trigger re-runs, or read logs. Empty allowlists, missing/duplicate headers, and unlisted identities fail closed (`401`/`403`).
- [ ] **Protect `APP_KEY` and signing secrets:** Lock down `.env` file permissions (`0600`), never commit `.env` or `storage/app/proxy-ca/ca.key.enc` to source control, and rotate/separate `TACHYON_CACHE_TOKEN_SECRET` from `APP_KEY` if you want independent key rotation for container `CacheJobToken` / blob capability signatures. Losing or changing `APP_KEY` makes previously encrypted GitHub App secrets and `ca.key.enc` undecryptable.
- [ ] **Verify SSRF egress ACLs on the `CONNECT` proxy:** Production `EgressPolicy::strict()` allows `CONNECT` only to TCP port `443` and checks **every** post-DNS resolved IP address before dialing—blocking loopback, RFC 1918 private ranges, link-local (`169.254.0.0/16`, `fe80::/10`), multicast, unspecified, broadcast, CGNAT/Tailscale (`100.64.0.0/10`), IPv6 ULA (`fc00::/7`), and IPv4-mapped IPv6 addresses. Keep `TACHYON_PROXY_INTERCEPT_HOSTS` scoped to the narrow GitHub Actions endpoints required for `actions/cache` and log wiretapping.
- [ ] **Avoid `TACHYON_DOCKER_USE_HOST_SOCKET=true` for untrusted code:** Leave `TACHYON_DOCKER_USE_HOST_SOCKET=false` and configure `TACHYON_BUILDKIT_HOST` when repositories with `docker_enabled=true` need container image builds. Binding the raw host `/var/run/docker.sock` grants the job container root-equivalent control over the host `dockerd` daemon, and sibling containers created through it run **outside** the job's cgroup memory/PID limits and without `managed-by=tachyon` labels. Only enable raw host socket mode for strictly trusted repositories.
- [ ] **Keep Webhook Ingress isolated and bounded:** Expose only `127.0.0.1:8001` via Tailscale Funnel (or an HTTPS reverse proxy) for `POST /webhooks/github`, and keep `TACHYON_WEBHOOK_MAX_BODY_BYTES` bounded (default `1048576` bytes) to limit unauthenticated request buffering prior to constant-time `X-Hub-Signature-256` verification.
