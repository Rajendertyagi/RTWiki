# RTWiki Diagram Studio — Consolidated Product & Engineering Plan

| Field | Value |
|---|---|
| Status | Proposed — single authoritative plan |
| Date | 2026-12-18 |
| Repository / branch | Rajendertyagi/RTWiki · feature/rust-backend-migration |
| Product | Native, offline-first visual Diagram Studio |
| Primary editor | `@excalidraw/excalidraw` embedded directly in RTWiki |
| Source rendering | Mermaid 13, plus the existing PlantUML and Graphviz renderers |
| Editable import | Mermaid-to-Excalidraw and Excaliplant |
| Replaces | PLAN_MERMAID_V13_UPGRADE.md, PLAN_DIAGRAM_DND_AUDIT.md and earlier revisions of this plan |

This is the one plan to implement. The two older plan paths remain as short redirects so existing links do not break. Accepted ADRs remain historical decision records; do not edit them in place.

---

## 1. Product decision

RTWiki will have **3 distinct page types in the New Page menu and sidebar tree**, powered by **one shared engine layer underneath** (no duplicate editor or converter code):

1. **Diagram page (existing — stays):** A **multi-diagram document/board** for notes where users can add multiple different diagrams, place them anywhere, resize them, and replace them freely (mixing Mermaid, PlantUML, Graphviz, and visual blocks).
2. **Excalidraw page (new dedicated page type):** A full-page **single visual canvas** for creating and editing one Excalidraw diagram.
3. **Excaliplant page (new dedicated page type):** A full-page **single PlantUML/DOT** page for writing, testing, converting, and editing one Excaliplant diagram.

Under the hood, all 3 page types share **one** Excalidraw React component/adapter, **one** Mermaid 13 source-render path, **one** converter module (`mermaid-to-excalidraw` + `excaliplant`), and **one** RTWiki persistence/autosave contract. No iframe, remote editor, React Flow canvas, or custom canvas engine is planned.

### Core rules

1. **Three clear page types (Option A):** *Diagram* (multi-diagram document for notes), *Excalidraw* (single freeform canvas), and *Excaliplant* (single PlantUML/DOT page) each appear separately in New Page and the sidebar tree — sharing one engine layer underneath.
2. **Editable native document:** the Excalidraw scene is the canonical representation of a new visual diagram. SVG and PNG are exports/previews, not the saved editable document.
3. **Source remains useful:** Mermaid, PlantUML and Graphviz source can be rendered and imported. Keep the original source with import metadata; do not pretend a manually edited canvas can always be converted back to identical source.
4. **One shared pipeline per responsibility:** one Excalidraw adapter, one Mermaid source-render integration, one import adapter interface, one autosave path and one RTWiki document schema.
5. **Prefer existing infrastructure:** use Excalidraw's editing, history, grouping, frames and library APIs. Add RTWiki code for product-specific needs, not for canvas basics that the editor already supplies.
6. **Build in useful increments:** ship a solid core editor and import workflows first; add advanced libraries, layouts, AI and presentation tools through later gated phases.

## 2. Target architecture

| Area | Choice | Responsibility |
|---|---|---|
| Visual editor | `@excalidraw/excalidraw` React component | Canvas, drawing tools, selections, text, images, arrows, grouping, frames, history and native scene editing |
| RTWiki Studio shell | Existing React + Mantine app | Dedicated route, title/actions, panels, inspector, templates, save status, navigation and app theme |
| Mermaid source engine | `@mermaid-js/mermaid-max` 13.x, exact-pinned | Mermaid source preview/editing with official browser plugins and layouts |
| Mermaid scene importer | `@excalidraw/mermaid-to-excalidraw` | Editable import for supported Mermaid families; explicit image/static fallback for other supported families |
| PlantUML/DOT scene importer | `@grethel-labs/excaliplant` | PlantUML modules and its documented DOT subset to Excalidraw JSON |
| Existing source renderer | `renderDiagramSvg` dispatcher | Keep existing official Mermaid/PlantUML/Graphviz display paths for source-based documents and host previews |
| Document contract | RTWiki-owned versioned JSON schema | Scene, files, page metadata, imported source, provenance and wiki references |
| Persistence | Existing page API, SQLite content column, autosave/CAS and attachments | Save/reopen/revisions/backup without introducing another independent persistence system |
| Layout | ELK-based optional layout service | Arrange editable graph structures without replacing manual editing |

### Important editor boundaries

Excalidraw is a general whiteboard editor, not a semantic UML/BPMN modelling engine. Use its native elements as building blocks:

