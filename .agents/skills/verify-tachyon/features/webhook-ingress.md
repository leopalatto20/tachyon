# Webhook Ingress

Webhook Ingress accepts signed GitHub webhook deliveries on a dedicated loopback listener (`POST /webhooks/github`), enforces raw-body size limits and HMAC-SHA256 signatures before accepting payloads, rejects all other routes and methods with `404`, and fast-ACKs every verified delivery with `200` after admission control, monotonic `workflow_job` projection, and installation lifecycle handling (no outbound GitHub calls).

## Sub-features

- `wh-valid-signature` accepts `POST /webhooks/github` with a valid `X-Hub-Signature-256` and `X-GitHub-Event: ping`, returning `200` with `{"status":"ignored","event":"ping","reason":"event_unhandled"}`; a verified delivery without `X-GitHub-Event` returns `400`.
- `wh-admit-queued` a `workflow_job` `queued` delivery for an enabled, label-matched registered repository returns `{"status":"processed",…,"workflow_job_id":N}`, writes a `queued` `workflow_jobs` row, one `job_queued` `job_events` row, and one `tachyon.run_job_workflow` row in `jobs`.
- `wh-admission-ignored` unregistered repo, paused repo, suspended installation, non-`online` local node, label mismatch (canonical `X64`=`x86_64`, `ARM64`=`aarch64`, case-insensitive against node ∪ repo labels), and `waiting` actions return `200` `"status":"ignored"` with a `reason` and write nothing.
- `wh-idempotent` duplicate deliveries and repeated step payloads never add rows, events, or queued jobs (`job_events.dedup_key`).
- `wh-out-of-order` `completed` before `queued` upserts a terminal row; late `queued`/`in_progress` never regress status or enqueue work.
- `wh-cancelled` `completed` with `conclusion: cancelled` sets `status = cancelled` and fires the job's cancellation token (token firing is covered by `tests/github_webhooks.rs`; no executor registers tokens until `T-08`).
- `wh-installation-lifecycle` `installation` `suspend`/`deleted` soft-suspend (`suspended_at`), disable child repositories, keep job history, and evict cached tokens; `created`/`unsuspend`/`new_permissions_accepted` upsert the installation; `installation_repositories` `removed` disables repositories and `added` stays opt-in.
- `wh-missing-signature` rejects unsigned requests with `401` and `unauthenticated`.
- `wh-invalid-signature` rejects requests signed with the wrong secret or tampered body with `401`.
- `wh-body-limit` rejects payloads exceeding `TACHYON_WEBHOOK_MAX_BODY_BYTES` with `413 Payload Too Large`.
- `wh-surface-isolation` returns `404` for non-webhook paths (such as `/api/v1/health`) and non-`POST` methods (such as `GET /webhooks/github`).
- `wh-missing-secret` fails closed with `503 Service Unavailable` when `TACHYON_GITHUB_WEBHOOK_SECRET_ENCRYPTED` is unset.

## How to get to it (user POV)

- Deliver a signed GitHub webhook via `POST /webhooks/github` to the Webhook Ingress listener (`TACHYON_WEBHOOK_PORT`, default `8001`).

## Driving it with control-tachyon

Preconditions:

- Tachyon is launched with `.agents/skills/verify-tachyon/scripts/control-tachyon launch`.
- `.agents/skills/verify-tachyon/scripts/control-tachyon doctor` reports all checks `ok`.
- `eval "$(.agents/skills/verify-tachyon/scripts/control-tachyon env)"` is loaded in the shell.

