# CLI health and version

The `tachyon` CLI lets an operator print CLI version metadata and probe a running Tachyon Control Plane's `/api/v1/health` endpoint in human-readable or JSON format, returning non-zero exit codes with actionable errors on bad URLs or rejected requests.

## Sub-features

- `cli-version-text` prints `tachyon <version>` with exit code `0`.
- `cli-version-json` prints `{"name":"tachyon","version":"<version>"}` with exit code `0`.
- `cli-health-text` probes `/api/v1/health` and prints `tachyon-server <version> (Ok)` with exit code `0`.
- `cli-health-json` probes `/api/v1/health` and prints the `HealthResponse` JSON DTO with exit code `0`.
- `cli-health-auth-error` exits non-zero and reports HTTP `401` when probing a Control Plane without dev bypass or Tailscale Serve auth.
- `cli-health-invalid-url` exits non-zero and reports an invalid URL error when `--url` lacks `http://` or `https://`.

## How to get to it (user POV)

- Run `tachyon version` or `tachyon version --json` in a terminal.
- Run `tachyon health --url <control-plane-url>` or `tachyon health --url <control-plane-url> --json` in a terminal.

## Driving it with control-tachyon

Preconditions:

- Workspace binaries are built (`cargo build --workspace`).
- For live `health` success checks, Tachyon is launched with loopback dev bypass: `.agents/skills/verify-tachyon/scripts/control-tachyon launch --dev-bypass`.
- `.agents/skills/verify-tachyon/scripts/control-tachyon doctor` reports all checks `ok`.
- `eval "$(.agents/skills/verify-tachyon/scripts/control-tachyon env)"` is loaded in the shell.

- **Version text.** Run `.agents/skills/verify-tachyon/scripts/control-tachyon cli -- version`. Exit code `0`; stdout matches `tachyon 0.1.0`.
- **Version JSON.** Run `.agents/skills/verify-tachyon/scripts/control-tachyon cli -- version --json`. Exit code `0`; stdout parses as JSON with `"name":"tachyon"` and `"version":"0.1.0"`.
- **Health text.** Run `.agents/skills/verify-tachyon/scripts/control-tachyon cli -- health --url "$CONTROL_PLANE_URL"`. Exit code `0`; stdout matches `tachyon-server 0.1.0 (Ok)`.
- **Health JSON.** Run `.agents/skills/verify-tachyon/scripts/control-tachyon cli -- health --url "$CONTROL_PLANE_URL" --json`. Exit code `0`; stdout parses as JSON with `"status":"ok"` and `"service":"tachyon-server"`.
- **Invalid URL error.** Run `.agents/skills/verify-tachyon/scripts/control-tachyon cli -- health --url "ftp://127.0.0.1:8000"`. Exit code is `1` and stderr reports `invalid server URL`.
- **Unauthenticated Control Plane error.** Launch a second run without `--dev-bypass` (or probe a default run), run `tachyon health --url <url>`, and verify exit code `1` with stderr reporting `server returned HTTP 401`.
- **Proof.** Record every command, stdout, stderr, and exit code under `$EVIDENCE_DIR/cli-health-and-version/transcript.txt`.

## Gotchas

- `tachyon health` defaults to `http://127.0.0.1:8000` when `--url` is omitted. Always pass `--url "$CONTROL_PLANE_URL"` against a verification instance so you do not accidentally hit an unrelated server on port `8000`.
- `tachyon health` does not inject `Tailscale-User-Login` headers. Against a local verification instance, `health` only succeeds when the server is launched with `--dev-bypass`.