- Represent specialist symbols as reusable groups of ordinary Excalidraw shapes, text and connectors.
- Store RTWiki-owned symbol type, properties, page links and source trace in element `customData`.
- Use Excalidraw frames, groups, lock, ordering and its library API for the initial organisation model.
- Build the RTWiki inspector and symbol/template panels around the editor API; do not fork Excalidraw to replace its core interaction system.
- Do not promise arbitrary custom element types or native semantic UML objects. Add first-class domain models only where a concrete workflow justifies them.
- A full named-layer stack is not assumed to be a native Excalidraw feature. Start with frames, groups, object outline, visibility/lock where supported and z-order. Add true layer management only after a focused prototype proves that visibility, selection, connector bindings and undo/redo remain correct.

---

## 3. Dedicated Diagram Studio experience

The existing Diagram page route becomes the full-page Studio. It is not a multi-card collection of source diagrams.

### Main layout

- **Top bar:** page title, save state, undo/redo, import, export, layout, theme, presentation and more-actions menu.
- **Left rail:** selection/drawing tools, shape categories, searchable templates, saved libraries and reusable components.
- **Canvas:** Excalidraw fills the available work area and owns direct drawing interactions.
- **Right panel:** contextual properties for selected objects, text, geometry, fill, stroke, typography, links, metadata and connector settings.
- **Object navigator:** searchable outline of groups, frames and objects; selection in the outline selects/focuses the corresponding canvas objects.
- **Source/import panel:** Mermaid editor/preview and PlantUML/Graphviz import tools, with converter diagnostics and conversion status.
- **Command palette:** searchable actions for arrange, align, distribute, group, frame, layout, import/export and navigation.

The shell must work at normal desktop sizes and smaller windows. Panels can collapse; the canvas remains the main focus. Keep Excalidraw's existing editing controls where useful, and hide duplicate file/save actions when RTWiki provides the corresponding application action through Excalidraw's UI options.

### Core drawing and editing

Use Excalidraw's native tools first:

- Selection, multi-select, lasso, move, resize, rotate, duplicate, delete and copy/paste.
- Rectangle, rounded rectangle, ellipse, diamond, line, arrow, freehand, text, sticky note, image and frame.
- Straight, curved and elbow-style arrows where the engine supports them; bound connectors, arrowheads, text labels and shape anchors.
- Group/ungroup, frame/unframe, lock/unlock, ordering front/back and object linking.
- Zoom, pan, fit content, grid, snap, canvas background and keyboard shortcuts.
- Undo/redo, clipboard, image crop and native Excalidraw library items.
- Text editing, readable labels, common typography, colour, stroke and fill controls.

### Diagram libraries and higher-level tools

Provide RTWiki-owned searchable libraries built from Excalidraw element groups:

- Flowchart/process: start/end, process, decision, input/output, database, document, connector and swimlane lane groups.
- UML: class, interface, actor, use case, state, component, package, deployment and sequence-diagram symbols.
- Data modelling: entity/table, field/key rows, relationship endpoints and cardinality markers.
- Software/system architecture: services, APIs, queues, storage, databases, users, devices, cloud and infrastructure icons.
- Mind maps, org charts, timelines, Gantt/task groups, network diagrams and common technical annotations.

Saved libraries and templates must be editable after insertion. Provide user-created reusable groups and page-level templates. Prefer bundled local icon assets and keep the application usable offline.

### Style and layout

- Default to a clean technical style; hand-drawn styling is an option, not the only appearance.
- Provide light, dark, monochrome, high-contrast, colourful and sketch presets.
- Support align, distribute, equalise spacing, tidy, fit frame and optional automatic layout.
- Use ELK for supported graph layouts (layered, left-to-right, top-to-bottom and hierarchical) and add radial/tree layouts only when a real use case and test fixture exist.
- Layout is an explicit action with an undoable result. It must not continuously rearrange a user's hand-positioned objects.
- Do not claim advanced obstacle-avoiding routing until it is implemented and verified. Native bound arrows/elbow arrows are the baseline.

### Productivity features

- Search text in the current diagram and focus the matching object.
- Templates grouped by purpose, with meaningful examples rather than a flat list of dozens of buttons.
- Frames for sections and presentation steps.
- Object metadata: stable RTWiki object ID, title/description, tags, page link, source origin and optional tooltip.
- Import preview with supported/unsupported syntax, object count and fidelity notes.
- Reusable components and local libraries.
- Presentation mode that navigates frames in order.
- Optional AI assistant using RTWiki's existing provider integration.

---

## 4. Editor integration: use the official Excalidraw API

Use the official React component and APIs, not private DOM hooks or removed APIs.

### Mounting and state

- Import `Excalidraw` and its package CSS. The host container must have a real non-zero height and width.
- Mount with `initialData`; it accepts an object or a promise resolving to scene elements, app state, files and library items.
- Capture the current `excalidrawAPI` through the official callback and keep it behind one RTWiki canvas adapter.
- Use `onChange(elements, appState, files)` as the scene-change source for persistence.
- Put RTWiki object identity and metadata in `customData`; use the public element fields and supported update methods.
- Use `onLinkOpen` / `generateLinkForSelection` to route internal wiki links through RTWiki navigation.
- Use `updateScene`, `updateLibrary`, `addFiles`, `getSceneElements`, `getAppState`, `getFiles`, `scrollToContent`, `setActiveTool` and the official history API as appropriate.
- Use `CaptureUpdateAction.IMMEDIATELY` when imported/generated content should be undoable. Use `NEVER` only for initialization or updates that must not enter the user's undo history.
- Use Excalidraw's current restore/serialization utilities when loading or importing documents. Do not use the removed `ref`, `ready` or `readyPromise` integration patterns from older examples.

