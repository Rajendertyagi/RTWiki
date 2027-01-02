# RTWiki Diagram Studio — Consolidated Product & Engineering Plan

| Field | Value |
|---|---|
| Status | Authoritative plan — **Revision 5** (re-audited against `HEAD 098d656`, Rust-only backend, `ts-rs` contracts, Stage 2 `PageSummary`/`PageDocument`, `react-arborist@5.3.4`, and live npm versions) |
| Date | 2027-01-02 |
| Repository / branch | `Rajendertyagi/RTWiki` · `feature/rust-backend-migration` |
| Product | Lean, durable, offline-first visual Diagram Studio across 3 distinct page types using official APIs |
| Shared visual engine | `@excalidraw/excalidraw@0.18.1` (MIT, verified `latest` on 2027-01-02) |
| Source rendering | `mermaid@13.0.0` (MIT, **promoted to npm `latest`/stable**, verified 2027-01-02; `@mermaid-js/mermaid-max@13.0.0` or selective `@mermaid-js/plugin-*`), plus existing `@viz-js/viz@3.32.0` (`GraphvizWorkerHost`) & `@plantuml/core@1.2026.10` (`PlantumlEngineHost`) |
| Editable import | `@excalidraw/mermaid-to-excalidraw@3.6.0` (MIT, `latest`) and `@grethel-labs/excaliplant@1.16.0` (MIT, `latest`) |
| Consolidates / Replaces | `PLAN_MERMAID_V13_UPGRADE.md`, `PLAN_DIAGRAM_DND_AUDIT.md`, `RTWiki_Frontend_Rust_Integration_Durability_Plan.md` §0A `WP-3B`, `webui-tweaks-plan.md` §9, and Revisions 1–4 of this plan |

This is the single authoritative plan for all diagram work in RTWiki. Accepted ADRs remain historical decision records and must never be edited in place — supersede them explicitly with new ADRs when implementation changes an accepted contract.

---

## 0. Decision Status Summary (Accepted / Conditional / Deferred)

| Status | Decision |
|---|---|
| **Accepted** | **Clean-slate, lean official-API architecture:** Do not preserve legacy card-grid UI (`src/web/features/visual-pages/{mermaid-workspace.*, diagram-block-card.tsx, diagram-canvas.tsx, diagram-toolbar.*}`) or old `VisualPageContentV2Schema` baggage. Replace them cleanly with one canonical versioned envelope per page type. |
| **Accepted** | **Three distinct page types** in New Page & sidebar (`diagram` multi-diagram board, `excalidraw` canvas, `excaliplant` PlantUML/DOT workbench) sharing one Excalidraw component, one converter interface, and one persistence contract. |
| **Accepted** | **Single backend (Rust only):** The Hono sidecar (`src/server/`, `RTWikiServer.exe`) was retired in Phase 0b. No SQLite table rebuild or SQL migration is needed (`pages.page_type` is plain `TEXT NOT NULL DEFAULT 'rich'` with no `CHECK` constraint). Register `excalidraw` and `excaliplant` in Rust `PageType`, regenerate TypeScript contracts via `bun run contracts:generate` (`ts-rs`), and update shared Zod schemas + `PAGE_TYPE_REGISTRY`. |
| **Accepted** | **Atomic diagram package consolidation (`WP-3B` folded into D0):** Retire `@p10node/graphviz@0.21.0`, `@p10node/plantuml@0.21.1`, `src/web/features/html/diagram-frame-runtime.ts`, the 1.36 MB generated `diagram-runtime-source.ts`, `scripts/build-diagram-runtime.ts`, `scripts/check-diagram-runtime-drift.ts`, `vite.diagram-frame.config.ts`, and `check:diagram-runtime` by switching inert HTML preview (`preview-document.ts:258`) to host-side `DOMParser` pre-rendering through `renderDiagramSvg`. |
| **Accepted** | **Mermaid v13.0.0 stable upgrade:** `mermaid@13.0.0` (and `@mermaid-js/mermaid-max@13.0.0`, `@mermaid-js/plugin-html-labels@13.0.0`, `@mermaid-js/plugin-interactions@13.0.0`, `@mermaid-js/layout-elk@13.0.0`) are promoted to npm `latest`/stable (verified 2027-01-02). Upgrade in D0 alongside splitting `svg-sanitize.ts` into `normalizeDiagramSvgSize()` (always runs) and `sanitizeDiagramSvg()` (untrusted/inert HTML preview only). |
| **Accepted** | **Respect Vite 8.4 `enforceHashedAssetsInvariant` (`vite.config.ts:32-53`):** `build/web/assets/` strictly forbids unhashed files. Self-host Excalidraw `0.18.1` fonts in `build/web/vendor/excalidraw/fonts` via `scripts/copy-viewer-assets.ts` (matching `build/web/viewer-pdf/`), set `window.EXCALIDRAW_ASSET_PATH = '/vendor/excalidraw/'` before init, and rely on Rust's `serving.rs` (`.woff`, `.woff2`, `.ttf` MIME types already mapped). |
| **Accepted** | **Keep `@dnd-kit/*` packages in `package.json`:** `react-arborist@5.3.4` (`page-tree-row.tsx`) and `tab-strip.tsx` actively depend on `@dnd-kit/core@6.3.1`, `@dnd-kit/modifiers`, `@dnd-kit/sortable`, and `@dnd-kit/utilities`. Delete only the old diagram card-grid `@dnd-kit` code in D2 — do not uninstall `@dnd-kit/*`. |
| **Accepted** | **Reuse existing Rust attachment tracking (`service/attachments.rs`):** `attachment_ids_in_content(content)` already scans any page's stored content for `/api/attachments/<id>`. Storing Excalidraw binary image files via the existing attachment API and referencing `/api/attachments/<id>` in the scene envelope gives automatic orphan protection and backup/restore parity with zero new DB tables. |
| **Conditional** | **Mermaid 13 `securityLevel: 'loose'`, `htmlLabels`, and `interactions`:** Enable for trusted local authoring **only after** a superseding ADR replaces `ADR-012` and updates `AGENTS.md` §9 (first step of D0). |
| **Conditional** | **Inert HTML dynamic `MutationObserver` hydration:** `diagram-frame-runtime.ts` currently hydrates dynamically script-injected PlantUML/Graphviz blocks inside HTML preview iframes. Confirm parity or owner-approved removal of dynamic iframe hydration before deleting `diagram-frame-runtime.ts` in D0. |
| **Conditional** | **Raising `MAX_PAGE_JSON_BODY_BYTES` (`4 MiB` in `src-tauri/src/core/config/constants.rs:31` & `src/shared/constants/index.ts`):** Raise only if D0/D2 real-scene measurements show headroom is needed (500-node Excalidraw spike serialized to ~1.47 MB without inline binaries). |
| **Deferred** | Inline Excalidraw drawing canvas inside Rich Notes, `.drawio` interchange, and editable converters for `mindmap`/`pie`/`kanban`. |

