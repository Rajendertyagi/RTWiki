# RTWiki Diagram Studio — Consolidated Product & Engineering Plan

| Field | Value |
|---|---|
| Status | Authoritative plan — Revision 4 (deep architecture audit, Hono sidecar & dual-search paths verified) |
| Date | 2026-12-19 |
| Repository / branch | `Rajendertyagi/RTWiki` · `feature/rust-backend-migration` |
| Product | Native, offline-first visual Diagram Studio across 3 distinct page types |
| Shared visual engine | `@excalidraw/excalidraw@0.18.1` (preferred, verified in clean browser spike) |
| Source rendering | Mermaid 13 (`@mermaid-js/mermaid-max@13.0.0` or selected plugins), plus existing `GraphvizWorkerHost` & `PlantumlEngineHost` |
| Editable import | `@excalidraw/mermaid-to-excalidraw@3.6.0` and `@grethel-labs/excaliplant@1.15.1` |
| Replaces | `PLAN_MERMAID_V13_UPGRADE.md`, `PLAN_DIAGRAM_DND_AUDIT.md`, and earlier revisions of this plan |
| Change policy | Documentation only. No application code, config, CSP, Tauri settings, or dependencies are modified by this revision. |

This is the single authoritative plan to implement. Accepted ADRs remain historical decision records and must never be edited in place — supersede them explicitly with new ADRs when implementation changes an accepted contract.

---

## 0. Decision Status Summary (Accepted / Conditional / Deferred)

| Status | Decision |
|---|---|
| **Accepted** | Three distinct page types in New Page & sidebar (`diagram` multi-diagram board, `excalidraw` canvas, `excaliplant` PlantUML/DOT workbench) sharing one engine foundation. |
| **Accepted** | No SQLite table rebuild or SQL migration is needed for the new page types (`pages.page_type` is plain `TEXT NOT NULL DEFAULT 'rich'` with no `CHECK` constraint — `src-tauri/src/core/db/migrations/runner.rs:68-69`). Update application-level contracts in **TypeScript, Rust, and Hono**. |
| **Accepted** | Split `svg-sanitize.ts`: `normalizeDiagramSvgSize()` **always runs** for diagram SVG output; `sanitizeDiagramSvg()` stays exclusively for sandboxed/untrusted preview content (`src/web/features/html/diagram-frame-runtime.ts:67`). |
| **Accepted** | Reuse existing `GraphvizWorkerHost`, `PlantumlEngineHost`, `DiagramSvgCache` (`diagram-render.ts`), and `PAGE_TYPE_REGISTRY` lazy loading (`src/web/features/pages/page-type-registry.ts`). |
| **Accepted** | Retain **Hono (`src/server/`) alignment** with Rust — verified active rollback sidecar (`RTWikiServer.exe`, `RTWIKI_SHELL_BACKEND=sidecar`, CI workflows, `package.json` scripts). Do not leave a partially supported backend. |
| **Accepted** | **Clean-slate removal of obsolete diagram legacy code (pre-release):** In D1, remove `LEGACY_VISUAL_PAGE_TYPES = ['mindmap']`, `VisualPageContentV1Schema`, the Rust v1 fallback parser, `LEGACY_SINGLE_BLOCK_ID` (updating `createStarterVisualContent()` / `create_starter_visual_content()` to the new canonical format at the same time), and any v2 compatibility layer superseded by the new canonical design. Retain historical migration `010_mindmap_pages_to_diagram` in migration history unless a deliberate pre-release DB reset/squash is chosen. |
| **Accepted** | Keep CSP (`tauri.conf.json`), Tauri config, and `vite.config.ts` `target: 'es2024'` unchanged in this doc update; verify `es2024` compatibility with Mermaid 13 in **D0**. |
| **Conditional** | Mermaid 13 `securityLevel: 'loose'`, `htmlLabels`, and `interactions`: enabled for trusted local authoring **only after** a superseding ADR replaces `ADR-012` and updates `AGENTS.md` §9 (first step of D4). |
| **Conditional** | Raising `MAX_PAGE_JSON_BODY_BYTES` (`4 MB` in `src-tauri/src/core/config/constants.rs:29-31` and `src/shared/constants/index.ts`): raise only if D0/D1 real-scene measurements show headroom is needed (500-node spike serialized to ~1.47 MB). |
| **Conditional** | Deleting/squashing historical migration `010_mindmap_pages_to_diagram`: only as part of a deliberate pre-release DB reset/squash (existing dev DBs may already have applied it). |
| **Deferred** | Separate complete retirement of the Hono rollback sidecar (`src/server/`). |
| **Deferred** | Tauri/WebView2 persistence, autosave/CAS/backup, and Tauri file-export verification (verified in browser only so far; scheduled in D0/D1/D6). |
| **Deferred** | Optional inline drawing canvas inside Rich Notes, `.drawio` interchange, and extra editable converters for `mindmap`/`pie`/`kanban`. |

---

## 1. Product Decision: Three Distinct Page Types, One Shared Foundation

RTWiki provides **three distinct page types** in the New Page menu and sidebar tree, each with its own clear workflow — **not** three renamed routes to the same screen:

