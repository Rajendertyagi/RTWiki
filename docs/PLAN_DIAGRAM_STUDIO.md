# RTWiki Diagram Studio — Consolidated Product & Engineering Plan

| Field | Value |
|---|---|
| Status | Authoritative plan — Revision 3 (3 page types locked, spike-verified, Excaliplant playground studied) |
| Date | 2026-12-19 |
| Repository / branch | `Rajendertyagi/RTWiki` · `feature/rust-backend-migration` |
| Product | Native, offline-first visual Diagram Studio across 3 distinct page types |
| Shared visual engine | `@excalidraw/excalidraw` embedded directly in RTWiki |
| Source rendering | Mermaid 13 (`@mermaid-js/mermaid-max` or selected plugins), plus existing PlantUML & Graphviz renderers |
| Editable import | `@excalidraw/mermaid-to-excalidraw@3.6.0` and `@grethel-labs/excaliplant@1.15.1` |
| Replaces | `PLAN_MERMAID_V13_UPGRADE.md`, `PLAN_DIAGRAM_DND_AUDIT.md`, and earlier revisions of this plan |
| Change policy | Documentation only. No application code or dependency changes are authorized by this document alone. |

This is the single authoritative plan to implement. Accepted ADRs remain historical decision records and must never be edited in place — supersede them explicitly with new ADRs when implementation changes an accepted contract.

---

## 1. Product Decision: Three Distinct Page Types, One Shared Foundation

RTWiki provides **three distinct page types** in the New Page menu and sidebar tree, each with a clear workflow — **not** three renamed routes to the same screen:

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
- **One** Mermaid 13 source-render integration (plus existing `@plantuml/core` and `@viz-js/viz` renderers).
- **One** persistence/autosave contract (existing page API, CAS, revisions, attachments, backup/restore).
- Shared templates, libraries, themes, and export utilities.

No iframe editor, remote editor, React Flow canvas, draw.io embed, custom canvas engine, or speculative universal Diagram IR is planned.

### Exact Codebase Registration Points

Currently in the repository:
- `PAGE_TYPES` (`src/shared/schemas/pages.ts:23`) = `['rich', 'html', 'diagram', 'markdown', 'code', 'file', 'render']`, mirrored by `pub enum PageType` (`src-tauri/src/features/pages/models/identity.rs:7`).
- `VISUAL_PAGE_TYPES` (`src/shared/schemas/visual-page-content.ts:31`) = `['diagram']` (with `LEGACY_VISUAL_PAGE_TYPES = ['mindmap']` read-only at line `45`), mirrored by `src-tauri/src/features/pages/service/validation.rs:162`.
- Rust visual-page parsing/editing/extraction lives in `src-tauri/src/features/pages/diagrams/{visual_page.rs, edit.rs, extraction.rs}`.
- Page-save JSON limit is `MAX_PAGE_JSON_BODY_BYTES = 4 * 1024 * 1024` (`src-tauri/src/core/config/constants.rs:29-31`).

Both new page types must be registered consistently in **both** TypeScript and Rust (`PAGE_TYPES` / `PageType`, sidebar icons, New Page dialog, filters, search, templates, and navigation).

---

## 2. Responsibilities & Experience of Each Page Type

### A. Diagram Page — Multi-Diagram Board

- One shared Excalidraw scene using **frames/groups** and RTWiki-owned `customData` metadata to represent multiple independent diagram regions on a single board.
- Supports mixing Mermaid, PlantUML, Graphviz, and native visual diagrams in one document.
- Users can add, move, resize, arrange, duplicate, and remove diagram regions, import source diagrams into editable shapes, and search/navigate/organize the board.
- Evolves beyond the old source-card grid without losing the page's multi-diagram note-taking purpose.

### B. Excalidraw Page — Dedicated Visual Canvas

- Opens directly into Excalidraw with zero mandatory source editor.
- Full native drawing/editing toolset: select, multi-select, lasso, move, resize, rotate, duplicate, delete, copy/paste, shapes, lines, straight/curved/elbow bound arrows, freehand, text, sticky notes, images, frames, groups, lock, z-order, grid, snap, undo/redo, and library items.
- Supports optional source import when requested.
- Stores the document as a canonical editable Excalidraw scene wrapped in the RTWiki envelope.