---

## 1. Product Decision: Three Distinct Page Types, One Shared Foundation

RTWiki provides **three distinct page types** in the New Page menu and `react-arborist` sidebar tree, each with its own focused workflow:

| Page type | Role | Authoritative representation | Primary workflow |
|---|---|---|---|
| **A. Diagram** *(existing `diagram`)* | Multi-diagram board / document | Versioned board envelope containing Excalidraw scene + frame/region `customData` (optional source metadata per region) | Add, move, resize, arrange, duplicate, and remove multiple mixed diagrams (Mermaid, PlantUML, Graphviz, native visual) on one board |
| **B. Excalidraw** *(new `excalidraw`)* | Dedicated single visual canvas | Canonical editable Excalidraw scene in versioned RTWiki envelope | Opens directly into Excalidraw with zero mandatory source editor; freeform drawing, templates, libraries, page links, and exports |
| **C. PlantUML/DOT** *(new `excaliplant`)* | Source-first diagram workbench *(Excaliplant playground pattern)* | Source text + workbench settings (`kind`, `theme`, `sketch`, `aspectRatio`) + optional converted Excalidraw scene & provenance | Source editor with syntax highlighting, live/triggered preview, explicit `kind` selector, examples, diagnostics, SVG/PNG export, and one-click **Convert to editable Excalidraw** |

### One Shared Foundation Underneath
All three page types share:
- **One** lazy-loaded Excalidraw React component and RTWiki canvas adapter (`@excalidraw/excalidraw@0.18.1`).
- **One** canonical versioned envelope family with strict unknown-version refusal (never silent overwrite).
- **One** shared converter interface (`@excalidraw/mermaid-to-excalidraw@3.6.0` and `@grethel-labs/excaliplant@1.16.0` adapters).
- **One** source-rendering pipeline (`mermaid@13.0.0`, `GraphvizWorkerHost` on `@viz-js/viz@3.32.0`, `PlantumlEngineHost` on `@plantuml/core@1.2026.10`, and `DiagramSvgCache` in `src/web/features/rich-editor/blocks/diagram-render.ts`).
- **One** persistence/autosave contract (existing TanStack Query `PageDocument` mutations, optimistic-lock `version` CAS, revisions, `/api/attachments/<id>` binary storage, and SQLite backup/restore).

No iframe editor, remote editor, React Flow canvas, draw.io embed, custom canvas engine, or speculative universal Diagram IR is planned.

---

## 2. Verified Codebase Contracts, Callers & Surfaces (`HEAD 098d656`)

Every touchpoint below was verified directly against `HEAD 098d656` on 2027-01-02:

