# Container Ingress

Container Ingress serves short-lived, job-scoped container requests on a dedicated multiplexed listener: origin-form HTTP endpoints (`GET /v1/cache/health`) verified with `CacheJobToken` bearer tokens, and an explicit forward HTTPS proxy (`CONNECT`) authenticated with `Proxy-Authorization: Basic` (`407`), guarded by a post-DNS egress SSRF ACL (`403`), and backed by Tachyon's boot-generated local Root CA (`ca.crt` + `APP_KEY`-encrypted `ca.key.enc`) for selective TLS interception.

## Sub-features

- `ci-valid-token` accepts a valid `Authorization: Bearer <token>` on `GET /v1/cache/health` and returns `200 OK` with `{"status":"ok","job_id":<id>}`.
- `ci-missing-token` rejects requests without `Authorization` with `401` and `WWW-Authenticate: Bearer realm="tachyon-cache"`.
- `ci-expired-token` rejects expired tokens with `401` and `cache job token has expired`.
- `ci-invalid-token` rejects tampered or wrong-secret tokens with `401` and `invalid cache job token`.
- `ci-surface-isolation` returns `404` for Control Plane and Webhook routes on the Container Ingress listener.
- `ci-connect-407` rejects unauthenticated, malformed, or expired `CONNECT` requests with `407 Proxy Authentication Required` and `Proxy-Authenticate: Basic realm="tachyon-proxy"`.
- `ci-connect-403-ssrf` rejects authenticated `CONNECT` requests to loopback/private/link-local IPs or non-`443` ports with `403 Forbidden`.
- `ci-proxy-ca-boot` generates and persists Tachyon's public Root CA (`ca.crt`) and `APP_KEY`-encrypted private key (`ca.key.enc`) on boot.

## How to get to it (user POV)

- Call `GET /v1/cache/health` on the Container Ingress listener (`TACHYON_CACHE_PORT`, default `8002`) with `Authorization: Bearer <CacheJobToken>`.
- Send `CONNECT <host>:443` through the same Container Ingress listener with `Proxy-Authorization: Basic <base64(tachyon:<CacheJobToken>)>` (e.g., `HTTPS_PROXY=http://tachyon:<token>@host.docker.internal:<port>`).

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
- **CONNECT unauthenticated / expired (`407`).** Send raw `CONNECT results-receiver.actions.githubusercontent.com:443 HTTP/1.1` without `Proxy-Authorization` and with an expired `Basic` token to `127.0.0.1:$CONTAINER_PORT`. Both return `407 Proxy Authentication Required` with `proxy-authenticate: Basic realm="tachyon-proxy"`.
- **CONNECT SSRF / non-443 egress ACL (`403`).** Send authenticated `CONNECT 127.0.0.1:443`, `CONNECT 169.254.169.254:443`, and `CONNECT example.com:80` with `Proxy-Authorization: Basic $(printf 'tachyon:%s' "$TOKEN" | base64)`. Each returns `403 Forbidden`.
- **Proof.** Save the responses (including `www-authenticate` and `proxy-authenticate` headers and JSON bodies) under `$EVIDENCE_DIR/container-ingress/transcript.txt`.

## Gotchas

- `CacheJobToken` requires `job_id > 0`; passing `0` or a negative ID is rejected as `invalid cache job token`.
- When `TACHYON_CACHE_TOKEN_SECRET` is omitted, the server derives the signing key from `APP_KEY`. `control-tachyon mint-cache-token` mirrors that fallback automatically.
- In production without `TACHYON_CACHE_BIND`, Container Ingress tries Docker bridge `172.17.0.1` first; verification runs always pass `--cache-bind 127.0.0.1` so runs stay isolated on loopback.
