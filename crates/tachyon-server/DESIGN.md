# Tachyon Frontend Design System (`Obsidian Hairline × Tachyon Emerald`)

> **Enforceable specification for LEO-60, LEO-61, and LEO-62.**
> Every React + Inertia + Tailwind v4 + `ui-sdk.dev` surface inside `crates/tachyon-server/resources/` MUST follow these tokens, state mappings, interaction behaviors, and anti-patterns.

---

## 1. Visual Identity & Core Principles

Tachyon's operational console combines **zero-hue Obsidian monochrome precision** with **Tachyon Emerald (`#10B981`)** extracted from [`assets/icon.svg`](../../assets/icon.svg).

- **Brand mark:** Always render the official Tachyon emblem (`#050505` rounded square, `#FFFFFF` speed blades, `#10B981` slanted emerald stem) from `assets/icon.svg` at `24×24px` in the app shell header.
- **Zero-hue neutral ladder:** Greys carry no blue/warm tint. Elevation is communicated by lightness steps (`ground → surface → elevated → control`) and **1px alpha hairlines** — never drop shadows on rows or cards in dark mode.
- **Color is signal, not decoration:** Surface chrome stays monochrome. Color appears only for semantic CI/host states, active selection, focus rings, and brand accents.
- **Dark + Light parity (including the Log Viewport):** Both Dark (default) and Light modes are first-class and must pass **WCAG 2.1 AA (`≥ 4.5:1` text, `≥ 3.0:1` UI indicators/focus rings)**. The streaming log viewport adapts seamlessly with the active theme (`#050505` dark / `#F6F6F7` light) using dual-calibrated ANSI SGR tokens so light mode never has a jarring black cutout.
- **Monospace tabular discipline:** Every ID, SHA, branch name, timestamp, duration, byte size, percentage, and slot counter uses `font-mono` + `font-variant-numeric: tabular-nums lining-nums` (`0.0px` horizontal jitter on live ticks).
- **Never color alone:** Every status indicator pairs color with a distinct SVG glyph; runner slot states and `draining` nodes additionally encode state via **border style + diagonal hatch pattern**.

---

## 2. Tailwind v4 `@theme` & Theme Tokens

Place this exact import order and token block in `crates/tachyon-server/resources/css/app.css`. `@ui-sdk/core/layer.css` **MUST** precede `@import "tailwindcss";` so utility classes override `ui-sdk` structural defaults.