- **Missing signature.** Send a JSON payload with no signature header. Run `.agents/skills/verify-tachyon/scripts/control-tachyon http webhook POST /webhooks/github -H "Content-Type: application/json" --data-raw '{"action":"queued"}'`. HTTP `401 Unauthorized` is returned with `{"code":"unauthenticated","message":"missing X-Hub-Signature-256 header"}`.
- **Invalid signature.** Sign with the wrong secret. Run `BAD_SIG="$(.agents/skills/verify-tachyon/scripts/control-tachyon sign-webhook --secret wrong-secret '{"action":"queued"}')"` and `.agents/skills/verify-tachyon/scripts/control-tachyon http webhook POST /webhooks/github -H "Content-Type: application/json" -H "X-Hub-Signature-256: $BAD_SIG" --data-raw '{"action":"queued"}'`. HTTP `401 Unauthorized` is returned with `{"code":"unauthenticated","message":"invalid webhook signature"}`.
- **Valid signature.** Sign the exact raw body with the run's secret and deliver it. Run `BODY='{"zen":"Design for failure."}'` and `SIG="$(.agents/skills/verify-tachyon/scripts/control-tachyon sign-webhook "$BODY")"` and `.agents/skills/verify-tachyon/scripts/control-tachyon http webhook POST /webhooks/github -H "Content-Type: application/json" -H "X-GitHub-Event: ping" -H "X-Hub-Signature-256: $SIG" --data-raw "$BODY"`. HTTP `200 OK` is returned with `{"status":"ignored","event":"ping","reason":"event_unhandled"}`. The same request without `X-GitHub-Event` returns `400`.
- **Job ingestion journeys (`wh-admit-queued` … `wh-installation-lifecycle`).** Follow the [Repository management](./repository-management.md) preconditions (mock GitHub, `--no-webhook-secret --github-api-url …`, pair with webhook secret `live-verify-secret`, register `acme-org/tachyon` with `"labels":["gpu"]`), then sign each body with `sign-webhook --secret live-verify-secret`. Build `workflow_job` bodies with `"repository":{"id":501,"name":"tachyon","full_name":"acme-org/tachyon","owner":{"login":"acme-org"}}` and job labels matching the host (`["self-hosted","macOS","ARM64","GPU"]` on Apple Silicon; `["self-hosted","Linux","X64"]` on x86_64 Linux). Deliver, in order: `queued` (id 101) twice, `queued` with the other architecture label, `queued` for repository id `777`, `in_progress` (id 101) with steps twice, `completed` `success` (id 104) then `queued` (id 104), `completed` `cancelled` (id 101), a `queued` while paused, then `installation` `suspend` and `deleted` for installation `1001`. Observable results: acks `processed`/`ignored` with `labels_unmatched`, `repository_not_registered`, `repository_paused`; `db "SELECT github_job_id, status, conclusion FROM workflow_jobs;"` shows `101 cancelled cancelled` and `104 completed success`; `db "SELECT workflow_job_id, sequence, event_type, dedup_key FROM job_events ORDER BY 1,2;"` shows gap-free sequences with one row per dedup key; `db "SELECT json_extract(payload,'$.job'), json_extract(payload,'$.data.workflow_job_id') FROM jobs;"` shows exactly one `tachyon.run_job_workflow` for job 1; after `suspend`, `github_installations.suspended_at` is set, `repositories.enabled = 0`, and `workflow_jobs`/`job_events` counts are unchanged after `deleted`.
- **Surface isolation.** Probe a Control Plane path and wrong HTTP method on the Webhook port. Run `.agents/skills/verify-tachyon/scripts/control-tachyon http webhook GET /api/v1/health` and `.agents/skills/verify-tachyon/scripts/control-tachyon http webhook GET /webhooks/github`. Both return HTTP `404 Not Found` with `{"code":"not_found","message":"route not found"}`.
- **Body cap enforcement.** Launch an isolated run with `--run-id "${TACHYON_VERIFY_RUN_ID}-cap" --webhook-max-bytes 64`, run `doctor`, send a 128-byte body to `POST /webhooks/github`, and assert HTTP `413 Payload Too Large` before cleaning up that run.
- **Unconfigured secret fail-closed.** Launch an isolated run with `--run-id "${TACHYON_VERIFY_RUN_ID}-nosecret" --no-webhook-secret`, run `doctor`, send a `POST /webhooks/github`, and assert HTTP `503 Service Unavailable` with `"webhook secret is not configured"` before cleaning up that run.
- **Proof.** Save all request/response transcripts under `$EVIDENCE_DIR/webhook-ingress/transcript.txt` (ingestion journeys under `$EVIDENCE_DIR/webhook-ingestion/transcript.txt`), including the `processed GitHub webhook` lines from `$SERVER_LOG`.

## Gotchas

- `X-Hub-Signature-256` is computed over the exact raw request bytes. Using `curl -d` instead of `--data-raw` can strip newlines and cause a false `401`.
- The webhook secret is stored encrypted with `APP_KEY` in `TACHYON_GITHUB_WEBHOOK_SECRET_ENCRYPTED`; `control-tachyon launch` handles this automatically per run.
- Never reuse the Control Plane port for webhook requests — Webhook Ingress is a separate TCP listener.
- Every verified delivery needs `X-GitHub-Event`; without it the handler returns `400` before any processing.
- After pairing, the paired App's webhook secret replaces the launch secret; sign with `--secret <paired secret>`.
- The bootstrapped local node's labels come from the host (`self-hosted`, `tachyon`, OS, arch). Pick job labels for the host or the delivery is ignored as `labels_unmatched`.
- `installation` `suspend` disables repositories first, so a following `queued` reports `repository_paused`, not `installation_suspended`.
- A duplicate `queued` acks `processed` (it re-projects idempotently); prove idempotency from row counts, not the ack.
