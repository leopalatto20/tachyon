# Database and local node bootstrap

Starting Tachyon from an empty SQLite database runs forward-only migrations in WAL mode with foreign keys enabled, then idempotently registers the local runner node with detected host hardware and reconciles `runner_slots` to match `TACHYON_LOCAL_SLOTS`.

## Sub-features

- `db-fresh-migrate` creates all core runner tables (`github_installations`, `repositories`, `runner_nodes`, `runner_slots`, `workflow_jobs`, `job_events`, `cache_entries`) from an empty SQLite file.
- `db-wal-mode` opens the SQLite database in `wal` journal mode.
- `db-local-node` upserts a single `is_local = 1` row in `runner_nodes` with `status = 'online'`, `os = 'linux'` (Docker container execution OS), detected arch/CPU/memory, canonical runner labels (`["self-hosted","tachyon","linux","<arch>"]`), and `max_slots = TACHYON_LOCAL_SLOTS`.
- `db-slot-reconcile` creates `0..TACHYON_LOCAL_SLOTS` `idle` rows in `runner_slots` named `<node_key>-slot-<index>`.

## How to get to it (user POV)

- Run `tachyon-server migrate` against a fresh `DATABASE_URL` and start `tachyon-server serve` with `TACHYON_LOCAL_SLOTS=<n>`.

## Driving it with control-tachyon

Preconditions:

- Tachyon is launched from an empty data directory with `.agents/skills/verify-tachyon/scripts/control-tachyon launch --local-slots 3`.
- `.agents/skills/verify-tachyon/scripts/control-tachyon doctor` reports all checks `ok`.
- `eval "$(.agents/skills/verify-tachyon/scripts/control-tachyon env)"` is loaded in the shell.

- **Inspect SQLite journal mode.** Run `.agents/skills/verify-tachyon/scripts/control-tachyon db "PRAGMA journal_mode;"`. Output reports `wal`.
- **Verify core tables exist.** Run `.agents/skills/verify-tachyon/scripts/control-tachyon db "SELECT name FROM sqlite_master WHERE type='table' AND name IN ('github_installations','repositories','runner_nodes','runner_slots','workflow_jobs','job_events','cache_entries') ORDER BY name;"`. All 7 core tables are listed.
- **Verify local runner node.** Run `.agents/skills/verify-tachyon/scripts/control-tachyon db "SELECT node_key, is_local, status, os, arch, cpu_cores, max_slots FROM runner_nodes;"`. Exactly 1 row is returned with `node_key = 'local'`, `is_local = 1`, `status = 'online'`, `cpu_cores >= 1`, and `max_slots = 3`.
- **Verify runner slots.** Run `.agents/skills/verify-tachyon/scripts/control-tachyon db "SELECT slot_index, name, status FROM runner_slots ORDER BY slot_index;"`. Exactly 3 rows are returned: `0` (`local-slot-0`, `idle`), `1` (`local-slot-1`, `idle`), `2` (`local-slot-2`, `idle`).
- **Proof.** Save the query commands and outputs under `$EVIDENCE_DIR/database-and-local-node-bootstrap/transcript.txt`.

## Gotchas

- `tachyon-server` reads `.env` and resolves relative `DATABASE_URL` paths (such as `sqlite://storage/app/tachyon.sqlite`) against the current working directory. While missing parent directories for writable `mode=rwc` SQLite files are now created automatically on boot, local development should still run from `crates/tachyon-server` (or pass explicit env vars) so `crates/tachyon-server/.env` is loaded.
- `bootstrap_local_node_if_ready()` intentionally skips bootstrapping if `runner_nodes` or `runner_slots` tables do not exist yet (for example, during `tachyon-server migrate` itself). Bootstrapping runs when `tachyon-server serve` boots after migrations succeed.
- Re-running `tachyon-server serve` with fewer `TACHYON_LOCAL_SLOTS` removes excess `idle` slots while preserving any `busy` slots.