```css
@import "@ui-sdk/core/layer.css";
@import "tailwindcss";

@source '../js';
@source not '../../src';
@source not '../../storage';
@source not '../../target';

@theme {
  /* Typography */
  --font-sans: "Geist", "Inter", ui-sans-serif, system-ui, -apple-system, sans-serif;
  --font-mono: "Geist Mono", ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;

  /* Radii */
  --radius-panel: 8px;
  --radius-control: 6px;
  --radius-chip: 4px;

  /* Motion */
  --ease-ui: cubic-bezier(0.4, 0, 0.2, 1);
  --duration-hover: 120ms;
  --duration-state: 150ms;

  /* Semantic Color Aliases (bound to theme variables below) */
  --color-ground: var(--t-ground);
  --color-surface: var(--t-surface);
  --color-elevated: var(--t-elevated);
  --color-control: var(--t-control);
  --color-control-hover: var(--t-control-hover);
  --color-log-bg: var(--t-log-bg);
  --color-log-ink: var(--t-log-ink);
  --color-log-gutter: var(--t-log-gutter);
  --color-log-ts: var(--t-log-ts);

  --color-border: var(--t-border);
  --color-border-subtle: var(--t-border-subtle);
  --color-border-strong: var(--t-border-strong);

  --color-ink: var(--t-ink);
  --color-ink-soft: var(--t-ink-soft);
  --color-ink-faint: var(--t-ink-faint);

  --color-accent: var(--t-accent);
  --color-accent-solid: var(--t-accent-solid);
  --color-accent-fg: var(--t-accent-fg);
  --color-accent-muted: var(--t-accent-muted);
  --color-accent-border: var(--t-accent-border);
  --color-ring: var(--t-ring);

  --color-ok: var(--t-ok);
  --color-ok-bg: var(--t-ok-bg);
  --color-ok-border: var(--t-ok-border);

  --color-warn: var(--t-warn);
  --color-warn-bg: var(--t-warn-bg);
  --color-warn-border: var(--t-warn-border);

  --color-err: var(--t-err);
  --color-err-bg: var(--t-err-bg);
  --color-err-border: var(--t-err-border);

  --color-info: var(--t-info);
  --color-info-bg: var(--t-info-bg);
  --color-info-border: var(--t-info-border);

  --color-drain: var(--t-drain);
  --color-drain-bg: var(--t-drain-bg);
  --color-drain-border: var(--t-drain-border);

  --color-muted: var(--t-muted);
  --color-muted-bg: var(--t-muted-bg);
  --color-muted-border: var(--t-muted-border);
}

/* Dark Theme (Default) — verified min 5.64:1 WCAG AA across all 26 states */
:root,
[data-theme="dark"] {
  --t-ground: #0a0a0a;
  --t-surface: #121212;
  --t-elevated: #1a1a1a;
  --t-control: #1f1f1f;
  --t-control-hover: #292929;
  --t-log-bg: #050505;
  --t-log-ink: #e6edf3;
  --t-log-gutter: #6e7681;
  --t-log-ts: #848d97;
  --t-log-err-bg: rgba(255, 107, 112, 0.08);
  --t-log-err-highlight: rgba(255, 107, 112, 0.24);
  --t-log-err-rail: #ff7b72;
  --t-ansi-red: #ff7b72;
  --t-ansi-green: #56d364;
  --t-ansi-yellow: #e3b341;
  --t-ansi-blue: #79c0ff;
  --t-ansi-magenta: #d2a8ff;
  --t-ansi-cyan: #56d4dd;
  --t-ansi-dim: #8b949e;

  --t-border: rgba(255, 255, 255, 0.14);
  --t-border-subtle: rgba(255, 255, 255, 0.08);
  --t-border-strong: rgba(255, 255, 255, 0.24);

  --t-ink: #ededed;
  --t-ink-soft: #a1a1a1;
  --t-ink-faint: #848484;

  /* Tachyon Emerald (from assets/icon.svg #10B981) */
  --t-accent: #34d399;
  --t-accent-solid: #10b981;
  --t-accent-fg: #031a11;
  --t-accent-muted: rgba(16, 185, 129, 0.13);
  --t-accent-border: rgba(16, 185, 129, 0.36);
  --t-ring: #10b981;

  --t-ok: #34d399;
  --t-ok-bg: rgba(16, 185, 129, 0.12);
  --t-ok-border: rgba(16, 185, 129, 0.34);

  --t-warn: #f5b433;
  --t-warn-bg: rgba(245, 180, 51, 0.13);
  --t-warn-border: rgba(245, 180, 51, 0.35);

  --t-err: #ff6b70;
  --t-err-bg: rgba(255, 107, 112, 0.14);
  --t-err-border: rgba(255, 107, 112, 0.38);

  --t-info: #58b4ff;
  --t-info-bg: rgba(88, 180, 255, 0.13);
  --t-info-border: rgba(88, 180, 255, 0.35);

  --t-drain: #c994ff;
  --t-drain-bg: rgba(201, 148, 255, 0.14);
  --t-drain-border: rgba(201, 148, 255, 0.38);

  --t-muted: #9a9a9a;
  --t-muted-bg: rgba(154, 154, 154, 0.12);
  --t-muted-border: rgba(154, 154, 154, 0.28);
}

/* Light Theme — verified min 4.89:1 WCAG AA across all 26 states */
[data-theme="light"] {
  --t-ground: #fafafa;
  --t-surface: #ffffff;
  --t-elevated: #f3f3f3;
  --t-control: #ffffff;
  --t-control-hover: #efefef;
  --t-log-bg: #f6f6f7;
  --t-log-ink: #171717;
  --t-log-gutter: #666666;
  --t-log-ts: #575757;
  --t-log-err-bg: rgba(198, 40, 40, 0.07);
  --t-log-err-highlight: rgba(198, 40, 40, 0.16);
  --t-log-err-rail: #c62828;
  --t-ansi-red: #c62828;
  --t-ansi-green: #047857;
  --t-ansi-yellow: #9a5300;
  --t-ansi-blue: #0062cc;
  --t-ansi-magenta: #7730c4;
  --t-ansi-cyan: #0e7490;
  --t-ansi-dim: #575757;

  --t-border: rgba(0, 0, 0, 0.12);
  --t-border-subtle: rgba(0, 0, 0, 0.07);
  --t-border-strong: rgba(0, 0, 0, 0.22);

  --t-ink: #171717;
  --t-ink-soft: #525252;
  --t-ink-faint: #666666;

  /* Tachyon Emerald calibrated for light-mode AA text contrast */
  --t-accent: #047857;
  --t-accent-solid: #10b981;
  --t-accent-fg: #ffffff;
  --t-accent-muted: rgba(16, 185, 129, 0.1);
  --t-accent-border: rgba(5, 150, 105, 0.34);
  --t-ring: #059669;

  --t-ok: #047857;
  --t-ok-bg: rgba(16, 185, 129, 0.1);
  --t-ok-border: rgba(5, 150, 105, 0.32);

  --t-warn: #9a5300;
  --t-warn-bg: rgba(154, 83, 0, 0.09);
  --t-warn-border: rgba(154, 83, 0, 0.28);

  --t-err: #c62828;
  --t-err-bg: rgba(198, 40, 40, 0.09);
  --t-err-border: rgba(198, 40, 40, 0.3);

  --t-info: #0062cc;
  --t-info-bg: rgba(0, 98, 204, 0.09);
  --t-info-border: rgba(0, 98, 204, 0.28);

  --t-drain: #7730c4;
  --t-drain-bg: rgba(119, 48, 196, 0.09);
  --t-drain-border: rgba(119, 48, 196, 0.3);

  --t-muted: #555555;
  --t-muted-bg: rgba(85, 85, 85, 0.08);
  --t-muted-border: rgba(85, 85, 85, 0.25);
}
```

