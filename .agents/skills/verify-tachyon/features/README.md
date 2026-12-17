# Tachyon verification map

This directory is the maintained source for verifying the user-facing behavior of Tachyon. Read the index before driving the app, then use the matching feature file as the recipe.

## Baseline preconditions

- Build the workspace binaries once with `cargo build --workspace`.
- Set `export TACHYON_VERIFY_RUN_ID="verify-$(date +%Y%m%d-%H%M%S)"` so concurrent runs do not share state.
- Launch Tachyon with `.agents/skills/verify-tachyon/scripts/control-tachyon launch` (uses a disposable SQLite database under `/tmp/tachyon-verify-run-$TACHYON_VERIFY_RUN_ID/` and three ephemeral loopback ports).
- Run `.agents/skills/verify-tachyon/scripts/control-tachyon doctor` and require all checks (`process`, `binary`, `ports`, `control plane health`, `sqlite db`) to report `ok`.
- Never drive an instance that was not started by this verification run.

## Driving conventions

- Start every recipe from the baseline state unless its preconditions specify launch flags (such as `--dev-bypass`, `--local-slots`, `--webhook-max-bytes`, `--no-webhook-secret`, or `--github-api-url`).
- Prefer stable route paths, HTTP status codes, JSON DTO fields, CLI flags, and SQLite column names over fragile log formatting.
- Treat every command as literal. Keep quoted headers and flags unchanged.
- Run HTTP actions through `.agents/skills/verify-tachyon/scripts/control-tachyon http <surface> <METHOD> <PATH>`.
- Run terminal CLI actions through `.agents/skills/verify-tachyon/scripts/control-tachyon cli -- <args>`.
- Run read-only DB assertions through `.agents/skills/verify-tachyon/scripts/control-tachyon db "<sql>"`.
- Run `.agents/skills/verify-tachyon/scripts/control-tachyon cleanup` after finishing or failing; cleanup removes scratch run state and never deletes proof artifacts in `$EVIDENCE_DIR`.

## Proof and skip reporting

- Capture the user action and the resulting state, not only a final `200 OK` summary.
- HTTP proof includes the request target/headers (with secrets redacted or synthetic per-run), status line, relevant response headers, and response body.
- CLI proof includes the command, stdout, stderr, and exit code.
- Persistence proof includes a read-only SQLite query showing the stored rows alongside the startup or API observation.
- Record the feature ID and entry point used with every artifact under `$EVIDENCE_DIR/<feature-slug>/`.
- Report an unreachable path with the attempted command and the unmet precondition.
- Do not report a skipped entry point as verified through a different path.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph describing the user-visible behavior. It then uses exactly four H2 sections in this order.

1. `Sub-features` lists short IDs with one line for each behavior.
2. `How to get to it (user POV)` lists every user entry point.
3. `Driving it with control-tachyon` starts with `Preconditions:` and uses labeled bullets that pair each user action with an exact command and observable result.
4. `Gotchas` lists traps that can waste or invalidate a verification run.

Keep implementation details out of the map. Name only user paths, stable handles, required state, commands, and observable proof.

## Features

- [Control Plane auth and health](./control-plane-auth-and-health.md) covers Tailscale IAP fail-closed auth, allowlist normalization, loopback dev bypass, JSON API health/version endpoints, and the Inertia UI root.
- [Webhook Ingress](./webhook-ingress.md) covers `POST /webhooks/github` HMAC-SHA256 verification, body-size caps, fail-closed secret handling, surface isolation, `workflow_job` admission control and monotonic projection with `RunJobWorkflow` enqueueing, and installation lifecycle soft-suspension.
- [Repository management](./repository-management.md) covers `/api/v1/repos` list, `?available=true` level-based GitHub sync with `ETag` revalidation, registration, RFC 7396 merge-patch with write-only `extra_env`, pause/resume, and guarded removal.
- [Control-Plane Read-and-Act API](./control-plane-read-and-act.md) covers `/api/v1/poll` List-Watch blocking queries (`since`, capped `wait`, `fail_fast`), `/api/v1/runs` keyset pagination, `/api/v1/runs/lookup` with failed-step `error_tail`, idempotent `/api/v1/jobs/{id}/cancel` and `/api/v1/runs/{id}/rerun`, and `/api/v1/host/{status,drain,resume}` telemetry and cordon/drain.
- [Container Ingress](./container-ingress.md) covers `GET /v1/cache/health` `CacheJobToken` bearer auth, challenge headers, expiry/tamper rejection, and surface isolation.
- [Local NVMe Cache Server and Evictor](./cache-server.md) covers `/api/v1/cache` stats, `/api/v1/cache/prune` manual eviction/orphan sweep, `/v1/cache/blobs/{entry_id}` capability auth, and `cache_entries` schema/index migrations.
- [Job Logs, Wire Tap Projection, and Resumable SSE Hub](./job-logs-and-sse.md) covers `/api/v1/jobs/{id}/logs` (`step`, `failed_only`, `tail`), `/api/v1/jobs/{id}/logs/stream` (`Last-Event-ID` + terminal `complete`), `tachyon logs`, and deduplicated step events.
- [CLI health and version](./cli-health-and-version.md) covers `tachyon version` and `tachyon health` text/JSON outputs and error handling.
- [Repository Workflow Doctor](./repo-doctor.md) covers `tachyon repo doctor [--fix]` live/CLI/offline label resolution, lossless YAML diagnostics, unified diffs, atomic fixes, and idempotency.
- [Database and local node bootstrap](./database-and-local-node-bootstrap.md) covers fresh SQLite WAL migrations, startup local runner node detection, and idempotent slot reconciliation.
- [GitHub App pairing and live webhook reload](./github-app-pairing.md) covers `GET /api/v1/github/status`, manual envelope-encrypted import (`POST /api/v1/github/setup`), Manifest CSRF state initiation (`POST /api/v1/github/manifest`), and live Webhook Ingress HMAC reload without restarting.
