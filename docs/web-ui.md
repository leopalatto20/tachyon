# Web Control Plane UI

Tachyon ships a built-in web interface served directly from the Control Plane surface. It lets operators monitor live job execution, stream virtualized container logs, analyze workflow duration trends, pair GitHub Apps, manage repositories, cordon the host, and inspect or prune the local NVMe `actions/cache` store.

## Overview & Access

- **URL**: Served by the Control Plane surface (by default `http://127.0.0.1:8000`, or through your Tailscale Serve HTTPS endpoint).
- **Authentication**: Protected by `TailscaleAuth` (see [installation.md](installation.md) and [configuration.md](configuration.md)). Requests arriving via Tailscale Serve carry the `Tailscale-User-Login` identity header; local loopback development can optionally use `TACHYON_TAILSCALE_DEV_BYPASS`.
- **Frontend stack**: Built with **Inertia.js** (`@inertiajs/react`), **React 19**, **Tailwind CSS v4**, and **`@ui-sdk/react` / `@ui-sdk/core`**, compiled with **Vite+** (`vite-plus`).
- **Routes**:
  - `/` — Live Run Board (`Live`)
  - `/runs` — Run History & Speed Analytics (`Runs`)
  - `/repos` — Repositories & GitHub App Pairing (`Repos`)
  - `/host` — Host Telemetry & NVMe Cache Console (`Host`)

### Shared Inertia Props

On every Inertia page visit, `HandleInertiaRequests` shares global Control Plane state (`SharedPageProps`) with the frontend:

- **`tailscaleUser`**: `{ login: string, bypassed: boolean } | null` — The authenticated Tailscale user identity (displayed in the header bar on medium+ viewports).
- **`nodeStatus`**: `{ status, bootstrapped, node_key, name, hostname, max_slots, slots_busy, slots_total }` — Live summary of the local runner node used for the persistent header status badge and as immediate fallback telemetry while pages load detailed host stats.

---

## Navigation, Command Palette & Keyboard Shortcuts

### Persistent `AppShell`

Every standard page renders inside `AppShell` (`crates/tachyon-server/resources/js/layouts/AppShell.tsx`), which provides a sticky top bar containing:

- **Primary navigation tabs**: `Live` (`/`), `History` (`/runs`), `Repos` (`/repos`), and `Host & Cache` (`/host`).
- **Node status badge**: Live `online`, `draining`, or `offline` status indicator with busy/total slot count tooltip.
- **Tailscale identity chip**: Displays `tailscaleUser.login` when authenticated.
- **Theme toggle button**: Switches between **Dark** (default) and **Light** themes.
- **Command Palette trigger (`⌘K`)**: Opens the global command dialog.

### Theme Switching

Tachyon supports two calibrated high-contrast themes: **`dark`** (default) and **`light`**.

- Toggle via the sun/moon icon button in the header or via the Command Palette (`Switch to Light theme` / `Switch to Dark theme`, `Use Dark theme`, `Use Light theme`).
- Selection is stored in `localStorage` under the key `tachyon-theme`, applied to `document.documentElement.dataset.theme` (`dark` | `light`) and `colorScheme`, and synchronized across browser tabs via `storage` events. (An inline script in `app.html` applies the stored theme before hydration to avoid flash of unstyled content.)

### Command Palette (`⌘K` / `Ctrl+K`)

Press **`⌘K`** (macOS) or **`Ctrl+K`** (Linux/Windows) from anywhere in the app—including inside focused inputs—to open the Command Palette.

- **Built-in Navigation actions**: `Go to Live`, `Go to History`, `Go to Repos`, `Go to Host & Cache`.
- **Built-in Appearance actions**: `Switch to Light theme` / `Switch to Dark theme`, `Use Dark theme`, `Use Light theme`.
- **Contextual page actions** (registered dynamically via `useCommandActions`):
  - **Live (`/`)**: `Refresh Live Run Board`, `Jump to first failure in logs` (`f`), `Toggle live log tail lock`, `Filter board to failed runs`, `Filter board to active runs`.
  - **History (`/runs`)**: `Refresh run history`, `Reset filters`.
  - **Repos (`/repos`)**: `Sync available repos`, `Pair GitHub App`.
  - **Host & Cache (`/host`)**: `Refresh host telemetry`, `Prune NVMe cache`, `Drain node` / `Resume node admission`.