### Typography Scale

| Role | Family | Size / Line | Weight | Tracking | Rules |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Page title | `font-sans` | `18px / 24px` | `600` | `-0.02em` | Never exceed `600` weight in UI chrome |
| Section / panel heading | `font-sans` | `13px / 18px` | `600` | `-0.01em` | Single line, paired with mono count badge |
| Run title / body | `font-sans` | `13px / 18px` | `500` / `400` | `0` | Truncate with `truncate` + `title` attribute |
| Metadata / secondary | `font-sans` | `11.5px / 16px` | `400` | `0` | `--t-ink-soft` |
| Telemetry stat figure | `font-mono` | `13px–22px` | `600` | `-0.02em` | Mandatory `tabular-nums lining-nums` |
| Branch / SHA / ID chip | `font-mono` | `10.5px–11px / 16px` | `400` | `0` | `--radius-chip` (`4px`) |
| Virtualized log line | `font-mono` | `11.5px / 22px` | `400` (ANSI bold `600`) | `0` | Fixed `22px` row height for `createVirtualizer` |

---

## 3. Complete Semantic State Matrix (`crates/tachyon-shared/src/`)

Every status component MUST emit `data-status="<enum_value>"` and `data-tone="<ok|warn|err|info|drain|muted>"` and render both its SVG glyph and text label (or `aria-label` when icon-only).

### 3.1 `RunStatus` & `JobStatus` (`runs.rs`)

| Enum Value | `data-status` | Tone | Glyph | Motion / Treatment |
| :--- | :--- | :--- | :--- | :--- |
| `queued` | `queued` | `muted` | Dashed circle + center dot | Static |
| `in_progress` | `in_progress` | `warn` | Open arc spinner | `1.1s linear infinite` (`prefers-reduced-motion: reduce` stops spin) |
| `completed` | *(delegate to `JobConclusion`)* | — | — | Always resolve via `JobConclusion` when present |
| `cancelled` | `cancelled` | `muted` | Circle with diagonal slash | Static |
| `failed` | `failed` | `err` | Circle with `×` | Static |

### 3.2 `JobConclusion` (`runs.rs`)

| Enum Value | `data-status` | Tone | Label | Glyph |
| :--- | :--- | :--- | :--- | :--- |
| `success` | `success` | `ok` | Success | Checkmark circle |
| `failure` | `failure` | `err` | Failure | `×` circle |
| `cancelled` | `cancelled` | `muted` | Cancelled | Slashed circle |
| `timed_out` | `timed_out` | `err` | Timed Out | Clock circle |
| `skipped` | `skipped` | `muted` | Skipped | Minus circle |
| `neutral` | `neutral` | `muted` | Neutral | Minus circle |
| `action_required` | `action_required` | `warn` | Action Req | Alert triangle |
| `stale` | `stale` | `muted` | Stale | Pause circle |

