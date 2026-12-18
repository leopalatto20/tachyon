# Control Plane auth and health

Control Plane auth and health protects Tachyon's operator-facing API and web UI behind Tailscale IAP identity headers (or an explicit loopback-only dev bypass) and serves health, version, and UI root responses to authorized operators.

## Sub-features

- `cp-missing-header` rejects unauthenticated requests without `Tailscale-User-Login` with `401` and `unauthenticated`.
- `cp-forbidden-login` rejects non-allowlisted logins with `403` and `forbidden`.
- `cp-duplicate-header` rejects spoofed/duplicate `Tailscale-User-Login` headers with `401`.
- `cp-allowed-health` serves `GET /api/v1/health` with `200` and the `HealthResponse` DTO for allowlisted logins (case/whitespace normalized).
- `cp-allowed-version` serves `GET /api/v1/version` with `200` and the Laravel version JSON.
- `cp-inertia-root` enforces Tailscale auth on `GET /`, `/runs`, `/repos`, and `/host` and returns the Inertia shell page HTML (`Live`, `Runs`, `Repos`, `Host`) with shared `tailscaleUser` and `nodeStatus` props when authorized.
- `cp-dev-bypass` permits loopback requests without `Tailscale-User-Login` when `TACHYON_TAILSCALE_DEV_BYPASS=true` in non-production.

## How to get to it (user POV)

- Send an HTTP `GET /api/v1/health` request to the Control Plane listener behind Tailscale Serve (or loopback with dev bypass).
- Send an HTTP `GET /api/v1/version` request to the Control Plane listener.
- Open `GET /` in a browser or HTTP client against the Control Plane listener.
- Probe `GET /up` for the framework liveness check.

## Driving it with control-tachyon

Preconditions:

- Tachyon is launched with `.agents/skills/verify-tachyon/scripts/control-tachyon launch --allowed-logins "alice@example.com"`.
- `.agents/skills/verify-tachyon/scripts/control-tachyon doctor` reports all checks `ok`.
- `eval "$(.agents/skills/verify-tachyon/scripts/control-tachyon env)"` is loaded in the shell.

- **Missing header.** Request health without an identity header. Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET /api/v1/health`. HTTP `401 Unauthorized` is returned with JSON `{"code":"unauthenticated","message":"missing Tailscale-User-Login header"}`.
- **Forbidden login.** Request health as an unlisted user. Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET /api/v1/health -H "Tailscale-User-Login: mallory@example.com"`. HTTP `403 Forbidden` is returned with JSON `{"code":"forbidden","message":"Tailscale identity is not authorized"}`.
- **Duplicate header.** Send two `Tailscale-User-Login` headers. Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET /api/v1/health -H "Tailscale-User-Login: alice@example.com" -H "Tailscale-User-Login: bob@example.com"`. HTTP `401 Unauthorized` is returned with JSON `{"code":"unauthenticated","message":"multiple Tailscale-User-Login headers are not allowed"}`.
- **Allowlisted health.** Send a mixed-case allowlisted login with surrounding whitespace. Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET /api/v1/health -H "Tailscale-User-Login:   Alice@Example.COM "`. HTTP `200 OK` is returned with JSON containing `"status":"ok"` and `"service":"tachyon-server"`.
- **Allowlisted version.** Request version metadata. Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET /api/v1/version -H "Tailscale-User-Login: alice@example.com"`. HTTP `200 OK` is returned with JSON containing `"laravel"`.
- **Inertia web shell routes.** Request `/` unauthenticated, then request `/`, `/runs`, `/repos`, and `/host` authenticated. Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET /` (returns `401`), then `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET / -H "Tailscale-User-Login: alice@example.com"` (returns `200 OK` with HTML containing `Live`, `tailscaleUser`, and `nodeStatus`), and similarly verify `/runs` (`Runs`), `/repos` (`Repos`), and `/host` (`Host`).
- **Loopback dev bypass.** Launch a second isolated run with `--run-id "${TACHYON_VERIFY_RUN_ID}-bypass" --dev-bypass --allowed-logins ""`, run `doctor`, then run `.agents/skills/verify-tachyon/scripts/control-tachyon http --run-id "${TACHYON_VERIFY_RUN_ID}-bypass" control GET /api/v1/health`. HTTP `200 OK` is returned without any `Tailscale-User-Login` header; clean up the second run afterward.
- **Proof.** Save the command transcripts and HTTP responses (status line, headers, body) under `$EVIDENCE_DIR/control-plane-auth-and-health/transcript.txt`.

## Gotchas

- `TACHYON_TAILSCALE_DEV_BYPASS=true` is honored only when `APP_ENV != production`, the peer IP is loopback, AND the `Host` header is loopback (`127.0.0.1`, `localhost`, or `[::1]`). A non-loopback `Host` header fails closed with `401`.
- An empty `TACHYON_TAILSCALE_ALLOWED_LOGINS` fails closed with `403` whenever a `Tailscale-User-Login` header is present and dev bypass is off.
- `GET /` renders the Inertia shell HTML even without a running Vite dev server, but browser JS/CSS hydration requires `npm run build` or `npm run dev:vite` in `crates/tachyon-server`.