### Native capabilities and extension work

The current editor has native bound arrows, frames, groups, freehand, text, images, links, file support and library items. RTWiki should extend those capabilities with the Studio shell, property inspector, diagram symbol libraries, page links, templates and layout commands. It should not recreate native tools.

For persisted files, use RTWiki attachment storage when practical and reconstruct Excalidraw's file map on load. Only retain files referenced by live image elements; Excalidraw's file accessor can include unused file records.

### Package/runtime check

At planning time, the published Excalidraw package is 0.18.1 and its declared React peer range includes React 19. RTWiki is on React 19.3.1. A transitive Radix peer-metadata issue has been reported with the stable package and React 19.3.1; it is not proof of a runtime defect. D0 must verify RTWiki's actual Bun install, typecheck, Vite build and Tauri runtime. Do not add a fork or overrides unless a reproducible integration failure requires them.

---

## 5. RTWiki document model and persistence

New visual diagrams use a versioned RTWiki envelope around the Excalidraw scene. The editor's internal JSON is not the whole application document.

### Proposed document

The schema should contain:

- Format identifier and RTWiki schema version.
- Stable diagram document ID, title and timestamps.
- Engine identifier and Excalidraw document version.
- Canonical editable elements.
- The minimal persisted app state needed for appearance (for example canvas background); avoid saving selection, open panels, active tool, transient pointer state or every viewport movement as document content.
- Referenced image/file records and RTWiki attachment IDs.
- Frames and presentation order where used.
- Optional imported-source records: language, original source text, detected family, converter/package version, import date, diagnostics, fidelity and sync status.
- RTWiki page/object references and library/template metadata.

Keep the schema Zod-validated and versioned. Unknown future versions must not be silently overwritten.

### Save lifecycle

- Reuse RTWiki's existing page API, save controller, version/CAS checks, status UI, revision history and backup/restore.
- Debounce canvas changes and persist after a short idle period; do not send a database write for every pointer movement.
- Flush pending saves when leaving the page, switching documents or closing the editor.
- Reject stale save responses so an older save cannot replace newer scene state.
- Keep Excalidraw's undo/redo history separate from RTWiki's long-term page revisions.
- Include scene JSON and image attachments in existing backup/restore.
- Avoid a new SQL table initially. Add one only if stable cross-page reuse, independent document queries or content size make the existing page content model inadequate.

### Diagram pages and Rich Notes

- Keep the **existing Diagram page** as a multi-diagram document/board (place, move, resize, and replace multiple diagrams anywhere on the page).
- New **Excalidraw** and **Excaliplant** pages open directly into a single dedicated full-page scene.
- Register both new page types consistently across **Rust (`src-tauri/`)** and **TypeScript (`src/shared/`, `src/web/`)**: page-type enums, sidebar icons, New Page dialog, filters, search, and templates.
- Read existing visual-page source documents only if encountered; RTWiki is still under active development, so use **one clean native diagram format** going forward without heavy v1/v2 compatibility scaffolding.
- Do not automatically convert stored Mermaid, PlantUML or Graphviz source on read or application startup. Add an explicit Import/Convert action that previews the result before applying it.
- Add one native visual-diagram block to Rich Notes. It shows a compact preview and an **Open in Studio** action; the full editor is not embedded in every note.
- **Rich Note storage decision (locked):** Store each diagram once as one canonical Diagram document and embed a preview/link inside Rich Notes (no duplicated scene JSON).
- **Rust backend & save limit (update together with TS):** Update `src-tauri/src/features/pages/diagrams/visual_page.rs`, `edit.rs`, and `extraction.rs` alongside `src/shared/schemas/visual-page-content.ts`. Raise `MAX_PAGE_JSON_BODY_BYTES` (`src-tauri/src/core/config/constants.rs`, currently `4 * 1024 * 1024`) if needed for large scenes; keep image binaries in attachments.
- Keep page rename, move, trash, restore, revisions, backlinks, search and attachment lifecycle aligned with the existing page model.

### Embedded preview sizing contract

Keep the useful invariant from the existing diagram-block specification:

- The preview's outer box dimensions are document content and persist.
- Pan, zoom and temporary view position inside the preview are reader/view state and must not alter the saved note.
- Fit the scene proportionally; never distort or permanently crop it. All content remains reachable through zoom/pan or opening the full Studio.
- The Diagram page and Rich Note use one shared preview/view-control implementation. Do not reintroduce separate zoom multipliers or two competing resize authorities.