### A. Rust Backend (`src-tauri/`) — Single Authoritative Backend
- **PageType enum & `ts-rs` codegen:** `src-tauri/src/features/pages/models/identity.rs` (`PageType`, `PageType::ALL`, `as_str`, `from_str_exact`). Running `bun run contracts:generate` regenerates `src/shared/contracts/generated/PageType.ts`; `bun run check:contracts` enforces zero drift in CI.
- **Validation & starter content:** `src-tauri/src/features/pages/service/validation.rs` (`resolve_created_content`, `validate_replacement_content`, `is_visual_page_type`) and `src-tauri/src/features/pages/diagrams/visual_page.rs`. *(Note: legacy `mindmap`, v1 schema, and `LEGACY_SINGLE_BLOCK_ID` are already removed.)*
- **External AI Diagram HTTP API (`ADR-057`):** `src-tauri/src/features/pages/routes/handlers_diagrams.rs` (`GET /api/pages/{id}/diagrams`, `GET /api/pages/{id}/diagrams/{index}`, `PATCH /api/pages/{id}/diagrams/{index}`), backed by `diagrams/extraction.rs` and `diagrams/edit.rs`:
  - `diagram` board: extracts source-backed regions cleanly; visual-only frames are skipped without error.
  - `excaliplant`: exposes its single source (`index = 0`, `language = plantuml | graphviz`); `PATCH` updates source and marks any converted scene `outOfSync: true`.
  - `excalidraw`: returns `[]` cleanly (HTTP 200, never 422).
- **Search indexing (`search_index` `LIKE`, per `repo/search.rs` & `AGENTS.md` §6):** `src-tauri/src/features/pages/search/rich.rs:230` (`extract_searchable_content`) currently returns `String::new()` for `PageType::Diagram` (locked by `search/tests.rs:161`). Update for `Diagram`, `Excalidraw`, and `Excaliplant` to index visible human-readable text only.
- **Persisted dashboard/tree preview text (`pages.preview_text`):** `src-tauri/src/features/pages/preview.rs:437` (`extract_page_text_inner`) currently returns `String::new()` for `PageType::Diagram`. Update so `PageSummary.preview` automatically populates dashboard cards without extra fetches.
- **Backlinks & outgoing links (`models/links.rs`):** `extract_page_links` (`links.rs:39`) and `find_link_context` (`links.rs:91`) currently parse top-level JSON arrays (Rich Notes) only. Extend to extract `#/page/<id>` links from Excalidraw `elements[].link` so backlinks and outgoing links work across `diagram`, `excalidraw`, and `excaliplant`.
- **Import pipeline:** `src-tauri/src/features/import/pipeline/prepare.rs:261` excludes `Diagram | Render` from plain-text import; add `Excalidraw | Excaliplant` parity as appropriate.
- **Attachments & backup:** `src-tauri/src/features/pages/service/attachments.rs:7` (`attachment_ids_in_content`) scans any page's content string for `/api/attachments/<id>` — works automatically for Excalidraw `fileRefs`.
- **HTTP headers & static serving:** `src-tauri/tauri.conf.json` sets `"csp": null` and `src-tauri/src/http/middleware/headers.rs` intentionally sends no main-app CSP (`ADR-046`). `src-tauri/src/http/static_assets/serving.rs:47-49` already maps `.woff`, `.woff2`, and `.ttf`.

### B. Shared TS & Frontend (`src/shared/`, `src/web/`)
- **Shared schemas & contracts:** `src/shared/contracts/generated/PageType.ts` (generated from Rust), `src/shared/schemas/pages.ts` (`PAGE_TYPES`), `src/shared/schemas/visual-page-content.ts` (replace v2 block-list schema with canonical Studio envelope schemas).
- **Page-type registry & workspace mounting:** `src/web/features/pages/page-type-registry.ts` (`PAGE_TYPE_REGISTRY`, `PageTypeIconKey`, lazy workspace imports) and `src/web/features/pages/page-workspace.tsx` (mounts lazy workspaces with `PageDocument` from TanStack Query).
- **Sidebar (`react-arborist@5.3.4`) & Dashboard:** `src/web/features/sidebar/tree-context-menu.tsx` (`ICON_BY_TYPE`), `src/web/features/sidebar/page-tree-helpers.ts` (`typeFromAction`), `src/web/layout/sidebar.tsx`, `src/web/features/dashboard/page-card.tsx`, and `src/web/features/pages/import-preview-modal.tsx`.
- **Diagram rendering surfaces (all share `renderDiagramSvg`):**
  - Rich Notes (`src/web/features/rich-editor/blocks/{diagram.tsx, mermaid-block-view.tsx, mermaid-render.ts, diagram-render.ts, svg-sanitize.ts}`)
  - Markdown preview (`src/web/features/markdown/markdown-mermaid-hydrate.ts`)
  - Render Notes (`src/web/features/render-note/render-diagram-hydrate.ts`)
  - File Notes (`src/web/features/file-note/{preview-strategy.ts, file-note-workspace.tsx}`)
  - HTML Preview (`src/web/features/html/preview-document.ts:258` — only runtime consumer of `diagram-runtime-source.ts`; D0 also cleans up all surrounding `@p10node/{graphviz,plantuml}` / `diagram-frame-runtime` / `diagram-runtime-source` refs across `package.json`, `bun.lock`, `scripts/copy-viewer-assets.ts:38-39`, `NOTICE:17`, `biome.json:64`, `tests/theme-consumers.test.ts:672`, `diagram-render.ts`, `render-diagram-hydrate.ts`, and `docs/SECURITY.md:100`, while keeping `@p10node/office-engine` for File Notes)
  - Theme Showcase (`src/web/features/theme-showcase/theme-showcase.tsx`)