### C. PlantUML/DOT Page — Source-First Workbench (Excaliplant Playground Pattern)

Directly informed by the **Excaliplant playground** (`https://grethel-labs.github.io/excaliplant/#play`):

- **Source editor:** PlantUML / DOT syntax highlighting, line numbers, diagnostics, and warnings.
- **Live or explicitly triggered preview:** Clean technical default (`sketch: false`) with optional hand-drawn style.
- **Explicit diagram `kind` selector:** Auto-detect by default with manual override (essential because bare DOT needs `kind: 'dot'`, and WBS/action-tree syntax may require `kind: 'wbs'` or `kind: 'mindmap'`).
- **Examples & templates:** Grouped starter diagrams (sequence, class, activity, state, component, ER, Gantt, mindmap, WBS, DOT clusters/ports).
- **Theme, style & layout controls:** Excaliplant built-in themes (`sketch`, `plain`, `hachure`, `mono`, `dark`, `blueprint`, `grethel-labs-dark`, `grethel-labs-light`, `pastel-dark`, `pastel-light`, `transparent-dark`, `transparent-light`), sketch/clean toggle, and target aspect ratio (e.g., `16:9` for ELK-based reflow).
- **Optional interactive directives:** `@hook` and `@tooltip` previews where supported.
- **Exports:** Source text, `.excalidraw` JSON, `.svg`, and `.png`.
- **Conversion flow:** One-click **Convert to editable Excalidraw scene** with preview, diagnostics, and option to open the converted scene in the shared visual editor.
- **Authority rule:** Before conversion, the **source text** is authoritative. Once converted and visually edited, the **converted scene** is authoritative for visual state while the original source is preserved byte-for-byte in provenance and marked **out of sync**. Neither is ever silently overwritten.

### Shared Productivity, Style & Layout Features