---

## 6. Source rendering and import/conversion

Rendering source and converting source into editable shapes are separate operations. Keep that distinction throughout the implementation.

### A. Mermaid 13 source editor and renderer

RTWiki currently uses Mermaid 12.3.0. Upgrade the source-rendering path to Mermaid 13.0.0 after the D0 compatibility spike. Mermaid 13 retains the top-level initialize/render/parse workflow and v12 diagram syntax, but several configuration and package contracts changed.

**Recommended package direction:** use `@mermaid-js/mermaid-max` 13.0.0 as the first feature-rich candidate. It pre-registers the browser-compatible first-party plugins and layouts: HTML labels, interactions, math, icons, hand-drawn rendering, ELK, grid and tidy-tree. Pin the exact published version. If a smaller selected-plugin package set proves easier to maintain, use that instead; do not install multiple Mermaid runtimes with separate configuration state.

**Expose useful local authoring features:**

- 34 first-party Mermaid diagram families available through the v13 package set.
- HTML labels and supported embedded images.
- Click callbacks and links, including supported sequence interactions/actor menus.
- Math labels, icons and registered local icon packs.
- Alternative layouts and themes.
- Hand-drawn style as an option.
- Better parse diagnostics and warnings in the source editor.
- Source autocomplete/folding through the existing CodeMirror stack where useful.

**Integration requirements:**

- Prefer Mermaid's official `mount(element, source)` lifecycle for React/live previews. It serializes updates, tracks width, re-renders after fonts load, binds interactions and exposes update/destroy.
- Where using `render()`, insert the returned SVG and then call its returned `bindFunctions(element)`; do not discard that function.
- Migrate to v13's `registerPlugins` / `registerIconPacks` API where selected. Do not carry forward v12's `registerExternalDiagrams` plugin assumptions.
- Revisit the current fixed configuration: v13 removes/changes some old keys, changes default themes and flowchart curve, and moves optional features into packages. In particular, do not blindly copy v12's `look`, layout and mindmap overrides.
- Use Mermaid 13's structured warnings/errors and source positions in the editor. Show parse/render failures in the relevant diagram, not as a page-wide failure.
- Add HTML labels and callback interactions in the trusted local authoring surface. Keep the existing deliberately inert File Note/foreign-content preview on its restricted static path; it does not need the full interactive editor runtime.
- Test local click actions, links, labels and sequence menus after rerender, resize, theme changes and component unmount/remount.

The existing `renderDiagramSvg` dispatcher remains the source-render seam for Mermaid, PlantUML and Graphviz. Refactor its Mermaid adapter to support the new mount/binding lifecycle where required. Do not create separate Mermaid configuration inside individual React components.

### B. Mermaid-to-Excalidraw conversion

Use the official `@excalidraw/mermaid-to-excalidraw` v3 API behind the shared import adapter. The typical flow parses Mermaid into element data, converts those elements into Excalidraw elements, then loads them into the active scene through the Excalidraw API.

**Editable coverage verified by official docs & test-repo spike (`@excalidraw/mermaid-to-excalidraw@3.6.0`, MIT, 2026-11-04):**

- Flowcharts, including its swimlane support (`4/4` arrows bound in spike).
- Sequence diagrams (`0/4` arrows bound in spike).
- Class diagrams (`2/2` arrows bound in spike).
- ER diagrams (`2/2` arrows bound in spike).
- State diagrams (`6/6` arrows bound in spike).
- Gantt charts (native shapes in spike, `26` elements).
- Quadrant charts (native shapes in spike, `17` elements).

Pie and Mindmap returned labeled image fallbacks (`1` image element, `imageFallback: true`). The converter can represent other supported Mermaid types as an image rather than individually editable objects. That is a valid import fallback, but it must be visibly reported as an image/static import. Do not claim that all 34 Mermaid types become editable through this library.

*Rejected alternatives (do not retry):* `svg-to-excalidraw@0.0.2` (unmaintained since 2021; turns all text labels into raw paths with `0` text elements) and `@swiftlysingh/excalidraw-cli@1.7.0` (Node-only CLI; DOT failed under Bun; no PlantUML support).

Import workflow:
1. Detect/parse the Mermaid source and show the inferred diagram family.
2. Run the converter and collect any warnings or fallback status.
3. Show a preview and conversion summary.
4. Load the result into the active Excalidraw document as one undoable import.
5. Preserve the original Mermaid source and converter version in the source-artifact record.
6. Mark the stored source as out-of-sync after subsequent manual canvas edits. Offer source regeneration only for a known supported subset.

For valuable Mermaid families not covered by editable conversion, add RTWiki-specific converters only after the common fixture corpus demonstrates demand. Otherwise keep source rendering and offer the labelled image fallback. Do not create a large universal intermediate-representation framework before it is needed; start with a small import-adapter contract that returns normalized Excalidraw elements, files and diagnostics.

