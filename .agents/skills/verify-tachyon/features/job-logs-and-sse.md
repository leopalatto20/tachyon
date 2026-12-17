# Job Logs, Wire Tap Projection, and Resumable SSE Hub

Tachyon persists masked, step-indexed NVMe logs (`<logs_dir>/<job_id>.log` + `<job_id>.idx`) from non-blocking proxy Wire Tap streams and demultiplexed container `StdOut`/`StdErr`, serves direct-seek REST log queries on `GET /api/v1/jobs/{id}/logs` (`step`, `failed_only`, `tail`, `after_seq`), exposes list-then-watch resumable SSE streams on `GET /api/v1/jobs/{id}/logs/stream` (`Last-Event-ID` + terminal `complete`), and provides `tachyon logs <job_id>` in the CLI.

## Sub-features

- `job-logs-auth` enforces Tailscale IAP allowlist authentication on `/api/v1/jobs/{id}/logs` and `/api/v1/jobs/{id}/logs/stream` (`401` without header).
- `job-logs-not-found` returns HTTP `404 Not Found` with structured `ApiErrorResponse` (`not_found`) for unknown workflow job IDs.
- `job-logs-rest-query` returns HTTP `200 OK` with `JobLogsResponse` (`job_id`, `total_lines`, `truncated`, `steps`, `lines`) for tracked workflow jobs and honors `step`, `failed_only`, and `tail` filters.
- `job-logs-sse-stream` serves `text/event-stream` on `GET /api/v1/jobs/{id}/logs/stream`, validates `Last-Event-ID` (returning `400` on invalid headers), and emits a terminal `event: complete` frame for settled jobs.
- `job-logs-cli` runs `tachyon logs <job_id> [--host ...] [--step N] [--failed-only] [--tail N] [--follow] [--json]` against the Control Plane.

## How to get to it (user POV)

- Call `GET /api/v1/jobs/{id}/logs` (optional `?step=<n>&failed_only=true&tail=<n>`) and `GET /api/v1/jobs/{id}/logs/stream` (optional `Last-Event-ID: <seq>` header) on the Control Plane listener (`PORT`, default `8000`) with an allowlisted `Tailscale-User-Login` header (or loopback dev bypass).
- Run `tachyon logs <job_id> --host <control_plane_url> [--step N] [--failed-only] [--tail N] [--follow] [--json]`.
- Run `tachyon-server logs:prune [--retention-days <days>]` for manual NVMe log retention pruning.

## Driving it with control-tachyon

Preconditions:

- Tachyon is launched with `.agents/skills/verify-tachyon/scripts/control-tachyon launch --dev-bypass`.
- `.agents/skills/verify-tachyon/scripts/control-tachyon doctor` reports all checks `ok`.
- `eval "$(.agents/skills/verify-tachyon/scripts/control-tachyon env)"` is loaded in the shell.

- **Unknown job returns `404`.** Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET /api/v1/jobs/999999/logs`. HTTP `404 Not Found` is returned with `"code":"not_found"`.
- **Invalid `Last-Event-ID` rejected (`400`).** After creating a tracked job via Webhook Ingress (or existing job `1`), run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET /api/v1/jobs/1/logs/stream -H "Last-Event-ID: not-a-number"`. HTTP `400 Bad Request` is returned with `"code":"invalid_request"`.
- **Tracked job REST logs (`GET /api/v1/jobs/{id}/logs`).** Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET "/api/v1/jobs/1/logs?step=1&tail=5"`. HTTP `200 OK` is returned with `JobLogsResponse` JSON (`job_id`, `total_lines`, `truncated`, `steps`, `lines`).
- **Settled job SSE stream (`GET /api/v1/jobs/{id}/logs/stream`).** For a terminal job (`completed` / `cancelled` / `failed`), run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET /api/v1/jobs/1/logs/stream -H "Last-Event-ID: 0"`. HTTP `200 OK` with `content-type: text/event-stream` is returned, ending cleanly with `event: complete` containing `job_id`, `status`, `conclusion`, and `last_seq`.
- **CLI `tachyon logs`.** Run `.agents/skills/verify-tachyon/scripts/control-tachyon cli -- --host "$CONTROL_PLANE_URL" --json logs 1 --tail 5`. Exits `0` and prints valid `JobLogsResponse` JSON. Run with `--follow` to stream JSON Lines ending with `event: "complete"`.
- **Proof.** Save all HTTP responses, SSE frames, CLI stdout/stderr, and SQLite `workflow_jobs` + `job_events` rows under `$EVIDENCE_DIR/job-logs-and-sse/transcript.txt`.

## Gotchas

- `GET /api/v1/jobs/{id}/logs/stream` keeps the HTTP connection open for `in_progress` / `queued` jobs until the job settles; pass `--max-time` to `curl` if probing a non-terminal job, or deliver a `workflow_job` `completed` webhook first to observe the terminal `event: complete` frame and clean stream close.
- Launch with `--dev-bypass` when driving `tachyon logs` from the CLI over loopback without Tailscale Serve.
