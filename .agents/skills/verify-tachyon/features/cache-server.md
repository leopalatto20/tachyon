# Local NVMe Cache Server and Evictor

Tachyon serves an NVMe-backed `actions/cache` server (v2 Twirp and v1 REST fallback) inside bumped HTTPS proxy tunnels, exposes HMAC-capability-authenticated blob transfer routes (`/v1/cache/blobs/{entry_id}`) on Container Ingress, and provides Control Plane cache telemetry (`GET /api/v1/cache`) and manual LRU/orphan pruning (`POST /api/v1/cache/prune`).

## Sub-features

- `cache-control-stats` returns NVMe cache byte totals, `max_bytes`, `target_bytes`, entry counts by status (`pending`, `committed`, `evicted`), `total_hits`, and oldest/newest entry timestamps on `GET /api/v1/cache`.
- `cache-control-prune` triggers pending-lease expiry, high/low-water LRU eviction, and mark-and-sweep orphan reclamation on `POST /api/v1/cache/prune` and returns exact reclaimed counts.
- `cache-control-auth` enforces Tailscale IAP allowlist authentication on `/api/v1/cache` and `/api/v1/cache/prune` (`401` without header).
- `cache-blob-capability-auth` rejects missing, tampered, expired, or wrong-scope capability URLs on `/v1/cache/blobs/{entry_id}` (`401` / `403`) without requiring `Authorization: Bearer <CacheJobToken>`.
- `cache-schema-migration` creates `cache_entries.hit_count` and the `(repository_id, status, created_at DESC)` lookup index on fresh SQLite migration.

## How to get to it (user POV)

- Call `GET /api/v1/cache` and `POST /api/v1/cache/prune` on the Control Plane listener (`PORT`, default `8000`) with an allowlisted `Tailscale-User-Login` header (or loopback dev bypass).
- From job containers, `actions/cache` calls v2 Twirp (`POST /twirp/github.actions.results.api.v1.CacheService/{CreateCacheEntry,FinalizeCacheEntryUpload,GetCacheEntryDownloadURL}`) or v1 REST (`/_apis/artifactcache/{caches,caches/:id,cache}`) through Container Ingress `HTTPS_PROXY`, then transfers blobs directly against the minted capability URL on `/v1/cache/blobs/{entry_id}`.
- Run `tachyon-server cache:prune [--max-bytes <bytes>]` for CLI-driven pruning.

## Driving it with control-tachyon

Preconditions:

- Tachyon is launched with `.agents/skills/verify-tachyon/scripts/control-tachyon launch`.
- `.agents/skills/verify-tachyon/scripts/control-tachyon doctor` reports all checks `ok`.
- `eval "$(.agents/skills/verify-tachyon/scripts/control-tachyon env)"` is loaded in the shell.

- **Unauthenticated cache stats rejected.** Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET /api/v1/cache`. HTTP `401 Unauthorized` is returned.
- **Control Plane cache stats (`GET /api/v1/cache`).** Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control GET /api/v1/cache -H "Tailscale-User-Login: alice@example.com"`. HTTP `200 OK` is returned with JSON containing `total_bytes`, `max_bytes`, `target_bytes`, `pending_entries`, `committed_entries`, `evicted_entries`, and `total_hits`.
- **Control Plane manual prune (`POST /api/v1/cache/prune`).** Run `.agents/skills/verify-tachyon/scripts/control-tachyon http control POST /api/v1/cache/prune -H "Tailscale-User-Login: alice@example.com" -H "Content-Type: application/json" --data-raw '{}'`. HTTP `200 OK` is returned with JSON containing `expired_pending_entries`, `evicted_entries`, `evicted_bytes`, `orphan_files_removed`, `orphan_dirs_removed`, `missing_file_entries_cleaned`, `remaining_committed_bytes`, and `remaining_committed_entries`.
- **Capability URL fail-closed auth on Container Ingress.** Request `/v1/cache/blobs/1` without capability query parameters: `.agents/skills/verify-tachyon/scripts/control-tachyon http container GET /v1/cache/blobs/1` and with a tampered signature: `.agents/skills/verify-tachyon/scripts/control-tachyon http container GET "/v1/cache/blobs/1?scope=read&exp=4102444800&sig=tampered"`. Both return HTTP `401 Unauthorized` (distinct from `/v1/cache/health` which checks `Authorization: Bearer`).
- **SQLite schema verification.** Run `.agents/skills/verify-tachyon/scripts/control-tachyon db "PRAGMA table_info(cache_entries);"` and `.agents/skills/verify-tachyon/scripts/control-tachyon db "PRAGMA index_list(cache_entries);"`. Output includes the `hit_count` column and `cache_entries_repo_status_created_at_idx` index.
- **Proof.** Save all HTTP responses and SQLite outputs under `$EVIDENCE_DIR/cache-server/transcript.txt`.

## Gotchas

- `POST /api/v1/cache/prune` accepts an empty body or `{}` (via `OptionalApiJson<CachePruneRequest>`); `{"max_bytes_override": <n>}` temporarily lowers the ceiling for that prune pass only.
- On Container Ingress, `/v1/cache/health` requires `Authorization: Bearer <CacheJobToken>`, whereas `/v1/cache/blobs/{entry_id}` uses HMAC-signed query parameters (`scope`, `exp`, `sig`) so `@azure/storage-blob` can upload/download without bearer headers.
