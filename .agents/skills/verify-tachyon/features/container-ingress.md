# Container Ingress

Container Ingress serves short-lived, job-scoped container requests on a dedicated listener (`GET /v1/cache/health`), verifying `CacheJobToken` bearer tokens, returning RFC-compliant `WWW-Authenticate` challenges on auth failure, and isolating container traffic from Control Plane and Webhook routes.

## Sub-features

- `ci-valid-token` accepts a valid `Authorization: Bearer <token>` on `GET /v1/cache/health` and returns `200 OK` with `{"status":"ok","job_id":<id>}`.
- `ci-missing-token` rejects requests without `Authorization` with `401` and `WWW-Authenticate: Bearer realm="tachyon-cache"`.
- `ci-expired-token` rejects expired tokens with `401` and `cache job token has expired`.
- `ci-invalid-token` rejects tampered or wrong-secret tokens with `401` and `invalid cache job token`.
- `ci-surface-isolation` returns `404` for Control Plane and Webhook routes on the Container Ingress listener.

## How to get to it (user POV)

- Call `GET /v1/cache/health` on the Container Ingress listener (`TACHYON_CACHE_PORT`, default `8002`) with `Authorization: Bearer <CacheJobToken>`.

## Driving it with control-tachyon

Preconditions:

- Tachyon is launched with `.agents/skills/verify-tachyon/scripts/control-tachyon launch`.
- `.agents/skills/verify-tachyon/scripts/control-tachyon doctor` reports all checks `ok`.
- `eval "$(.agents/skills/verify-tachyon/scripts/control-tachyon env)"` is loaded in the shell.

- **Missing token.** Request cache health without credentials. Run `.agents/skills/verify-tachyon/scripts/control-tachyon http container GET /v1/cache/health`. HTTP `401 Unauthorized` is returned with header `www-authenticate: Bearer realm="tachyon-cache"` and JSON `{"code":"unauthenticated","message":"missing cache job token"}`.
- **Valid token.** Mint a job-scoped token for job `42` and call cache health. Run `TOKEN="$(.agents/skills/verify-tachyon/scripts/control-tachyon mint-cache-token 42 --ttl 300)"` and `.agents/skills/verify-tachyon/scripts/control-tachyon http container GET /v1/cache/health -H "Authorization: Bearer $TOKEN"`. HTTP `200 OK` is returned with JSON `{"status":"ok","job_id":42}`.
- **Expired token.** Mint an already-expired token and call cache health. Run `EXP_TOKEN="$(.agents/skills/verify-tachyon/scripts/control-tachyon mint-cache-token 42 --expired)"` and `.agents/skills/verify-tachyon/scripts/control-tachyon http container GET /v1/cache/health -H "Authorization: Bearer $EXP_TOKEN"`. HTTP `401 Unauthorized` is returned with `www-authenticate: Bearer realm="tachyon-cache"` and JSON containing `"cache job token has expired"`.
- **Wrong-secret token.** Mint a token with an unrelated secret. Run `BAD_TOKEN="$(.agents/skills/verify-tachyon/scripts/control-tachyon mint-cache-token 42 --secret wrong-secret)"` and `.agents/skills/verify-tachyon/scripts/control-tachyon http container GET /v1/cache/health -H "Authorization: Bearer $BAD_TOKEN"`. HTTP `401 Unauthorized` is returned with JSON containing `"invalid cache job token"`.
- **Surface isolation.** Probe Control Plane and Webhook paths on the Container Ingress listener. Run `.agents/skills/verify-tachyon/scripts/control-tachyon http container GET /api/v1/health` and `.agents/skills/verify-tachyon/scripts/control-tachyon http container POST /webhooks/github`. Both return HTTP `404 Not Found` with `{"code":"not_found","message":"route not found"}`.
- **Proof.** Save the responses (including `www-authenticate` headers and JSON bodies) under `$EVIDENCE_DIR/container-ingress/transcript.txt`.

## Gotchas

- `CacheJobToken` requires `job_id > 0`; passing `0` or a negative ID is rejected as `invalid cache job token`.
- When `TACHYON_CACHE_TOKEN_SECRET` is omitted, the server derives the signing key from `APP_KEY`. `control-tachyon mint-cache-token` mirrors that fallback automatically.
- In production without `TACHYON_CACHE_BIND`, Container Ingress tries Docker bridge `172.17.0.1` first; verification runs always pass `--cache-bind 127.0.0.1` so runs stay isolated on loopback.
