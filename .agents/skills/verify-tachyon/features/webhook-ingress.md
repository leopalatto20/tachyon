# Webhook Ingress

Webhook Ingress accepts signed GitHub webhook deliveries on a dedicated loopback listener (`POST /webhooks/github`), enforces raw-body size limits and HMAC-SHA256 signatures before accepting payloads, and rejects all other routes and methods with `404`.

## Sub-features

- `wh-valid-signature` accepts `POST /webhooks/github` with a valid `X-Hub-Signature-256` and returns `202 Accepted` with `{"status":"accepted"}`.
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
- **Valid signature.** Sign the exact raw body with the run's secret and deliver it. Run `BODY='{"action":"queued","workflow_job":{"id":42}}'` and `SIG="$(.agents/skills/verify-tachyon/scripts/control-tachyon sign-webhook "$BODY")"` and `.agents/skills/verify-tachyon/scripts/control-tachyon http webhook POST /webhooks/github -H "Content-Type: application/json" -H "X-Hub-Signature-256: $SIG" --data-raw "$BODY"`. HTTP `202 Accepted` is returned with `{"status":"accepted"}`.
- **Surface isolation.** Probe a Control Plane path and wrong HTTP method on the Webhook port. Run `.agents/skills/verify-tachyon/scripts/control-tachyon http webhook GET /api/v1/health` and `.agents/skills/verify-tachyon/scripts/control-tachyon http webhook GET /webhooks/github`. Both return HTTP `404 Not Found` with `{"code":"not_found","message":"route not found"}`.
- **Body cap enforcement.** Launch an isolated run with `--run-id "${TACHYON_VERIFY_RUN_ID}-cap" --webhook-max-bytes 64`, run `doctor`, send a 128-byte body to `POST /webhooks/github`, and assert HTTP `413 Payload Too Large` before cleaning up that run.
- **Unconfigured secret fail-closed.** Launch an isolated run with `--run-id "${TACHYON_VERIFY_RUN_ID}-nosecret" --no-webhook-secret`, run `doctor`, send a `POST /webhooks/github`, and assert HTTP `503 Service Unavailable` with `"webhook secret is not configured"` before cleaning up that run.
- **Proof.** Save all request/response transcripts under `$EVIDENCE_DIR/webhook-ingress/transcript.txt`.

## Gotchas

- `X-Hub-Signature-256` is computed over the exact raw request bytes. Using `curl -d` instead of `--data-raw` can strip newlines and cause a false `401`.
- The webhook secret is stored encrypted with `APP_KEY` in `TACHYON_GITHUB_WEBHOOK_SECRET_ENCRYPTED`; `control-tachyon launch` handles this automatically per run.
- Never reuse the Control Plane port for webhook requests — Webhook Ingress is a separate TCP listener.