### C. PlantUML and Graphviz conversion through Excaliplant

Use `@grethel-labs/excaliplant` as the first PlantUML and DOT-to-Excalidraw adapter.

- Its API exposes `render(source, options)`; the result includes `kind`, `excalidraw`, `diagnostics`, `model` and page information.
- Use the returned Excalidraw document/elements as input to the same Studio canvas. Prefer clean output (`sketch: false`) for technical diagrams; provide sketch themes as an optional choice.
- The project advertises 29 diagram modules, including sequence, class, activity, state, component, deployment, ER, Gantt, timing, mind map, ArchiMate and several structured/text formats. Treat this as the library's documented implemented coverage, not full PlantUML language parity.
- Its Graphviz DOT parser is a subset: graph/digraph, common node/edge attributes, chains, defaults, clusters and rank direction. It uses ELK layout rather than Graphviz, so layout and some grammar semantics will differ. Do not describe this as complete Graphviz support.
- Preserve diagnostics and show unsupported constructs. Never silently claim that a partial conversion is exact.

**Verified package availability (test-repo spike, 2026-12-19):** `@grethel-labs/excaliplant@1.15.1` (MIT, published `2026-12-13`) is live on npm and passed browser/Vite PlantUML and DOT conversion when aliasing/stubbing `@resvg/resvg-js` in `vite.config.ts`. In Bun/Node probes `renderPlantUml` returned `0` elements — use the browser conversion path only.

The existing RTWiki PlantUML and Graphviz renderer engines remain in place for rendering source-based documents. Excaliplant is an import/conversion library; it does not replace `@plantuml/core`, `@viz-js/viz`, the shared dispatcher or their existing display behaviour.

### D. Source provenance and round-trip rules

- Keep the original source text and importer diagnostics alongside the scene.
- Scene edits do not rewrite the original source.
- A source is marked “out of sync” when manual changes make regeneration ambiguous.
- Re-importing source creates a preview/new scene or an explicit replace operation; never overwrite the current scene silently.
- Export to Mermaid, PlantUML or Graphviz only when the scene fits a supported subset. Show unsupported elements and lossy conversion warnings.
- A visual scene remains editable even when its source cannot be regenerated.

---

## 7. Layout, links, assets, AI and export

### Automatic layout

Start with a small set of reliable graph layouts using ELK: layered, top-to-bottom and left-to-right. Add tree/radial layouts only when needed. A layout operation must:

- Work on selected objects or the whole diagram.
- Preserve labels, group/frame membership and connector bindings where supported.
- Preview or apply as one undoable operation.
- Leave manually placed objects untouched unless the user invokes the layout command.
- Report when an object/connector type cannot participate in the layout.

### Wiki links and search

- Use stable RTWiki page IDs in element `customData` or the appropriate supported link field.
- Clicking an internal object link routes through RTWiki's page/tab navigation.
- Index document title, object text, tags and referenced page titles in the existing search system.
- Derive backlinks from the existing authoritative relationship mechanism. Do not add a separate backlink counter.

### Images and libraries

- Support local image insertion, resize, crop and scene persistence.
- Store binary assets through RTWiki attachments when practical and include them in backups.
- Persist Excalidraw library items through RTWiki's local settings/library storage using `onLibraryChange` and `updateLibrary`.
- Ship useful editable symbol libraries and let users create, import and export their own libraries.

### AI-assisted editing

Reuse the existing RTWiki AI/provider system. Add actions for:
- Generate diagrams from a prompt or selected note text.
- Explain a diagram or selected group.
- Add, rename, connect, group, style, align or reorganise selected objects.
- Suggest a layout or simplify a crowded section.
- Generate source text for a supported Mermaid/PlantUML/Graphviz subset.

AI should propose structured scene operations, show the affected objects, and apply the accepted change as one undoable operation. Do not send arbitrary HTML that replaces the entire document.

### Export and presentation

Initial exports:
- Native RTWiki diagram document.
- `.excalidraw` JSON.
- SVG and PNG at selectable scale/background.
- Print/PDF through a tested local export path.

Later additions:
- Frame-by-frame presentation mode and ordered PDF/print export.
- Mermaid, PlantUML and Graphviz source export for supported subsets.
- Optional `.drawio` import/export if an implementation offers real offline value without introducing a second editor.

Exports must preserve readable text and avoid clipped content. Any source export that loses objects or semantics must disclose that before writing the file.

---

## 8. Implementation roadmap

Each phase is a separately reviewed change. Do not implement the entire Studio as one giant PR. The implementation agent must work from this plan; the independent reviewer checks the actual diff and the phase gate.

### Phase D0 — Current-state audit and integration proof