### 3.3 `NodeStatus` (`host.rs`)

| Enum Value | `data-status` | Tone | Glyph | Non-Color Signifier |
| :--- | :--- | :--- | :--- | :--- |
| `online` | `online` | `ok` | Checkmark circle | Solid border |
| `draining` | `draining` | `drain` | Pause circle | Diagonal `-45deg` hatch overlay on host telemetry strip |
| `offline` | `offline` | `err` | `×` circle | Solid error border + muted gauges |

### 3.4 Runner Slot Occupancy States (LEO-61)

| Slot State | `data-slot-state` | Tone | Glyph | Background & Border Encoding (Non-Color) |
| :--- | :--- | :--- | :--- | :--- |
| `running` | `running` | `ok` | Bolt | Solid `--t-ok-bg` fill + `1px solid --t-ok-border` |
| `provisioning` | `provisioning` | `info` | Spinner | `-45deg` diagonal stripe pattern + `1px dotted --t-info-border` |
| `cleaning` | `cleaning` | `drain` | Broom | `+45deg` reverse hatch pattern + `1px dashed --t-drain-border` |
| `idle` | `idle` | `muted` | Dashed dot | Recessed `--t-surface` + `1px solid --t-border` |

### 3.5 `StepLogStatus` & `LogSource` (`logs.rs`)

| Enum | Value | `data-status` / Badge | Dark / Light Token | Glyph / Tag |
| :--- | :--- | :--- | :--- | :--- |
| `StepLogStatus` | `completed` | `completed` | `ok` | Checkmark |
| `StepLogStatus` | `in_progress` | `in_progress` | `warn` | Spinner |
| `StepLogStatus` | `failed` | `failed` | `err` | `×` + tinted pill border |
| `LogSource` | `wiretap` | `TAP` | `--t-ansi-cyan` (`#56D4DD` / `#0E7490`) | 3-char mono source tag |
| `LogSource` | `container_stdout` | `OUT` | `--t-ansi-dim` (`#8B949E` / `#575757`) | 3-char mono source tag |
| `LogSource` | `container_stderr` | `ERR` | `--t-ansi-red` (`#FF7B72` / `#C62828`) | 3-char mono tag + `--t-log-err-bg` line tint |
| `LogSource` | `system` | `SYS` | `--t-ansi-magenta` (`#D2A8FF` / `#7730C4`) | 3-char mono source tag |

### 3.6 `JobEventLevel` (`runs.rs`), `GithubAppConfiguredVia` (`github.rs`), & Telemetry Thresholds

- **`JobEventLevel`:** `debug` → `muted`, `info` → `info`, `warn` → `warn`, `error` → `err`.
- **`GithubAppConfiguredVia`:** `manifest` → mono chip `manifest` (`ok`), `manual` → mono chip `manual` (`muted`).
- **Host Utilization Thresholds (`HostUtilization` CPU / RAM / NVMe):** `< 70%` → `ok`, `70%–84.9%` → `warn`, `≥ 85%` → `err`. Value text and `MeterIndicator` fill shift together; never tint the entire panel background.
- **ANSI SGR Palette (theme-adaptive, WCAG AA `≥ 4.5:1` in both modes):**
  - **Dark (`#050505`):** `31` `#FF7B72`, `32` `#56D364`, `33` `#E3B341`, `34` `#79C0FF`, `35` `#D2A8FF`, `36` `#56D4DD`, `37` `#E6EDF3`, dim `#8B949E`.
  - **Light (`#F6F6F7`):** `31` `#C62828`, `32` `#047857`, `33` `#9A5300`, `34` `#0062CC`, `35` `#7730C4`, `36` `#0E7490`, `37` `#171717`, dim `#575757`.
  - Highlighted failure line uses `--t-log-err-highlight` with a `3px solid var(--t-log-err-rail)` left edge.

---

## 4. `ui-sdk.dev` Primitive & Interaction Conventions

Follow `.agents/skills/ui-sdk/SKILL.md` and read `node_modules/@ui-sdk/react/docs/llms.txt` before adding components.

### 4.1 Component Mapping (Never Hand-Roll ARIA Widgets)

