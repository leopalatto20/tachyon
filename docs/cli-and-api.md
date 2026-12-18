# CLI & REST API Reference

Tachyon exposes its Control Plane over HTTP (`/api/v1`), backed by shared request/response DTOs in `tachyon-shared` and consumed by both the `tachyon` CLI (`crates/tachyon-cli`) and the [Web UI](web-ui.md).

For installation, server configuration, and trust-zone isolation details, see [Installation](installation.md), [Configuration](configuration.md), and [Architecture](architecture.md).

---

## 1. `tachyon` CLI Overview

The `tachyon` binary is designed for both **interactive human operators** and **coding agents / CI scripts**:

- **Clean stream separation:** Primary command output is written exclusively to `stdout`; diagnostic errors (`error: ...`) are written exclusively to `stderr`.
- **TTY-aware formatting:** Interactive terminals receive bold headers and color-coded status labels; piped output automatically disables ANSI escape sequences and emits plain fixed-width tables.

### Global Flags

| Flag | Description |
| --- | --- |
| `--host <URL>` | Base URL of the Tachyon Control Plane (`http://` or `https://`). Overrides `TACHYON_HOST` and XDG config. |
| `--json` | Emit machine-readable JSON on `stdout` (or JSON Lines for `tachyon logs --follow`). Disables ANSI color. |
| `-h`, `--help` | Print command help. |
| `-V`, `--version` | Print CLI version. |

### Host Resolution Precedence

Every online command resolves the Control Plane base URL in strict order:

1. `--host <URL>` CLI flag
2. `TACHYON_HOST` environment variable
3. `$XDG_CONFIG_HOME/tachyon/config.toml` (falling back to `$HOME/.config/tachyon/config.toml`), reading the root `host = "..."` key

Offline commands (`tachyon version`, and `tachyon repo doctor` when unconfigured or unreachable) run without failing if no host is configured.

### `--json` & JSONL Streaming

- **Unary commands:** `--json` writes a single compact JSON document per invocation on `stdout`, matching the Control Plane DTOs in `tachyon-shared`.
- **Live log streaming (`tachyon logs <job_id> --follow --json`):** Emits newline-delimited **JSON Lines (JSONL)** records tagged with `"event"`:
  - `{"event":"log","data":{"seq":1,"step_number":1,"step_name":"Test","source":"container_stdout","timestamp":"...","line":"..."}}`
  - `{"event":"complete","data":{"job_id":42,"status":"completed","conclusion":"success","last_seq":120}}`

### `NO_COLOR`