### Keyboard Shortcuts

Global shortcuts (excluding `⌘K` / `Ctrl+K`) automatically ignore keystrokes while focus is inside editable elements (`<input>`, `<textarea>`, `<select>`, or `contenteditable`).

| Shortcut | Scope | Action |
| --- | --- | --- |
| `⌘K` / `Ctrl+K` | Global (even in inputs) | Open or close the Command Palette |
| `/` | Live (`/`), History (`/runs`), Repos (`/repos`) | Focus the board/history/repository search input (or the log search input when the log drawer is open) |
| `j` / `k` | Live (`/`), History (`/runs`) | Move run selection down (`j`) or up (`k`) |
| `ArrowDown` / `ArrowUp` | Focused run list (`/` & `/runs`) | Move focus between run rows (`useRovingFocus`) |
| `Home` / `End` | Focused run list (`/` & `/runs`) | Jump to the first or last run row |
| `Enter` | Focused run row (`/` & `/runs`) | Inspect the selected run (focuses log search on wide viewports on `/`, or opens the log inspector drawer) |
| `f` | Live (`/`), History (`/runs`) when drawer open | Jump to the first failed step (or first `container_stderr` line) in the Log Inspector |
| `Esc` | Log search input on Live (`/`) | Blur log search and return focus to the run board |

---

## Pages & Capabilities

### Live Run Board (`/`)

The Live page combines real-time host telemetry, an active/recent run board, and a streaming log inspector.

- **Host Telemetry Strip**:
  - Four live utilization meters: **CPU** (percentage + core count), **RAM** (used/total bytes), **NVMe** (disk used/total bytes), and **Cache Hit** (hit ratio + hit/miss counts).
  - **Per-slot runner occupancy**: Displays each provisioned slot (`S1`, `S2`, …) with its state (`running`, `provisioning`, `cleaning`, or `idle`), elapsed time, and queued job badge. Clicking an occupied slot selects its run and focuses that specific job in the Log Inspector.
  - Polls `/api/v1/host/status` and `/api/v1/runs` every **2 seconds** while work is active (or slots are busy/queued), slowing to **5 seconds** when idle and pausing when the browser tab is hidden.
- **Run Board**:
  - Lists recent runs (up to 50), automatically pinning `queued` and `in_progress` runs above completed runs.
  - Segmented filter for **`All`**, **`Active`**, and **`Failed`** runs with live counts, plus instant text filtering (`/`) by repository, workflow name, branch, commit SHA, or run ID.
- **Responsive Layout**:
  - On wide viewports (`>= 1180px`), displays a horizontally resizable split view (`44%` Run Board / `56%` Log Inspector).
  - On narrower viewports, opens the Log Inspector in a slide-over right drawer when a run or active slot is clicked.