**Work**
- Refresh branch HEAD and inspect the actual source-render dispatcher, Diagram page, Rich Note diagram blocks, page schema, autosave/CAS, attachments, backup/restore, search, page links and desktop WebView.
- Record the current working test baseline and identify existing ADRs affected by the product change.
- Prototype Excalidraw 0.18.1 in RTWiki's React 19.3.1/Bun/Vite/Tauri stack. Verify CSS, fonts, resize/unmount lifecycle, scene import/export and image files.
- Verify the Excaliplant npm package version, published API/tarball, browser/Bun compatibility and representative PlantUML/DOT outputs.
- Verify Mermaid 13.0.0 / mermaid-max, plugin registration, mount/bind behaviour and current RTWiki configuration migration.
- Build a small but representative corpus of real Mermaid, PlantUML and DOT sources from RTWiki's existing templates and tests.
- Confirm that all import paths feed the same Excalidraw scene and RTWiki document envelope.

**Deliverables**
- Short baseline/audit note with exact files and lifecycle contracts.
- Runnable integration spike for Excalidraw, Mermaid converter and Excaliplant.
- Package/version/runtime decision and source-conversion coverage table.

**Gate**
- The editor mounts and saves/restores; packages work in the actual app runtime; supported imports are editable in the same canvas; failures and unsupported syntax are visible. Resolve any hard package blocker before building the full shell.

### Phase D1 — Native document and persistence foundation

**Work**
- Define the versioned RTWiki diagram schema and Zod validators.
- Define one canvas adapter so page components do not import Excalidraw internals directly.
- Add scene serialization/restore, stable document IDs, object `customData`, source-artifact records and attachment references.
- Add the new visual-page schema version in **both** TypeScript (`src/shared/schemas/visual-page-content.ts`) and Rust (`src-tauri/src/features/pages/diagrams/visual_page.rs`, `edit.rs`, `extraction.rs`), raising `MAX_PAGE_JSON_BODY_BYTES` (`src-tauri/src/core/config/constants.rs`) if needed. Use one clean native format going forward without heavy v1/v2 compatibility scaffolding.
- Connect scene changes to the existing autosave/CAS/revision/backup lifecycle.
- Add test fixtures for empty scenes, shapes, bound arrows, groups, frames, images, imports and unknown schema versions.

**Deliverables**
- Versioned native document contract.
- One persistence adapter and save-state lifecycle.
- Read/write/restore tests, including image files.

**Gate**
- A scene can be created, edited, saved, reopened and restored from backup without losing elements, bindings, files or source provenance. Old source pages still parse and render.

### Phase D2 — Dedicated Studio and core editing

**Work**
- Replace the old source-card grid with the full-page Studio shell.
- Embed Excalidraw as the only canvas editor.
- Add top bar, collapsible shape/tool rail, object outline, contextual properties panel and command palette.
- Integrate the RTWiki theme, clean technical style and optional hand-drawn mode.
- Add core editing interactions and native Excalidraw library persistence.
- Add save status, navigation flush, keyboard shortcuts and responsive panel behaviour.

**Deliverables**
- One full-page visual Diagram Studio.
- New Diagram pages create a native scene immediately.
- Core editing, library and persistence e2e tests.

**Gate**
- Users can create a technical diagram visually, select/move/group/connect objects, undo/redo, save, close and reopen it. No source-only card or screenshot-only version qualifies.

### Phase D3 — Mermaid 13 source workflow

**Work**
- **First (before code changes):** Publish a superseding ADR for `ADR-012` and update `AGENTS.md` §9 to authorize trusted local `securityLevel: 'loose'`, `htmlLabels`, and `interactions`.
- Upgrade Mermaid 12.3.0 to exact-pinned Mermaid 13.0.0 / mermaid-max after D0 verification.
- Refactor the shared Mermaid adapter for v13 configuration, errors, themes, optional plugins and rendering lifecycle.
- Add the optional source editor/preview to the Studio using CodeMirror where appropriate.
- Implement interactive local authoring: supported callbacks, links, HTML labels, math, icons and layouts.
- Use official mount/update/destroy or the render + bindFunctions contract.
- Preserve existing source rendering through the shared dispatcher for Rich Notes and host surfaces.
- Keep the inert File Note preview on its existing static path.

**Deliverables**
- Mermaid 13 source renderer.
- Functional source editor/preview and diagnostics.
- Updated rendering tests and any superseding ADRs required by changed behaviour.

**Gate**
- Existing source fixtures render correctly under v13; labels and styles are readable; supported interactions work after update/theme/resize; no callback binding or DOM lifecycle leaks; the inert preview still behaves as intended.

### Phase D4 — Editable source import

**Work**
- Add the shared import adapter contract and preview/commit UX.
- Add Mermaid-to-Excalidraw conversion for its editable families and clearly labelled fallback for other families.
- Add Excaliplant PlantUML modules and its DOT subset.
- Preserve original source, package version, warnings, detected kind and fidelity in the RTWiki document.
- Load imported scenes through the official Excalidraw API as one undoable action.
- Add RTWiki-owned adapters only for high-value gaps demonstrated by the fixture corpus.
- Add source-out-of-sync state and supported-subset source export.