Tachyon follows [no-color.org](https://no-color.org/): setting `NO_COLOR` to any non-empty value disables ANSI color codes. Color is also disabled whenever `--json` is passed or `stdout` is not a TTY.

### Semantic Exit Codes

| Exit Code | Meaning |
| --- | --- |
| `0` | Success (including `tachyon poll` when all watched jobs reach a passing terminal state). |
| `1` | Operational error (HTTP/API failure, network error, I/O failure) or failed CI run (`tachyon poll` when any job concludes with a failing state). |
| `2` | Usage or configuration error (invalid CLI flags/arguments, missing host configuration, malformed URL or `config.toml`). |
| `3` | Wait timeout (`tachyon poll` exceeded `--wait` without completing, or `tachyon github login` exceeded `--wait` before pairing completed). |

---

## 2. CLI Command Reference

### Connection & Health

#### `tachyon connect <url>`
Verifies `GET /api/v1/health` against `<url>` and atomically persists `host = "<url>"` to `$XDG_CONFIG_HOME/tachyon/config.toml` (with `0600` permissions on Unix).

```bash
tachyon connect http://127.0.0.1:8000
tachyon connect https://tachyon.tailnet.ts.net --json
```

#### `tachyon health`
Probes `GET /api/v1/health` on the configured Control Plane and prints service name, version, and status (`ok` or `degraded`).

```bash
tachyon health
tachyon --host http://127.0.0.1:8000 health --json
```

#### `tachyon version`
Prints the `tachyon` CLI name and version offline without contacting a server.

```bash
tachyon version
tachyon version --json
```

---

### GitHub App Pairing

#### `tachyon github status`
Inspects the paired GitHub App configuration (`GET /api/v1/github/status`). Never outputs private keys or webhook secrets.

```bash
tachyon github status
tachyon github status --json
```

#### `tachyon github login`
Pairs a GitHub App with Tachyon using either **GitHub App Manifest registration** (default) or **manual credential import** (`--manual`).

| Flag | Mode | Description |
| --- | --- | --- |
| `--app-name <NAME>` | Manifest | Optional GitHub App name. |
| `--organization <ORG>` (`--org`) | Manifest | Optional GitHub organization login to register the App under. |
| `--webhook-url <URL>` | Manifest / Manual | Webhook delivery URL (optional for Manifest; **required** for `--manual`). |
| `--redirect-url <URL>` | Manifest | Optional OAuth/Manifest redirect URL override. |
| `--no-open` | Manifest | Do not automatically launch the local browser. |
| `--no-wait` | Manifest | Print the Manifest launch URL and exit immediately (`0`). |
| `--wait <SECONDS>` | Manifest | Max seconds to wait for pairing to complete (`0` disables waiting; default `300`). |
| `--callback-code <CODE>` | Callback | Complete a pending Manifest flow manually (requires `--callback-state`). |
| `--callback-state <STATE>` | Callback | CSRF `state` token from `POST /api/v1/github/manifest` (requires `--callback-code`). |
| `--manual` | Manual | Pair using existing GitHub App credentials via `POST /api/v1/github/setup`. |
| `--app-id <ID>` | Manual | Numeric GitHub App ID (required with `--manual`). |
| `--slug <SLUG>` | Manual | GitHub App URL slug (required with `--manual`). |
| `--webhook-secret <SECRET>` | Manual | Webhook HMAC secret (required with `--manual`). |
| `--private-key-file <PATH>` | Manual | Path to RSA private key PEM file (mutually exclusive with `--private-key-pem`). |
| `--private-key-pem <PEM>` | Manual | Inline RSA private key PEM (prefer `--private-key-file`). |
| `--name <NAME>` | Manual | Optional display name for the GitHub App. |
| `--html-url <URL>` | Manual | Optional GitHub App HTML URL. |

```bash
# Start Manifest flow, open browser, and wait up to 300s
tachyon github login

# Headless / SSH flow: print URL and return immediately
tachyon github login --no-open --no-wait

# Complete a pending Manifest callback from CLI
tachyon github login --callback-code <CODE> --callback-state <STATE>

# Manual credential import
tachyon github login --manual \
  --app-id 123456 \
  --slug tachyon-ci \
  --webhook-url https://tachyon.tailnet.ts.net/webhooks/github \
  --webhook-secret "$WEBHOOK_SECRET" \
  --private-key-file ./private-key.pem
```

---

### Repositories & Workflow Migration

#### `tachyon repo list [--available]`
Lists registered repositories (`GET /api/v1/repos`), or pass `--available` (`?available=true`) to reconcile active GitHub App installations and list opt-in candidate repositories.

```bash
tachyon repo list
tachyon repo list --available --json
```

#### `tachyon repo add <owner/name|github_repo_id>`
Opts a repository reachable through an installed GitHub App into Tachyon (`POST /api/v1/repos`).

| Flag | Description |
| --- | --- |
| `--label <LABEL>` | Assign a runner label (repeatable). |
| `--max-concurrency <N>` | Maximum concurrent jobs allowed for this repository. |
| `--docker-enabled <BOOL>` | Enable or disable Docker access (`true`/`false`). |
| `--timeout-seconds <N>` | Default per-job timeout in seconds. |
| `--env <KEY=VALUE>` | Write-only encrypted extra environment variable (repeatable). |

```bash
tachyon repo add acme/api --label self-hosted --label linux --max-concurrency 2 --env RUST_BACKTRACE=1
```

#### `tachyon repo remove <id|owner/name>`
Unregisters a repository (`DELETE /api/v1/repos/{id}`). Refuses with `409 Conflict` if any job is `queued` or `in_progress`.

```bash
tachyon repo remove acme/api
```

#### `tachyon repo pause <id|owner/name>`
Pauses job admission for a repository without deleting configuration or run history (`POST /api/v1/repos/{id}/pause`).

```bash
tachyon repo pause acme/api
```

#### `tachyon repo resume <id|owner/name>`
Resumes job admission for a paused repository (`POST /api/v1/repos/{id}/resume`).

```bash
tachyon repo resume acme/api
```

#### `tachyon repo doctor`
Format-preserving workflow analyzer and codemod for `.github/workflows/*.yml` / `*.yaml`. Runs in read-only dry-run mode by default and works both **online** (resolving target labels/OS from `GET /api/v1/host/status`) and **offline** (using explicit `--labels` or built-in fallback labels).

| Flag | Description |
| --- | --- |
| `--fix` | Apply safe `runs-on` migrations atomically in place. |
| `--labels <L1,L2,...>` | Explicit target runner labels (comma-separated or repeatable; overrides live host status). |
| `--path <DIR>` | Repository root containing `.github/workflows` (default `.`). |

```bash
# Dry-run inspection against live host or offline defaults
tachyon repo doctor --path /path/to/repo

# Apply safe migrations with explicit labels
tachyon repo doctor --path /path/to/repo --labels self-hosted,tachyon --fix
```

---

### Workflow Runs, Blocking Poll & Live Logs

#### `tachyon poll`
Blocks on `GET /api/v1/poll` in server-capped wait slices until all jobs for the target scope reach terminal states, a job fails (with `--fail-fast`), or `--wait` elapses.

| Flag | Description |
| --- | --- |
| `--repo <ID\|owner/name>` | **Required.** Repository ID or `owner/name`. |
| `--sha <SHA>` | Commit SHA to watch (exactly one of `--sha`, `--branch`, `--run-id` required). |
| `--branch <BRANCH>` | Branch name to watch (resolves to the latest head SHA on that branch). |
| `--run-id <ID>` | Specific GitHub workflow run ID to watch. |
| `--since <EVENT_ID>` | Only return `job_events` strictly after this event ID cursor (default `0`). |
| `--wait <SECONDS>` | Overall deadline in seconds (`0` performs a single immediate check; default `300`). |
| `--fail-fast` | Exit immediately with code `1` as soon as any job fails. |

```bash
tachyon poll --repo acme/api --branch main --fail-fast --wait 600
tachyon poll --repo acme/api --sha 9fceb02 --json
```

#### `tachyon runs list`
Lists recent workflow runs (`GET /api/v1/runs`), newest first, with keyset pagination.

| Flag | Description |
| --- | --- |
| `--repo <ID\|owner/name>` | Filter by repository ID or `owner/name`. |
| `--branch <BRANCH>` | Filter by head branch. |
| `--sha <SHA>` | Filter by head commit SHA. |
| `--cursor <CURSOR>` | Opaque `next_cursor` from a previous page. |
| `--limit <N>` | Maximum number of runs to return. |

```bash
tachyon runs list --repo acme/api --branch main --limit 20
```

#### `tachyon runs status`
Fetches the latest run attempt for a repository + scope (`GET /api/v1/runs/lookup`), including per-job statuses, durations, and failed-step `error_tail` excerpts.

| Flag | Description |
| --- | --- |
| `--repo <ID\|owner/name>` | **Required.** Repository ID or `owner/name`. |
| `--sha <SHA>` | Commit SHA to look up (exactly one of `--sha`, `--branch`, `--run-id` required). |
| `--branch <BRANCH>` | Branch name to look up. |
| `--run-id <ID>` | GitHub workflow run ID to look up. |

```bash
tachyon runs status --repo acme/api --branch main
tachyon runs status --repo acme/api --run-id 123456789 --json
```

#### `tachyon runs cancel <job_id>`
Idempotently cancels a workflow job (`POST /api/v1/jobs/{id}/cancel`), signalling both the upstream GitHub run and any local running container.

```bash
tachyon runs cancel 42
```

#### `tachyon runs rerun <run_id> [--failed-only]`
Triggers a GitHub workflow run re-run (`POST /api/v1/runs/{id}/rerun`), optionally restricted to failed jobs only.

```bash
tachyon runs rerun 123456789 --failed-only
```

#### `tachyon logs <job_id>`
Reads step-indexed NVMe logs (`GET /api/v1/jobs/{id}/logs`) or tails live logs over resumable Server-Sent Events (`GET /api/v1/jobs/{id}/logs/stream`).

| Flag | Mode | Description |
| --- | --- | --- |
| `--step <N>` | Snapshot / Follow | Filter logs to a single step number. |
| `--failed-only` | Snapshot only | Return only lines belonging to failed steps. |
| `--tail <N>` | Snapshot only | Return only the last `N` matching lines. |
| `-f`, `--follow` | Follow | Stream live logs over resumable SSE (with `Last-Event-ID` reconnects) until completion. Cannot be combined with `--failed-only` or `--tail`. |

```bash
tachyon logs 42 --failed-only --tail 100
tachyon logs 42 --step 3
tachyon logs 42 --follow --json
```

---

### Host Telemetry & Cordoning

#### `tachyon host status`
Displays USE telemetry (CPU, memory, disk, slot utilization), queue saturation, cache hit ratio, node labels, and (in `--json`) per-slot runner occupancy (`slots`) from `GET /api/v1/host/status`.

```bash
tachyon host status
tachyon host status --json
```

#### `tachyon host drain`
Cordons the local runner node (`online` → `draining`) via `POST /api/v1/host/drain`. In-flight jobs continue running, but no new jobs are admitted or leased.

```bash
tachyon host drain
```

#### `tachyon host resume`
Uncordons a draining runner node (`draining` → `online`) via `POST /api/v1/host/resume` and immediately wakes queue workers.

```bash
tachyon host resume
```

---

### Local NVMe Cache

#### `tachyon cache list`
Inspects local NVMe `actions/cache` usage, configured bounds, entry counts, hit totals, and (in `--json`) per-repository usage breakdown (`by_repository`) via `GET /api/v1/cache`.

```bash
tachyon cache list
tachyon cache list --json
```

#### `tachyon cache prune [--max-bytes <N>]`
Triggers pending-lease expiry, LRU eviction, and orphan file/directory sweep via `POST /api/v1/cache/prune`. Pass `--max-bytes <N>` to temporarily override `CACHE_MAX_BYTES` for this prune pass.

```bash
tachyon cache prune
tachyon cache prune --max-bytes 4294967296 --json
```

---

## 3. Control Plane REST API (`/api/v1`)

The Control Plane binds exclusively to loopback (`TACHYON_CONTROL_PLANE_HOST`, default `127.0.0.1:8000`) and is protected by Tailscale Identity-Aware Proxy middleware (`Tailscale-User-Login` header, allowlisted via `TACHYON_TAILSCALE_ALLOWED_LOGINS` or `TACHYON_TAILSCALE_DEV_BYPASS` in non-production environments).

### Error Envelope

All `/api/v1` error responses share the `ApiErrorResponse` JSON format:

```json
{
  "code": "not_found",
  "message": "workflow job 42 not found",
  "details": "optional contextual detail"
}
```

Valid `code` values: `invalid_request` (`400`/`422`), `unauthenticated` (`401`), `forbidden` (`403`), `not_found` (`404`), `conflict` (`409`), `internal` (`500`). `details` is omitted when absent.

### Endpoint Reference

| Method | Path | Query / Body Parameters | Description |
| --- | --- | --- | --- |
| `GET` | `/api/v1/health` | — | Service liveness check (`status`, `service`, `version`). |
| `GET` | `/api/v1/version` | — | Framework version metadata (`{ "laravel": "..." }`). |
| `GET` | `/api/v1/github/status` | — | Redacted GitHub App pairing status (`configured`, `app_id`, `slug`, `configured_via`, `has_private_key`, `has_webhook_secret`, `installation_count`). |
| `POST` | `/api/v1/github/setup` | Body (`GithubAppSetupRequest`): `app_id`, `slug`, `webhook_url`, `private_key_pem`, `webhook_secret`, optional `name`, `html_url` | Manually pair a GitHub App and envelope-encrypt its credentials. |
| `POST` | `/api/v1/github/manifest` | Optional body (`GithubManifestStartRequest`): `app_name`, `organization`, `webhook_url`, `redirect_url` | Initiate GitHub App Manifest registration; returns CSRF `state`, `action_url`, `launch_url`, and `manifest`. |
| `GET` | `/api/v1/github/manifest/{state}/form` | Path: `state` | Auto-submitting HTML form that POSTs the stored Manifest payload to GitHub. |
| `GET` | `/api/v1/github/manifest/callback` | Query: `code`, `state` | Browser/API redirect target to exchange a Manifest `code` for encrypted App credentials. |
| `POST` | `/api/v1/github/manifest/callback` | Body (`GithubManifestCallbackRequest`): `code`, `state` | JSON endpoint to complete Manifest conversion. |
| `GET` | `/api/v1/repos` | Query: `available` (bool, default `false`) | List registered repositories, or with `?available=true` reconcile GitHub App installations and list opt-in candidates. |
| `POST` | `/api/v1/repos` | Body (`RegisterRepositoryRequest`): `github_repo_id` or `full_name`, optional `labels`, `max_concurrency`, `docker_enabled`, `timeout_seconds`, `extra_env` | Opt a repository into Tachyon runner orchestration (`201 Created`). |
| `PATCH` | `/api/v1/repos/{id}` | Path: `id`; Body (RFC 7396 JSON merge patch): `labels`, `max_concurrency`, `timeout_seconds`, `docker_enabled`, `extra_env` (`null` deletes a key) | Update repository settings (`enabled` must use `/pause` or `/resume`). |
| `DELETE` | `/api/v1/repos/{id}` | Path: `id` | Unregister a repository (`204 No Content`). Returns `409 Conflict` while jobs are active. |
| `POST` | `/api/v1/repos/{id}/pause` | Path: `id` | Pause job admission (`enabled = false`) for a repository. |
| `POST` | `/api/v1/repos/{id}/resume` | Path: `id` | Resume job admission (`enabled = true`) for a repository. |
| `GET` | `/api/v1/runs` | Query: optional `repo`, `branch`, `sha`, `cursor`, `limit` | Keyset-paginated workflow runs, newest first (`runs`, `next_cursor`). |
| `GET` | `/api/v1/runs/lookup` | Query: `repo` (required) + one of `sha`, `branch`, `run_id` | Latest run attempt for a scope with jobs, durations, and failed-step `error_tail` excerpts. |
| `POST` | `/api/v1/runs/{id}/rerun` | Path: `id` (GitHub run ID); Optional body: `{ "failed_only": bool }` | Trigger an idempotent GitHub workflow re-run (`requested`, `already_running`, `no_failed_jobs`). |
| `GET` | `/api/v1/poll` | Query: `repo` (required) + one of `sha`, `branch`, `run_id`; optional `since` (default `0`), `wait` (seconds, capped by `TACHYON_POLL_MAX_WAIT_SECONDS`), `fail_fast` (bool) | List-Watch blocking query over `job_events`; returns on new events, run completion, failure (`fail_fast`), or timeout. |
| `GET` | `/api/v1/jobs/{id}/logs` | Path: `id` (job ID); Query: optional `step`, `failed_only` (bool), `tail` (usize), `after_seq` (u64) | Read masked, step-indexed NVMe job logs using the sparse step/offset index. |
| `GET` | `/api/v1/jobs/{id}/logs/stream` | Path: `id` (job ID); Header `Last-Event-ID` or Query `last_event_id` | Resumable SSE live job log stream (`log` events and a terminal `complete` event). |
| `POST` | `/api/v1/jobs/{id}/cancel` | Path: `id` (job ID) | Idempotently cancel the upstream GitHub run and signal any active local container. |
| `GET` | `/api/v1/host/status` | — | Local node identity, USE telemetry, queue saturation, cache hit ratio, and per-slot runner occupancy (`slots`). |
| `POST` | `/api/v1/host/drain` | — | Cordon local host (`online` → `draining`). |
| `POST` | `/api/v1/host/resume` | — | Uncordon local host (`draining` → `online`) and wake workers. |
| `GET` | `/api/v1/cache` | — | NVMe `actions/cache` utilization, bounds, entry counts, hit totals, timestamps, and per-repository breakdown (`by_repository`). |
| `POST` | `/api/v1/cache/prune` | Optional body (`CachePruneRequest`): `{ "max_bytes_override": u64 \| null }` | Trigger pending-lease expiry, LRU eviction, and orphan file/dir cleanup. |

### Highlight: Host Slot Occupancy (`GET /api/v1/host/status`)

`HostStatusResponse` includes a `slots` array containing a live `HostRunnerSlot` snapshot for every configured runner slot on the local node, ordered by `slot_index`:

| Field | Type | Description |
| --- | --- | --- |
| `id` | `i64` | Database ID of the runner slot. |
| `slot_index` | `i32` | Zero-based slot index. |
| `name` | `string` | Slot name (for example `slot-0`). |
| `state` | `string` | Occupancy state: `idle`, `provisioning`, `running`, or `cleaning`. |
| `job_id` | `i64?` | Local workflow job ID currently occupying the slot (omitted when idle). |
| `run_id` | `i64?` | Upstream GitHub workflow run ID (omitted when idle). |
| `repository` | `string?` | Repository `owner/name` of the active job (omitted when idle). |
| `job_name` | `string?` | Job name of the active job (omitted when idle). |
| `started_at` | `string?` | RFC 3339 timestamp when the slot job started/queued or became active (omitted when idle). |

Example response excerpt:

```json
{
  "node": {
    "id": 1,
    "node_key": "local",
    "name": "mac-mini",
    "hostname": "mac-mini.local",
    "status": "online",
    "os": "macos",
    "arch": "aarch64",
    "cpu_cores": 10,
    "total_memory_bytes": 17179869184,
    "max_slots": 2,
    "labels": ["self-hosted", "tachyon"]
  },
  "utilization": {
    "cpu_percent": 18.5,
    "memory_percent": 44.2,
    "memory_used_bytes": 7593377792,
    "memory_total_bytes": 17179869184,
    "disk_percent": 31.0,
    "disk_used_bytes": 155000000000,
    "disk_total_bytes": 500000000000,
    "slots_busy": 1,
    "slots_total": 2,
    "slot_percent": 50.0
  },
  "saturation": { "queued_jobs": 0, "in_progress_jobs": 1 },
  "cache": { "hits": 12, "misses": 2, "hit_ratio": 0.8571 },
  "slots": [
    {
      "id": 1,
      "slot_index": 0,
      "name": "slot-0",
      "state": "running",
      "job_id": 42,
      "run_id": 9001,
      "repository": "acme/api",
      "job_name": "test",
      "started_at": "2026-12-18T00:00:00Z"
    },
    {
      "id": 2,
      "slot_index": 1,
      "name": "slot-1",
      "state": "idle"
    }
  ]
}
```

### Highlight: Per-Repository Cache Breakdown (`GET /api/v1/cache`)

`CacheStatsResponse` includes `by_repository` (a `RepoCacheStatsResponse` array sorted by `committed_bytes` descending, omitted when no repository has committed/pending entries or hits):

| Field | Type | Description |
| --- | --- | --- |
| `repository_id` | `i64` | Local repository ID. |
| `repository` | `string` | Repository `owner/name` (falls back to `repo#<id>` if unregistered). |
| `committed_bytes` | `u64` | Total committed NVMe cache bytes attributed to this repository. |
| `committed_entries` | `u64` | Count of committed cache entries for this repository. |
| `pending_entries` | `u64` | Count of pending upload leases for this repository. |
| `total_hits` | `u64` | Cumulative cache hits across this repository's entries. |

Example response:

```json
{
  "total_bytes": 1073741824,
  "max_bytes": 10737418240,
  "target_bytes": 9126805504,
  "pending_entries": 1,
  "committed_entries": 14,
  "evicted_entries": 3,
  "total_hits": 48,
  "oldest_entry_at": "2026-12-17T08:00:00Z",
  "newest_entry_at": "2026-12-18T02:15:00Z",
  "by_repository": [
    {
      "repository_id": 1,
      "repository": "acme/api",
      "committed_bytes": 805306368,
      "committed_entries": 10,
      "pending_entries": 1,
      "total_hits": 39
    },
    {
      "repository_id": 2,
      "repository": "acme/web",
      "committed_bytes": 268435456,
      "committed_entries": 4,
      "pending_entries": 0,
      "total_hits": 9
    }
  ]
}
```

---

## 4. Other HTTP Surfaces

Tachyon isolates traffic into three separate listeners (see [Architecture](architecture.md) and [Configuration](configuration.md)). In addition to the Control Plane (`/api/v1` and the Inertia [Web UI](web-ui.md) routes `/`, `/runs`, `/repos`, `/host`), two dedicated surfaces handle external webhooks and ephemeral runner containers:

### Webhook Ingress (`TACHYON_WEBHOOK_PORT`, default `8001`)

| Method | Path | Authentication | Description |
| --- | --- | --- | --- |
| `POST` | `/webhooks/github` | `X-Hub-Signature-256` (HMAC-SHA256 using the hot-reloaded paired App secret or encrypted config fallback) | Fast-ACK ingestion for `workflow_job`, `installation`, and `installation_repositories` events (`X-GitHub-Event`, `X-GitHub-Delivery`). Enforces `webhook_max_body_bytes` and never calls the GitHub REST API synchronously. |

All other methods and paths on the Webhook Ingress listener return `404 Not Found`.

### Container Ingress (`TACHYON_CACHE_PORT`, default `8002`)

Binds to the Docker bridge IP (`172.17.0.1` when available, or `127.0.0.1` / `TACHYON_CACHE_BIND`) and multiplexes origin HTTP endpoints with an explicit forward HTTPS proxy:

| Surface / Method | Target | Authentication | Description |
| --- | --- | --- | --- |
| `GET` | `/v1/cache/health` | `Authorization: Bearer <CacheJobToken>` (`401` on failure) | Container-facing liveness endpoint returning `{ "status": "ok", "job_id": <id> }`. |
| `PUT` / `GET` / `HEAD` | `/v1/cache/blobs/{entry_id}` | Short-lived HMAC-SHA256 capability URL query params (`scope=read\|write`, `exp`, `sig`) | Direct NVMe blob upload/download bypassing body-size limits. Supports Azure Blob block staging (`?comp=block&blockid=...`, `?comp=blocklist`), single-shot `PUT`, and byte-range `GET`/`HEAD`. |
| `CONNECT` | `<host>:<port>` | `Proxy-Authorization: Bearer <CacheJobToken>` (`407` on failure) | Explicit forward HTTPS proxy with strict IP/DNS egress ACLs (`403` on private/blocked targets). Selectively TLS-intercepts allowlisted GitHub Actions hosts (`TACHYON_PROXY_INTERCEPT_HOSTS`) for transparent `actions/cache` + log wiretapping, while splicing all other allowed HTTPS traffic transparently. |

All other origin methods and paths on Container Ingress return `404 Not Found`.