- **Virtualized SSE Log Inspector**:
  - **Job tabs**: Automatically shown when a run has multiple jobs (defaults to the clicked slot's job, or the first failed/running job).
  - **Step navigation strip**: Clickable workflow step pills color-coded by status (`completed`, `in_progress`, `failed`) that scroll directly to the step's first log line.
  - **Live SSE streaming**: Fetches the stored log snapshot (`/api/v1/jobs/{id}/logs`) and attaches an `EventSource` to `/api/v1/jobs/{id}/logs/stream` using `last_event_id` deduplication, displaying a `LIVE` chip while streaming.
  - **Log viewport**: Virtualized with `@ui-sdk/core` `createVirtualizer` (22px fixed row height) showing sequence number, timestamp, source tag, and theme-adaptive ANSI SGR color rendering (`red`, `green`, `yellow`, `blue`, `magenta`, `cyan`, `dim`, and bold).
  - **Filtering & tailing**: Filter by text search (ANSI-stripped, case-insensitive) and log source (`All`, `TAP` for `wiretap`, `OUT` for `container_stdout`, `ERR` for `container_stderr`, `SYS` for `system`). `Tail lock` auto-scrolls to incoming lines and unlocks automatically when you scroll up (>48px from bottom), surfacing a floating **`↓ Resume live tail (+N)`** pill.
  - **Failure & lifecycle controls**: **`Jump to failure`** (`f`) clears hiding filters and highlights the first failed step or `container_stderr` line; **`Re-run`** dispatches a GitHub re-run for either failed jobs or all jobs; **`Cancel`** terminates a non-terminal job locally and requests cancellation on GitHub.

### Run History & Speed Analytics (`/runs`)

The History page provides filterable historical workflow runs, latency percentiles, and archived log inspection.

- **Speed Analytics Strip**:
  - Computes **P50 Duration**, **P95 Duration**, **Success Rate** (color-coded by `>= 90%`, `>= 70%`, `< 70%`), and **Completed** count across the currently filtered completed runs.
  - **Duration Trend Chart**: Interactive SVG bar chart plotting up to the 32 most recent completed runs chronologically left-to-right, color-coded by conclusion with a dashed P50 median reference line. Clicking any bar opens that run in the Log Inspector drawer.
- **Filtering & Keyset Pagination**:
  - Server-side filters for **Repository**, **Branch**, and **Commit SHA** (`/` focuses Branch).
  - Client-side filters for **Status** (`All`, `Running`, `Queued`, `Completed`) and **Conclusion** (`All conclusions`, `Success`, `Failure`, `Cancelled`, `Timed Out`).
  - Uses cursor-based keyset pagination (50 runs per page) with a **`Load more`** button at the bottom of the table.
- **Run Table & Inspector Drawer**:
  - Each row displays status/conclusion badge, workflow name and `#run_id·attempt`, branch and short SHA, job pass/fail counts, duration with relative speed chips (`≤ P50`, `≥ P95`, `> P95`) and repository cache-hit count (`cache · N`), and relative start time.
  - Clicking a row (or pressing `Enter` on a focused row) opens the full `LogInspector` in a right-hand drawer—including job tabs, log search/source filters, `Re-run`, and `Cancel`.

### Repositories & GitHub App Pairing (`/repos`)

The Repos page manages GitHub App connectivity and per-repository runner admission policies.

- **GitHub App Card**:
  - Shows pairing status (`Connected` / `Not Paired`), App name/slug, `configured_via` (`manifest` or `manual`), App ID, installation count, Webhook URL, and a direct **`Manage on GitHub`** link.
  - **One-click Manifest pairing (`Pair with Manifest` / `Re-pair App`)**: Generates a signed GitHub App manifest with optional custom App Name, GitHub Organization, and Webhook URL, then gives you a **`Continue to GitHub`** link and **`Check connection status`** button to finalize pairing right in the browser.
  - **Manual Credential Import (`Manual Import`)**: Form for importing an existing App ID, slug, optional display name, webhook URL, webhook secret, and RSA private key PEM (secrets are encrypted at rest and never returned after saving).
- **Repository Tabs (`Registered` / `Available on GitHub`)**:
  - **Registered**: Lists configured repositories with default branch, visibility (`private`/`public`), paused status, runner labels, Docker status, redacted env key count, max concurrency, and timeout. Includes an inline enable/pause **Switch** and a **`Configure`** button.
  - **Available on GitHub**: Discovers repositories from the paired GitHub App installation (`Sync from GitHub`) and lets you register new ones with **`Enable`**.
  - Filter either tab by repository name or runner label (`/`).
- **Repository Settings Drawer (`Configure`)**:
  - Edit comma-separated **Runner Labels** (matched against workflow `runs-on`), **Max Concurrency** (`1–64`), **Timeout** (`60–432,000` seconds), and **Docker Enabled** access.
  - Manage **Redacted Environment Variables** (add new write-only key/value pairs or queue existing keys for removal).
  - **Danger Zone (`Remove Repository`)**: Unregisters the repository with confirmation (blocked while jobs are active).

### Host Telemetry & NVMe Cache Console (`/host`)

The Host & Cache page exposes detailed node diagnostics, admission cordoning, and NVMe `actions/cache` controls.

- **Node Overview & Admission Cordoning**:
  - Displays node name, status badge (`online`, `draining`, `offline`), `node_key`, hostname, `os/arch`, CPU cores, total RAM, relative heartbeat timestamp, and host runner labels.
  - **`Drain Node` / `Resume Admission`**: Cordons the local node (with confirmation dialog and diagonal hatch styling while draining) so no new jobs are admitted while active jobs finish, or resumes admission immediately.
- **Utilization Gauges & Runner Slot Grid**:
  - Dedicated meters for **CPU**, **Memory**, **NVMe Disk**, and **Runner Slots**.
  - **Runner Slots** grid shows `queued` and `in progress` job counts alongside every slot (`S1`, `S2`, …) with its live state (`Running`, `Provisioning`, `Cleaning`, `Idle`), elapsed timer, job name, and repository.
- **NVMe Cache Storage & Per-Repository Breakdown**:
  - Committed cache usage meter showing total used bytes vs. configured `max_bytes` and a visual low-water `target_bytes` marker, plus oldest/newest entry timestamps.
  - Six telemetry tiles: **Live Hit Rate** (session hits/misses), **Persisted Hits**, **Committed Entries**, **Pending Entries** (in-flight uploads), **Evicted Entries**, and **Oldest / Newest**.
  - **Per-Repository Cache Breakdown** table: Sorted by committed size, showing each repository's **Share** bar and percentage, **Committed Size**, **Entries** (including `+N pending` badges when uploads are in flight), and **Hits**.
- **Manual Cache Pruning (`Prune Cache`)**:
  - Opens an interactive dialog supporting four prune targets: **`Default target`** (configured low-water target), **`50% of current`**, **`Clear all (0 B)`**, or **`Custom (MiB)`**.
  - Triggers LRU eviction of committed entries, expiration of stale pending uploads, and orphan file cleanup on disk, displaying a dismissible **Last prune complete** summary banner with evicted entries/bytes, expired pending entries, orphan files removed, and remaining committed bytes.

---

## Building & Developing the Frontend

All frontend dependencies and scripts live in [`crates/tachyon-server/package.json`](../crates/tachyon-server/package.json). Run the commands below from `crates/tachyon-server/`:

```sh
cd crates/tachyon-server
npm ci
```

| Command | Underlying Script | Purpose |
| --- | --- | --- |
| `npm run dev` | `concurrently` (`dev:server`, `dev:queue`, `dev:vite`) | Runs `cargo run`, `cargo run --quiet -- queue:work` (both auto-restarted on Rust/SQL/env changes via `nodemon`), and `vp dev` (Vite+ HMR server) together |
| `npm run build` | `vp build` | Builds the production Vite+ client asset bundle served by `tachyon-server` |
| `npm run build:ssr` | `vp build && vp build --ssr` | Builds both the client bundle and the Node SSR bundle (`bootstrap/ssr/app.js`) |
| `npm run test` | `vp test` | Runs the Vitest + React Testing Library (`jsdom`) test suite under `resources/js/**/*.test.{ts,tsx}` |
| `npm run check` | `vp check` | Runs Vite+ lint and format checks (`npm run check:fix` auto-fixes issues) |
| `npm run types:check` | `tsc --noEmit` | Runs strict TypeScript type checking across the frontend |

---

## Related Documentation

- [Installation & Quick Start](installation.md) — Installing `tachyon`, Tailscale Serve setup, and launching the Control Plane.
- [Configuration](configuration.md) — Environment variables for Control Plane bind address, Tailscale allowlist/dev bypass, runner slots, and NVMe cache limits.
- [CLI & REST API Reference](cli-and-api.md) — Equivalent `tachyon` CLI subcommands and JSON/SSE endpoints backing the Web UI.
- [Architecture](architecture.md) — Trust-zone surface separation, Inertia + `laravel-rust` integration, and end-to-end data flow.
