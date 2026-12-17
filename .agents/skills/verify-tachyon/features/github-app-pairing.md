# GitHub App pairing and live webhook reload

Control Plane exposes Tailscale-IAP-protected endpoints for inspecting redacted GitHub App status (`GET /api/v1/github/status`), importing credentials manually (`POST /api/v1/github/setup`), and initiating or completing dynamic GitHub App Manifest registration (`POST /api/v1/github/manifest`, `GET/POST /api/v1/github/manifest/callback`), hot-reloading Webhook Ingress HMAC verification without restarting the server.

## Sub-features

- `gh-status-unconfigured`: `GET /api/v1/github/status` returns `200` with `configured: false` before pairing.
- `gh-setup-manual-import`: `POST /api/v1/github/setup` validates RSA PEM material, persists envelope-encrypted credentials in `github_apps`, and returns strictly redacted status metadata.
- `gh-live-hmac-reload`: Immediately after pairing (without restarting), `POST /webhooks/github` accepts payloads signed with the newly paired webhook secret (`200` with `X-GitHub-Event: ping`) and rejects invalid signatures (`401`).
- `gh-manifest-csrf-start`: `POST /api/v1/github/manifest` auto-populates the webhook URL, persists a server-side CSRF `state_hash` + form payload in `github_manifest_states`, returns `launch_url`, and rejects forged callback states (`400`).
- `gh-manifest-form-launch`: `GET /api/v1/github/manifest/{state}/form` renders an auto-submitting HTML form (`Cache-Control: no-store`, strict CSP) for pending states and rejects forged/expired/consumed states; `tachyon github login --no-open --no-wait` prints the `Launch URL`.

## How to get to it (user POV)

- Control Plane HTTP: `GET /api/v1/github/status`, `POST /api/v1/github/setup`, `POST /api/v1/github/manifest`, `GET /api/v1/github/manifest/{state}/form`, `GET /api/v1/github/manifest/callback`, `POST /api/v1/github/manifest/callback`.
- CLI: `tachyon github status`, `tachyon github login [--no-open] [--no-wait] [--wait N]`.
- Webhook Ingress HTTP: `POST /webhooks/github`.
- SQLite read-only inspection: `github_apps` and `github_manifest_states` tables.

## Driving it with control-tachyon

Preconditions: Launch with `.agents/skills/verify-tachyon/scripts/control-tachyon launch --no-webhook-secret` and confirm `control-tachyon doctor` reports `ok` for all checks.

- **Inspect unconfigured status (`gh-status-unconfigured`):**
  Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET /api/v1/github/status -H "Tailscale-User-Login: alice@example.com"`.
  Observable result: HTTP `200`, JSON body with `"configured":false,"has_private_key":false,"has_webhook_secret":false`.
- **Confirm fail-closed webhook before pairing (`gh-live-hmac-reload`):**
  Run `.agents/skills/verify-tachyon/scripts/control-tachyon http webhook POST /webhooks/github -H "Content-Type: application/json" -H "X-Hub-Signature-256: sha256=0000000000000000000000000000000000000000000000000000000000000000" --data-raw '{"action":"queued"}'`.
  Observable result: HTTP `503` with `"code":"internal"`.
- **Import manual credentials and verify SQLite envelope encryption (`gh-setup-manual-import`):**
  Generate a throwaway 2048-bit RSA key (`openssl genrsa -traditional 2048`) and `POST /api/v1/github/setup` with `-H "Tailscale-User-Login: alice@example.com" -H "Content-Type: application/json"`, then inspect SQLite via `.agents/skills/verify-tachyon/scripts/control-tachyon db "SELECT app_id, slug, configured_via, substr(webhook_secret_enc, 1, 48) FROM github_apps;"`.
  Observable result: HTTP `200` with `"configured":true,"has_private_key":true,"has_webhook_secret":true` (no PEM or webhook secret in response); SQLite row shows envelope-encrypted JSON ciphertext (`"alg":"aes-256-gcm"`) and no plaintext secret.
- **Verify live Webhook Ingress HMAC reload without restart (`gh-live-hmac-reload`):**
  Sign `'{"action":"queued"}'` with the newly imported webhook secret via `.agents/skills/verify-tachyon/scripts/control-tachyon sign-webhook --secret "<imported-secret>" '{"action":"queued"}'` and `POST /webhooks/github` with `-H "X-GitHub-Event: ping"`.
  Observable result: HTTP `200` with `{"status":"ignored","event":"ping","reason":"event_unhandled"}` immediately without restarting `tachyon-server`.
- **Initiate Manifest flow, render server-side launch form, and reject forged CSRF state (`gh-manifest-csrf-start`, `gh-manifest-form-launch`):**
  Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control POST /api/v1/github/manifest -H "Tailscale-User-Login: alice@example.com" -H "Host: tachyon.tailnet.ts.net" -H "Content-Type: application/json" --data-raw '{"app_name":"Tachyon Verify"}'`, then fetch `GET /api/v1/github/manifest/<state>/form`, call `GET /api/v1/github/manifest/forged-state/form`, call `GET /api/v1/github/manifest/callback?code=fake&state=forged-state`, and query `SELECT count(*) FROM github_manifest_states;`.
  Observable result: Manifest start returns HTTP `200` with `"webhook_url":"https://tachyon.tailnet.ts.net/webhooks/github"`, a 64-char `state`, and `"launch_url":"https://tachyon.tailnet.ts.net/api/v1/github/manifest/<state>/form"`; valid form fetch returns HTTP `200` (`text/html; charset=utf-8`, `Cache-Control: no-store`, `<form id="tachyon-manifest-form" method="post"`); forged form and forged callback both return HTTP `400` (`"code":"invalid_request"`); SQLite shows `1` stored state row.

## Gotchas

- Always launch with `--no-webhook-secret` when proving the transition from fail-closed `503` to live-reloaded `200`.
- Passing a non-RSA or malformed PEM to `POST /api/v1/github/setup` fails validation with HTTP `400`; use a real 2048-bit RSA key.
- Completing a real Manifest callback against `https://api.github.com` requires a live one-time GitHub manifest `code`; end-to-end conversion idempotency is covered by the mocked-HTTP suite (`tests/github_credential_broker.rs`).
