# CLI health, config, and control-plane commands

The `tachyon` CLI is a dual-audience control-plane CLI (humans + coding agents) with global `--host <url>` and `--json`, XDG host persistence (`connect <url>`), strict stdout/stderr separation, zero ANSI when piped or `NO_COLOR` is set, decoded `ApiErrorResponse` errors, and semantic exit codes (`0` success, `1` operational/API/CI failure, `2` usage/config error, `3` poll timeout).

## Sub-features

- `cli-version-offline` prints `tachyon <version>` or `{"name":"tachyon","version":"<version>"}` with exit code `0` even with no host configured.
- `cli-connect-and-precedence` verifies `/api/v1/health`, atomically writes `$XDG_CONFIG_HOME/tachyon/config.toml` (`0600`), and resolves `--host` > `TACHYON_HOST` > XDG config.
- `cli-health` probes `/api/v1/health` in human or `--json` (`HealthResponse`) format with exit code `0`.
- `cli-errors-and-exit-codes` returns exit `2` on missing/invalid host or usage errors and exit `1` with decoded `ApiErrorResponse` on stderr for non-2xx responses.
- `cli-control-plane-ops` drives `github status`, `repo list`, `runs list`, `host status|drain|resume`, `cache list|prune`, `poll`, and `logs [--follow]` against the live Control Plane.

## How to get to it (user POV)

- Run `tachyon version [--json]` (offline).
- Run `tachyon connect <control-plane-url> [--json]` to verify and save the default host.
- Run `tachyon [--host <url>] [--json] <health|github|repo|poll|runs|logs|host|cache> ...`.

## Driving it with control-tachyon

Preconditions:

- Workspace binaries are built (`cargo build --workspace`).
- For live Control Plane checks, Tachyon is launched with loopback dev bypass: `.agents/skills/verify-tachyon/scripts/control-tachyon launch --dev-bypass`.
- `.agents/skills/verify-tachyon/scripts/control-tachyon doctor` reports all checks `ok`.
- `eval "$(.agents/skills/verify-tachyon/scripts/control-tachyon env)"` is loaded in the shell.

- **Version offline (text + JSON).** Run `XDG_CONFIG_HOME="$EVIDENCE_DIR/empty-xdg" .agents/skills/verify-tachyon/scripts/control-tachyon cli -- version` and with `--json`. Exit code `0`; stdout matches `tachyon 0.1.0` and JSON `{"name":"tachyon","version":"0.1.0"}`.
- **Missing host (exit `2`).** Run `XDG_CONFIG_HOME="$EVIDENCE_DIR/empty-xdg" .agents/skills/verify-tachyon/scripts/control-tachyon cli -- health`. Exit code `2`, empty stdout, stderr reports missing host.
- **Invalid host (exit `2`).** Run `.agents/skills/verify-tachyon/scripts/control-tachyon cli -- --host "ftp://127.0.0.1:8000" health`. Exit code `2`, empty stdout, stderr reports `invalid server URL`.
- **Connect & XDG config (`0600`).** Run `XDG_CONFIG_HOME="$EVIDENCE_DIR/xdg" .agents/skills/verify-tachyon/scripts/control-tachyon cli -- connect "$CONTROL_PLANE_URL" --json`, verify `0600` permissions on `config.toml`, then run `XDG_CONFIG_HOME="$EVIDENCE_DIR/xdg" .agents/skills/verify-tachyon/scripts/control-tachyon cli -- health --json` without `--host`.
- **Operational commands.** Drive `github status --json`, `repo list --json`, `runs list --json`, `host status --json`, `host drain --json`, `host resume --json`, `cache list --json`, and `cache prune --json` against the live Control Plane.
- **Unauthenticated Control Plane error (`ApiErrorResponse`, exit `1`).** Against a default run without `--dev-bypass`, run `tachyon --host <url> health` and verify exit code `1`, empty stdout, and stderr containing `unauthenticated:`.
- **Proof.** Record every command, stdout, stderr, and exit code under `$EVIDENCE_DIR/cli-health-and-version/transcript.txt`.

## Gotchas

- `tachyon` requires `--host`, `TACHYON_HOST`, or a persisted XDG config file for all server commands (there is no implicit `127.0.0.1:8000` fallback).
- `tachyon` does not inject `Tailscale-User-Login` headers. Against a local verification instance, server commands only succeed when launched with `--dev-bypass`.
