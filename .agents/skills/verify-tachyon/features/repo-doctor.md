# Repository Workflow Doctor (`tachyon repo doctor`)

`tachyon repo doctor [--fix]` scans `.github/workflows/*.y(a)ml` losslessly, resolves target runner labels via `--labels` → live `GET /api/v1/host/status` → offline fallback (`["self-hosted", "tachyon"]`), reports SARIF-style JSON or human diagnostics with unified diffs, and atomically applies only safe migrations under `--fix` while remaining strictly idempotent on re-run.

## Sub-features

- `doctor-live-host`: Resolves `target_labels` and `target_os` live from `GET /api/v1/host/status` (`label_source: "host_status"`).
- `doctor-cli-override`: Honors explicit `--labels` override (`label_source: "cli_flag"`) without requiring a live host.
- `doctor-offline-fallback`: Falls back to `["self-hosted", "tachyon"]` (`label_source: "offline_fallback"`) when no host is configured or reachable.
- `doctor-dry-run-and-fix`: Previews unified diffs without modifying files by default, applies only `safe` edits atomically with `--fix`, preserves comments/indentation/quoting, leaves `warning_only` jobs untouched, and reaches a fixed point on re-run.

## How to get to it (user POV)

- Terminal CLI (dry-run human): `tachyon repo doctor [--path <dir>] [--labels <csv>] [--host <url>]`
- Terminal CLI (dry-run JSON): `tachyon --json repo doctor [--path <dir>] [--labels <csv>] [--host <url>]`
- Terminal CLI (apply safe fixes): `tachyon [--json] repo doctor --fix [--path <dir>] [--labels <csv>] [--host <url>]`

## Driving it with control-tachyon

Preconditions: Launch an isolated instance with `--dev-bypass` so loopback `GET /api/v1/host/status` succeeds without Tailscale Serve headers, verify `control-tachyon doctor` reports all checks `ok`, and create a scratch repository directory with `.github/workflows/ci.yml`.

- **Live host capability resolution (`doctor-live-host`)**: Run `.agents/skills/verify-tachyon/scripts/control-tachyon cli -- --host "$CONTROL_PLANE_URL" --json repo doctor --path "$SCRATCH_REPO"` and observe exit `0`, `"label_source":"host_status"`, non-empty `target_labels` matching `runner_nodes.labels`, and dry-run `diffs` with `"applied":false`.
- **CLI `--labels` override (`doctor-cli-override`)**: Run `.agents/skills/verify-tachyon/scripts/control-tachyon cli -- --json repo doctor --path "$SCRATCH_REPO" --labels self-hosted,tachyon,linux` and observe exit `0`, `"label_source":"cli_flag"`, and `"target_labels":["self-hosted","tachyon","linux"]`.
- **Offline fallback (`doctor-offline-fallback`)**: Run `.agents/skills/verify-tachyon/scripts/control-tachyon cli -- --json repo doctor --path "$SCRATCH_REPO"` with `TACHYON_HOST` unset and an empty `XDG_CONFIG_HOME`, and observe exit `0`, `"label_source":"offline_fallback"`, and `"target_labels":["self-hosted","tachyon"]`.
- **Atomic `--fix` and second-pass idempotency (`doctor-dry-run-and-fix`)**: Run `.agents/skills/verify-tachyon/scripts/control-tachyon cli -- --json repo doctor --fix --path "$SCRATCH_REPO" --labels self-hosted,tachyon,linux`, observe `"fix_applied":true`, `"files_modified":1`, and preserved comments on disk; then re-run the same `--fix` command and observe `"safe_fixes":0`, `"files_modified":0`, and `"diffs":[]`.

## Gotchas

- `tachyon repo doctor` intentionally falls back to `offline_fallback` if `GET /api/v1/host/status` returns `401` (for example, if the server was launched without `--dev-bypass`). Always pass `--dev-bypass` when proving `doctor-live-host`.
- On macOS development hosts, the bootstrapped local node reports `os: "macos"`, so `ubuntu-latest` is classified as `incompatible_runner_os` (`warning_only`) under `doctor-live-host` while `macos-latest` is `safe`. Pass `--labels self-hosted,tachyon,linux` when verifying Linux runner rewrites on a macOS host.