| Page type | Role | Authoritative representation | Primary workflow |
|---|---|---|---|
| **A. Diagram** *(existing `diagram` — stays)* | Multi-diagram board / document for notes | Board document containing multiple diagram regions/frames and scene data | Add, move, resize, arrange, duplicate, and remove multiple mixed diagrams (Mermaid, PlantUML, Graphviz, native visual) on one board |
| **B. Excalidraw** *(new page type)* | Dedicated single visual canvas | Canonical editable Excalidraw scene wrapped in a versioned RTWiki envelope | Opens directly into Excalidraw with no mandatory source editor; freeform drawing, templates, libraries, links, and exports |
| **C. PlantUML/DOT** *(new page type)* | Source-first diagram workbench *(inspired by the Excaliplant playground)* | Source text + settings (kind, theme, sketch/clean, aspect ratio) + optional converted Excalidraw scene & provenance | Source editor with syntax highlighting, live/triggered preview, kind selector, examples, diagnostics, SVG/PNG preview/export, and one-click **Convert to editable Excalidraw** |

### One Shared Foundation Underneath

All three page types share:

- **One** Excalidraw React component and RTWiki canvas adapter.
- **One** canonical native scene/document envelope where visual scenes are stored.
- **One** shared converter interface (`mermaid-to-excalidraw` and `excaliplant` adapters).
- **One** Mermaid 13 source-render integration plus existing **`GraphvizWorkerHost`**, **`PlantumlEngineHost`**, and **`DiagramSvgCache`** (`src/web/features/rich-editor/blocks/diagram-render.ts`).
- **One** persistence/autosave contract (existing page API, CAS, revisions, attachments, backup/restore).
- Shared templates, libraries, themes, and export utilities.

No iframe editor, remote editor, React Flow canvas, draw.io embed, custom canvas engine, or speculative universal Diagram IR is planned.

---

## 2. Verified Codebase Registration Points & Hono Sidecar Status

### A. Page-Type Contracts (No SQLite Rebuild Required)

Verified directly in the repository:
- **SQLite schema:** `pages.page_type` was added by `002_add_page_type` as `TEXT NOT NULL DEFAULT 'rich'` with **no `CHECK` constraint** (`src-tauri/src/core/db/migrations/runner.rs:68-69`). No table rebuild or SQL migration is required to add `excalidraw` and `excaliplant`.
- **Shared TS:** `PAGE_TYPES` (`src/shared/schemas/pages.ts:23`) = `['rich', 'html', 'diagram', 'markdown', 'code', 'file', 'render']`; `VISUAL_PAGE_TYPES` (`src/shared/schemas/visual-page-content.ts:31`) = `['diagram']` (`LEGACY_VISUAL_PAGE_TYPES = ['mindmap']` at line `45`).
- **Rust backend (`src-tauri/`):** `pub enum PageType` (`src-tauri/src/features/pages/models/identity.rs:7`), `src-tauri/src/features/pages/service/validation.rs:162`, and `src-tauri/src/features/pages/diagrams/{visual_page.rs, edit.rs, extraction.rs}`.
- **Frontend registry:** `PAGE_TYPE_REGISTRY` (`src/web/features/pages/page-type-registry.ts`) owns frontend metadata, lazy `editor` module references, `supportsWordCount`, `supportsCreateChild`, and frontend `extractPlainText` (for cards/status bar/previews — **not** backend global search).
- **Audit footprint:** `74` references to `PageType::Diagram` / `'diagram'` / `"diagram"` across `37` files (`14` Rust, `3` shared TS, `20` web) must be checked when registering the two new page types.

### B. Hono (`src/server/`) Status — **Verified Active Rollback Sidecar**

An audit of `package.json`, `.github/workflows/`, `scripts/`, and `src-tauri/` proves Hono is **NOT retired** and **NOT test-only**:
- **Dev/start/migrate scripts:** `package.json:7` (`dev`), `:14` (`start`), `:27` (`db:migrate`) run `src/server/`.
- **Packaged CI runtime:** `.github/workflows/windows-desktop.yml` (the one canonical packaging workflow) and `windows-smoke.yml` build and package `RTWikiServer.exe` as the retained rollback sidecar (owner decision `2026-12-16`).
- **Desktop shell supervision:** `scripts/build.ts`, `scripts/ci/package-desktop.ps1`, `scripts/ci/windows-smoke-desktop.ps1` (`$env:RTWIKI_SHELL_BACKEND = 'sidecar'`), and `src-tauri/src/desktop/backend.rs` + `src-tauri/src/sidecar/` actively launch and verify it.

**Rule:** Because Hono remains a supported rollback runtime, its page-type validation (`src/server/services/page-service.ts`), content handling, and search extraction (`src/server/services/search-extraction.ts`) **must stay aligned with Rust** until a separate, complete sidecar-retirement decision is made.

### C. SVG Sizing vs. Security Stripping (`svg-sanitize.ts`)

Currently `sanitizeDiagramSvg()` (`src/web/features/rich-editor/blocks/svg-sanitize.ts`, `155` lines) mixes two separate jobs:
1. **Intrinsic SVG sizing fix (`lines 78–121`):** Strips Mermaid's inline `style="max-width: ..."` and `width="100%"` and writes true `viewBox` dimensions onto `width`/`height` so small diagrams do not blow up to fill the container.
2. **Security stripping (`lines 18, 20–26, 128–151`):** Unconditionally removes `foreignObject` (breaking Mermaid 13 HTML labels), all `on*` handlers, and external `href`/`xlink:href`/`src` URLs.

