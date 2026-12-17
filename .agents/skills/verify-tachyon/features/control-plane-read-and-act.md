# Control-Plane Read-and-Act API

The Control Plane exposes a List-Watch blocking query over `job_events` (`GET /api/v1/poll`), a synthetic workflow-run read model projected from `workflow_jobs` (`GET /api/v1/runs`, `GET /api/v1/runs/lookup`), idempotent control commands that reconcile local executors with GitHub (`POST /api/v1/jobs/{id}/cancel`, `POST /api/v1/runs/{id}/rerun`), and USE-style host telemetry with operational cordon/drain (`GET /api/v1/host/status`, `POST /api/v1/host/drain`, `POST /api/v1/host/resume`). All bodies are `tachyon-shared` DTOs.

## Sub-features

- `cpra-poll-wakeup` a `GET /api/v1/poll?repo=<owner/name|id>&run_id=<id>&since=<cursor>&wait=<secs>` blocks until a matching event commits and returns `PollResponse` (`cursor`, `done`, `failed`, `timed_out`, `events`, `summary`) right after it, not at the deadline.
- `cpra-poll-timeout` with no new events the poll returns at `min(wait, TACHYON_POLL_MAX_WAIT_SECONDS)` (default cap `60`) with `"timed_out":true`, `events: []`, and `cursor` equal to `since`.
- `cpra-poll-fail-fast` `fail_fast=true` returns immediately with `"failed":true` once any polled job has a failing conclusion, even with no new events; without it the poll keeps waiting.
- `cpra-poll-invalid` more or fewer than one of `sha` / `branch` / `run_id` returns `400 invalid_request`; an unknown `repo` returns `404 not_found`.
- `cpra-runs-list` `GET /api/v1/runs?repo=&branch=&sha=&limit=&cursor=` lists run attempts newest first with rolled-up `status`/`conclusion`/`jobs` counts and an opaque `next_cursor`; pages do not shift when newer runs arrive; a malformed `cursor` returns `400`.
- `cpra-runs-lookup` `GET /api/v1/runs/lookup?repo=&sha=|branch=|run_id=` returns the latest attempt (`run`) with `jobs[].failed_steps[]` (`number`, `name`, `conclusion`, `error_tail`); `branch` resolves to the branch's newest head SHA; no match returns `404`.
- `cpra-job-cancel` `POST /api/v1/jobs/{id}/cancel` calls GitHub's run cancel, then signals the local executor or marks the job `cancelled` with a `job_completed` event; repeating it returns `"outcome":"already_terminal"` without calling GitHub; GitHub `409` still cancels locally; other upstream errors return `502` and leave the job unchanged; unknown ids return `404`.
- `cpra-run-rerun` `POST /api/v1/runs/{run_id}/rerun` (optional `{"failed_only":true}`) returns `requested`, `already_running` (run still active, or GitHub answers `403/409` "already running"), or `no_failed_jobs` (green run with `failed_only`) without an upstream call for the last two local cases; unknown runs return `404`; unknown body fields return `400`.
- `cpra-host-status` `GET /api/v1/host/status` reports `node` (status, capability `labels`, cores, memory, `max_slots`), `utilization` (`cpu_percent`, `memory_percent`, `disk_percent` of the cache filesystem, `slots_busy`/`slots_total`/`slot_percent`), `saturation` (`queued_jobs`, `in_progress_jobs`), and `cache` (`hits`, `misses`, `hit_ratio` since process start, `null` before the first lookup).
- `cpra-host-drain` `POST /api/v1/host/drain` sets `runner_nodes.status = draining` (`"changed":true`, then `false` on repeat) without stopping the process; new `queued` webhooks ack `ignored` with `runner_node_unavailable`.
- `cpra-host-resume` `POST /api/v1/host/resume` sets `status = online` (`changed` reflects the transition) and always wakes the embedded worker pool so jobs parked in backoff are promoted immediately.

## How to get to it (user POV)

- Control Plane HTTP with an allowlisted `Tailscale-User-Login` header: `GET /api/v1/poll`, `GET /api/v1/runs`, `GET /api/v1/runs/lookup`, `POST /api/v1/jobs/{id}/cancel`, `POST /api/v1/runs/{id}/rerun`, `GET /api/v1/host/status`, `POST /api/v1/host/drain`, `POST /api/v1/host/resume`.
- Jobs and events enter through signed `workflow_job` deliveries on Webhook Ingress (`POST /webhooks/github`).

## Driving it with control-tachyon

Preconditions:

- Follow the [Repository management](./repository-management.md) preconditions: start the loopback `mock-github` (it also serves `.../actions/runs/{id}/cancel|rerun|rerun-failed-jobs`), launch with `--no-webhook-secret --github-api-url "http://127.0.0.1:$(cat $MOCK_DIR/port)"`, require `doctor` all `ok`, pair via `POST /api/v1/github/setup` with webhook secret `live-verify-secret`, `GET /api/v1/repos?available=true`, then `POST /api/v1/repos` with `{"full_name":"acme-org/tachyon"}`.
- Build `workflow_job` bodies as in [Webhook Ingress](./webhook-ingress.md) with host-matching labels (`["self-hosted","macOS","ARM64"]` on Apple Silicon) and sign them with `sign-webhook --secret live-verify-secret`. Deliver `in_progress` first for jobs you want to stay running: a `queued` delivery enqueues `RunJobWorkflow`, which settles the job on its own when Docker or JIT minting is unavailable.
- The full scripted journey used for the last verification lives in `$EVIDENCE_DIR/control-plane-read-and-act/drive.sh`; the steps below are its user-visible checkpoints.

