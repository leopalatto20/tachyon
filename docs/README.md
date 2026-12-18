# Tachyon Documentation

Welcome to the Tachyon documentation hub. For a quick overview and 5-step local launch, start at the [project README](../README.md).

## User Guides

- **[Installation & Setup Guide](installation.md)** — Prerequisites, building binaries and Web UI assets, runner image verification, Tailscale Serve & Funnel networking, GitHub App pairing, `repo doctor` workflow migration, and production `systemd` deployment.
- **[Web Control Plane UI](web-ui.md)** — Live Run Board with virtualized SSE log inspector and per-slot telemetry, Run History & Speed Analytics, Repositories & GitHub App Pairing, Host & NVMe Cache Console, keyboard shortcuts, and `⌘K` Command Palette.
- **[Configuration Reference](configuration.md)** — Complete `tachyon-server` environment variables, `APP_KEY` cryptography, SQLite/PostgreSQL setup, `tachyon` CLI host resolution, and production hardening checklist.

## Reference

- **[CLI & REST API Reference](cli-and-api.md)** — Dual-audience `tachyon` CLI commands (`connect`, `github`, `repo`, `poll`, `runs`, `logs`, `host`, `cache`), `repo doctor` codemod, Control Plane `/api/v1/*` endpoints, and Webhook/Container Ingress surfaces.
- **[Architecture](architecture.md)** — System diagram, three isolated HTTP trust zones, core subsystems, 3-crate workspace layout, and Rust/frontend verification gates.
- **[`tachyon-server` Guide](../crates/tachyon-server/README.md)** — Server crate internals, HTTP trust-zone surfaces, HTTPS `CONNECT` proxy, NVMe `actions/cache` server, live SSE log pipeline, Docker driver, and local development.
- **[Workspace & Engineering Guide](../AGENTS.md)** — Workspace map, mechanically enforced golden paths, and non-negotiable engineering rules.

## Architecture Decision Records (ADRs)

| ADR | Title | Summary |
| --- | --- | --- |
| [ADR-0001](adr/0001-workspace-and-boundaries.md) | 3-Crate Cargo Workspace, Boundary Rules, and Harness Engineering | Strict `server -> shared <- cli` DAG, pinned workspace deps, lint/deny fitness functions, and hermetic dual black-box test harness. |
| [ADR-0002](adr/0002-golden-paths-and-pit-of-success.md) | Golden Paths & Pit of Success | Standardized patterns for `ApiJson`/`ApiError`, atomic GitHub App pairing, typed IDs, and SQLite/Postgres write transactions. |