| Operational Need | Required `ui-sdk.dev` Import | Notes |
| :--- | :--- | :--- |
| Split-pane board + log inspector (`≥ 1180px`) | `@ui-sdk/react/resizable` | `Resizable`, `ResizablePanel` (`44%` / `56%`, `minSize={28}`), `ResizableHandle` with `aria-label` |
| Narrow-viewport log inspector & repo settings (`< 1180px`) | `@ui-sdk/react/drawer` | `Drawer side="right"`, `DrawerBackdrop`, `DrawerContent`, `DrawerTitle` |
| High-throughput SSE log stream | `@ui-sdk/core` (`createVirtualizer`) | Fixed `22px` row estimate, `overscan: 10`; keeps DOM ≤ 50 nodes at 5,000+ lines |
| Global command palette (`⌘K` / `Ctrl+K`) | `@ui-sdk/react/dialog` + `@ui-sdk/react/command` | Use `onValueChange` (not `onSelect`) on `Command` |
| Destructive confirmation (Cancel job, Prune cache, Drain node) | `@ui-sdk/react/alert-dialog` | `AlertDialogClose value="confirm"` for destructive action; automatic focus recovery |
| Inline option menus (Re-run failed vs all, filters) | `@ui-sdk/react/popover` / `@ui-sdk/react/menu` | Top-layer native popover; no custom portals |
| View / filter switchers | `@ui-sdk/react/segmented-control` / `@ui-sdk/react/tabs` | Sliding `SegmentedControlIndicator`; skip transition on `data-activation-direction="none"` |
| CPU / RAM / NVMe / Cache utilization gauges | `@ui-sdk/react/meter` | `Meter`, `MeterTrack`, `MeterIndicator` with `aria-label` |
| Auto-scroll tail lock & binary flags | `@ui-sdk/react/toggle` / `@ui-sdk/react/switch` | Style via `data-pressed` / `data-checked` |
| Forms (Repo settings, Manual GitHub App setup) | `@ui-sdk/react/field`, `input`, `select`, `number-input` | Always wrap inputs with `Field` + `FieldLabel` + `FieldError` |
| Transient mutation feedback | `@ui-sdk/react/overlays` + `@ui-sdk/react/toast` | Mount `<OverlayHost />` once in app shell layout |

### 4.2 Styling & Composition Rules

- **Import from component entries only** (`@ui-sdk/react/dialog`), never from `@ui-sdk/react` root or `@ui-sdk/core/internal/*`.
- **Use `render` prop**, never `as`, to swap underlying elements (e.g., Inertia `<Link>` inside navigation/menu items).
- **Style from state attributes:** target `data-slot`, `data-open`, `data-pressed`, `data-checked`, `data-highlighted`, `data-disabled`, `data-dragging`, `data-starting-style`, `data-ending-style`. Never use inline styles to toggle visibility or generated IDs as selectors.
- **Name every control:** every trigger, handle, input, and dialog must have a visible label part (`FieldLabel`, `DialogTitle`, `DrawerTitle`) or `aria-label`.

### 4.3 Keyboard-First Ergonomics & Focus Recovery

- **Global focus ring:** `:focus-visible { outline: 2px solid var(--t-ring); outline-offset: 2px; }` on every interactive element, row, handle, and tab.
- **Standard shortcuts (inactive while typing in `input`/`textarea`/`select`):**
  - `⌘K` / `Ctrl+K` — Open Command Palette
  - `j` / `k` or `ArrowDown` / `ArrowUp` — Roving focus across Run Board / History rows (single tab stop on active row; `Home`/`End` jump to ends)
  - `Enter` — Inspect selected run in Log Inspector (focuses search in Split mode; opens Drawer in `< 1180px` mode)
  - `f` — Jump directly to first failed step (`seq` highlighted, auto-scroll tail automatically unlocked)
  - `/` — Focus active search/filter input
  - `Esc` — Dismiss top-most `Popover` / `Dialog` / `AlertDialog` / `Drawer` and restore focus to its originating trigger

---

## 5. Layout Geometry & Page Blueprints (LEO-60–62)

### App Shell (LEO-60)
- **Top bar (`44px` height):** Tachyon SVG logo + wordmark, primary route tabs (`/` Live, `/runs` History, `/repos` Repos, `/host` Host & Cache), live `NodeStatus` badge, Tailscale identity pill (`user@tailnet.ts.net`), Dark/Light theme toggle, and `⌘K` trigger.
- **No heavy sidebar** on `/` so the horizontal viewport stays dedicated to the split-pane Run Board + Log Inspector.