**Deliverables**
- Mermaid, PlantUML and DOT import workflow.
- Editable-import coverage matrix.
- Conversion diagnostics and object-editability tests.

**Gate**
- Every supported fixture has an explicit result: editable scene, structured approximation, or labelled static/image fallback. Text, geometry, connectors and warnings are verified. Original source is recoverable.

### Phase D5 — Rich Note, wiki and asset integration

**Work**
- Add the native visual diagram block with compact preview and Open in Studio.
- Use one canonical document reference/inline contract chosen in D0/D1.
- Integrate internal page links, backlinks, object text indexing and thumbnails.
- Complete image attachment/backup lifecycle.
- Apply the saved-box/transient-view sizing contract to embedded previews.
- Test rename, move, trash, restore, revision and delete paths.

**Deliverables**
- Same diagram viewed in the Studio and Rich Notes.
- Internal wiki navigation and search.
- Cross-surface persistence/lifecycle suite.

**Gate**
- No duplicated independent scene copies, stale links, missing attachments or save-state divergence. Embedded view changes do not corrupt note content.

### Phase D6 — Advanced diagram tools, AI and export

**Work**
- Add symbol libraries for the diagram families in section 3.
- Add ELK layout commands, alignment/distribution, outline search and reusable groups.
- Add frames/presentation mode and richer templates.
- Add AI generate/explain/structured-edit actions using the existing provider system.
- Add SVG/PNG/print/PDF export and native file round-trip.
- Add supported-subset source exporters and optional draw.io interchange if justified.

**Deliverables**
- Feature-rich personal diagram workspace.
- Local libraries/templates, layout, AI and export workflows.
- Export and interaction acceptance tests.

**Gate**
- Advanced actions are undoable, preserve scene integrity and report unsupported conversion/export content. All native files reopen without data loss.

### Phase D7 — Full verification and independent audit

**Work**
- Run the complete unit, integration, browser, visual, lifecycle, accessibility, typecheck, lint, build and desktop suites.
- Test light/dark theme, fonts offline, image insertion, imports, large scenes, repeated open/close and application restart.
- Verify backups/restores, schema upgrades, source artifact retention and page lifecycle.
- Audit every changed file independently against this plan and the current architecture/ADRs.
- Remove superseded code paths only after usage and tests prove they are no longer required.

**Deliverables**
- Verification report with test counts and remaining known limitations.
- Independent implementation audit.
- Updated architecture references and superseding ADRs where required.

**Gate**
- No data loss, unresolved lifecycle leaks, unexplained visual regressions or broken legacy source rendering. All declared acceptance criteria pass.

---

## 9. Acceptance checklist

### Product and editing
- [ ] Three distinct page types (*Diagram* multi-diagram document, *Excalidraw* canvas, *Excaliplant* PlantUML/DOT) sharing one Excalidraw component and one converter/renderer layer.
- [ ] New diagrams are native editable scenes, not source cards or screenshots.
- [ ] Shapes, text, images, groups, frames, connectors, bound arrows, selection and undo/redo work.
- [ ] Useful technical shape libraries and templates are editable and reusable.
- [ ] Clean professional style is the default; sketch style is optional.
- [ ] Pan/zoom/fit, grid/snap, align/distribute and optional ELK layouts work.

### Source features and conversion
- [ ] Mermaid 13 renderer supports the required first-party diagram families and selected plugins.
- [ ] Mermaid HTML labels and supported interactions are functional in local authoring.
- [ ] Mermaid editable conversion coverage is accurately limited to tested families; fallback is labelled.
- [ ] Excaliplant PlantUML coverage and DOT subset are explicitly documented and fixture-tested.
- [ ] Existing PlantUML/Graphviz source renderer paths remain available.
- [ ] Every import preserves source provenance and reports warnings/fidelity.
- [ ] Visual edits mark the imported source out of sync; source is never silently overwritten.

### RTWiki integration and durability
- [ ] Versioned native document with restore/unknown-version behaviour.
- [ ] Single clean native diagram format going forward (Rust + TS updated together; no heavy v1/v2 compatibility layer).
- [ ] Autosave/CAS, revisions, backup, restore and attachment lifecycle work.
- [ ] Rich Note preview opens the same canonical diagram in Studio.
- [ ] Internal page links, backlinks and search use existing RTWiki identity systems.
- [ ] Embedded preview size persists; pan/zoom remains transient view state.
- [ ] Startup, editing and export work offline.

### AI and exports
- [ ] AI changes are structured, previewed, reversible and undoable.
- [ ] Native Excalidraw, SVG and PNG exports round-trip or render correctly.
- [ ] Print/PDF and frame presentations work without clipping.
- [ ] Source exporters report unsupported objects and lossy conversions.

## 10. Verification matrix