### C. SVG Sizing vs. Security Stripping (`svg-sanitize.ts`)
Currently `sanitizeDiagramSvg()` (`src/web/features/rich-editor/blocks/svg-sanitize.ts`, 156 lines) couples two distinct responsibilities:
1. **Intrinsic SVG sizing (`lines 78–121`):** Strips Mermaid's inline `style="max-width: ..."` and `width="100%"` and writes true `viewBox` dimensions onto `width`/`height` so small diagrams do not stretch to container width.
2. **Security stripping (`lines 18, 20–26, 123–152`):** Removes `foreignObject` (which breaks Mermaid 13 HTML labels), `on*` handlers, and external `href`/`xlink:href`/`src` URLs.

**Required refactor (D0):**
- `normalizeDiagramSvgSize(svg)` — **always runs** on all diagram SVG output.
- `sanitizeDiagramSvg(svg)` — **remains exclusively** for untrusted/sandboxed HTML preview content (`preview-document.ts` host-side pre-render).
- Trusted local authoring paths (`mermaid-render.ts`, `diagram-render.ts`) call `normalizeDiagramSvgSize()`, preserving Mermaid 13's `mount()`/`bindFunctions()` lifecycle, HTML labels, links, and interactions after `ADR-012` supersession.

---

## 3. Responsibilities & UX Spec Across All Three Page Types

### A. Diagram Page (`diagram`) — Multi-Diagram Board
- One shared Excalidraw scene using **frames/groups** and RTWiki-owned `customData` metadata for multiple independent diagram regions on a single board.
- Supports mixing Mermaid, PlantUML, Graphviz, and native visual diagrams in one document.
- Add, move, resize, arrange, duplicate, and remove diagram regions; import source diagrams into editable shapes; search, navigate, and organize the board.

### B. Excalidraw Page (`excalidraw`) — Dedicated Visual Canvas
- Opens directly into Excalidraw with zero mandatory source editor.
- Full native toolset: select, multi-select, lasso, move, resize, rotate, duplicate, delete, copy/paste, shapes, lines, straight/curved/elbow bound arrows, freehand, text, sticky notes, images, frames, groups, lock, z-order, grid, snap, undo/redo, and offline libraries.
- Optional source import when requested; stored as a canonical editable Excalidraw scene in the RTWiki envelope.

### C. PlantUML/DOT Page (`excaliplant`) — Source-First Workbench
Informed by the **Excaliplant playground** (`https://grethel-labs.github.io/excaliplant/#play`) using `@grethel-labs/excaliplant@1.16.0`:
- Source editor with PlantUML/DOT syntax highlighting, line numbers, diagnostics, and warnings.
- Live or explicitly triggered preview; clean technical default (`sketch: false`) with optional sketch style.
- Explicit diagram `kind` selector (auto-detect + manual override — required for bare DOT `kind: 'dot'` and ambiguous WBS/action-tree `kind: 'wbs'` / `'mindmap'`).
- Grouped examples/templates, Excaliplant built-in themes (`sketch`, `plain`, `hachure`, `mono`, `dark`, `blueprint`, `grethel-labs-dark`, `grethel-labs-light`, `pastel-dark`, `pastel-light`, `transparent-dark`, `transparent-light`), and target aspect ratio (e.g. `16:9`).
- Optional `@hook` and `@tooltip` directive previews where supported (`@grethel-labs/excaliplant/hooks`).
- Source, `.excalidraw`, `.svg`, and `.png` export options.
- One-click **Convert to editable Excalidraw scene** with preview, diagnostics, and open-in-shared-editor action.
- **Authority rule:** Before conversion, **source text** is authoritative. After conversion and visual editing, the **converted scene** is authoritative visually while the original source stays preserved byte-for-byte and marked **`outOfSync: true`**. Neither is ever silently overwritten.

### Shared Productivity, Theme & UX Rules (Includes Migrated `webui-tweaks-plan.md` §9)
- **Theme sync & borderless transparent canvas:** Outer shell uses RTWiki Mantine 9 tokens (`--rtwiki-surface-*`, `--mantine-color-body`, `--mantine-primary-color-*`, hairline borders). Excalidraw follows `useComputedColorScheme` (`light` / `dark`), clean technical default (`roughness: 0` on shapes/arrows; tune text default where crisp text is wanted). Render diagrams **borderless on a transparent canvas** directly onto the page background; in dark mode, tune connector/arrow contrast, subgraph fills, and cluster titles, keeping the soft light-surface fallback *only* when a PlantUML/Graphviz SVG bakes in a non-adapting light canvas.
- **Quiet at rest, controls on demand:** Keep resting diagrams and Rich Note embeds visually uncluttered with zero permanent borders or chrome; reveal Edit, Fit/Zoom, Fullscreen, Copy, and Export controls only on hover, focus, or right-click.
- **Non-destructive source editing & shared view mode:** In source-driven editors (PlantUML/DOT workbench and Mermaid source editing), **keep the last valid SVG visible** with a compact error notice during syntax typos rather than wiping the preview on every keystroke, and align toolbar chrome with RTWiki's shared `Edit | Split | Preview` toggle (`docs/webui-tweaks-plan.md` §10).
- **Inner zoom & fullscreen viewer:** Support cursor-centered zoom, drag-to-pan, `Fit` / `100%` reset, and one-click Fullscreen inspection for dense diagrams without disturbing saved layout or embed dimensions.
- **Style presets & offline libraries:** Light, Dark, Monochrome, High-contrast, Colourful, and Sketch presets; bundled offline technical libraries (flowchart, UML, ER, architecture/cloud/network, mind maps, org charts, timelines, Gantt).
- **Layout:** Explicit undoable ELK-based graph layouts (layered, TB, LR), align, distribute, tidy, and fit frame.
- **Links (TriliumNext pattern):** **Drag-and-drop from `react-arborist` sidebar tree onto canvas** to drop a linked node/card, plus Excalidraw's native **`Ctrl+K` / right-click "Add link"** routed via `onLinkOpen` using stable RTWiki `#/page/<id>` links indexed by Rust `models/links.rs`.
- **AI editing:** Reuse RTWiki's existing AI/provider system for structured, previewed, undoable scene operations.
- **Exports (TriliumNext fix + quick export):** Always pass **`exportWithDarkMode` explicitly** with a **Light / Dark / Match app theme / Transparent** toggle for PNG/SVG exports, plus right-click quick actions (**Copy Image**, **Save SVG**, **Save PNG 2x**).