- **Theme integration:** Studio shell uses RTWiki's native Mantine 9 tokens (`--rtwiki-surface-*`, `--mantine-color-body`, `--mantine-primary-color-*`, hairline borders). Excalidraw follows `useComputedColorScheme` (`light` / `dark`), defaulting to clean technical styling (`roughness: 0` on shapes/arrows; explicitly tune text default `roughness: 1` where crisp text is wanted).
- **Style presets:** Light, Dark, Monochrome, High-contrast, Colourful, and Sketch.
- **Libraries & templates:** Reusable Excalidraw element groups for flowcharts, UML, ER/data modelling, architecture/cloud/network, mind maps, org charts, timelines, and Gantt — bundled locally for offline use.
- **Layout:** Explicit, undoable ELK-based graph layouts (layered, top-to-bottom, left-to-right), align, distribute, tidy, and fit frame. Never continuously rearrange hand-positioned objects.
- **Object navigator & contextual inspector:** Searchable outline of frames/groups/objects + properties panel for geometry, fill, stroke, typography, connectors, tags, and wiki links.
- **Links (TriliumNext pattern):** Support **drag-and-drop from the sidebar tree onto the canvas** to create a linked node/card, plus Excalidraw's native **`Ctrl+K` / right-click "Add link"** routed through `onLinkOpen` using stable RTWiki page IDs.
- **AI editing:** Reuse RTWiki's existing AI/provider system to propose structured, previewed, undoable scene operations (never raw HTML replacing the canvas).
- **Exports (TriliumNext fix):** Native RTWiki JSON, `.excalidraw` JSON, SVG, PNG, and Print/PDF. Always pass **`exportWithDarkMode` explicitly** with a **Light / Dark / Match app theme / Transparent** toggle (avoids TriliumNext's known dark-mode export bug where exports drop the dark background).

---

## 3. Verified Test-Repo Spike Findings (2026-12-19)

All findings below were executed in the throwaway Vite/browser test repo (`D:\Test\chat-suggest`, React `19.3.1`, Vite `8.4.0`, Bun `1.4.5`) plus an isolated Mermaid 13 spike. **Environment boundary:** that repo is a Vite/browser project, **not** Tauri — actual RTWiki Bun/Vite/Tauri/WebView2 validation remains a **D0** requirement.

### A. Excalidraw (`@excalidraw/excalidraw@0.18.1` — preferred version)
- **`0.18.1` passed a clean browser test on React `19.3.1` + Vite** (actual RTWiki Bun/Vite/Tauri WebView2 runtime verification remains a **D0** requirement).
- **Real UI keyboard undo/redo (`Ctrl+Z` / `Ctrl+Y`):** **PASS**.
- **Browser save/reload:** **PASS** with image files, `customData`, and scene state surviving reload (actual Tauri persistence and RTWiki autosave/CAS/backup remain **D0/D1** requirements).
- **Browser file exports:** **PASS** for actual PNG (`7,082 B`), SVG (`6,691 B`), and `.excalidraw.json` (`4,837 B`) files (Tauri export remains deferred to **D0/D6**).
- **Offline local fonts:** `Assistant-*.woff2`, zero external font fetches; shape/arrow `roughness: 0` (text defaults to `roughness: 1`).
- **Headless-browser performance baseline** (coarse `performance.memory`/timing — not Tauri/native WebView2 measurements): 100 / 300 / 500 nodes = `299 / 899 / 1,499` elements; JSON `293 KB / 883 KB / 1,473 KB`; heap `29.8 / 33.9 / 37.3 MB`; serialize `0 ms`, settle `200 ms`.
- Bun/Node import of the editor fails (`window is not defined`) — expected for a browser canvas, not a blocker.
- Note dependency chain: `sass@1.51.0` → `braces@3.0.3` and `"use client"` build warnings.

### B. Mermaid-to-Excalidraw (`@excalidraw/mermaid-to-excalidraw@3.6.0`, MIT)
- **Flowchart (subgraph):** **PASS** — native editable conversion; bound connectors and **real UI node dragging verified** (arrows follow dragged nodes).
- **Sequence:** **Native but structurally incomplete** — latest test had **`0/2` message arrows bound**, and **real browser dragging confirmed arrows do NOT follow actors**. Must surface explicit import diagnostics and must **not** promise reliable sequence connector movement.
- **Class:** native editable conversion (`18` els, `2/2` arrows bound).
- **ER:** native editable conversion (`20` els, `2/2` arrows bound).
- **State:** native editable conversion (`21` els, `6/6` arrows bound — earlier fallback was caused by a stale Vite cache, not missing support).
- **Gantt & Quadrant:** native editable shapes in tested examples (`26` and `17` els).
- **Mindmap, Pie, Kanban:** image fallback (`1` image element, `imageFallback: true`) — must be labeled clearly as image/static fallback.

### C. Excaliplant (`@grethel-labs/excaliplant@1.15.1`, MIT, published 2026-12-13)
- Verified in lockfile and npm registry.
- **Browser/Vite:** PASS for PlantUML (sequence, class, activity, mindmap, WBS, notes, etc.) and DOT (clusters, ports, labels, ranks, styling).
- Bare DOT requires explicit **`kind: 'dot'`**. WBS/action-tree syntax may require explicit **`kind: 'wbs'`** or **`kind: 'mindmap'`**. Provide a manual kind selector for ambiguous source.
- C4-like test did **not** prove complete C4 or `!include` fidelity. Do not claim complete PlantUML or Graphviz grammar parity.
- Root browser bundle requires an alias/stub for **`@resvg/resvg-js`** in `vite.config.ts`.
- Bun/Node `renderPlantUml` returned `0` elements — use the **browser conversion path only**.

### D. Mermaid 13 (`mermaid@13.0.0` + plugins, MIT, published 2026-12-16)
- Isolated React `19.3.1` component spike: **PASS**.
- `mermaid.registerPlugins([htmlLabels, interactions])` (exact export names: `htmlLabels`, `interactions` — not `register*`) + `mermaid.initialize({ startOnLoad: false, securityLevel: 'loose' })`.
- `render()` → `innerHTML` → `bindFunctions(container)` mounted HTML labels cleanly (`<b>…</b><br/>`) and fired click callbacks (`clicked: ["A"]`). Raw SVG string intentionally keeps placeholders (no raw `<foreignObject>` in string); HTML mounts during bind/mount.
- `dompurifyConfig` was removed in v13 core.
- Full v13 package set includes 34 lazy-loaded diagram families plus optional plugins/layouts pinned to `13.0.0`: `plugin-html-labels` (`htmlLabels`), `plugin-interactions` (`interactions`), `plugin-math` (`math`), `plugin-icons` (`icons`), `plugin-hand-drawn` (`handDrawn`), `layout-elk` (`elk`), `layout-tidy-tree` (`tidyTree`), `layout-grid` (`grid`), or pre-registered via `@mermaid-js/mermaid-max@13.0.0`.
- **Governance:** Supersede `ADR-012` and update `AGENTS.md` §9 **before** enabling `securityLevel: 'loose'`, `htmlLabels`, and `interactions` in RTWiki code.

### E. Rejected Alternatives (Do Not Retry)
- **`svg-to-excalidraw@0.0.2` (2021-09-10):** unmaintained; turns all text labels into raw paths (`0` text elements across every diagram tested); fails in Bun/Node (`DOMParser` missing).
- **`@swiftlysingh/excalidraw-cli@1.7.0`:** Node-only CLI; DOT failed under Bun (`new _Worker(url)`); does not support PlantUML.

---

## 4. Persistence, Document Design & Legacy Handling

### Document Shapes (One Canonical Owner per Page)

1. **Diagram board (`diagram`):** One board document containing multiple diagram regions/frames, their RTWiki metadata, and the shared Excalidraw scene data.
2. **Excalidraw (`excalidraw`):** One native Excalidraw scene wrapped in a versioned RTWiki document envelope (format id, schema version, engine version, elements, minimal persisted `appState`, attachment file refs, provenance, wiki refs).
3. **PlantUML/DOT (`excaliplant` / source-first):** Source-authoring document containing source text, selected `kind`, theme/style/aspect-ratio settings, diagnostics, and optional converted Excalidraw scene + provenance.

### Storage & Lifecycle Rules

- **Stable IDs & validation:** Zod-validated schemas in TypeScript mirrored in Rust (`src-tauri/src/features/pages/diagrams/{visual_page.rs, edit.rs, extraction.rs}`). Unknown future schema versions fail visibly without overwriting data.
- **Page-save limit:** Raise `MAX_PAGE_JSON_BODY_BYTES` (`src-tauri/src/core/config/constants.rs`, currently `4 MB`) if large boards need headroom. Keep image/binary bytes in RTWiki's existing **attachment system** (reconstruct Excalidraw's file map on load; keep only live referenced files).
- **Autosave & CAS:** Reuse existing page API, debounced autosave, version/CAS checks, stale-response rejection, flush on navigation/close, page revisions, and backup/restore. Keep Excalidraw's undo/redo history separate from RTWiki page revisions.
- **Rich Notes (single source of truth):** Add one native visual-diagram preview block with **Open in Studio** referencing the canonical diagram page/document — never duplicate scene JSON inside Rich Notes. Outer preview box size persists; pan/zoom stays transient view state.
- **Out-of-sync provenance:** Never rewrite original source on visual edit; mark source **out of sync** and keep it inspectable/copyable/downloadable.
- **Legacy compatibility:** Keep a small read-only compatibility path for real existing v1/v2 visual-page data (and `LEGACY_VISUAL_PAGE_TYPES = ['mindmap']`) until retirement is justified. All new documents use one clean canonical format — no large migration framework and no automatic conversion on read.