**Required refactor (D4):** Split into two clean functions:
- `normalizeDiagramSvgSize(svg)` — **always runs** for diagram SVG output (trusted local and restricted paths alike).
- `sanitizeDiagramSvg(svg)` — **remains exclusively** for sandboxed/untrusted preview content (`src/web/features/html/diagram-frame-runtime.ts:67`).
- Call sites in trusted local paths (`mermaid-render.ts:321`, `diagram-render.ts:525`, `:977`) switch to `normalizeDiagramSvgSize()`, preserving Mermaid 13's `mount()` / `bindFunctions()` lifecycle, HTML labels, links, and interactions.

---

## 3. Responsibilities & Experience of Each Page Type

### A. Diagram Page — Multi-Diagram Board
- One shared Excalidraw scene using **frames/groups** and RTWiki-owned `customData` metadata for multiple independent diagram regions on a single board.
- Supports mixing Mermaid, PlantUML, Graphviz, and native visual diagrams in one document.
- Add, move, resize, arrange, duplicate, and remove diagram regions; import source diagrams into editable shapes; search, navigate, and organize the board.
- Evolves beyond the old source-card grid while retaining the page's multi-diagram note-taking purpose.

### B. Excalidraw Page — Dedicated Visual Canvas
- Opens directly into Excalidraw with zero mandatory source editor.
- Full native editing toolset: select, multi-select, lasso, move, resize, rotate, duplicate, delete, copy/paste, shapes, lines, straight/curved/elbow bound arrows, freehand, text, sticky notes, images, frames, groups, lock, z-order, grid, snap, undo/redo, and library items.
- Optional source import when requested; document is a canonical editable Excalidraw scene in the RTWiki envelope.

### C. PlantUML/DOT Page — Source-First Workbench (Excaliplant Playground Pattern)
Informed by the **Excaliplant playground** (`https://grethel-labs.github.io/excaliplant/#play`):
- Source editor with PlantUML/DOT syntax highlighting, line numbers, diagnostics, and warnings.
- Live or explicitly triggered preview; clean technical default (`sketch: false`) with optional sketch style.
- Explicit diagram `kind` selector (auto-detect + manual override — required for bare DOT `kind: 'dot'` and ambiguous WBS/action-tree `kind: 'wbs'` / `'mindmap'`).
- Grouped examples/templates, Excaliplant built-in themes (`sketch`, `plain`, `hachure`, `mono`, `dark`, `blueprint`, `grethel-labs-dark`, `grethel-labs-light`, `pastel-dark`, `pastel-light`, `transparent-dark`, `transparent-light`), and target aspect ratio (e.g. `16:9`).
- Optional `@hook` and `@tooltip` directive previews where supported.
- Source, `.excalidraw`, `.svg`, and `.png` export options.
- One-click **Convert to editable Excalidraw scene** with preview, diagnostics, and open-in-shared-editor action.
- **Authority rule:** Before conversion, **source text** is authoritative. After conversion and visual editing, the **converted scene** is authoritative visually while the original source stays preserved byte-for-byte and marked **out of sync**. Neither is ever silently overwritten.

### Shared Productivity, Theme & Export Features
- **Theme sync:** Outer shell uses RTWiki Mantine 9 tokens (`--rtwiki-surface-*`, `--mantine-color-body`, `--mantine-primary-color-*`, hairline borders). Excalidraw follows `useComputedColorScheme` (`light` / `dark`), clean technical default (`roughness: 0` on shapes/arrows; tune text default `roughness: 1` where crisp text is wanted).
- **Style presets:** Light, Dark, Monochrome, High-contrast, Colourful, and Sketch.
- **Libraries & templates:** Reusable Excalidraw element groups for flowcharts, UML, ER/data modelling, architecture/cloud/network, mind maps, org charts, timelines, and Gantt — bundled offline.
- **Layout:** Explicit undoable ELK-based graph layouts (layered, TB, LR), align, distribute, tidy, and fit frame.
- **Links (TriliumNext pattern):** **Drag-and-drop from sidebar tree onto canvas** to drop a linked node/card, plus Excalidraw's native **`Ctrl+K` / right-click "Add link"** routed via `onLinkOpen` using stable RTWiki page IDs.
- **AI editing:** Reuse RTWiki's existing AI/provider system for structured, previewed, undoable scene operations.
- **Exports (TriliumNext fix):** Always pass **`exportWithDarkMode` explicitly** with a **Light / Dark / Match app theme / Transparent** toggle for PNG/SVG exports.

---

## 4. Search Architecture (Frontend Preview vs. Both Backends)

**`PAGE_TYPE_REGISTRY.extractPlainText` does NOT power backend global search.** It only feeds frontend summaries/cards/previews. Global search is extracted separately by **two backend paths** — and today **both** intentionally index empty strings for Diagram pages:
- **Rust (authoritative):** `src-tauri/src/features/pages/search/rich.rs:228-230` (`PageType::Diagram => String::new()`; note the module is `search/{mod.rs, compose.rs, html.rs, rich.rs, tests.rs}` — there is no `search.rs` file).
- **Hono (retained rollback sidecar):** `src/server/services/search-extraction.ts:410-413` (`if (pageType === 'diagram')` returns empty).
- Existing tests lock the old empty-string behavior (`src-tauri/src/features/pages/search/tests.rs:158-161, 293-303`) and must be updated when search indexing changes.

