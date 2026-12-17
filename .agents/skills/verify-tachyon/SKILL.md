---
name: verify-tachyon
description: "Live end-to-end verification skill for Tachyon — drives the three isolated HTTP trust-zone surfaces (Control Plane, Webhook Ingress, Container Ingress), the `tachyon` CLI binary, and SQLite local-node bootstrap against an isolated instance and captures proof artifacts. Use when proving real user-facing behavior of Tachyon after changes or before shipping."
---

# Verify Tachyon

Tachyon runs two workspace binaries (`tachyon-server` and `tachyon`) over four user-facing surfaces:

1. **Control Plane** (`127.0.0.1:<control_port>`, default `8000`) — Tailscale-IAP-protected JSON API (`/api/v1/health`, `/api/v1/version`, `/api/v1/github/*`, `/api/v1/repos`, `/api/v1/poll`, `/api/v1/runs*`, `/api/v1/jobs/*`, `/api/v1/host/*`), Laravel health (`/up`), and Inertia/React UI (`/`).
2. **Webhook Ingress** (`127.0.0.1:<webhook_port>`, default `8001`) — GitHub HMAC-SHA256 webhook endpoint (`POST /webhooks/github` only; all other routes return `404`) that projects `workflow_job` and installation events into SQLite.
3. **Container Ingress** (`127.0.0.1:<cache_port>` during verification; prefers `172.17.0.1` in production, default `8002`) — `CacheJobToken`-protected job-container endpoint (`GET /v1/cache/health` only; all other routes return `404`).
4. **CLI (`tachyon`)** — dual-audience control-plane CLI (`--host`, `--json`, XDG config via `connect <url>`, `version`, `health`, `github`, `repo`, `poll`, `runs`, `logs [--follow]`, `host`, `cache`, semantic exit codes `0/1/2/3`).
5. **SQLite persistence & bootstrap** — Forward-only migrations (`tachyon-server migrate`) and idempotent startup reconciliation of `runner_nodes` and `runner_slots`.

Instances are **fully isolated**: every run allocates three free ephemeral loopback ports, a fresh SQLite database under `/tmp/tachyon-verify-run-<run_id>/`, fresh per-run `APP_KEY` / webhook / cache secrets, and binds Container Ingress explicitly to `127.0.0.1` (`--cache-bind 127.0.0.1`). Concurrent runs do not collide.

Read [`features/README.md`](features/README.md) before driving a feature.

## Launch

Build both workspace binaries once (or after any Rust change):

```sh
cargo build --workspace
```

Start an isolated verification instance from an empty data directory (runs `tachyon-server migrate`, then starts `tachyon-server serve` from `crates/tachyon-server`):

```sh
export TACHYON_VERIFY_RUN_ID="verify-$(date +%Y%m%d-%H%M%S)"
.agents/skills/verify-tachyon/scripts/control-tachyon launch
```

Common launch flags for specific journeys:

- `--dev-bypass` — sets `TACHYON_TAILSCALE_DEV_BYPASS=true` (required for `tachyon health` over loopback without Tailscale Serve).
- `--allowed-logins "alice@example.com,bob@example.com"` — sets `TACHYON_TAILSCALE_ALLOWED_LOGINS` (default: `alice@example.com`).
- `--local-slots 3` — sets `TACHYON_LOCAL_SLOTS` (default: `2`).
- `--webhook-max-bytes 128` — overrides `TACHYON_WEBHOOK_MAX_BODY_BYTES` (default: `1048576`) to test `413` body caps cleanly.
- `--no-webhook-secret` — leaves `TACHYON_GITHUB_WEBHOOK_SECRET_ENCRYPTED` empty to prove fail-closed `503`.
- `--github-api-url <url>` — sets `TACHYON_GITHUB_API_BASE_URL`, typically to the loopback [`scripts/mock-github`](scripts/mock-github) server for repository sync journeys.

**Ready signal:** `control-tachyon launch` does not return until all three conditions hold:
1. `server.log` contains `Tachyon surfaces running: control_plane=..., webhook=..., container=...`.
2. `GET /api/v1/health` on the Control Plane returns HTTP `200` (with the allowlisted `Tailscale-User-Login` header or loopback dev bypass).
3. The disposable SQLite database contains the bootstrapped local `runner_nodes` row (`is_local = 1`).

If startup fails, `launch` stops the started PID, prints `server.log`, and removes the scratch run directory.

## Doctor

Run this read-only check before your first drive and after any unexpected failure:

```sh
.agents/skills/verify-tachyon/scripts/control-tachyon doctor
```

`doctor` checks without mutating state:
- Launched PID is alive.
- `target/debug/tachyon-server` has not been rebuilt since launch (if rebuilt, relaunch so you are not driving a stale binary).
- All three surface ports (`CONTROL_PORT`, `WEBHOOK_PORT`, `CONTAINER_PORT`) are owned by the launched PID.
- Control Plane `GET /api/v1/health` returns `200` with `"service":"tachyon-server"`.
- Disposable SQLite DB exists and has the bootstrapped local `runner_nodes` row and `>= LOCAL_SLOTS` rows in `runner_slots`.

