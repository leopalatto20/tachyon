# Tachyon Documentation

Welcome to the Tachyon documentation hub.

## Guides & References

- **[Project Overview & Quick Start](../README.md)** — What Tachyon is, architecture overview, trust-zone surfaces, transparent NVMe `actions/cache`, live SSE logs, quick start, dual-audience CLI (`repo doctor`, `poll`, `logs`, `runs`, `host`, `cache`), REST API reference, and configuration.
- **[`tachyon-server` Guide](../crates/tachyon-server/README.md)** — Server daemon, HTTP trust-zone surfaces, HTTPS `CONNECT` proxy, NVMe `actions/cache` server, live SSE log pipeline, host telemetry, Docker driver, and local development.
- **[Workspace & Engineering Guide](../AGENTS.md)** — Workspace map, mechanically enforced golden paths, and verification commands.

## Architecture Decision Records (ADRs)

| ADR | Title | Summary |
| --- | --- | --- |
| [ADR-0001](adr/0001-workspace-and-boundaries.md) | 3-Crate Cargo Workspace, Boundary Rules, and Harness Engineering | Strict `server -> shared <- cli` DAG, pinned workspace deps, lint/deny fitness functions, and hermetic dual black-box test harness. |
| [ADR-0002](adr/0002-golden-paths-and-pit-of-success.md) | Golden Paths & Pit of Success | Standardized patterns for `ApiJson`/`ApiError`, atomic GitHub App pairing, typed IDs, and SQLite/Postgres write transactions. |