### What Must Be Indexed (Visible Human-Readable Text Only)

| Surface | Index (visible labels & text) | Do NOT index |
|---|---|---|
| **Multi-diagram board (`diagram`)** | Board/region titles, frame names, visible Excalidraw `text` elements, node/edge labels, tags, linked page titles | Raw serialized JSON, SVG markup, coordinates/styles/IDs, hidden/deleted elements |
| **Excalidraw page (`excalidraw`)** | Frame names, visible `text` elements, tags, linked page titles | Raw scene JSON, file base64/attachment metadata, element style/geometry fields |
| **PlantUML/DOT page (`excaliplant`)** | Document title, human-readable node/participant/edge/title/note labels (from converted scene if present, else bounded label extraction), tags | Raw syntax keywords, `@startuml`/`@enduml`, styling directives, raw SVG markup |
| **Mermaid / source imports** | Extracted visible node/edge/title/participant labels where available, plus imported diagram title/tags | Raw Mermaid syntax noise, raw SVG, internal IDs |

**Parity rule:** Rust (`src-tauri/src/features/pages/search/`) is the authoritative extractor. Mirror the same extraction contract and parity test fixtures in Hono (`src/server/services/search-extraction.ts`) while the rollback sidecar remains active.

---

## 5. Verified Test-Repo Spike Findings (2026-12-19)

Executed in throwaway Vite/browser test repo (`D:\Test\chat-suggest`, React `19.3.1`, Vite `8.4.0`, Bun `1.4.5`) plus an isolated Mermaid 13 spike. **Environment boundary:** that repo is **not** Tauri — actual RTWiki Bun/Vite/Tauri/WebView2 validation remains a **D0** requirement.

### A. Excalidraw (`@excalidraw/excalidraw@0.18.1` — preferred version)
- **`0.18.1` passed a clean browser test on React `19.3.1` + Vite** in the separate test repo (actual RTWiki Bun/Vite/Tauri WebView2 compatibility testing remains an integration requirement in **D0** unless directly verified inside RTWiki).
- **Real UI keyboard undo/redo (`Ctrl+Z` / `Ctrl+Shift+Z`):** **PASS** (test repo).
- **Browser save/reload:** **PASS** with image files, `customData`, and scene state (Tauri persistence & RTWiki autosave/CAS/backup remain **D0/D1**).
- **Browser file exports:** **PASS** for actual PNG (`7,082 B`), SVG (`6,691 B`), and `.excalidraw.json` (`4,837 B`) files (Tauri export remains **D0/D6**).
- **Offline local fonts:** `Assistant-*.woff2` observed in test repo; self-host the **complete `0.18.1` font directory** via `EXCALIDRAW_ASSET_PATH` (see §6 optimizations) so every font family works offline. Shape/arrow `roughness: 0` (text defaults to `roughness: 1`).
- **Performance baseline — preliminary headless Edge** (three runs per size; not Tauri/native WebView2 measurements):

  | Nodes | Elements | Make avg (ms) | Scene-set avg (ms) | Serialize avg (ms) | JSON (KB) | Heap (MB) | Drag runs (ms) | Avg drag (ms) | Zoom (ms) |
  |---|---|---|---|---|---|---|---|---|---|
  | 100 | 299 | 20.7 | 106.4 | 1.1 | 286.8 | 27.6 | 724, 691, 698 | 704.3 | 301 |
  | 300 | 899 | 25.2 | 247.2 | 2.6 | 868.3 | 39.2 | 1434, 890, 863 | 1062.3 | 290 |
  | 500 | 1499 | 34.4 | 510.0 | 3.3 | 1448.6 | 33.3 | 1054, 1225, 1321 | 1200.0 | 302 |

  *Caveats:* Drag timings include scripted pointer movement and waits, not pure rendering latency. Heap measurements are approximate JavaScript heap values. These are preliminary headless-browser results, not Tauri performance measurements.
- Bun/Node import fails (`window is not defined`) — expected for a browser canvas. Note `sass@1.51.0` → `braces@3.0.3` and `"use client"` warnings.

### B. Mermaid-to-Excalidraw (`@excalidraw/mermaid-to-excalidraw@3.6.0`, MIT)
- **Flowchart (subgraph):** **PASS** — native editable conversion; bound connectors and **real UI node dragging verified** (arrows follow dragged nodes).
- **Sequence (validated lifeline-anchor patch — separate test-repo spike):**
  - Stock `3.6.0` left sequence message arrows unbound. A **reproducible, version-pinned patch** against `@excalidraw/mermaid-to-excalidraw@3.6.0` adds **one full-height bindable rectangle per participant** and binds sender/receiver anchors so message arrows attach cleanly.
  - **Test-repo results (not yet verified inside RTWiki):** **100% endpoint binding** in tested simple and complex samples; real **Alice/Bob participant dragging** moves connected arrows; **self-messages, aliases, Unicode, activations, destroyed participants, notes, loops, and `alt` fragments** all tested; exact **undo/redo, save/reopen, and PNG/SVG export** passed; other Mermaid converters passed regression checks.
  - **Documented trade-offs:** Transparent anchor rectangles can be hit during canvas selection (transparent-anchor selection trade-off), and activations rely on proximity grouping rather than structural parent binding.
  - **Maintenance rule:** Maintain this change strictly as a **reproducible, version-pinned patch** against `@excalidraw/mermaid-to-excalidraw@3.6.0` (never an ad-hoc `node_modules` edit) and re-verify on every version bump.