| Area | Unit/integration evidence | Browser/desktop evidence |
|---|---|---|
| Excalidraw adapter | schema, restore, file filtering, API callbacks | mount, resize, theme, unmount/remount |
| Core editing | objects, bindings, groups, frames, history | pointer, keyboard, clipboard, undo/redo |
| Persistence | serialization, autosave order, CAS, backup | save/reopen, restart, restore |
| Mermaid 13 | config, plugins, diagnostics, converter API | labels, callbacks, themes, all required families |
| Mermaid import | editable and image fallback fixtures | actual element count, geometry, labels, bindings |
| Excaliplant | PlantUML/DOT fixtures and diagnostics | imported scene editability and visual result |
| RTWiki integration | block/page schemas, links, search | Open in Studio, backlinks, rename/move/trash/restore |
| Assets | file references and retention | image import, export and offline reload |
| Layout/libraries | geometry and library persistence | arrange, reuse, saved library reload |
| AI | operation schema and stale-state checks | preview, apply, reject, undo |
| Export | format and dimension tests | SVG/PNG/PDF output and native round-trip |
| Offline | local asset/package checks | launch/edit/import/export with no network |

Do not accept a test that merely asserts that an SVG or canvas element exists. Tests must inspect actual object count, labels, connector bindings, scene persistence and editability.

---

## 11. Engineering rules and explicit non-goals

1. Use the official Excalidraw React API and keep all Excalidraw-specific calls behind the RTWiki adapter.
2. Use one scene editor. Do not add draw.io iframe, React Flow or a second whiteboard editor.
3. Keep source rendering separate from editable conversion. Excaliplant does not replace the existing PlantUML/Graphviz renderers.
4. Do not build a universal Diagram IR up front. Start with thin adapters returning normalized Excalidraw elements, files and diagnostics; add an IR only when multiple real adapters need shared semantic transforms.
5. Do not promise full Mermaid-to-editable conversion for all 34 families or full Graphviz/PlantUML grammar parity.
6. Do not build custom shape primitives when reusable Excalidraw element groups are sufficient.
7. Do not implement true collaboration or a second persistence system in this single-user desktop scope.
8. Do not make bundle size a product/adoption gate. Keep the actual application responsive and measure only when diagnosing a real problem.
9. Keep the existing deliberately inert external/File Note preview path separate; do not turn it into the full Studio.
10. Preserve accepted ADR history. Add a new ADR when implementation makes an accepted decision obsolete.
11. No automatic source conversion or data rewrite on page read. Conversion is explicit and previewed.
12. Each phase ends with verification and independent review of the complete diff.

## 12. Official references to re-check at implementation time

### Excalidraw
- React package and integration: https://github.com/excalidraw/excalidraw
- Props and customData: https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/props
- Initial scene data: https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/props/initialdata
- Imperative API and updateScene/updateLibrary: https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/props/excalidraw-api
- UI options: https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/props/ui-options
- Export utilities: https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/utils/export
- Restore utilities: https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/utils/restore
- Element types/bindings: https://github.com/excalidraw/excalidraw/blob/master/packages/element/src/types.ts

### Mermaid 13
- Migration from v12: https://mermaid.js.org/config/migration.html
- Install and JavaScript API: https://mermaid.js.org/config/usage.html
- Packages and bundles: https://mermaid.js.org/config/packages.html
- Plugins and layouts: https://mermaid.js.org/config/plugins.html
- Releases: https://github.com/mermaid-js/mermaid/releases
- Mermaid-max npm: https://www.npmjs.com/package/@mermaid-js/mermaid-max

### Conversion
- Mermaid-to-Excalidraw API: https://plus.excalidraw.com/docs/mermaid-to-excalidraw/api
- Mermaid-to-Excalidraw supported types: https://plus.excalidraw.com/docs/mermaid-to-excalidraw/supported-diagrams
- Excaliplant repository: https://github.com/grethel-labs/excaliplant
- Excaliplant API: https://github.com/grethel-labs/excaliplant/blob/main/src/api.mjs
- Excaliplant diagram registry: https://github.com/grethel-labs/excaliplant/blob/main/src/diagrams/index.mjs
- Excaliplant DOT subset: https://github.com/grethel-labs/excaliplant/blob/main/src/diagrams/dot/index.mjs
- Excaliplant package registry: https://www.npmjs.com/package/@grethel-labs/excaliplant

### RTWiki
- docs/DIAGRAM_BLOCK_SPECIFICATION.md (historical measurements; durable embedded-preview contract is captured in section 5)
- docs/DIAGRAM_TEMPLATE_TRACKER.md (existing template fixtures and measured rendering coverage)
- docs/ARCHITECTURE.md
- Relevant accepted diagram ADRs: ADR-012, ADR-019, ADR-039, ADR-041, ADR-047, ADR-049 and ADR-051

**Implementation starts at Phase D0.** Do not install packages or begin the wide UI rewrite before the current branch/runtime and the three selected libraries have passed that integration proof.