---

## 5. Staged Roadmap (D0–D7)

Each phase is reviewed and gated independently. Do not combine multiple phases into one giant PR.

| Phase | Scope | Key deliverables & gate |
|---|---|---|
| **D0 — Current-state audit & real RTWiki integration proof** | Refresh branch HEAD; inspect existing TS/Rust diagram code, autosave/CAS, attachments, search, links, ADRs. Test **`@excalidraw/excalidraw@0.18.1`**, `mermaid-to-excalidraw@3.6.0`, `excaliplant@1.15.1` (`@resvg/resvg-js` stub), and `mermaid@13.0.0` inside the **actual RTWiki Bun/Vite/Tauri WebView2** runtime. Confirm Tauri persistence/export and offline fonts. | Baseline audit + Tauri runtime proof + resolved package versions & ADRs to supersede. |
| **D1 — Shared document models, adapters, persistence & assets** | Register the 3 page types across TS (`PAGE_TYPES`) and Rust (`PageType`). Define versioned document schemas, one Excalidraw adapter, one converter interface, attachment file-map bridge, `MAX_PAGE_JSON_BODY_BYTES` review, and minimal read-only v1/v2 handling. | Schemas, persistence adapter, CAS/backup/restore tests (incl. images & unknown versions). |
| **D2 — Diagram board & dedicated Excalidraw page** | Build the shared Excalidraw Studio shell (top bar, collapsible tool/library rail, contextual inspector, object outline, command palette, theme sync, clean default style). Wire **Diagram** (multi-diagram board with frames/regions) and **Excalidraw** (single canvas). | Both page types create, edit, move, resize, group, undo/redo, save, close, reopen, and export cleanly. |
| **D3 — PlantUML/DOT workbench & Excaliplant conversion** | Build the dedicated **PlantUML/DOT** source-first page inspired by the Excaliplant playground (source editor, live/triggered preview, explicit `kind` selector, examples, themes, sketch/clean, aspect ratio, diagnostics, SVG/PNG export, one-click convert to editable Excalidraw + provenance). Keep existing `@plantuml/core` and `@viz-js/viz` renderers. | Source editing, preview, diagnostics, conversion with preserved source & out-of-sync tracking verified. |
| **D4 — Mermaid 13 source workflow & editable Mermaid imports** | **First:** publish superseding ADR for `ADR-012` & update `AGENTS.md` §9. Upgrade `mermaid@12.3.0` → `13.0.0` (`@mermaid-js/mermaid-max` or selected plugins). Add `mount()` / `bindFunctions()` lifecycle, HTML labels, interactions, diagnostics. Wire `mermaid-to-excalidraw@3.6.0` with labeled fallback for Mindmap/Pie/Kanban. | v13 fixtures, callbacks after mount/theme/resize, editable vs labeled-fallback matrix, inert File Note preview preserved. |
| **D5 — Rich Notes, wiki links, search, attachments & lifecycle** | Add Rich Note preview block with **Open in Studio** (referencing canonical diagram, no duplicated JSON). Drag-from-tree linking + `Ctrl+K` `onLinkOpen` navigation. Search indexing, backlinks, thumbnails, rename/move/trash/restore/revision/backup tests. | Cross-surface lifecycle suite passes; no duplicate scene copies, stale links, or orphaned attachments. |
| **D6 — Advanced libraries, layouts, AI, presentation & exports** | Curated technical symbol libraries (flowchart, UML, ER, architecture, network, mindmap). Explicit undoable ELK layouts, frame presentation mode, structured AI edits via existing provider system, SVG/PNG (`exportWithDarkMode` toggle), native `.excalidraw`, and Print/PDF exports. | All advanced actions undoable, unclipped exports across light/dark/transparent, AI ops validated & reversible. |
| **D7 — Full verification & independent audit** | Run full unit, integration, browser, Tauri desktop, visual, offline, backup/restore, restart, and accessibility suites. Independently audit the entire diff against this plan and accepted ADRs. | Zero data loss, zero lifecycle leaks, all 3 page types verified independently. |