- **Class:** native (`18` els, `2/2` bound). **ER:** native (`20` els, `2/2` bound). **State:** native (`21` els, `6/6` bound — earlier fallback was stale Vite cache).
- **Gantt & Quadrant:** native shapes in tested examples (`26` and `17` els).
- **Mindmap, Pie, Kanban:** image fallback (`1` image element, `imageFallback: true`) — must be labeled clearly as image/static fallback.

### C. Excaliplant (`@grethel-labs/excaliplant@1.15.1`, MIT, 2026-12-13)
- **Browser/Vite:** PASS for PlantUML (sequence, class, activity, mindmap, WBS, notes, etc.) and DOT (clusters, ports, labels, ranks, styling).
- Bare DOT requires explicit **`kind: 'dot'`**. WBS/action-tree may require **`kind: 'wbs'`** or **`'mindmap'`**. Provide manual kind override.
- C4-like test did **not** prove complete C4 or `!include` fidelity.
- Root browser bundle requires **`@resvg/resvg-js` alias/stub** in `vite.config.ts` (`resolve.alias`, line `76`).
- Bun/Node `renderPlantUml` returned `0` elements — use the **browser conversion path only**.

### D. Mermaid 13 (`mermaid@13.0.0` + plugins, MIT, 2026-12-16)
- Isolated React `19.3.1` spike: **PASS**.
- `mermaid.registerPlugins([htmlLabels, interactions])` (exact export names: `htmlLabels`, `interactions`) + `initialize({ startOnLoad: false, securityLevel: 'loose' })`.
- `render()` → `innerHTML` → `bindFunctions(container)` mounted HTML labels cleanly and fired click callbacks (`clicked: ["A"]`). Raw SVG string keeps placeholders (no `<foreignObject>` in string); HTML mounts on bind/mount.
- `dompurifyConfig` removed in v13 core. Verify `vite.config.ts` `target: 'es2024'` (`line 32`) compatibility with Mermaid 13 during **D0**.
- Full v13 set: 34 lazy-loaded diagram families + optional plugins/layouts pinned to `13.0.0` (`plugin-html-labels`, `plugin-interactions`, `plugin-math`, `plugin-icons`, `plugin-hand-drawn`, `layout-elk`, `layout-tidy-tree`, `layout-grid`, or `@mermaid-js/mermaid-max@13.0.0`).

### E. Rejected Alternatives (Do Not Retry)
- **`svg-to-excalidraw@0.0.2` (2021-09-10):** unmaintained; turns all text labels into raw paths (`0` text elements); fails in Bun/Node (`DOMParser` missing).
- **`@swiftlysingh/excalidraw-cli@1.7.0`:** Node-only CLI; DOT failed under Bun (`new _Worker(url)`); no PlantUML support.

---

## 6. Persistence, Document Design & Legacy Compatibility

### Canonical Document Shapes (One Owner per Page)
1. **Diagram board (`diagram`):** One board document containing multiple diagram regions/frames, RTWiki metadata, and shared Excalidraw scene data.
2. **Excalidraw (`excalidraw`):** One native Excalidraw scene wrapped in a versioned RTWiki document envelope (format id, schema version, engine version, elements, minimal persisted `appState`, attachment file refs, provenance, wiki refs).
3. **PlantUML/DOT (`excaliplant`):** Source-authoring document containing source text, `kind`, theme/style/aspect-ratio settings, diagnostics, and optional converted Excalidraw scene + provenance.

### Legacy Cleanup (Pre-Release Clean Slate)
RTWiki is still under active development with no shipped legacy Diagram pages. Build one clean canonical format now instead of carrying unused compatibility code:
- **Remove in D1:**
  - `LEGACY_VISUAL_PAGE_TYPES = ['mindmap']` (`visual-page-content.ts:45`) and `Some("mindmap")` (`visual_page.rs:156`).
  - `VisualPageContentV1Schema` (`visual-page-content.ts:108`) and the Rust v1 fallback parser (`visual_page.rs:205`).
  - `LEGACY_SINGLE_BLOCK_ID = 'main'` (TS `:120`, Rust `:14`) — update `createStarterVisualContent()` (`:222`) and `create_starter_visual_content()` (`:265`) to emit the new canonical format at the same time.
  - v2 compatibility layer where superseded by the new canonical design.
- **Review before removal:** Keep historical migration `010_mindmap_pages_to_diagram` (`src-tauri/src/core/db/migrations/runner.rs:191-200`) in migration history so existing dev DBs stay consistent; remove only during a deliberate pre-release DB reset/squash.
- Simplify TypeScript, Rust, and Hono schemas/tests/fixtures around the single canonical format.