Never drive an instance that `doctor` reports unhealthy or that was not started by this verification run.

## Drive

Use `.agents/skills/verify-tachyon/scripts/control-tachyon` with `TACHYON_VERIFY_RUN_ID` exported (or pass `--run-id <id>`):

- **Control Plane HTTP:**
  ```sh
  .agents/skills/verify-tachyon/scripts/control-tachyon http control GET /api/v1/health \
    -H "Tailscale-User-Login: alice@example.com"
  ```
- **Webhook Ingress HTTP (signed):**
  ```sh
  BODY='{"zen":"Design for failure."}'
  SIG="$(.agents/skills/verify-tachyon/scripts/control-tachyon sign-webhook "$BODY")"
  .agents/skills/verify-tachyon/scripts/control-tachyon http webhook POST /webhooks/github \
    -H "Content-Type: application/json" \
    -H "X-GitHub-Event: ping" \
    -H "X-Hub-Signature-256: $SIG" \
    --data-raw "$BODY"
  ```
- **Container Ingress HTTP (minted bearer token):**
  ```sh
  TOKEN="$(.agents/skills/verify-tachyon/scripts/control-tachyon mint-cache-token 42 --ttl 300)"
  .agents/skills/verify-tachyon/scripts/control-tachyon http container GET /v1/cache/health \
    -H "Authorization: Bearer $TOKEN"
  ```
- **Tachyon CLI:**
  ```sh
  eval "$(.agents/skills/verify-tachyon/scripts/control-tachyon env)"
  .agents/skills/verify-tachyon/scripts/control-tachyon cli -- --host "$CONTROL_PLANE_URL" --json health
  ```
- **SQLite read-only state inspection:**
  ```sh
  .agents/skills/verify-tachyon/scripts/control-tachyon db \
    "SELECT id, node_key, status, max_slots FROM runner_nodes;"
  ```

Follow the per-feature recipes under [`features/`](features/README.md) rather than ad-hoc one-liners.

## Evidence

Save proof artifacts under the run's evidence directory (`$EVIDENCE_DIR`, which defaults to `/tmp/tachyon-verify-evidence-<run_id>/`), organized by feature slug (e.g. `$EVIDENCE_DIR/control-plane-auth-and-health/`).

Proof standards:
- Exercise the real user path over TCP/HTTP or the compiled `tachyon` binary — never internal Rust setters or test-only endpoints.
- Capture both the **action** (command/request) and the **resulting state** (HTTP status line + headers + body, CLI stdout + stderr + exit code, or SQLite query output).
- Verify side effects alongside surface responses (e.g., `runner_nodes` and `runner_slots` rows in SQLite after boot, `WWW-Authenticate` challenge headers on `401`).
- Record the feature ID, sub-feature ID, and entry point used in each saved transcript.
- If a precondition is unmet or a feature fails, report the failure honestly and record the reason in that feature's `Gotchas` — never weaken a journey to make it pass.

## Cleanup

Tear down every instance you launched, including after failed runs:

```sh
.agents/skills/verify-tachyon/scripts/control-tachyon cleanup
```

`cleanup` sends `SIGTERM` strictly to the exact PID recorded in `/tmp/tachyon-verify-run-<run_id>/state.env` (never `pkill`/`killall` by process name), waits for graceful shutdown, and deletes `/tmp/tachyon-verify-run-<run_id>/`.

**Evidence preservation:** `cleanup` never deletes `/tmp/tachyon-verify-evidence-<run_id>/`. After cleanup, verify your proof files are still present in `$EVIDENCE_DIR`.

## Helpers

| Helper | Purpose | Invocation |
| --- | --- | --- |
| [`scripts/control-tachyon`](scripts/control-tachyon) | Lifecycle, health check, HTTP/CLI/DB driving, webhook HMAC signing, and `CacheJobToken` minting | `.agents/skills/verify-tachyon/scripts/control-tachyon <launch\|doctor\|env\|http\|sign-webhook\|mint-cache-token\|cli\|db\|cleanup>` |
| [`scripts/mock-github`](scripts/mock-github) | Loopback GitHub REST mock (installation tokens, `ETag`-revalidated installation and repository listings, workflow run cancel/rerun) driven by an editable JSON fixture; logs each request to `<fixture>.log` | `.agents/skills/verify-tachyon/scripts/mock-github <init-fixture <file>\|serve --fixture <file> --port-file <file>>` |

Subcommand quick reference:
- `launch [--run-id <id>] [--allowed-logins <csv>] [--dev-bypass] [--local-slots <n>] [--webhook-max-bytes <n>] [--no-webhook-secret] [--no-cache-secret] [--github-api-url <url>]`
- `doctor [--run-id <id>]`
- `env [--run-id <id>]`
- `http [--run-id <id>] <control|webhook|container> <METHOD> <PATH> [curl args...]`
- `sign-webhook [--run-id <id>] [--secret <override>] <payload|@file>`
- `mint-cache-token [--run-id <id>] <job_id> [--ttl <secs>] [--expired] [--secret <override>]`
- `cli [--run-id <id>] -- <tachyon args...>`
- `db [--run-id <id>] <sql>`
- `cleanup [--run-id <id>]`