---

## 4. Search, Preview & Link Extraction Architecture (Rust Backend)

| Surface | Index in `search/rich.rs` (`search_index` `LIKE`) & `preview.rs` (`pages.preview_text`) | Extract in `models/links.rs` (Backlinks) | Do NOT index |
|---|---|---|---|
| **Multi-diagram board (`diagram`)** | Board/region titles, frame names, visible Excalidraw `text` elements, node/edge labels, linked page titles | `#/page/<id>` from Excalidraw `elements[].link` | Raw scene JSON, SVG markup, coordinates/styles/IDs, hidden/deleted elements |
| **Excalidraw page (`excalidraw`)** | Frame names, visible `text` elements, linked page titles | `#/page/<id>` from Excalidraw `elements[].link` | Raw scene JSON, attachment metadata, element style/geometry fields |
| **PlantUML/DOT page (`excaliplant`)** | Document title, human-readable node/participant/edge/title/note labels (from converted scene if present, else bounded label extraction) | `#/page/<id>` from converted scene `elements[].link` (if present) | Raw syntax keywords, `@startuml`/`@enduml`, styling directives, raw SVG markup |

Update `PAGE_TYPE_REGISTRY.extractPlainText` (`src/web/features/pages/page-type-registry.ts`) to stay consistent with Rust `preview.rs`.

---

## 5. Package Decisions & Verified Spike Findings (Re-Verified 2027-01-02)