### Live Run Board & Streaming Log Inspector `/` (LEO-61)
- **Host Telemetry Strip (pinned directly under top bar):** 12-column grid — 6 cols for 4 compact `Meter` tiles (CPU, RAM, NVMe, Cache Hit Rate) + 6 cols for the 4-state **Runner Slot Occupancy Bar** (`S1..Sn` with elapsed timer and queued count).
- **Responsive Inspector Geometry:**
  - `≥ 1180px`: **Resizable Split-Pane** (`44%` Run Board / `56%` Log Inspector, draggable `7px` hit-target handle with `1px` hairline that expands to `2px` `--t-accent` on hover/drag/focus).
  - `< 1180px`: Full-width Run Board + **Slide-Over Drawer (`side="right"`, `min(680px, 92vw)`)**.
- **Streaming Log Inspector:**
  - Header: run status badge, workflow name, `#run_id·attempt`, truncated repo/branch, **Jump to failure (`f`)**, **Re-run** `Popover` (`failed_only` vs all), **Cancel** `AlertDialog`.
  - Step strip: horizontally scrollable step pills (`completed`/`failed`/`in_progress`) that jump directly to `step.first_seq`.
  - Toolbar: log search (`/`), `LogSource` filter, **Tail lock** `Toggle`. Scrolling up `> 48px` auto-unlocks tail and surfaces a floating `↓ Resume live tail (+N)` pill styled with `--t-elevated`, `--t-accent`, and `--t-accent-border`.

### History `/runs`, Repositories `/repos`, Host & Caches `/host` (LEO-62)
- **`/runs`:** Dense filterable table (`repo`, `branch`, `status`, `conclusion`) with `tabular-nums` duration, P50/P95 speed indicators, and cache-hit badges; row height `48px` with `1px` `--t-border-subtle` dividers.
- **`/repos`:** Split between Registered and Available GitHub App repos, one-click Enable/Pause `Switch`, right-side `Drawer` for per-repo settings (`labels`, `max_concurrency`, `docker_enabled`, `timeout_seconds`, `extra_env_keys` redacted), and one-click GitHub App Manifest pairing wizard.
- **`/host`:** Disk usage breakdown (`total_bytes` / `target_bytes` / `max_bytes`), hit-rate stats, manual **Prune** `AlertDialog` with optional `max_bytes_override`, and **Drain / Resume** node admission toggle.

---

## 6. Explicit Anti-Patterns (Prohibited in LEO-60–62)

1. **No raw `div` widgets with manual `role="dialog" | "listbox" | "tablist" | "separator" | "switch"`** when `@ui-sdk/react` ships the component.
2. **No unvirtualized log rendering:** never `.map()` thousands of `JobLogLine` items directly into the DOM; always use `@ui-sdk/core` `createVirtualizer`.
3. **No proportional numerals on live metrics:** never render CPU%, RAM, durations, seq numbers, or P50/P95 without `tabular-nums`.
4. **No color-only status indicators:** never ship a bare colored dot or tinted row without an accompanying glyph, pattern, or text label.
5. **No pure `#FFFFFF` text on dark surfaces or drop shadows on dark rows/cards:** use `#EDEDED` primary ink and `1px` alpha hairlines; reserve elevation shadows strictly for top-layer popovers, drawers, and dialogs.
6. **No hardcoded dark log colors in Light mode:** never hardcode `#050505` or bright pastel ANSI hexes in the log viewport; always use `--t-log-bg`, `--t-log-ink`, and `--t-ansi-*` tokens so Light mode renders a cohesive `#F6F6F7` log surface with AA-calibrated ink.
7. **No Tailwind default blue focus rings or mismatched accents:** all focus rings and primary brand highlights must use `--t-ring` / `--t-accent` (Tachyon Emerald), never ad-hoc `blue-500` or `indigo-500`.
8. **No `as` prop or `@ui-sdk/core/internal/*` imports:** always use `render` and public package entry points.
9. **No unhandled long strings:** repository `owner/repo` and `head_branch` values can exceed 80 characters — always apply `min-w-0 truncate` with a native `title` tooltip so rows never overflow horizontally.