---

## 6. Acceptance Checklist

### Three Page Types & Shared Foundation
- [ ] **Diagram** page supports multiple mixed diagrams on one board (add, move, resize, arrange, duplicate, remove).
- [ ] **Excalidraw** page opens directly into a single dedicated freeform visual canvas.
- [ ] **PlantUML/DOT** page provides source editing, live/triggered preview, explicit `kind` selector, themes, examples, diagnostics, and conversion to editable Excalidraw.
- [ ] All 3 page types are registered consistently in Rust (`PageType`) and TypeScript (`PAGE_TYPES`) and share one Excalidraw component, one converter interface, and one persistence contract.

### Editing, Conversion & Source Features
- [ ] Clean technical style is the default; sketch/hand-drawn is optional.
- [ ] Mermaid 13 renders with HTML labels & interactions under `securityLevel: 'loose'` (after `ADR-012` supersession) while keeping the inert File Note preview restricted.
- [ ] `mermaid-to-excalidraw@3.6.0` editable vs labeled-fallback coverage matches spike results: flowchart drag-rerouting passes, sequence shows explicit diagnostic (`0/2` arrows bound; actors do not drag arrows), and Mindmap/Pie/Kanban are labeled image fallbacks.
- [ ] `excaliplant@1.15.1` runs via the browser path with `@resvg/resvg-js` stub, explicit `kind` override, and preserved diagnostics/provenance.
- [ ] Converting source never silently overwrites source or scene; visual edits mark preserved source **out of sync**.