### A. `@excalidraw/excalidraw@0.18.1` (MIT, `latest`)
- Verified in browser spike: React 19 + Vite 8 compatible; 500-node scene serialized cleanly to ~1.47 MB.
- **Self-hosted offline fonts:** Copy `node_modules/@excalidraw/excalidraw/dist/prod/fonts` to `build/web/vendor/excalidraw/fonts` in `scripts/copy-viewer-assets.ts` (outside `build/web/assets/` so Vite's `enforceHashedAssetsInvariant` passes) and set `window.EXCALIDRAW_ASSET_PATH = '/vendor/excalidraw/'` before init.
- **Integration optimizations:**
  - Memoize `UIOptions` and callbacks to avoid parent-state thrashing (`loadScene`/`saveToActiveFile` hidden with equivalent RTWiki import/open actions; keep native export unless replaced).
  - Use `getSceneVersion(elements)` to skip viewport-only writes, while tracking image `files`, library changes, and persistent `appState` separately.

### B. `@excalidraw/mermaid-to-excalidraw@3.6.0` (MIT, `latest`)
- Per-diagram lazy chunk loading (since v3.1); requires browser DOM (`DOMParser`) and loaded `Excalifont` for accurate text box measurement.
- Flowchart drag-rerouting passes out of the box; Mindmap/Pie/Kanban fall back to labeled image elements.
- **Sequence lifeline-anchor patch:** Carry the reproducible, version-pinned sequence lifeline-anchor patch (transparent-anchor selection & activation proximity grouping) with full RTWiki regression tests (endpoint binding, Alice/Bob participant dragging, self-messages/aliases/Unicode/activations/destroyed/notes/loops/`alt`, undo/redo, save/reopen, PNG/SVG export).

### C. `@grethel-labs/excaliplant@1.16.0` (MIT, `latest`, updated from `1.15.1`)
- Pure JS/TS PlantUML/DOT-to-Excalidraw/SVG/PNG converter (29 diagram types, zero Java/network at render time).
- Browser path requires aliasing/stubbing Node-only `@resvg/resvg-js` in Vite if imported by PNG helpers; verify `1.16.0` exports (`.`, `./svg`, `./live`, `./hooks`, `./registry`, `./preprocess`) in D0.

### D. `mermaid@13.0.0` (MIT, **promoted to `latest`/stable**, verified 2027-01-02)
- Ground-up DOM-free core (`@mermaid-js/core`), 34 lazy-loaded diagram types, deterministic SVG + optional ASCII output, zero third-party runtime deps.
- Check `@mermaid-js/mermaid-max@13.0.0` vs. selective `mermaid@13.0.0` + `@mermaid-js/plugin-html-labels@13.0.0` + `@mermaid-js/plugin-interactions@13.0.0` + `@mermaid-js/layout-elk@13.0.0` in D0 against bundle size and `vite.config.ts` `target: 'es2024'`.
- Migration checkpoints in `mermaid-render.ts`: remove obsolete v12 `look` key, pin `theme` explicitly (avoiding `redux-color` default), audit `registerExternalDiagrams` warmup, verify `.mermaid` SVG class CSS selectors, and confirm `zenuml` exclusion.

### E. Rejected Alternatives (Do Not Retry)
- `draw.io` / iframe embeds, React Flow custom canvas, speculative universal Diagram IR, `@p10node/graphviz` / `@p10node/plantuml` (retired in D0).

---

## 6. Persistence, Canonical Document Envelopes & Clean-Slate Policy

- **One versioned envelope per page type** (unknown future `version` fails visibly with a contained recovery banner — never silently overwritten):
  - `diagram`: `{ version: 3, type: 'diagram', scene: ExcalidrawEnvelope, regions: BoardRegionMeta[], fileRefs: Record<FileId, AttachmentRef> }`
  - `excalidraw`: `{ version: 1, type: 'excalidraw', scene: ExcalidrawEnvelope, fileRefs: Record<FileId, AttachmentRef> }`
  - `excaliplant`: `{ version: 1, type: 'excaliplant', source: string, settings: ExcaliplantSettings, converted?: { scene: ExcalidrawEnvelope, fileRefs: Record<FileId, AttachmentRef>, sourceHash: string, outOfSync: boolean } }`
- **Binary images via existing attachments:** Upload Excalidraw image binaries via `/api/attachments` and store `/api/attachments/<id>` in `fileRefs`. `src-tauri/src/features/pages/service/attachments.rs` automatically tracks references for backup/restore and orphan protection.
- **Clean-slate removal:** Delete `src/web/features/visual-pages/{mermaid-workspace.tsx, mermaid-workspace.module.css, diagram-block-card.tsx, diagram-canvas.tsx, diagram-toolbar.tsx, diagram-toolbar.module.css}` and `VisualPageContentV2Schema` once D1/D2 replace them. Retain historical SQL migration `010_mindmap_pages_to_diagram` in migration history.

---

## 7. Streamlined Staged Roadmap (D0–D6)

Each phase is reviewed and gated independently. Do not combine multiple phases into one giant PR.

| Phase | Scope | Key deliverables & gate |
|---|---|---|
| **D0 — Engine Consolidation (`WP-3B`), Mermaid v13 Stable & Tauri Proof** | 1. Publish superseding ADR for `ADR-012` & update `AGENTS.md` §9.<br>2. Split `svg-sanitize.ts` into `normalizeDiagramSvgSize()` + `sanitizeDiagramSvg()`.<br>3. Upgrade `mermaid@12.3.0` → `13.0.0` (verify `es2024`, `mount()`/`bindFunctions()`, HTML labels, interactions).<br>4. Confirm inert HTML dynamic `MutationObserver` decision, switch `preview-document.ts:258` to host-side `DOMParser` + `renderDiagramSvg`, **atomically delete** `@p10node/{graphviz,plantuml}`, `diagram-frame-runtime.ts`, 1.36 MB `diagram-runtime-source.ts`, `build-diagram-runtime.ts`, `check-diagram-runtime-drift.ts`, `vite.diagram-frame.config.ts`, and `check:diagram-runtime` (plus `dev:web`/`build:web` hooks in `package.json` & `bun.lock`), and **clean up remaining refs** in `scripts/copy-viewer-assets.ts:38-39`, `NOTICE:17` (keep `@p10node/office-engine`), `biome.json:64`, `tests/theme-consumers.test.ts:672`, `diagram-render.ts:26,35-36`, `render-diagram-hydrate.ts:15`, and `docs/SECURITY.md:100`.<br>5. Verify `@excalidraw/excalidraw@0.18.1` (self-hosted fonts under `build/web/vendor/excalidraw/fonts` passing `enforceHashedAssetsInvariant`), `mermaid-to-excalidraw@3.6.0`, and `excaliplant@1.16.0` inside **packaged Tauri WebView2**. | ~1.36 MB generated runtime eliminated; 0 `@p10node/{graphviz,plantuml}` or `diagram-runtime-source` refs (while `@p10node/office-engine` remains intact); Mermaid 13 fixtures + inert HTML sanitization pass; Tauri WebView2 font & package proof green. |
| **D1 — Clean-Slate Contracts, Envelopes & Rust Backend Parity** | Register `excalidraw` and `excaliplant` in Rust `PageType`, run `bun run contracts:generate` (`ts-rs`), update `PAGE_TYPES`, `PAGE_TYPE_REGISTRY`, sidebar (`tree-context-menu.tsx`, `page-tree-helpers.ts`, `sidebar.tsx`), and `import-preview-modal.tsx`. Implement canonical envelopes (retiring `VisualPageContentV2Schema`), update `ADR-057` `diagrams/{extraction.rs, edit.rs}` for all 3 page types, wire `/api/attachments/<id>` `fileRefs` bridge, and check `MAX_PAGE_JSON_BODY_BYTES`. | `bun run check:contracts`, Rust + TS schema/CAS/backup/restore/ADR-057 tests pass; unknown future schema versions fail visibly. |
| **D2 — Shared Excalidraw Shell, `Excalidraw` Page & `Diagram` Board** | Build the shared Excalidraw Studio shell (borderless transparent canvas, dark-mode tuning, quiet-at-rest hover/focus/right-click controls, theme sync, memoized `UIOptions`, `getSceneVersion` + separate file/library/persistent-`appState` dirty checks, self-hosted fonts). Wire **Excalidraw** (single canvas) and **Diagram** (multi-diagram board with frames/regions). Delete legacy `src/web/features/visual-pages/` card-grid files (keeping `@dnd-kit/*` for `react-arborist` & `tab-strip`). | Both page types create, edit, move, resize, group, undo/redo, save, close, reopen, and export cleanly offline; legacy card-grid files deleted cleanly (`knip` 0 unused). |
| **D3 — `PlantUML/DOT` Workbench & Excaliplant Conversion** | Build dedicated **PlantUML/DOT** page (`@grethel-labs/excaliplant@1.16.0` + existing `GraphvizWorkerHost`, `PlantumlEngineHost`, `DiagramSvgCache`): syntax-highlighted source editor, shared `Edit \| Split \| Preview` toggle, last-valid-SVG retention on syntax typo, explicit `kind` selector, examples, themes, sketch/clean, aspect ratio, diagnostics, SVG/PNG export, and one-click convert to Excalidraw with preserved source & `outOfSync` state. | Source edit, live preview, last-valid-SVG on typo, `kind` override, conversion with preserved source & `outOfSync` verified. |
| **D4 — Editable Mermaid Imports & Rich Note Embeds** | Wire `@excalidraw/mermaid-to-excalidraw@3.6.0` with the version-pinned sequence lifeline-anchor patch and Mindmap/Pie/Kanban labeled fallback. Add Rich Note preview block (**Open in Studio**, single canonical reference with no duplicate JSON; outer size persists, inner zoom/pan stays transient; hover-only controls & fullscreen viewer). | Flowchart drag-rerouting, sequence lifeline patch regression suite, and Rich Note canonical embed lifecycle pass. |
| **D5 — Rust Search, Previews, Backlinks, Libraries, AI & Exports** | Update Rust `search/rich.rs`, `preview.rs`, and `models/links.rs` (plus `PAGE_TYPE_REGISTRY.extractPlainText`) for visible-text search, dashboard previews, and `#/page/<id>` backlinks. Add drag-from-`react-arborist`-tree linking, `Ctrl+K` `onLinkOpen`, curated offline symbol libraries, explicit undoable ELK layouts, structured AI edits, `exportWithDarkMode` toggle, and right-click quick exports (`Copy Image`, `SVG`, `PNG 2x`, `.excalidraw`, Print/PDF). | Rust search/preview/backlink tests, drag-from-tree & `Ctrl+K` navigation, unclipped light/dark/transparent exports, and reversible AI ops pass. |
| **D6 — Full Verification & Independent Audit** | Run full Rust test suite, `bun run check:contracts`, `bun run format:check`, `bun run lint`, `bun run typecheck`, `bun test`, `bunx knip`, Playwright browser specs, Windows portable Tauri WebView2 smoke, offline/backup/restore/restart suites, and independent line-by-line audit. | Zero data loss, zero lifecycle leaks, all 3 page types + full CI green. |

---

## 8. Acceptance Checklist

### Engine Consolidation & Foundation (D0–D1)
- [ ] `@p10node/graphviz`, `@p10node/plantuml`, `diagram-frame-runtime.ts`, 1.36 MB `diagram-runtime-source.ts`, and `build-diagram-runtime` scripts are removed; inert HTML preview uses host-side `DOMParser` + `renderDiagramSvg` + `sanitizeDiagramSvg`.
- [ ] `normalizeDiagramSvgSize()` always runs; `sanitizeDiagramSvg()` remains strictly on untrusted/inert HTML previews.
- [ ] `mermaid@13.0.0` (stable) runs with `mount()`/`bindFunctions()`, HTML labels, and interactions under `securityLevel: 'loose'` after `ADR-012` supersession.
- [ ] All 3 page types (`diagram`, `excalidraw`, `excaliplant`) are registered in Rust `PageType`, regenerated via `ts-rs` (`bun run check:contracts`), and wired into `PAGE_TYPES`, `PAGE_TYPE_REGISTRY`, `react-arborist` sidebar menus, and `ADR-057` diagram endpoints.
- [ ] Legacy `src/web/features/visual-pages/` card-grid files and `VisualPageContentV2Schema` are deleted cleanly (`@dnd-kit/*` retained for `react-arborist` & `tab-strip`).

### Three Page Types, UX & Conversions (D2–D4)
- [ ] **Diagram** page supports multiple mixed diagrams on one board; **Excalidraw** opens directly into a freeform canvas; **PlantUML/DOT** provides source editing, live/triggered preview, explicit `kind` override, themes, diagnostics, and conversion to Excalidraw with preserved source & `outOfSync` state.
- [ ] Complete Excalidraw `0.18.1` font directory self-hosted under `build/web/vendor/excalidraw/fonts` (passing Vite's `enforceHashedAssetsInvariant`) with `EXCALIDRAW_ASSET_PATH` set before init.
- [ ] `getSceneVersion(elements)` skips viewport-only writes while image `files`, library changes, and persistent `appState` are tracked separately; `UIOptions` and callbacks are memoized.
- [ ] Borderless transparent canvas at rest with hover/focus/right-click controls, dark-mode readability tuning (light-surface fallback only for light-baked SVGs), last-valid-SVG retention on source syntax typos, cursor-centered zoom / fullscreen viewer, and right-click quick Copy/Export (`SVG` / `PNG 2x`).
- [ ] `@excalidraw/mermaid-to-excalidraw@3.6.0` + version-pinned sequence lifeline-anchor patch pass all drag, binding, export, and complex syntax regressions; `@grethel-labs/excaliplant@1.16.0` uses the browser path cleanly.

### Search, Links, Persistence & Tauri Desktop (D5–D6)
- [ ] Rust `search/rich.rs`, `preview.rs`, and `models/links.rs` index visible labels, dashboard previews, and `#/page/<id>` backlinks across all 3 page types (no raw JSON/SVG noise).
- [ ] Image binaries stored via `/api/attachments/<id>` `fileRefs` and verified through SQLite backup/restore; unknown future schema versions fail visibly without overwriting data.
- [ ] Rich Note preview references one canonical diagram (no duplicate JSON); outer size persists, pan/zoom stays transient.
- [ ] Drag-from-`react-arborist`-tree linking and `Ctrl+K` / `onLinkOpen` navigate via stable `#/page/<id>` links.
- [ ] PNG/SVG exports pass `exportWithDarkMode` explicitly (Light / Dark / Match app theme / Transparent).
- [ ] Offline startup, editing, conversion, and export verified inside packaged Tauri WebView2.

---

## 9. Verification Matrix

| Area | Unit / integration (Rust & Bun) | Browser / Tauri WebView2 |
|---|---|---|
| Engine cleanup & Mermaid 13 (D0) | `svg-sanitize` split, inert HTML `DOMParser` pre-render, `mermaid@13.0.0` security/cross-surface tests | HTML labels, click callbacks, sizing, inert preview sanitization, 0 `@p10node/{graphviz,plantuml}` |
| Contracts & ADR-057 (D1) | `bun run check:contracts`, Rust `validation.rs`, `diagrams/{extraction,edit}.rs`, unknown-version refusal | Create/open/save all 3 page types via TanStack Query + CAS |
| Excalidraw & Diagram board (D2) | Envelope, `customData`, `getSceneVersion` + file/lib/`appState` dirty checks, `enforceHashedAssetsInvariant` | Draw, drag connected nodes, `Ctrl+Z`/`Ctrl+Shift+Z`, theme, all fonts offline, restart |
| PlantUML/DOT workbench (D3) | Kind override, diagnostics, provenance, `outOfSync`, `@grethel-labs/excaliplant@1.16.0` | Source edit, live preview, last-valid-SVG on typo, themes, convert to scene |
| Mermaid import & Rich Notes (D4) | Sequence lifeline patch suite, canonical ref, no duplicate JSON | Flowchart/sequence drag-rerouting, Open in Studio, transient zoom/pan |
| Search, previews & links (D5) | Rust `search/rich.rs`, `preview.rs`, `models/links.rs` fixtures | Search finds visible labels, dashboard cards show previews, backlinks + drag-from-tree + exports |
| Desktop & durability (D6) | `knip`, file-size ratchet, `verify-docs.ts` | Packaged `RTWiki.exe` WebView2 offline startup, backup/restore, restart |

Tests must inspect real element counts, text labels, connector bindings, persistence, and editability — never merely assert that a canvas or SVG exists.

---

## 10. Official References

- **Excalidraw (`0.18.1`):** https://github.com/excalidraw/excalidraw · https://plus.excalidraw.com/docs/sdk/excalidraw/installation
- **Mermaid 13 (`13.0.0`, `latest`):** https://www.npmjs.com/package/mermaid · https://github.com/mermaid-js/mermaid/releases
- **Mermaid-to-Excalidraw (`3.6.0`):** https://github.com/excalidraw/mermaid-to-excalidraw · https://plus.excalidraw.com/docs/mermaid-to-excalidraw/getting-started
- **Excaliplant (`1.16.0`):** https://github.com/grethel-labs/excaliplant · https://grethel-labs.github.io/excaliplant/#play · https://www.npmjs.com/package/@grethel-labs/excaliplant
- **RTWiki ADRs:** `ADR-012`, `ADR-019`, `ADR-039`, `ADR-041`, `ADR-046`, `ADR-047`, `ADR-049`, `ADR-051`, `ADR-057`, `ADR-060`