- **Host baseline (`cpra-host-status`).** `http control GET /api/v1/host/status`. HTTP `200`; `node.labels` equals `db "SELECT labels_json FROM runner_nodes;"`, `utilization.slots_total` equals `TACHYON_LOCAL_SLOTS`, all percentages are within `0..=100`, `cache.hit_ratio` is `null` on a fresh instance.
- **Cordon (`cpra-host-drain`).** `http control POST /api/v1/host/drain` twice: `{"status":"draining","changed":true}` then `"changed":false`. A signed `queued` delivery acks `{"status":"ignored",…,"reason":"runner_node_unavailable"}`; `db "SELECT status FROM runner_nodes;"` shows `draining`.
- **Uncordon (`cpra-host-resume`).** `http control POST /api/v1/host/resume` twice: `{"status":"online","changed":true}` then `"changed":false`.
- **Instant wakeup (`cpra-poll-wakeup`).** Deliver `in_progress` for job `301` / run `6101`, read `SINCE=$(db "SELECT MAX(id) FROM job_events;")`, start `http control GET "/api/v1/poll?repo=acme-org/tachyon&run_id=6101&since=$SINCE&wait=20"` in the background, wait 1s (it is still blocked), then deliver `completed` `failure` with a failed step. The poll returns ~0.1s after the delivery with `"done":true,"failed":true,"timed_out":false`, `step_started` / `step_failed` / `job_completed` events, and `cursor` equal to the last event id.
- **Bounded wait (`cpra-poll-timeout`).** Deliver `in_progress` for job `302` / run `6102`, then poll it with `since=<MAX(id)>&wait=2`. Returns after ~2.0s with `"timed_out":true`, `events: []`.
- **Fail fast (`cpra-poll-fail-fast`).** `GET /api/v1/poll?repo=acme-org/tachyon&sha=<sha shared by runs 6101 and 6102>&since=<MAX(id)>&wait=20&fail_fast=true` returns in well under a second with `"failed":true,"done":false,"timed_out":false` and both runs in `summary.runs`.
- **Invalid scope (`cpra-poll-invalid`).** Passing both `sha` and `run_id` returns `400` (`specify exactly one of …`); `repo=acme-org/missing` returns `404`.
- **Lookup (`cpra-runs-lookup`).** `GET /api/v1/runs/lookup?repo=acme-org/tachyon&run_id=6101` returns `run.conclusion:"failure"` and `jobs[0].failed_steps[0]` for step 1; `?branch=main` returns the newest run on `main`.
- **Keyset pages (`cpra-runs-list`).** After two more `completed` `success` runs, `GET /api/v1/runs?repo=acme-org/tachyon&limit=2` returns the two newest runs and `next_cursor`; passing it back returns the next two older runs; `?cursor=bogus` returns `400`.
- **Cancel (`cpra-job-cancel`).** `POST /api/v1/jobs/<id of 302>/cancel` returns `"outcome":"cancelled","upstream_run_cancelled":true,"status":"cancelled"`; repeating it returns `"outcome":"already_terminal","upstream_run_cancelled":false`; `$MOCK_DIR/fixture.json.log` shows exactly one `POST …/runs/6102/cancel 202`; `db "SELECT event_type, message FROM job_events WHERE workflow_job_id = <id>;"` ends with `job_completed … cancelled via control plane`. `POST /api/v1/jobs/999999/cancel` returns `404`.
- **Rerun (`cpra-run-rerun`).** `POST /api/v1/runs/6101/rerun --data-raw '{"failed_only":true}'` → `requested` (mock log `…/rerun-failed-jobs 201`); green run with `failed_only` → `no_failed_jobs`; a run with an `in_progress` job → `already_running`; with `"run_action_failures":{"6104":[403,"This workflow is already running"]}` in the fixture, `POST /api/v1/runs/6104/rerun` → `already_running`; `POST /api/v1/runs/1/rerun` → `404`.
- **Proof.** Save the transcript, `drive.sh`, the poll timing files, `$MOCK_DIR/fixture.json.log`, and a `$SERVER_LOG` excerpt under `$EVIDENCE_DIR/control-plane-read-and-act/`, then run `cleanup` and confirm they remain.

## Gotchas

- `wait` is whole seconds and is silently capped by `TACHYON_POLL_MAX_WAIT_SECONDS`; pass `curl --max-time` above the cap when probing.
- `done` requires every polled job to be terminal and every event up to `cursor` delivered; with more than 500 pending events keep polling with the returned `cursor`.
- `failed` wins over `timed_out`, which wins over `done`, when mapping to CLI exit codes (`1` / `3` / `0`).
- `RecvError::Lagged` re-sync needs a burst of more than 1024 broadcasts while a poll is blocked; it is covered by `tests/integration/control_plane_api.rs` and cannot be driven reliably through webhooks.
- Resume waking parked jobs needs a job released into backoff while drained; live webhooks cannot create one because admission refuses `queued` while draining, so this path is covered by `drain_and_resume_are_idempotent_and_resume_wakes_queued_jobs`.
- Webhook-projected `step_failed` events carry an empty `error_tail`; tails are only filled from Wire Tap log ingestion during real container runs.
- A process restart re-bootstraps the local node as `online`, so an operator drain does not survive a restart.
- Cache `hits`/`misses` are in-process counters that reset on restart; persisted per-entry `hit_count` stays on `GET /api/v1/cache`.