### Excalidraw Integration Optimizations (Accepted)
1. **Self-host the complete `0.18.1` font directory:** Copy `node_modules/@excalidraw/excalidraw/dist/prod/fonts/` into RTWiki's static public assets during the build and set `window.EXCALIDRAW_ASSET_PATH` **before** editor initialization. Validate every font family, offline operation, and PNG/SVG export.
2. **Smart dirty-checking with `getSceneVersion(elements)`:** Use `getSceneVersion(elements)` to skip unnecessary scene JSON serialization and database writes when only panning/zooming/selecting. Do **not** use it as the sole dirty-state detector — separately track **image files, library changes, and persistent `appState`**. Separate document persistence from transient viewport/UI updates.
3. **Stable `UIOptions` and callbacks:** Define static `UIOptions` at module scope and keep callbacks stable (`useCallback`); avoid parent-state updates on every editor `onChange` tick. Excalidraw `0.18.1` already uses `React.memo` internally — add an extra memoization wrapper only when profiling proves it helps.
4. **Retire old `@dnd-kit` card-grid code after D2:** Remove `diagram-block-card.tsx` / `mermaid-workspace.tsx` card-sorting code once the Diagram board replacement is complete. **Audit every repository consumer** before removing the `@dnd-kit/*` dependency from `package.json`.
5. **Hide duplicate Excalidraw file actions via `UIOptions`:** Disable `loadScene` and `saveToActiveFile` (RTWiki owns document opening and saving). Ensure RTWiki provides equivalent import/open functionality. Preserve native export functionality unless explicitly replaced.

### Persistence & Asset Rules
- Mirror Zod/Rust validation across TS, Rust, and Hono; unknown future schema versions fail visibly without overwriting data.
- Store image/binary bytes in RTWiki's existing **attachment system**; reconstruct Excalidraw's file map on load retaining only live referenced files.
- Reuse existing debounced autosave, version/CAS, stale-save rejection, flush-on-navigate/close, page revisions, and backup/restore. Keep Excalidraw undo/redo separate from RTWiki page revisions.
- **Rich Notes:** One native preview block with **Open in Studio** referencing the canonical diagram page/document — zero duplicated scene JSON. Outer box size persists; pan/zoom stays transient view state.
- **Out-of-sync provenance:** Never rewrite original source on visual edit; mark source **out of sync** and keep it inspectable/copyable/downloadable.

---

## 7. Staged Roadmap (D0–D7)

Each phase is reviewed and gated independently. Do not combine multiple phases into one giant PR.

| Phase | Scope | Key deliverables & gate |
|---|---|---|
| **D0 — Current-state audit & real RTWiki integration proof** | Refresh branch HEAD; verify `@excalidraw/excalidraw@0.18.1`, `mermaid-to-excalidraw@3.6.0`, `excaliplant@1.15.1` (`@resvg/resvg-js` stub), and `mermaid@13.0.0` (incl. `vite.config.ts` `es2024` target) inside **real RTWiki Bun/Vite/Tauri WebView2**. Confirm Tauri persistence/export, actual `EXCALIDRAW_ASSET_PATH` font URLs inside the **packaged Tauri app** (not just Vite dev mode), and verify the development database state (without reopening the accepted D1 clean-slate removal decision unless new evidence appears). | Baseline audit + Tauri runtime proof + `es2024`/package check + ADRs to supersede. |
| **D1 — Shared document models, adapters, persistence & parity** | Register `excalidraw` and `excaliplant` across **TS (`PAGE_TYPES`), Rust (`PageType`), Hono (`src/server/`)**, and `PAGE_TYPE_REGISTRY` (no SQLite migration needed). Define one clean canonical format per page type, remove obsolete `mindmap`/v1/`LEGACY_SINGLE_BLOCK_ID`/superseded-v2 compatibility code (updating starter-content builders & tests together), keep migration `010` in history, add one Excalidraw adapter, one converter interface, and attachment file-map bridge. Review `MAX_PAGE_JSON_BODY_BYTES`. | Clean schemas + TS/Rust/Hono parity tests + CAS/backup/restore tests (incl. images & unknown versions). |
| **D2 — Diagram board & dedicated Excalidraw page** | Build the shared Excalidraw Studio shell (top bar, collapsible tool/library rail, contextual inspector, object outline, command palette, theme sync, clean default style). Self-host complete `0.18.1` font directory + `EXCALIDRAW_ASSET_PATH` before init; stable `UIOptions` (hide `loadScene`/`saveToActiveFile`, keep native export unless replaced); `getSceneVersion` + separate image/library/persistent-`appState` dirty checks. Wire **Diagram** (multi-diagram board with frames/regions) and **Excalidraw** (single canvas). Retire old `@dnd-kit` card-grid code after replacement (audit all consumers before uninstalling). | Both page types create, edit, move, resize, group, `Ctrl+Z`/`Ctrl+Shift+Z`, save, close, reopen, and export cleanly; offline fonts verified across families. |
| **D3 — PlantUML/DOT workbench & Excaliplant conversion** | Build dedicated **PlantUML/DOT** page (source editor, live/triggered preview, explicit `kind` selector, examples, themes, sketch/clean, aspect ratio, diagnostics, SVG/PNG export, one-click convert to Excalidraw + provenance). Reuse `GraphvizWorkerHost`, `PlantumlEngineHost`, and `DiagramSvgCache`. | Source edit, preview, diagnostics, kind override, conversion with preserved source & out-of-sync verified. |
| **D4 — SVG split, Mermaid 13 & editable Mermaid imports** | **First:** publish superseding ADR for `ADR-012` & update `AGENTS.md` §9. Split `svg-sanitize.ts` into `normalizeDiagramSvgSize()` (always runs) and `sanitizeDiagramSvg()` (untrusted iframe only). Upgrade `mermaid@12.3.0` → `13.0.0` (`mount()`/`bindFunctions()`, HTML labels, interactions). Wire `mermaid-to-excalidraw@3.6.0` with the **reproducible, version-pinned sequence lifeline-anchor patch** (documenting transparent-anchor selection & activation proximity grouping) and Mindmap/Pie/Kanban labeled fallback. | v13 fixtures, callbacks after mount/theme/resize, sizing preserved, inert preview still sanitized, sequence participant-drag & patch regression pass in RTWiki. |
| **D5 — Search indexing, Rich Notes, wiki links & lifecycle** | Replace empty diagram search indexing in **both** Rust (`src-tauri/src/features/pages/search/`) and Hono (`src/server/services/search-extraction.ts`) with visible-label extraction (update existing empty-string tests). Update `PAGE_TYPE_REGISTRY.extractPlainText` for frontend summaries. Add Rich Note preview block (**Open in Studio**, no duplicate JSON), drag-from-tree linking, `Ctrl+K` `onLinkOpen`, backlinks, thumbnails, rename/move/trash/restore/revision tests. | Dual-backend search parity, cross-surface lifecycle suite, no duplicate JSON or orphaned attachments. |
| **D6 — Advanced libraries, layouts, AI, presentation & exports** | Curated technical symbol libraries (flowchart, UML, ER, architecture, network, mindmap). Explicit undoable ELK layouts, frame presentation mode, structured AI edits via existing provider system, SVG/PNG (`exportWithDarkMode` toggle), native `.excalidraw`, and Print/PDF exports. | All advanced actions undoable, unclipped light/dark/transparent exports, AI ops validated & reversible. |
| **D7 — Full verification & independent audit** | Run full unit, integration, browser, Tauri desktop, Hono sidecar smoke, visual, offline, backup/restore, restart, and accessibility suites. Independently audit the entire diff against this plan and accepted ADRs. | Zero data loss, zero lifecycle leaks, all 3 page types + rollback sidecar verified. |

