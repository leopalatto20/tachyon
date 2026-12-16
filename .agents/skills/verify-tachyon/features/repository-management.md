# Repository management

Control Plane exposes the opt-in repository API under `/api/v1/repos`: list registered repositories with redacted `extra_env` keys, reconcile installations and accessible repositories against GitHub on demand (`?available=true`), register a repository from an active installation, apply RFC 7396 merge patches, pause/resume, and remove repositories that have no active jobs.

## Sub-features

- `repo-list` `GET /api/v1/repos` returns registered repositories with `extra_env_keys` only (never values).
- `repo-available-sync` `GET /api/v1/repos?available=true` upserts `github_installations`, soft-suspends installations GitHub no longer lists, and returns accessible repositories annotated with `registered` / `repository_id` / `enabled`.
- `repo-available-etag` repeated syncs revalidate with `If-None-Match` and replay cached listings on `304`.
- `repo-add` `POST /api/v1/repos` registers by `github_repo_id` or case-insensitive `full_name` with validated defaults; returns `201`.
- `repo-add-invalid` invalid config returns `422` (`invalid_request`); malformed JSON or unknown fields return `400`; an already-registered repository returns `409`.
- `repo-patch` `PATCH /api/v1/repos/{id}` merge-patch: omitted fields preserved; `extra_env` keys set by string and deleted by `null`; `enabled` is rejected with `422`.
- `repo-pause-resume` `POST /api/v1/repos/{id}/pause` and `/resume` toggle `enabled` without touching config; resume refuses `409` while the installation is suspended.
- `repo-delete` `DELETE /api/v1/repos/{id}` returns `409` while any job is `queued`/`in_progress`, otherwise `204` (cascades finished history).
- `repo-unpaired` `?available=true` and `POST` return `409` before a GitHub App is paired.

## How to get to it (user POV)

- Control Plane HTTP with `Tailscale-User-Login: alice@example.com`: `GET/POST /api/v1/repos`, `PATCH/DELETE /api/v1/repos/{id}`, `POST /api/v1/repos/{id}/pause`, `POST /api/v1/repos/{id}/resume`.
- SQLite read-only inspection: `repositories`, `github_installations`.

## Driving it with control-tachyon

Preconditions:

- Start the loopback GitHub mock: `MOCK_DIR=/tmp/tachyon-mock-github-$TACHYON_VERIFY_RUN_ID; mkdir -p $MOCK_DIR; .agents/skills/verify-tachyon/scripts/mock-github init-fixture $MOCK_DIR/fixture.json; nohup .agents/skills/verify-tachyon/scripts/mock-github serve --fixture $MOCK_DIR/fixture.json --port-file $MOCK_DIR/port >/dev/null 2>&1 & echo $! > $MOCK_DIR/pid`, then wait until `$MOCK_DIR/port` is non-empty.
- Launch with `.agents/skills/verify-tachyon/scripts/control-tachyon launch --no-webhook-secret --github-api-url "http://127.0.0.1:$(cat $MOCK_DIR/port)"` and require `doctor` to report all checks `ok`.
- Pair an App with a throwaway RSA key via `POST /api/v1/github/setup` (see [GitHub App pairing](./github-app-pairing.md)); the default fixture exposes installation `1001` (`acme-org`) with repositories `501` `acme-org/tachyon` and `502` `acme-org/runner-images`.

- **Available sync (`repo-available-sync`).** Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET '/api/v1/repos?available=true' -H "Tailscale-User-Login: alice@example.com"`. HTTP `200` with both repositories, `"registered":false`, `"github_installation_id":1001`; `db "SELECT github_installation_id, account_login, suspended_at FROM github_installations;"` shows `1001 acme-org` with empty `suspended_at`.
- **ETag revalidation (`repo-available-etag`).** Repeat the request. The response is identical and `$MOCK_DIR/fixture.json.log` shows `304 if-none-match="…"` lines for `/app/installations` and `/installation/repositories`, with a single `access_tokens` exchange.
- **Register (`repo-add`).** `POST /api/v1/repos` with `--data-raw '{"full_name":"ACME-ORG/tachyon","labels":["gpu"],"max_concurrency":3,"docker_enabled":true,"timeout_seconds":7200,"extra_env":{"API_TOKEN":"live-s3cr3t","REGION":"eu-west-1"}}'`. HTTP `201` with `"extra_env_keys":["API_TOKEN","REGION"]` and no `live-s3cr3t` in the body; `db "SELECT instr(extra_env_enc,'live-s3cr3t') FROM repositories;"` returns `0`.
- **Validation (`repo-add-invalid`).** `{"full_name":"acme-org/tachyon","max_concurrency":0}` and `{"full_name":"acme-org/tachyon","extra_env":{"GITHUB_TOKEN":"x"}}` and `{"full_name":"evil/other"}` each return `422`; `{nope` returns `400`; re-registering `{"github_repo_id":501}` returns `409`.
- **Merge patch (`repo-patch`).** `PATCH /api/v1/repos/1 -H "Content-Type: application/merge-patch+json" --data-raw '{"max_concurrency":4,"extra_env":{"REGION":null,"NEW_KEY":"fresh-value"}}'`. HTTP `200`, `"max_concurrency":4`, `"labels":["gpu"]` preserved, `"extra_env_keys":["API_TOKEN","NEW_KEY"]`. `--data-raw '{"enabled":false}'` returns `422`; `PATCH /api/v1/repos/999` returns `404`.
- **Pause/resume (`repo-pause-resume`).** `POST /api/v1/repos/1/pause` returns `"enabled":false` with config intact; `POST /api/v1/repos/1/resume` returns `"enabled":true`.
- **Removal (`repo-delete`).** With a `queued` job admitted through [Webhook Ingress](./webhook-ingress.md), `DELETE /api/v1/repos/1` returns `409` (`"conflict"`); after the job completes it returns `204` and `GET /api/v1/repos` returns `[]`.
- **Proof.** Save transcripts under `$EVIDENCE_DIR/repository-management/transcript.txt` and copy `$MOCK_DIR/fixture.json.log` to `$EVIDENCE_DIR/repository-management/mock-github.log` before stopping the mock (`kill "$(cat $MOCK_DIR/pid)"`).

## Gotchas

- Without `--github-api-url`, `?available=true` and `POST /api/v1/repos` call the real `https://api.github.com` and fail with `502` (or `409` before pairing).
- `mock-github` writes its port to `--port-file` only after binding; read it after the file is non-empty or launch races to an empty URL.
- The fixture file is re-read on every request; edit it to simulate a rename or a removed installation between syncs.
- `DELETE` cascades the repository's finished job history and cache entries. Pause instead to keep history.
- `github_installation_id` in responses is GitHub's installation id, not the local `github_installations.id`.