### Persistence, Integration & Exports
- [ ] Versioned schemas in both TS and Rust; unknown future versions fail visibly without overwriting data.
- [ ] Read-only compatibility retained for real existing v1/v2 data; new documents use one clean canonical format.
- [ ] Image binaries stored in attachments and included in backup/restore.
- [ ] Rich Note preview references one canonical diagram (no duplicate JSON); outer size persists, pan/zoom stays transient.
- [ ] Drag-from-tree linking and `Ctrl+K` / `onLinkOpen` navigate via stable RTWiki page IDs.
- [ ] PNG/SVG exports pass `exportWithDarkMode` explicitly (Light / Dark / Match app theme / Transparent).
- [ ] Offline startup, editing, conversion, and export verified inside the actual RTWiki Tauri/WebView2 app.

---

## 7. Verification Matrix

| Area | Unit / integration | Browser / Tauri desktop |
|---|---|---|
| Diagram board (`diagram`) | Multi-region schema, metadata, frames | Add/move/resize/duplicate/remove mixed diagrams |
| Excalidraw page (`excalidraw`) | Envelope, `customData`, restore, file filter | Draw, drag connected nodes, Ctrl+Z/Y, theme, restart |
| PlantUML/DOT page (`excaliplant`) | Kind override, diagnostics, provenance, out-of-sync | Source edit, live preview, themes, convert to scene |
| Mermaid 13 | Plugins, config, `bindFunctions`, errors | HTML labels, click callbacks, theme/resize, inert preview |
| Mermaid import | Flowchart/Seq/Class/ER/State/Gantt/Quadrant + fallback | Actual element count, labels, bindings, labeled fallback |
| Persistence & Rust | TS/Rust schema parity, CAS, body limit, backup | Save/close/reopen/restart/restore in Tauri |
| Rich Notes & links | Canonical ref, backlinks, search indexing | Open in Studio, drag-from-tree, rename/move/trash/restore |
| Exports & offline | Format/dark-mode options, asset manifests | PNG/SVG/JSON/PDF visual check, offline WebView2 launch |

Tests must inspect real element counts, text labels, connector bindings, persistence, and editability — never merely assert that a canvas or SVG exists.

---

## 8. Official References

- **Excalidraw:** https://github.com/excalidraw/excalidraw · https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/props · https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/props/excalidraw-api · https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/utils/export
- **Mermaid 13:** https://mermaid.js.org/config/migration.html · https://mermaid.js.org/config/usage.html · https://mermaid.js.org/config/plugins.html · https://mermaid.js.org/config/packages.html · https://www.npmjs.com/package/@mermaid-js/mermaid-max
- **Mermaid-to-Excalidraw:** https://github.com/excalidraw/mermaid-to-excalidraw · https://plus.excalidraw.com/docs/mermaid-to-excalidraw/supported-diagrams
- **Excaliplant:** https://github.com/grethel-labs/excaliplant · https://grethel-labs.github.io/excaliplant/#play · https://www.npmjs.com/package/@grethel-labs/excaliplant
- **RTWiki ADRs:** `ADR-012`, `ADR-019`, `ADR-039`, `ADR-041`, `ADR-047`, `ADR-049`, `ADR-051`