---

## 8. Acceptance Checklist

### Three Page Types & Shared Foundation
- [ ] **Diagram** page supports multiple mixed diagrams on one board (add, move, resize, arrange, duplicate, remove).
- [ ] **Excalidraw** page opens directly into a single dedicated freeform visual canvas.
- [ ] **PlantUML/DOT** page provides source editing, live/triggered preview, explicit `kind` selector, themes, examples, diagnostics, and conversion to editable Excalidraw.
- [ ] All 3 page types are registered consistently across **TS, Rust, and Hono** (no SQLite rebuild needed) and share one Excalidraw component, one converter interface, one persistence contract, and `PAGE_TYPE_REGISTRY` lazy loading.

### Rendering, Search & Conversion
- [ ] `normalizeDiagramSvgSize()` always runs; `sanitizeDiagramSvg()` remains strictly on untrusted/inert previews (`diagram-frame-runtime.ts`).
- [ ] Existing `GraphvizWorkerHost`, `PlantumlEngineHost`, and `DiagramSvgCache` are reused.
- [ ] Mermaid 13 runs with HTML labels & interactions under `securityLevel: 'loose'` (after `ADR-012` supersession) with proper `mount()`/`bindFunctions()` lifecycle.
- [ ] `mermaid-to-excalidraw@3.6.0` matches spike results: flowchart drag-rerouting passes; **version-pinned sequence lifeline-anchor patch** passes endpoint binding, Alice/Bob participant dragging, self-messages/aliases/Unicode/activations/destroyed/notes/loops/`alt`, undo/redo, save/reopen, PNG/SVG export, and converter regressions in RTWiki (transparent-anchor selection & activation proximity grouping documented); Mindmap/Pie/Kanban are labeled image fallbacks.
- [ ] Complete Excalidraw `0.18.1` font directory self-hosted at build time with `EXCALIDRAW_ASSET_PATH` set before init; all fonts, offline operation, and exports verified.
- [ ] `getSceneVersion(elements)` skips viewport-only writes while image files, library changes, and persistent `appState` are tracked separately; `UIOptions` and callbacks are stable without parent-state thrashing (`loadScene`/`saveToActiveFile` hidden with equivalent RTWiki import/open actions; native export kept unless replaced).
- [ ] Old `@dnd-kit` card-grid code retired after D2 replacement (every repository consumer audited before removing the package).
- [ ] `excaliplant@1.15.1` uses the browser path with `@resvg/resvg-js` stub, explicit `kind` override, and preserved diagnostics/provenance.
- [ ] Global search indexes visible labels/text only (no raw JSON/SVG/syntax noise) in **both** Rust (`src-tauri/src/features/pages/search/`) and Hono (`src/server/services/search-extraction.ts`), matching parity fixtures.

### Persistence, Legacy & Exports
- [ ] Obsolete `mindmap`/v1/`LEGACY_SINGLE_BLOCK_ID`/superseded-v2 compatibility code removed (starter content & tests updated); historical migration `010` retained in migration history unless a deliberate pre-release DB reset/squash is performed.
- [ ] Image binaries stored in attachments and included in backup/restore; unknown future schema versions fail visibly without overwriting data.
- [ ] Rich Note preview references one canonical diagram (no duplicate JSON); outer size persists, pan/zoom stays transient.
- [ ] Drag-from-tree linking and `Ctrl+K` / `onLinkOpen` navigate via stable RTWiki page IDs.
- [ ] PNG/SVG exports pass `exportWithDarkMode` explicitly (Light / Dark / Match app theme / Transparent).
- [ ] Offline startup, editing, conversion, and export verified inside the actual RTWiki Tauri/WebView2 app.

---

## 9. Verification Matrix

| Area | Unit / integration | Browser / Tauri desktop |
|---|---|---|
| Diagram board (`diagram`) | Multi-region schema, metadata, frames | Add/move/resize/duplicate/remove mixed diagrams |
| Excalidraw page (`excalidraw`) | Envelope, `customData`, `getSceneVersion` + file/lib/`appState` dirty check, `UIOptions` | Draw, drag connected nodes, `Ctrl+Z`/`Ctrl+Shift+Z`, theme, all fonts offline, restart |
| Sequence lifeline patch | Reproducible patch vs `3.6.0`, regression suite | 100% endpoint bind, participant drag, complex syntax, export |
| PlantUML/DOT page (`excaliplant`) | Kind override, diagnostics, provenance, out-of-sync | Source edit, live preview, themes, convert to scene |
| SVG split & Mermaid 13 | Sizing vs sanitize split, plugins, `bindFunctions` | HTML labels, click callbacks, sizing, inert preview |
| Dual-backend search | Rust + Hono label extraction parity & no-JSON/SVG | Search finds visible diagram/frame/node labels |
| Legacy cleanup & Hono sidecar | `mindmap`/v1/starter-id removed cleanly; `010` kept + Hono parity | Sidecar rollback smoke (`RTWIKI_SHELL_BACKEND=sidecar`) |
| Persistence & Tauri | TS/Rust/Hono schema parity, CAS, body limit, backup | Save/close/reopen/restart/restore in WebView2 |
| Rich Notes, links & exports | Canonical ref, backlinks, `exportWithDarkMode` | Open in Studio, drag-from-tree, PNG/SVG/JSON/PDF visual |

Tests must inspect real element counts, text labels, connector bindings, persistence, and editability — never merely assert that a canvas or SVG exists.

---

## 10. Official References

- **Excalidraw:** https://github.com/excalidraw/excalidraw · https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/props · https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/props/excalidraw-api · https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/utils/export
- **Mermaid 13:** https://mermaid.js.org/config/migration.html · https://mermaid.js.org/config/usage.html · https://mermaid.js.org/config/plugins.html · https://mermaid.js.org/config/packages.html · https://www.npmjs.com/package/@mermaid-js/mermaid-max
- **Mermaid-to-Excalidraw:** https://github.com/excalidraw/mermaid-to-excalidraw · https://plus.excalidraw.com/docs/mermaid-to-excalidraw/supported-diagrams
- **Excaliplant:** https://github.com/grethel-labs/excaliplant · https://grethel-labs.github.io/excaliplant/#play · https://www.npmjs.com/package/@grethel-labs/excaliplant
- **RTWiki ADRs:** `ADR-012`, `ADR-019`, `ADR-039`, `ADR-041`, `ADR-046`, `ADR-047`, `ADR-049`, `ADR-051`, `ADR-060`

---

## 11. Stage 3 (`WP-3B`) Diagram Package Consolidation Addendum (2027-01-01)

Folded in from [`docs/RTWiki_Frontend_Rust_Integration_Durability_Plan.md`](RTWiki_Frontend_Rust_Integration_Durability_Plan.md) (`WP-3B`) so all diagram package changes execute once under this studio plan:

- **Retire duplicate Graphviz/PlantUML packages (atomic):** Remove `@p10node/graphviz@0.21.0` and `@p10node/plantuml@0.21.1` from `package.json`, `bun.lock`, `scripts/copy-viewer-assets.ts`, and `NOTICE` (keep `@viz-js/viz@3.32.0`, `@plantuml/core@1.2026.10`, and `@p10node/office-engine@0.21.1`).
- **Remove the 1.36 MB generated iframe diagram runtime (owner-gated):** Replace iframe runtime injection in `src/web/features/html/preview-document.ts` with host-side pre-rendering via `renderDiagramSvg`, then delete `src/web/features/html/diagram-frame-runtime.ts`, `src/web/features/html/diagram-runtime-source.ts`, `scripts/build-diagram-runtime.ts`, `scripts/check-diagram-runtime-drift.ts`, and the `check:diagram-runtime` script/CI step. **Pre-condition:** `diagram-frame-runtime.ts` currently attaches a `MutationObserver` to hydrate dynamically script-injected PlantUML/Graphviz blocks inside HTML preview iframes; confirm parity or owner-approved removal of dynamic hydration before deleting it.
- **Mermaid v13 stability gate:** Keep `mermaid@12.3.0` until `mermaid@13.x` is promoted from npm `v13-beta` to `latest`/stable (or explicit owner approval to pin `13.0.0` exact in D4).
- **D0 baseline note:** Re-verify Hono sidecar status in D0 before writing any `src/server/` parity code (the Rust backend migration removed legacy Bun/Hono paths after Revision 4 was authored).
