# RTWiki — Single Implementation Plan

## Import, Search, HTML, Code, File Notes, Render Notes, Markdown, Include Notes, Note Icons/Colors, and Page-Type Architecture

**Repository:** `Rajendertyagi/RTWiki`
**Branch:** `feature/external-ai-integration`
**Status:** Proposed — planning only. No implementation, commit, or push is authorized by this document.
**Audited against:** source, `AGENTS.md`, `DEVELOPMENT_STANDARDS.md`, `ARCHITECTURE.md`, accepted ADRs (2026-11-28).

This is the **single authoritative plan**. All other planning documents are merged here and removed.

---

## 1. Product principles

RTWiki is a local desktop application, not an enterprise web service. Priorities, in order:

1. **Complete functionality** — every requested feature ships; nothing silently dropped or deferred indefinitely.
2. **Simple, intuitive UX** — one clear way to do each thing; no manual cleanup the app could do itself.
3. **Reliable, maintainable architecture** — define once, reuse everywhere; no duplicate registries or capability systems.
4. **Offline usability** — every runtime asset, worker, grammar, font, and viewer is packaged locally. No required CDN or remote service.
5. **Sensible performance and resources** — lazy-load heavy engines; bound memory; no arbitrary new limits.

Security is applied where it matters — user-authored code runs in an isolated sandbox — but does not dominate the design. No excessive validation layers, no architectural hurdles, no indefinite gates. A sandbox plus a narrow message bridge is enough protection for local, user-authored content.

---

## 2. Verified current state (extend, do not rebuild)

| System | Current reality | Plan action |
|---|---|---|
| Import | `prepareImport` → bounded preview store → `commitPreparedImports` (ADR-026). `ImportFieldsSchema` live in the route; `ImportRequestSchema` is runtime-dead but exercised by `tests/import-schema.test.ts`. `source` is a JSON string parsed into a source object (only `kind: 'file'` accepted; `paste`/`api` rejected), not a label. | Extend the existing flow. No second pipeline. Remove `ImportRequestSchema` only after its test contract is retired. |
| HTML editor | One CodeMirror pane selected between Preview/HTML/CSS/JS. v2 content `{version:2,html,css,javascript,jsEnabled}`, v1 normalized on load. JS off by default. Sandbox `allow-scripts` without `allow-same-origin` + strict CSP (ADR-007). | Preserve it. Add UX only where a real gap exists. |
| Code editing | `CodeEditor` / `useCodeMirror` exist. `CODE_LANGUAGES` + `resolveCodeLanguage` in `src/web/features/code/code-registry.ts`; one lazy Shiki service (ADR-021). CodeMirror grammars cover HTML/CSS/JS/Markdown only. | Reuse both. Plain-text fallback for other languages. |
| Toolbar | Capability model in `src/web/features/workspace/capabilities.ts` (ADR-022). Editors declare capabilities; toolbar renders them. **Audit 2026-11-30:** the *shell* is not consistent — Rich/HTML/Markdown render a 28px row, Code Note 58px/123px, Diagram a separate 32px template bar plus a second toolbar, Render Note an empty 40px skeleton, File Note no row at all. See "Visual / UX audit — measured findings". | Reuse the capability model, but add requirement R-A: one identical toolbar shell on every page type. Registry must not own toolbar commands. |
| Linked pages | `linked-page-block.tsx` is a navigation card storing a target ID. | Keep its meaning. Add a distinct Include block. |
| Attachments | One table; ownership inferred from `/api/attachments/:id` references in page content, including revisions. | File Note keeps a canonical attachment reference in content. |
| Search | `search_index` queried with `LIKE` (ADR-020). `search_index_fts` exists (`migrations.ts:82-86`) with `content='search_index'`, `content_rowid='page_id'` (a TEXT column used as rowid) and no triggers; it is never queried. | Keep `LIKE`. Leave FTS5 alone. |
| Page types | `PageType = 'rich' | 'html' | 'diagram' | 'markdown'` in `src/shared/contracts/pages.ts:11`. `UpdatePageRequest` deliberately omits `pageType`. | Add `code`, `file`, `render`. Conversion gets its own endpoint. |
| Provenance | `import_sources` is an import-event snapshot, not page-owned. | Page imports create provenance; attachment-only actions do not. |
| PDF viewing | Browser-native viewer on a separate route; no PDF.js dependency (ADR-016). | File Note viewer is a separate, justified decision. |
| Note icons/colors | Not implemented. No columns in `pages` or `page_revisions`; no UI surfaces. | New feature with its own decisions and migration (§5.9). |

### Original defects this plan fixes (from the UX study)

1. Import does not ask for a file name (optional rename).
2. Imported files default to Markdown pages regardless of type.
3. Sidebar/list does not refresh after import; imported files may not appear.
4. Search scope confusion — sidebar search vs global search.

---

## 3. Architecture: one registry, no duplication

### 3.1 Page-type metadata registry

Page-type dispatch is scattered across **client and server**. Client conditionals: `page-workspace.tsx:169,171,175,177,195,223,359,380,399`, `page-preview-text.ts:284,290,292,295,308`, `status-bar.tsx:100`, `wb-adapter.ts:141`, `page-tree.tsx:279,280`, `new-page-dialog.tsx:80,163`, `tree-context-menu.tsx:276`, plus `App.tsx:595,771,911`, `workspace-session.ts:175`, `dashboard/page-card.tsx:37`, `trash-view.tsx:163,165` (a real `case` switch). Server conditionals: `search-extraction.ts:354,357,374`, `page-service.ts:168,178,188,198,228,242,249,326,447,464`, `page-repository.ts:415`. Adding a type means updating all of these. The registry below covers **frontend metadata and lazy editor selection only**; server dispatch stays in the service/repository layer and is enumerated in Phase 1.

Add **one small typed metadata registry** in `src/web/features/pages/page-type-registry.ts`, exhaustive against the shared `PageType` union. Per type it owns:

- stable ID; label key from `UI_TEXT`; icon key;
- lazily loaded editor/workspace component;
- static flags: supports word count, has subfiles, supports create-child, supports conversion;
- plain-text/search preview extractor where genuinely type-specific.

It does **not** own: editor commands or capability state (each editor's `EditorCapabilities`), server/database operations, conversion pipelines, attachment lifecycle, or render sandbox permissions. It is metadata and lazy selection only — not a god registry or plugin framework.

Consumers: workspace editor dispatch, tree icons/labels, create dialog, context menu, preview text, status bar, history/restore UI. Feature-specific composition stays local; `PageWorkspace` may still orchestrate toolbar slots.

### 3.2 Anchors to reuse, never duplicate

- `PageType` union — `src/shared/contracts/pages.ts:11`
- `UI_TEXT` — `src/web/config/index.ts:247`
- `src/shared/constants/index.ts` — all limits, paths, TTLs
- `capabilities.ts` — toolbar behaviour (ADR-022); the registry must not duplicate it
- `pageTypeLabel` — `src/web/components/page-type-badge.tsx:24`, already used by `App.tsx:10,921`, `page-card.tsx:4,70,77`, `page-tree.tsx:3,425`, `wb-tree-host.ts:30,646`; the registry must reuse it, not create a second label source
- `rtwikiBlockSchema` — `schema.ts:30` (hand-maintained block list is known debt; new blocks go in their own module; a block-registry refactor is a separate task)

### 3.3 Rules

Strict TypeScript; Mantine tokens for visuals; `UI_TEXT` for strings; shared schemas/types in `src/shared/`; explicit dependencies (no global services or editor instances); parameterized SQL, versioned migrations, transactions for multi-step writes. No new packages except those justified in §6.

---

## 4. Feature designs

### 4.1 Import

- Replace the ambiguous `createPage` boolean with a typed intent: **`convert`** (create a native page, retaining the original attachment where the format contract needs it), **`attach`** (store the file as an attachment with no page or provenance row), and **`keep as File Note`** (a `convert` destination creating a page that references the attachment). Keep old endpoints backward-compatible.
- Extend the live `ImportFieldsSchema` (`routes/import.ts:73-77`, currently `title,parentId,source`) and `ConfirmImportSchema` (`schemas/import.ts:123-128`, currently `previewId,parentId`) to carry the typed intent, per-item rename, and target choice. The preview route currently hardcodes `createPage: true` (`routes/import.ts:304-349`) and returns a reduced preview (`schemas/import.ts:97-114`); these must be extended, not replaced. Do not build against the runtime-dead `ImportRequestSchema` (`schemas/import.ts:80-88`) unless its test contract is deliberately retired. Keep old callers working: omitted new fields default to today's behavior.
- One typed format routing registry owns detection result → default intent → target type → fallback/warning. Detection is byte-first; extensions are hints. Every accepted format has a route; every unsupported format has a deliberate result; no route silently drops bytes.
- Routing defaults: `.html` → HTML page (JS off); `.md`/`.txt` → native note; `.csv` → bounded Markdown table or safe File Note; source code → inert Code Note or attachment (never executes); PDF/Office/images → attachment by default, File Note by explicit choice; legacy `.doc`/`.xls`/`.ppt` → stored view-only (File Note preview, no extracted text; ADR-044).
- Add optional per-item rename (page title only; original filename stays in attachment metadata/provenance) and target choice in the existing preview modal. Validate with `CreatePageSchema` limits.
- Confirm returns every created page and every warning; refresh the tree once; keep the current selection on partial failure. Batch commit stays atomic (ADR-026). Cancel discards the preview with no records or orphaned temp files.
- Provenance: page imports create it; attachment-only does not; File Note provenance reflects the original import event, not the mutable title.
- All writes go through `ingest-file.ts`. No second database writer.

**Tests:** full routing matrix; byte signature overrides misleading extension; rename vs original name; cancel creates nothing; confirm atomic; attachment-only has no page/provenance; attach-to-existing-page uses the versioned save path; malformed/oversized CSV does not truncate; warnings displayed; old clients still work.

### 4.2 Search

Two separate experiences with separate state:

- **Sidebar tree filter** — title-only, case-insensitive, client-side. No `q` request. `filterPagesByQuery` exists (`pages-controller-utils.ts:39`) but is **test-only today** — it becomes live here. Add only a minimal pure helper for ancestor visibility if hierarchy needs it. Keep the unfiltered `allPages` for hierarchy, drag/drop, Quick Finder, and every other consumer. Filtering must not mutate or reorder the real list. Clearing restores the full tree with no request. The controller currently owns server `searchQuery` state (`use-pages-controller.ts`); sidebar filter state must be separate so it never triggers the server query.
- **Global Quick Finder (Ctrl+K)** — server-backed title/content search including extracted document text, plus recent pages. Keep `LIKE` (ADR-020). No FTS5 in this work.

Wire only what is needed in `App.tsx`, Dashboard, Sidebar, QuickFinder, `refreshPages()`. Preserve sequence tokens and abort handling in `use-pages-controller.ts`.

**Tests:** sidebar typing makes no API call; ancestors visible for child matches; tree restores on clear; full list unchanged for move/index math; Quick Finder finds content and extracted text; global state independent of sidebar; no stale response erases a new page.

### 4.3 HTML editor and active-content presentation

One CodeMirror HTML editor beside its live preview when editing, opening preview-only with a single Edit/Preview toggle button (wide windows side by side when editing, stacked when narrow) — no Preview/HTML/CSS/JS switcher (ADR-032).

- Canonical content is the single-document v3 shape `{version:3,html,jsEnabled}`: `html` is one complete document capped at 2 MiB. Clean break (pre-release, no stored data): v1/v2 shapes are rejected, never normalized or migrated.
- Inline `<style>`/`<script>` live inside the document. Inert previews strip scripts/handlers in srcdoc; enabled previews serve the authored document from the transient `/api/html-preview` route under a preview-only CSP (ADR-032) that allows HTTPS resources and HTTPS API requests, with in-memory storage compatibility. No virtual tree children.
- JS off by default; explicit opt-in per page via the always-visible toolbar switch. Imported HTML never auto-runs scripts.
- The active-content indicator is the always-visible JavaScript `Switch` plus `ActiveContentBadge` for HTML pages. It reports and controls state; the iframe sandbox and CSP remain the actual boundary. Disabled by default for imports.
- Reuse `--rtwiki-document-inset` so HTML aligns with BlockNote and Markdown.

**Audit 2026-11-30 (measured, not yet fixed):** the HTML preview toolbar renders 21 controls of which 16 are disabled IDE commands ("open HTML, CSS or JavaScript to use this"), producing the dense unlabeled icon row the owner flagged; the `JAVASCRIPT OFF` badge is uppercase via Mantine's `text-transform`. At 1000px the source toolbar overflows (`scrollWidth 681/818 > clientWidth 640`) and `return-to-preview` plus the badge are off-screen. The status-bar subfile crumb reads `HTML › Doc HTML` — the field/page order is inverted (regression). "No virtual tree rows" **holds**: the tree shows one `Doc HTML` row.

**Resolution (2026-12-07, ADR-032):** the single-document workspace removes the measured surface wholesale — there is no field switcher, no disabled-command preview bar, no return-to-preview in the overflow path, and no subfile crumb. The editor and preview are always both visible in the shared 40px toolbar shell.

**Tests:** v3 loads and saves; v1/v2 shapes are rejected (clean break); dirty draft survives page switch; editor and preview visible together and preview updates live; script inert by default and enabled only inside the preview frame; toggle on/off transitions; untrusted script cannot reach host origin or storage; network limited to the HTTPS preview policy; app CSP unchanged.

### 4.4 Code Note

- Add `code` to `PageType` and shared validation. Strict versioned schema: `version`, `language`, `source`. Source preserved exactly; language is metadata, never an execution instruction.
- Reuse `CodeEditor`/`useCodeMirror` with line numbers, wrap, indent, preferences. Plain-text fallback for languages without a CodeMirror grammar. The UI must not imply all Shiki languages have an editing grammar.
- Reuse `CODE_LANGUAGES`, `resolveCodeLanguage`, and the one Shiki service for highlighting/read-only preview. No second registry or highlighter.
- Unknown language IDs remain readable/editable as plain text. Code is inert. Short snippets in Markdown stay as fenced blocks.

**Audit 2026-11-30 (measured, not yet fixed):** the Code Note controls (`Language`, `Edit`, `Preview`, `Indent`) are slotted into the shared toolbar's trailing area, but the two `Select`s are 36px tall, so the bar grows from the standard 28px to 58px at 1440×900 and to 123px at 1000×1400, wraps to three rows, starts at `y=-2` (clipped by the tab strip), and the `Indent` label is overlapped by the `Preview` button. This is the owner-flagged "crammed into shared toolbar" defect. The controls are inside the one `[role="toolbar"]` (so the earlier duplicate-toolbar defect stays fixed), but the shell's appearance is not identical to other page types.

**Tests:** exact source round-trip; alias resolution; unknown-language fallback; grammar fallback; preferences; read-only preview; search extraction; no code executes on open/import/preview.

### 4.5 File Note and document viewer

A File Note is a page referencing one stored attachment; it does not duplicate bytes in `pages.content`.

Content shape (final names in shared schema):

```ts
{ version: 1, attachmentUrl: "/api/attachments/<opaque-id>", displayName?: string, detectedFormat: string }
```

The canonical `/api/attachments/<id>` reference keeps existing reference scanning (`src/server/attachments/attachment-references.ts`), history retention, trash/restore, and attachment search working. Attachment IDs are opaque; never use user filenames as paths. File Note creation and attachment write commit together. Replacing a file creates a new attachment row and atomically updates the reference; the old row stays protected while a revision references it. No in-place byte mutation. "Convert to attachment" must name its destination and be version-checked and transactional. Include extracted text in search indexing (`src/server/services/search-extraction.ts:354,357,374` — add a `file` branch), respecting trash visibility. Backup must keep refusing a database caught mid-migration with attachment bytes on disk (AGENTS portable-filesystem rule). Test backup, restore, duplicate, revisions, trash, permanent delete, and purge.

**Viewer — `omni-doc-viewer`:** a real prototype in a disposable folder must confirm: exact manifest/lockfile/source/licences/NOTICE; fully offline with CDN fallback disabled and network blocked; the shipped WebView2/Chrome runtime supports its PDF.js floor; which renderers touch host DOM vs workers vs iframes; narrow `worker-src` only (no global `unsafe-eval`/`wasm-unsafe-eval`); hostile documents, huge compressed files, aborted renders, unmounts; all downstream licences in the portable build. Adoption requires an ADR superseding only the affected ADR-016 choice. If the prototype fails, use a narrower renderer strategy — do not force the package.

**Rendering policy:** use the viewer where it passes and adds value (PDF/Office). Keep Micromark for Markdown file preview and Shiki for code/JSON where practical. Keep RTWiki's sandboxed HTML preview for raw HTML. Adapters are allowed where needed to preserve RTWiki's security and single-source decisions. Audio/video preview only if the local runtime supports the codec; otherwise metadata + download. Legacy `.doc`/`.xls`/`.ppt` preview view-only in a File Note with a no-searchable-text notice (ADR-044). No new large-file ceiling until streaming/memory/cancellation are measured.

**Actions:** download, open externally, upload new revision.

**Tests:** every advertised format; unsupported type; signature mismatch; offline worker; actual WebView2 runtime; CSP headers; no network calls; revision restore; attachment retention; trash/restore/delete; duplicate; backup/restore; no orphan; cancel during parse; memory/size limits.

### 4.6 Render Note

User-authored JSX/React components through linked code notes. Keep it in scope; implement it last, with sensible protection — not an indefinite gate.

- Render Note is a page type whose content references a linked Code Note or source record. JSX is never injected into Markdown/Micromark.
- JSX compilation is a transformation, not a safety boundary. Compile with a chosen transformer (prototype first — §6.2), then run the generated code **inside an isolated iframe** with `sandbox="allow-scripts"` and **never** `allow-same-origin`. Do not mount user components into the host React tree.
- Bundle React and `react/jsx-runtime` locally inside the isolated frame. Strict frame CSP: no network, no host storage, no same-origin, no top navigation, no forms/popups, no parent DOM. Deliver the CSP as a `<meta http-equiv>` inside the `srcdoc` document, following the existing `preview-document.ts` pattern — do not weaken the app-wide CSP. Package the compiler's WASM/worker assets locally; no CDN.
- Small **versioned** `postMessage` bridge with a per-instance random channel, strict `event.source` checks, validation appropriate to a null-origin frame (`event.origin` is `"null"`), message allowlist, payload/rate limits, and timeouts. Start with **no cross-note reads**; page creation only as a user-confirmed, allowlisted operation. No app token, database, filesystem, or arbitrary request function.
- Imported Render Notes are disabled by default; enabling is explicit and visibly marked. Bridge permission is revocable.
- Watchdog and destruction path for navigation, unmount, timeout, and runaway execution. An iframe is not a hard CPU/memory sandbox — test termination and do not overstate isolation.
- Reuse the HTML editor's manual Refresh pattern. Print is a later, separate item.
- A short ADR supersedes only the changed scope of ADR-007 (sandbox design, bridge permissions, defaults, CSP, compiler choice, offline runtime, residual risks). Write it as part of the phase — documentation, not a blocking pre-phase.

**Audit 2026-11-30 — requirement R-B supersedes the workflow above.** The owner-flagged screen was measured: the Render Note workspace has **no toolbar at all** (the shared row is a 40px empty skeleton with three grey pills that never resolve), while `Run as` (React component / Script), `Refresh preview`, the `RENDERING OFF` badge and the inline JSX editor live in the page body. Creating a Render Note also auto-creates a companion Code Note, so the tree shows two pages (`Doc Render` and `Doc Render (source)`). The agreed replacement is a **real JSX Note page type that stores JSX directly**: no companion Code Note, no link dropdown, no `Run as`, no manual `Refresh`, one `Enable rendering` toggle, and automatic recompilation. See "Visual / UX audit — measured findings", requirement R-B. The sandbox, CSP, bridge and offline rules above remain unchanged.

**Tests:** hostile source cannot read parent DOM/storage/cookies; network blocked; no DB/FS/token access; spoofed messages rejected; oversized/rate-limited messages; disabled by default; bridge permissions; confirmed page creation; unmount/timeout/infinite-loop recovery; offline runtime; React 19 automatic runtime; no host React execution; compiled Windows app.

### 4.7 Markdown visual polish

Keep Micromark + GFM + math + directives + columns + Mermaid + Shiki. No new parser, stylesheet framework, or highlighter.

- Fix heading anchors against the **actual** DOM emitted by the outline/linking path, not a guessed class. The CSS comment at `markdown-content.css:157` promises hover-only anchors but no rule exists.
- Apply KaTeX refinements (font fallback, line-height, zero text-indent, 1px display-math top-padding) after computed-style comparison in both schemes.
- Improve typography, tables, code-block framing, callout colours, formula spacing, and content width with Mantine tokens.
- First pass is CSS-only. Language labels/copy controls and Mermaid zoom/fit/fullscreen are a later small UI slice (they need JS, focus, and accessibility work).
- `github-markdown-css` stays rejected: hardcoded light colours, wrong root class, no Shiki token styling (already audited in the CSS file itself).

**Tests:** built CSS pipeline; real rendered selectors; computed styles/screenshots in light and dark; responsive width; long code/table overflow; KaTeX display math; anchor hover/focus/keyboard; no regressions; raw HTML inert.

### 4.8 Include Note and related polish

- **Include Note** — keep the linked-page card as a navigation card. Add a distinct read-only Include block that embeds a referenced page using existing page-resolution logic and safe renderers. No second editor or autosave lifecycle. Initially exclude active Render Notes and never execute HTML JS inside an include; File Notes show metadata/preview only if viewer policy permits. Handle missing/deleted targets, cycles, deep nesting, and stale references with a max depth and cycle detection. The source page ID is authoritative; never copy rendered content into the host page. Keep link/revision/duplicate/trash/restore consistent.
- **Active content badge** — Mantine Badge/Menu for HTML pages and later Render Notes; status/control only, sandbox remains the boundary.
- **Content width** — extend `--rtwiki-document-inset` to HTML and verified file preview surfaces; no second spacing system.
- **Type conversion** — explicit versioned endpoint/service, not `pageType` on PATCH. Require expected version, one transaction, preserve ID/title/parent/position/children/links/attachment refs/search/metadata/history. Validate source and target schemas; preserve the original in an attachment or revision on lossy conversion with a warning. Define allowed pairs explicitly. "Convert to HTML page" for File Notes only where safe or explicitly accepted.
- **Render Note refresh** — reuse the manual Refresh pattern after the sandbox is in place. Print deferred.

### 4.9 Note icons and colors

Per-page icons and colors, Trilium-inspired. **Status: proposed — needs owner decisions before implementation.** The earlier plan was audited as NEEDS REVISION; its findings are requirements here, not optional polish.

**Owner decisions required first:**
1. Which surfaces show the icon/color — tree, tabs, status bar (`status-bar.tsx:175,334`), right sidebar (`right-sidebar.tsx:188`), `App.tsx:910`.
2. Storage — new columns on `pages` (and migration), with a single source of truth for allowed values.
3. Revision capture — icon/color changes create revisions; `page_revisions` needs columns, and `RevisionSnapshot` (`page-repository.ts:24-41`), `insertRevisionCore` (`:112-136`), `revisionRowToSnapshot` (`:158-176`), and migration `page_revisions` (`migrations.ts:437-454`) must carry them.
4. Undo/restore — `restoreLivingPageCore` (`page-repository.ts:877-880`) and `restorePageCore` (`:673-796`) currently restore only title/content/page_type; they must restore icon/color or captured revisions are write-only.
5. Trashed-page restore — soft delete keeps the row's icon/color (`page-repository.ts:609`); decide whether revision-backed restore overrides them.
6. Permanent delete — confirm icon/color are purged with the row (`:919`) and revisions (`:905`); no undo path may resurrect them.

**Implementation:** shared schema for allowed icons/colors; extend `Page`, `CreatePageRequest`, `UpdatePageRequest` (`src/shared/contracts/pages.ts:13-47`) and the page Zod schemas; migration adding columns to `pages` and `page_revisions`; repository/service changes for capture and restore; API DTOs and OpenAPI spec; `UI_TEXT` strings; Mantine tokens for colors; UI in the decided surfaces. Include icon/color in list/search payloads, export/import and backup expectations, and every page-type surface (tree, tabs, status bar, right sidebar, breadcrumb, dashboard cards).

**Tests:** set/clear icon and color; optimistic concurrency (409 leaves no revision and no operation row, matching `page-service.ts:403-406,453-456`); revision capture and undo restore; trashed restore; permanent-delete purge; migration test `tests/recovery-migrations.test.ts:116-132` asserts the exact `page_revisions` column set and must be updated; backup-refusal tests `:109,199-216` extended for the new migration.

---

## 5. Package decisions and evidence

### 5.1 `omni-doc-viewer` (file viewer)

**Candidate, not automatic adoption.** MIT wrapper; `NOTICE` lists permissive licences (Apache-2.0/MIT/ISC; `pptx-preview` ISC with a source-redistribution restriction, but only the published npm build is consumed). Eight dependencies in one install: `jszip`, `marked`, `dompurify`, `@e965/xlsx` (Apache-2.0 republish of SheetJS CE 0.20.3), `pdfjs-dist`, `docx-preview`, `pptx-preview`, `emf-converter`. React is an optional peer. `normalizeSource()` only fetches the URL the app passes; `data:`/base64 decode locally; CDN fallback is opt-in and off by default. HTML uses DOMPurify + `sandbox=""` + `referrerpolicy="no-referrer"` + `srcdoc`. Markdown uses `marked` + DOMPurify. `sanitizePptx()` repairs broken `[Content_Types].xml`. `BUILTIN_LOADERS` dynamic-imports each engine. `useViewer` destroys on unmount and aborts in-flight renders. API: `renderDocument`, `createViewer`, `detect`, `normalizeSource`, `registerRenderer`, `setPdfWorkerSrc`, `inspectPptx`; React `<DocViewer>` from `omni-doc-viewer/react`. Sources: URL, `File`, `Blob`, `ArrayBuffer`, `Uint8Array`, `Response`, `{base64}` — attachment bytes fit directly. Legacy `.doc`/`.xls`/`.ppt` are refused at ingest by byte detection (corrected per ADR-038; an earlier version of this line incorrectly claimed `.xls` works via SheetJS). v0.2.0, single maintainer, SLSA provenance, real browser test suite. **Superseded as the File Note viewer by ADR-038** (`@p10node/office-engine@0.21.0`); retained here as the evaluated candidate record.

**Rejected alternatives:** `@docmentis/udoc-viewer` (WASM needs online authorisation; offline needs paid licence); `@lamberl-lee/file-preview` (LGPL-3.0, six optional peers); `anyview` (pre-1.0, six parser peers); `@iamjariwala/react-doc-viewer` and `react-doc-viewer` (Office files go to Microsoft Office Online; local files do not preview).

**Adoption gate:** the §4.5 prototype must pass. Pin exactly if adopted. If it fails, use a narrower renderer strategy. Do not keep a viewer for formats RTWiki already renders through Micromark/Shiki or the HTML sandbox.

### 5.2 JSX transformer

**Prototype first.** Compare official `oxc-transform` WASM/JSX, Sucrase (Trilium precedent), and `oxbox`. `oxbox` was smoke-tested locally: v0.1.0, MIT, zero dependencies, single ESM chunk with embedded WASM, works in browser and Bun, `init(): Promise<void>` required before sync APIs in browsers, `transformSync(filename, source, options)` → `{code, errors, map?, helpersUsed}`, `JsxOptions` with `runtime` (default automatic), `importSource` (default `'react'`), `development`, `pure`, `throwIfNamespace`, `pragma`, `pragmaFrag`. The test transformed a JSX component with React automatic runtime and produced correct `react/jsx-runtime` imports with `errors: []`. Worker pool needs cross-origin isolation (COOP/COEP), which RTWiki does not set — falls back to single-threaded, fine for note-sized JSX.

Confirm exact output, error recovery, source maps, browser/WASM compatibility, offline bundling, Windows compiled-app behaviour, provenance, licence, and transitive graph. Pin the winner exactly. A compiler is not a sandbox — the isolated runtime in §4.6 is what makes it safe. Do not add a global `wasm-unsafe-eval`; test a narrow worker/frame policy first.

### 5.3 Existing dependency cleanup

- **Keep `codemirror`.** `use-codemirror.ts:1-24` imports `@codemirror/autocomplete`, `@codemirror/commands`, `@codemirror/search` directly; those three are not top-level dependencies (`package.json:33-39,57`) but are supplied by the `codemirror` umbrella. Other `@codemirror/*` packages are already direct dependencies. Do not remove the umbrella or change dependency topology as part of this initiative — making the three imports explicit is optional future cleanup, not a feature requirement.
- `react-icons` and `latest` have zero verified imports/invocations. Remove after a final whole-repo scan (including dynamic imports, scripts, config, tooling) in a separate cleanup commit.
- No other new packages by default. Reuse Mantine, CodeMirror, Shiki, Micromark, `officeparser`. No MDX, Preact, second Markdown parser, second highlighter, or alternate import pipeline.

---

## 6. ADR strategy

Do not write one mega ADR. Write the minimum scoped ADRs, each stating exactly what it supersedes and what remains unchanged. Update the ADR index and architecture docs **after** the code is built, keeping "planned" and "built" explicit.

| ADR | Needed | Scope |
|---|---|---|
| Import intent and routing | If behaviour changes beyond ADR-024/026 | `convert`/`attach`/File Note semantics, routing matrix, compatibility, warnings, provenance |
| File Note and viewer | Yes | Storage/reference ownership, replacement/history, viewer adoption, PDF.js/CSP/worker/offline; supersede only affected ADR-016 choice |
| Render Note | Yes | Isolated runtime, compiler, frame, bridge permissions, defaults, CSP, offline, residual risks; supersede only changed ADR-007 scope |
| Include Note | If relation/render semantics extend accepted architecture | Read-only inclusion, cycles/depth, allowed targets, relationship/recovery |
| Note icons/colors | Yes | Storage columns, revision capture/restore, migration, purge policy |
| Page-type registry | Usually no | Local metadata registry; if it becomes a plugin framework, stop and review |
| Search UI and Markdown CSS | No | Existing engine/contracts unchanged; FTS5 remains separate |

ADR-004 clarification: imported HTML is a native HTML page with `jsEnabled: false`; the HTML page is the single authoring surface. No `richHtml` block (never implemented).

---

## 7. Phases

One coordinated initiative, delivered in sensible phases. Shared architecture comes first; high-risk prototypes are separate from normal feature work. Each phase lists deliverables, affected files/systems, dependencies/migrations, compatibility, tests, and completion conditions. Later phases proceed once earlier ones are complete — no indefinite security gates, but Render Note stays last.

### Phase 0 — Prototypes and decisions (no production code)
- Confirm convert/attach/File Note semantics and the routing matrix.
- Prototype the file viewer (§4.5) and JSX transformer (§5.2) in disposable folders.
- Produce a short Render Note iframe proof and scoped ADR drafts.
- Resolve the six owner decisions for note icons/colors (§4.9).
- Record the current test/build baseline and any pre-existing failures.

**Deliverables:** decision notes, prototype results, ADR drafts. **Completion:** owner accepts semantics and dependency choices; no production dependency added yet.

### Phase 1 — Shared architecture
- Add the page-type metadata registry (§3.1); refactor the **client** dispatch sites to consume it where a lookup is clearer, reusing `pageTypeLabel` (`page-type-badge.tsx:24`) and leaving toolbar commands in `capabilities.ts`.
- Add `code`, `file`, `render` to the shared `PageType` union and validation schemas.
- Update the **server** dispatch sites explicitly: `search-extraction.ts:354,357,374`, `page-service.ts:168,178,188,198,228,242,249,326,447,464`, `page-repository.ts:415`.
- Add the explicit conversion endpoint/service foundation.

**Files:** `page-type-registry.ts`, `pages.ts`, shared schemas; client sites `page-workspace.tsx`, `page-preview-text.ts`, `status-bar.tsx`, `wb-adapter.ts`, `page-tree.tsx`, `new-page-dialog.tsx`, `tree-context-menu.tsx`, `App.tsx`, `workspace-session.ts`, `page-card.tsx`, `trash-view.tsx`; server sites `search-extraction.ts`, `page-service.ts`, `page-repository.ts`. **Compatibility:** all four existing page types unchanged. **Tests:** registry exhaustive against `PageType`; existing types render identically; server extraction still works for all four. **Completion:** adding a type is one registry entry plus the enumerated server branches; no behaviour change.

### Phase 2 — Import
- Typed intent, routing registry, preview rename/target choice, warnings, provenance, atomic confirm, cancel cleanup.

**Files:** `import.ts`, `routes/import.ts`, `ingest-file.ts`, preview UI, `App.tsx`. **Compatibility:** old endpoints/clients unchanged. **Tests:** §4.1 matrix. **Completion:** no accepted format loses content; cancel creates nothing; confirm atomic.

### Phase 3 — Search
- Sidebar local title filter using `filterPagesByQuery`; ancestor visibility; full `allPages` preserved; Ctrl+K unchanged.

**Files:** `use-pages-controller.ts`, `pages-controller-utils.ts`, `sidebar.tsx`, `App.tsx`, Dashboard, QuickFinder. **Tests:** §4.2. **Completion:** sidebar typing makes no API call; hierarchy and drag/drop unchanged.

### Phase 4 — Code Note
- Strict schema, CodeMirror editing with fallbacks, Shiki preview, registry wiring.

**Files:** new code note schema/editor, registry entry, create/open/tree/status/history paths. **Tests:** §4.4. **Completion:** exact source round-trip; no execution; existing types unaffected.

### Phase 5 — File Note and viewer
- File Note schema/reference, viewer integration after prototype, download/open/revision, conversion, search indexing.

**Files:** file note schema/editor, viewer component, attachment/service changes, registry entry, CSP/worker assets, NOTICE. **Migrations:** only if the final schema requires one. **Tests:** §4.5. **Completion:** offline and packaged; references survive history/trash/restore/backup; no host-origin execution.

### Phase 6 — HTML UX and active-content badge
- Active-content badge/menu, content inset, import script inertness confirmation. Keep the existing editor and schema.

**Files:** `html-editor.tsx`, badge component, `UI_TEXT`, CSS. **Tests:** §4.3. **Completion:** draft/save unchanged; v1 works; scripts off by default.

### Phase 7 — Include Note and type conversion
- Distinct Include block with cycle/depth guards; explicit versioned conversion endpoint.

**Files:** new include block, conversion service/API, registry entries, link/revision/duplicate/trash paths. **Tests:** §4.8. **Completion:** no recursion loop; no duplicate editor; failed conversion leaves the original untouched.

### Phase 8 — Note icons and colors
- Shared schema, migration for `pages` and `page_revisions`, repository/service capture and restore, UI in decided surfaces, tests.

**Files:** shared schema, new migration, `page-repository.ts`, `page-service.ts`, decided UI surfaces, `UI_TEXT`, tests. **Migrations:** new numbered migration; update `tests/recovery-migrations.test.ts`. **Tests:** §4.9. **Completion:** set/clear, undo restore, trashed restore, purge, concurrency all pass; backup refusal updated.

### Phase 9 — Markdown visual polish
- Heading anchors against real DOM; KaTeX refinements; typography/table/code/callout/formula spacing; both schemes.

**Files:** `markdown-content.css` and siblings. **Tests:** §4.7. **Completion:** built CSS and browser computed styles pass in light/dark; parser unchanged.

### Phase 10 — Render Note (last)
- Isolated iframe runtime, chosen compiler, packaged React runtime, narrow bridge, consent, watchdog, lifecycle cleanup. Short ADR written as part of this phase.

**Files:** render note schema/editor, iframe runtime, bridge, compiler integration, registry entry, CSP for the frame. **Tests:** §4.6. **Completion:** security and offline tests pass in the compiled app; no host React execution; no network/storage/DB access; safe termination. If isolation cannot be achieved, defer this feature without weakening existing security.

### Phase 11 — Final integration and cleanup
- Dead-code/dependency cleanup in separate commits; full verification matrix; independent read-only audit; clear per-phase commits.

---

## 8. Verification matrix

**Data/compatibility:** existing Rich/HTML/Diagram/Markdown pages load and save unchanged; v1 HTML normalizes without rewrite; new types pass create/edit/rename/duplicate/search/trash/restore/delete/revision/backup; conversion version-checked and atomic; file revisions preserve old attachment IDs; attachment retention covers living/trashed/retained/restored; cancelled imports create nothing; multi-file confirm all-or-nothing; old API clients work; note icon/color survives revision restore and is purged on permanent delete.

**Security:** imported HTML scripts never auto-run; HTML JS stays in the opaque sandbox; file preview cannot execute in host origin; viewer does not weaken CSP; Render Note cannot reach host DOM/storage/cookies/DB/FS/token/network; bridge validated; no CDN/telemetry; unsupported files preserved or refused with warnings.

**UX/accessibility:** sidebar filter local and independent of Ctrl+K; ancestors visible; import rename/warnings/cancel/confirm/navigation clear; File Note always has download/open; Code Note labels language without implying execution; badge explains opt-in; Include Note visibly read-only and handles cycles/deep/missing; note icon/color visible in decided surfaces; keyboard/focus/labels/screen-reader work.

**Build/runtime — exact commands from `package.json`:** `bun run format:check`, `bun run lint`, `bun run typecheck`, `bun test`, `bun scripts/verify-docs.ts`, `bun run build` (web + server), compiled OpenAPI check, compiled E2E, browser tests; Windows compiled executable and actual WebView2 runtime; worker assets offline; bundle/chunk cost measured; preview memory/uncompressed size/cancellation/cleanup measured; no unbounded preview data or orphan attachments; Playwright against the built app. Report every command run and not run; do not claim green when browser, compiled, offline, or security checks remain outstanding (AGENTS §10/§14).

**Dependency hygiene:** `bun install --frozen-lockfile` succeeds; new deps exact-pinned with licence/NOTICE/role; no unplanned lockfile upgrades; compiled exe includes every worker/wasm/font asset; no dependency kept only because it is transitively present.

---

## 9. Dead-code and duplicate-definition cleanup (verified audit)

Use as a candidate list, not blanket permission. Keep cleanup separate from feature commits.

**Protect:** `filterPagesByQuery` (test-only today, becomes live in Phase 3 search); `isUnknownBlockPreserved` (documents an unfinished requirement); any helper enforcing a compatibility/security contract; `codemirror` until the three missing direct `@codemirror/*` packages are declared and verified.

**Confirmed dead exports (zero `src/` importers):**
`ImportRequestSchema`/`ImportRequest` (`import.ts:80,88`); `AUTOSAVE_DEBOUNCE_MS` (`document.ts:6`); `MARKDOWN_IMPORT_MAX_CHARS` (`policy.ts:156`); `ImportPreviewPageSchema`, `ImportPreviewPage`, `ImportPreviewSchema`, `ImportPreview`, `ConfirmImport` (`import.ts:97,106,109,114,128`; `ConfirmImportSchema:123` is live); `HealthResponseSchema`, `HealthResponseInput` (`schemas/health.ts:3,13`); `HealthResponse` (`contracts/health.ts:3`; `HealthStatus:1` used internally); `PageListResponse` (`pages.ts:49`); `isPreservedUnknownBlockContent` (`rich-content.ts:42`); `clearRecentPages` (`recent-pages.ts:54`); `OVERLAY_OWNER_ATTR` (`config/index.ts:203`); `STATUS_TEXT` (`config/index.ts:999`); `DOCUMENT_SIZE_WARNING_MESSAGE` (`attachment-routes.ts:47`); `ExistingInstanceResult` (`bootstrap.ts:75`); `PageLinkRef`, `replaceOutgoingLinks`, `deleteOutgoingLinks` (`page-repository.ts:1232,1258,1270`; only `replaceOutgoingLinksCore:1243` used); `PageMoveInput`, `MoveReconciliationResponse` (`page-move.ts:17,19`); `BatchCreatePagesInput` (`schemas/pages.ts:60`); `VisualPageContentSchema`, `VisualPageContent`, `serializeVisualPageContent` (`visual-page-content.ts:100,103,113`, deprecated); `setSpellCheck`, `addPersonalWord`, `removePersonalWord` (`editor-preferences.ts:108,122,136`); `activationIsAlreadyOpen`, `removeFromTabs` (`tabs-model.ts:42,78`); `ScheduleColor`, `SHELL_LOG_FILENAME`, `SHELL_LOG_MAX_BYTES`, `SHELL_LOG_MAX_ROTATED_FILES`, `SETTINGS_KEY_WINDOW_GEOMETRY` (`constants/index.ts:261,309,310,311,329`); `findOverlappingEntryIds` (`calendar.ts:143`); `DebugEvent`, `DebugEventBatch` (`debug-events.ts:159,173`; `DebugEventBatchSchema:166` live); `ImportSource` (`import.ts:69`); `CreatePresetInput`, `UpdatePresetInput`, `ApplyPresetInput` (`schedule.ts:136,143,153`); `CanonicalCodeLanguage` (`code-registry.ts:46`); `ensureCodeThemeStyles` (`shiki-service.ts:270`); `resetSchedulerPreferences` (`scheduler-preferences.ts:79`); `InteractionName`, `ComponentFamily` (`component-roles.ts:229,291`); `ThemeDefinition` (`theme-definition.ts:59`; schema/parser at `:35,175` live).

**Test-only exports:** `isUnknownBlockPreserved` (`document.ts:283`); `UNSUPPORTED_IMPORT_FORMATS`, `MARKDOWN_IMPORT_ACCEPT_ATTRIBUTE` (`policy.ts:76,119`); all four helpers in `pages-controller-utils.ts:9,23,32,39`.

**Orphaned files:** `src/shared/contracts/errors.ts` (all four classes dead); `src/shared/contracts/health.ts`; `src/shared/schemas/health.ts`; `src/web/hooks/pages-controller-utils.ts` (test-only).

**Duplicate definitions to single-source:** autosave debounce (`constants/index.ts:116` vs hardcoded `2000` at `autosave-controller.ts:60`); loopback host (`DEFAULT_HOST:9` vs literals in `bootstrap.ts:150,160,597`, `server/index.ts:70,80`, `launcher.ts:13`, `server-settings-api.ts:119,162`); default port (`DEFAULT_PORT:10` vs `8080` at `server/index.ts:70,80`); `mid-migration-attachments` (`constants/index.ts:426` vs `backup-api.ts:11`, `backup-service.ts:53,225,227`, `backup-panel.tsx:44`); shell log settings (TS `constants/index.ts:309-311` vs Rust `main.rs:79-81` — Rust is owner); `STATUS_TEXT` vs `UI_TEXT`; `100_000` in four files (`constants/index.ts:59`, `visual-page-content.ts:59`, `search-extraction.ts:25`, `document-detect.ts:88` — inspect semantics before merging); `'Untitled'` (`wiki-link.tsx:43` vs `DEFAULT_IMPORTED_PAGE_TITLE:69`); `'rtwiki.log'` (`fatal.ts:65`, `config/index.ts:395`, `logging/index.ts:34` vs `LOG_FILENAME:8`); redundant aliases (`policy.ts:156,159`).

**Unused dependencies:** `react-icons` (`package.json:83`), `latest` (`package.json:64`) — remove after final scan. `codemirror` (`package.json:57`) — **do not remove**; load-bearing for `@codemirror/*` imports.

**Known debt verified:** `@blocknote/diagram-block` and Drizzle never adopted (docs-only); `richHtml` never implemented; block registry is a hand-maintained six-spec list; DOMPurify only at `markdown-render.ts:1` with `sanitize()` at `:266` (AGENTS.md cites `:136`, stale); Mermaid strict mode at `mermaid-render.ts:95,113` (AGENTS.md cites `:80,90`, stale); recursive unknown-block containment at `document.ts:115-117,134,231-232,257`; no `TODO`/`FIXME`/`HACK`/`XXX` in `src/`.

**Removal rules:** only delete what the audit proves has zero importers/callers in `src/` and whose tests are removed or updated; resolve the three conflicts above first; do not remove `codemirror`; do not change an accepted ADR silently; no speculative deletion of private/internal helpers.

---

## 10. Execution rules

1. Re-read `AGENTS.md`, branch status, working tree, affected ADRs, this plan, and the exact scope before editing.
2. Report any conflict between this plan, accepted ADRs, code, or owner decisions before implementing. Do not silently choose a side.
3. Work phase by phase; do not blend unrelated cleanup into feature commits.
4. Do not change accepted ADRs in place; add a superseding ADR before an accepted-architecture/security change.
5. Do not add `omni-doc-viewer`, a JSX transformer, or any package before its prototype passes and the owner accepts the resulting decision.
6. Do not change the app-wide CSP to make a viewer/compiler work; use a narrow scoped policy and prove it in the compiled app.
7. Never run user-authored JSX/JS in the host React tree.
8. Preserve user changes, including untracked files. Never `git add -A` blindly; stage explicit paths and inspect commits.
9. Run targeted tests after each change, then the full matrix per phase. Report tests not run honestly.
10. Commit locally only; never push or merge without explicit authorization.
11. Finish each phase with a concise report: files, behaviour, compatibility, tests, residual risks, commit hash, and anything unverified.
12. Do not claim "all fixed" or "all green" when browser, compiled, offline, or security tests remain outstanding.
13. The owner is not expected to make low-level implementation decisions. Make reasonable technical choices within this plan and explain only decisions that materially affect the product or require a trade-off.

---

## 11. Scope limits

No auth, cloud sync, LAN, AI chat, `.rtwiki.zip`, second database, second ingest pipeline, or unrelated cleanup. No MDX in Markdown — JSX lives only in Render Notes. No CDN fallback — the app must work offline. Only packages justified by a passing prototype may be added.

---

## 12. Recommendation

Proceed with the full initiative. Start with Phase 0 prototypes and the shared architecture, then deliver the non-executable foundations (import, search, Code Note, HTML UX, File Note, Include Note/conversion, note icons/colors, Markdown polish), and finish with Render Note in its isolated runtime. This delivers every requested feature without unnecessary security gating, duplicate architecture, or enterprise-style overhead, while protecting RTWiki's data model, offline behaviour, editor architecture, and sensible isolation for user-authored code.

---

## Appendix A — Feature-preservation checklist

This plan preserves every original requirement. Nothing is removed or indefinitely postponed.

| Original requirement | Covered in |
|---|---|
| Import: `convert`/`attach` intent, live `ImportFieldsSchema`, one routing table, HTML→HTML page, MD/TXT/CSV→note, binary→attachment, no provenance for attach, old imports compatible, refresh tree, warnings, optional rename | §4.1, Phase 2 |
| Search: sidebar title-only local tree filter, Ctrl+K global content/recent, unfiltered `allPages`, `filterPagesByQuery`, App/Dashboard/QuickFinder/refresh wiring, LIKE retained, FTS5 deferred | §4.2, Phase 3 |
| HTML: one editor, inline style/script kept, v2 shape, no virtual tree rows, JS off by default + toggle, sandbox/CSP unchanged, no new editor package | §4.3, Phase 6 — **audit:** "no virtual tree rows" holds; dense 16-dead-control toolbar, off-screen controls at 1000px and inverted status crumb are open (F1/F3/F8) |
| Code Note: CodeMirror + Shiki, one language registry, word wrap, line numbers, indent, read-only preview, snippets stay in Markdown, code inert on open | §4.4, Phase 4 — **audit:** duplicate toolbar stays fixed, but the shared shell grows to 58px/123px and clips controls (F1) |
| File Note: PDF/DOCX/XLSX/PPTX/images/MD/CSV/text/code/JSON/HTML/video/audio, `omni-doc-viewer`, local bytes, no second pipeline, no adapters by default, HTML authoring vs read-only preview distinct, Download/Open externally/Upload revision, attachments reused, legacy `.doc`/`.xls`/`.ppt` view-only (ADR-044), large-file limits deferred | §4.5, §5.1, Phase 5 |
| Render Note: JSX/JS via linked code note, `oxbox` with Sucrase fallback, React 19 in isolated iframe, small `api`, active-content control, Refresh, print deferred | §4.6, §5.2, Phase 10 — **superseded by R-B:** real JSX Note storing JSX directly; no companion Code Note, no link dropdown, no `Run as`, no manual Refresh, one Enable-rendering toggle, auto-recompile. Sandbox/CSP/bridge unchanged. |
| Markdown: typography, headings/anchors, code blocks, tables, formulas/KaTeX, callouts, columns, Mermaid, both schemes, CSS-only first pass | §4.7, Phase 9 |
| Include Note: distinct read-only block, cycles/depth, missing targets, no second editor, link/revision/duplicate/trash consistent | §4.8, Phase 7 |
| Note icons/colors: per-page icon/color, storage, revision capture/restore, UI surfaces, purge policy | §4.9, Phase 8 |
| Page-type architecture: one small metadata registry, full client+server dispatch inventory, capability model untouched | §3, Phase 1 |
| **R-A (new):** one consistent toolbar shell, identical appearance on every page type; controls slotted in vary, the shell does not | "Visual / UX audit — measured findings", R-A |
| **R-B (new):** real JSX Note page type storing JSX directly; no companion Code Note, no link dropdown, no `Run as`, no manual Refresh, one Enable-rendering toggle, auto-recompile | "Visual / UX audit — measured findings", R-B |

---

## Visual / UX audit — measured findings

**Date:** 2026-11-30 · **Branch:** `feature/external-ai-integration` · **HEAD:** `2bab5cb` · **Mode:** read-only audit; no production source, spec, or ADR was changed and nothing was committed, pushed or merged.

**Completion status (2026-11-30, after owner approval of all 18):** All 18 findings (F1–F18) are FIXED and verified with before/after screenshots at both viewports. R-A (one consistent 40px toolbar shell on every page type) and R-B (real JSX Note storing JSX directly, ADR-031) are implemented. Four regressions introduced by the UX work (`unified-toolbar` ×2, `html-editor` ×2) were fixed. Final verification: full browser suite **699 passed / 0 failed (44.7m)**; `bun test` **2402 pass / 0 fail** (16617 assertions, 166 files); typecheck, verify-docs (90 files / 678 links / 95 checks / 0 failures / 0 warnings), format:check, lint (0 errors / 70 warnings), and build all PASS. Nothing was committed, pushed, or merged.

**Method.** A temporary Playwright harness (`tests/browser/visual-ux-audit.pwspec.ts`, plus two short probe specs) drove the real UI in headless Chromium through the repo's own `playwright.config.ts` / `scripts/serve-browser-tests.ts` against a throwaway database (`PLAYWRIGHT_PORT` 8123–8132). Every surface was captured at **1440×900** and **1000×1400** with a viewport screenshot, and exact DOM evidence was recorded (toolbar/row bounding boxes, computed styles, control `data-testid`/`aria-label`/`title`/disabled state, `scrollWidth` vs `clientWidth`, off-screen control rects, badge text and `text-transform`, iframe sandbox, status-bar text). The harness is deleted after the audit; the screenshots and `evidence-*.json` remain under `test-results/audit-ux/` (gitignored).

**Coverage: 43 distinct screens × 2 viewports = 86 screenshots**, plus 2 real-fullscreen screenshots = **88 PNGs**. All 43 screens were captured; no screen was skipped. The three surfaces the owner flagged (Render Note, Code Note, HTML page) are confirmed and documented below as F1/F4/F7.

### Screen inventory (exact screenshot paths)

Paths are relative to the repository root; `--1440x900.png` and `--1000x1400.png` are appended to the stem shown in the first column.

| # | Screen / surface | Screenshot stem (`test-results/audit-ux/…`) | Shared toolbar shell observed |
|---:|---|---|---|
| 1 | Dashboard — empty | `00-dashboard-empty` | none (no page open) |
| 2 | Dashboard — with cards | `01-dashboard` | none |
| 3 | Sidebar / page tree | `02-sidebar-tree` | none |
| 4 | Sidebar — title filter active | `03-sidebar-filter` | none |
| 5 | Tab strip + status bar | `04-tabs-statusbar` | Rich 28px row |
| 6 | Rich Note workspace | `05-rich-note` | 1080×28 @1440 / 640×28 @1000 |
| 7 | HTML page — rendered preview | `06-html-preview` | `source-toolbar` 1080×28 / 640×28 |
| 8 | HTML page — HTML source | `07-html-source-html` | `source-toolbar` 1080×28 / 640×28 |
| 9 | HTML page — CSS source | `07-html-source-css` | `source-toolbar` 1080×28 / 640×28 |
| 10 | HTML page — JavaScript source | `07-html-source-js` | `source-toolbar` 1080×28 / 640×60 |
| 11 | HTML source — real fullscreen (F11 in editor) | `08-html-fullscreen-real` | one icon-only strip, no shell |
| 12 | Diagram workspace | `09-diagram` | separate `template-bar` 958×32 + second toolbar |
| 13 | Diagram fullscreen | `10-diagram-fullscreen` | no shell; 3 tiny icons |
| 14 | Markdown — preview | `11-markdown-preview` | 1080×28 / 640×28, overflowing |
| 15 | Markdown — edit | `12-markdown-edit` | 1080×28 / 640×28, overflowing |
| 16 | Code Note — edit | `13-code-edit` | 1080×**58** / 640×**123** |
| 17 | Code Note — preview | `14-code-preview` | 1080×58 / 640×123 |
| 18 | File Note | `15-file-note` | **no toolbar row at all** |
| 19 | Render Note | `16-render-note` | **empty 40px skeleton row** |
| 20–27 | Settings — Appearance / Layout / Editor / Scheduler / Desktop app / Backup / External AI / Debug Logs | `17-settings-appearance`, `17-settings-layout`, `17-settings-editor`, `17-settings-scheduler`, `17-settings-desktop-app`, `17-settings-backup`, `17-settings-external-ai`, `17-settings-debug-logs` | none (settings pane) |
| 28 | Trash — Pages | `18-trash-pages` | none |
| 29 | Trash — Attachments | `19-trash-attachments` | none |
| 30 | Page history panel | `20-history-panel` | Rich 28px row behind drawer |
| 31 | Quick Finder — empty | `21-quick-finder-empty` | none / Rich row behind modal |
| 32 | Quick Finder — results | `22-quick-finder-results` | Rich row behind modal |
| 33 | New Page dialog | `23-new-page-dialog` | Rich row behind modal |
| 34 | Tree context menu | `24-tree-context-menu` | Rich row behind menu |
| 35 | Editor actions menu | `25-editor-actions-menu` | Rich row behind menu |
| 36 | Note identity picker | `26-identity-picker` | Rich row behind popover |
| 37 | Include picker | `27-include-picker` | Rich row behind picker |
| 38 | Delete confirmation | `28-delete-confirm` | Rich row behind modal |
| 39 | Shortcut help | `29-shortcut-help` | Rich row behind modal |
| 40 | Calendar | `30-calendar` | none |
| 41 | Favorites | `31-favorites` | Rich row (view did not change) |
| 42 | Import preview modal | `32-import-preview` | Rich row behind modal |
| 43 | Toolbar overflow panel | `33-toolbar-overflow` | Rich row + overflow popover |

### Findings

Severity: **high** = broken/unreachable control or wrong user-visible content; **medium** = inconsistent shell or degraded usability; **low** = polish.

| ID | Screen(s) | Viewport | Sev. | Description | DOM evidence | Suggested fix direction (NOT implemented) |
|---|---|---|---|---|---|---|
| **F1 — FIXED 2026-11-30** | Code Note edit + preview | both | **high** | The shared toolbar does not keep its shell: it grows to 58px at 1440 and 123px at 1000, wraps to three rows, starts at `y=-2` (clipped by the tab strip), and the `Indent` label is overlapped by the `Preview` button. `Language`/`Indent` are 36px `Select`s inside a 28px bar. | `[role=toolbar]` rect `1080×58` @1440 (`height:57.6875px`), `640×123` @1000 (`y=-2`); `code-note-language` and `code-note-indent` rects `195×36`; `code-note-edit-button` `55×22`, `code-note-preview-button` `76×22`; `insideToolbar: true` for all four. Screenshots `13-code-edit--1440x900.png`, `13-code-edit--1000x1400.png`. | Keep the bar at one fixed height; move view/state controls into compact icon-or-short-label slots, or give the shell a single taller height used by *every* page type. Never let trailing controls wrap above the tab strip. |
| **F2 — FIXED 2026-11-30** | Markdown preview + edit | both | **high** | The Edit/Preview switch is pushed outside the toolbar and off-screen: at 1440 the buttons sit at x=1407 and x=1509 (viewport ends at 1440); at 1000 at x=973 and x=1075. The bar's content is wider than the bar. | `[role=toolbar]` `scrollWidth 1237 > clientWidth 1080` @1440, `803 > 640` @1000; `markdown-edit-button` rect `x=1407,w=94`, `markdown-preview-button` `x=1509,w=76` (off-screen). Screenshots `11-markdown-preview--1440x900.png`, `12-markdown-edit--1000x1400.png`. | Put the view switch inside the shell's measured overflow/right slot, not as an unmeasured trailing child; assert no control rect exceeds the bar/viewport at both widths. |
| **F3 — FIXED 2026-11-30** | HTML source (HTML/CSS/JS) | 1000×1400 | **high** | The source toolbar overflows and its trailing controls are off-screen: `return-to-preview` at x=981 and `active-content-badge` at x=1011 (JS view x=1148) in a 1000px viewport. The JS `Enable JavaScript in preview` switch is not visible. | `source-toolbar` `scrollWidth 681 > clientWidth 640` (HTML/CSS), `818 > 640` (JS); off-screen `return-to-preview` and `active-content-badge` rects. Screenshots `07-html-source-html--1000x1400.png`, `07-html-source-css--1000x1400.png`, `07-html-source-js--1000x1400.png`. | Same as F2: measure trailing slots; collapse the JS gate and badge into the overflow at narrow widths instead of letting them paint outside the bar. |
| **F4 — FIXED 2026-11-30** | Render Note | both | **high** | The shared toolbar row was an **empty slab**: three grey skeleton pills that never resolve, 40px tall, with no real controls. All page controls (`Run as`, `Refresh preview`, `RENDERING OFF`) lived in the body instead. Creating the page also auto-created a companion Code Note (`Doc Render (source)`), so the tree showed two pages for one note. | `toolbarRows`: `rich-toolbar-row 1104×40 childCount=1 text=""`; `toolbars=[]`; `specific.modeText=""`, `refreshText="Refresh preview"`, `badgeText="Rendering off"`, `editorPresent=true`. Screenshots `16-render-note--1440x900.png`, `16-render-note--1000x1400.png`. | **R-B implemented (ADR-031):** the JSX is stored directly on the page; no companion, no link dropdown, no `Run as`, no manual Refresh. One `Enable rendering` toggle is published into the shared shell; edits recompile automatically (debounced). |
| **F5 — FIXED 2026-11-30** | Dashboard (with cards) | both | **high** | Every page card showed stale development text: "Editor coming in Phase 3 — title and page actions are active now." | `bodyText` contained the sentence on both viewports; source `src/web/features/dashboard/page-card.tsx:84` rendered `UI_TEXT.editorPlaceholderContent`, defined `src/web/config/index.ts:387`. Screenshots `01-dashboard--1440x900.png`, `01-dashboard--1000x1400.png`. | Cards now render the registry's `extractPlainText` snippet via `pagePreviewText`; the only fallback is a neutral "No content yet" for genuinely empty pages. The stale constant was removed. |
| **F6 — FIXED 2026-11-30** | Favorites | both | **high** | The Favorites rail button highlighted (`aria-pressed=true`) but the main surface did not change — the previous Rich Note stayed on screen. There was no Favorites render branch in `App.tsx`. | Screenshot `31-favorites--1440x900.png` showed the Rich Note workspace with a "Favorites" tooltip; `App.tsx` rendered only settings/calendar/trash/selectedPage/dashboard (`:1190-1255`) although `favoritesOpen` was set at `:383`. | **Minimal correct option chosen:** removed the rail button and its dead state/handlers. No favorites flag exists in the data model (a real view needs a DB migration), so leaving a button that does nothing was not acceptable. |
| **F7 — FIXED 2026-11-30** | HTML preview | both | **high** | The preview toolbar was a dense unlabeled icon row: 21 controls, **16 disabled** IDE commands, each with the reason "open HTML, CSS or JavaScript to use this". This was the owner-flagged "dense unlabeled icon row + JAVASCRIPT OFF badge". | `[role=toolbar][data-testid=source-toolbar]` 21 controls, 16 with `disabled=true` and `title="… -- open HTML, CSS or JavaScript to use this"`; badge text `JavaScript off`, `text-transform: uppercase`. Screenshots `06-html-preview--1440x900.png`, `06-html-preview--1000x1400.png`. | The preview capability record now declares only navigation + Refresh; the shell drops the rest. Every remaining icon control keeps its tooltip label. The active-content badge is sentence case (`text-transform: none`). Full IDE set unchanged on source views. |
| **F8 — FIXED 2026-11-30** | HTML source views | both | **medium** | Status-bar breadcrumb order is inverted: `HTML › Doc HTML` (field before page) instead of `Doc HTML › HTML`. | `bodyText` ends `HTML Page HTML › Doc HTML … Saved` (and `CSS › Doc HTML`, `JavaScript › Doc HTML`); `App.tsx:1012-1015` appends the field crumb after `breadcrumbTrail`. Screenshots `07-html-source-html--1440x900.png` etc. | The field is now a `trailingCrumb` on `StatusBar`, rendered after the page title: `Doc HTML › HTML`. Measured after: `HTML PageUX HTML … ›HTML … Saved`. |
| **F9 — FIXED 2026-11-30** | All page workspaces | both | **medium** | The "one shell" requirement is not met: Rich/HTML/Markdown 28px, Code 58/123px, Diagram a separate 32px `template-bar` plus a second toolbar at `y=353`, Render an empty 40px skeleton, File no row at all. | Inventory column above; `09-diagram--1440x900.png` shows `template-bar@470,44 958×32` and a second `[role=toolbar]@352,353 108×22`; `15-file-note--1440x900.png` has `toolbars=none, rows=none`. | R-A met: Diagram's creation controls are slotted into `DocumentToolbar` (`diagram-toolbar`, 1080×40 / 640×40); File Note publishes its actions into the same shell (1080×40 / 640×40). The remaining 108×22 `[role=toolbar]` is a per-block size-preset control inside a diagram card, not a page shell. |
| **F10 — FIXED 2026-11-30** | Diagram workspace | both | **medium** | The template bar is a dense row of ~21 coloured, unlabeled icons; no text labels, no grouping, and it is a different `[role=toolbar]` from the shared bar. | `template-bar` rect `958×32` @1440 / `518×32` @1000, `n=0` labelled controls; screenshot `09-diagram--1440x900.png`. | The bar is embedded in the shared shell (`embedded` drops its own `role`/name), keeps every `aria-label`, tooltip, family colour, family separator and its own measured overflow, and sits in the one 40px bar. |
| **F11 — FIXED 2026-11-30** | Diagram fullscreen | both | **medium** | Fullscreen drops the entire shell: no page title, no status bar, no toolbar — only the diagram card and three tiny icons at top-right. | Screenshot `10-diagram-fullscreen--1440x900.png`; DOM shows only the card toolbar at `y=249`. | The overlay now renders a title/status strip plus the same `DiagramToolbar` shell; measured `diagram-toolbar` `1408×40 @ y=56` with the host row stood down, so one page toolbar remains. |
| **F12 — FIXED 2026-11-30** | HTML source fullscreen | both | **medium** | Real fullscreen (F11 with editor focus) covers the viewport but drops title and status bar and uses a different icon-only toolbar strip. | `data-fullscreen="true"`, rect `0,0,1440,900` / `0,0,1000,1400`, `toolbars=1`; screenshots `08-html-fullscreen-real--1440x900.png`, `08-html-fullscreen-real--1000x1400.png`. | The overlay keeps a title/status strip above the same `SourceToolbarBridge` shell; measured `source-toolbar` `1408×40 @ y=56` (was `y=16`), one toolbar in the DOM. |
| **F13 — FIXED 2026-11-30** | Toolbar overflow panel | 1000×1400 | **medium** | The overflow panel is a wide horizontal strip of ~14 unlabeled icons that overlaps the page header and the right sidebar. | Screenshot `33-toolbar-overflow--1000x1400.png`; `toolbar-overflow-panel` open with 14 `[data-toolbar-item]` buttons. | Overflowed controls now render as labelled buttons in a bounded (`--rtwiki-panel-max-width`, 360px) scrollable panel anchored `bottom-start` below the bar. Measured panel width `360px` (was content-sized `161px`); all 14 controls carry visible text plus their `aria-label`. |
| **F14 — FIXED 2026-11-30 (verified, no code change)** | New Page dialog | both | **medium** | "Render Note" is offered as a single choice, but creating one silently creates a second companion Code Note; the dialog does not disclose the two-page workflow. | Screenshot `23-new-page-dialog--1440x900.png`; tree in `16-render-note--*.png` shows `Doc Render (source)`. | R-B already removed the companion: `new-page-dialog.tsx` calls `onCreate` once. Verified in the running app — creating "UX Render Dialog" through the real dialog produced exactly **1** page (`pageType: render`, no `(source)` row). |
| **F15 — FIXED 2026-11-30** | All modals/drawer | both | **medium** | Mantine close buttons have no accessible name (`aria-label`/`title`/text all absent) in New Page, Quick Finder, Delete confirm, Shortcut help, Import preview and Page history. | `iconOnly` evidence: `mantine-CloseButton-root` / `mantine-Drawer-close` buttons with `testid:null`, no `aria-label`, no `title` on 7 screens × 2 viewports. | One theme-level `CloseButton` default (`theme-factory.ts`) names every Modal/Drawer close button. Measured after: `ariaLabel: "Close"` on New Page, Quick Finder and Shortcut help (was `null` on all). |
| **F16 — FIXED 2026-11-30** | Trash | both | **low** | The count badge reads "0 pages" on the Attachments tab as well; it does not follow the active tab. | `18-trash-pages--*.png` and `19-trash-attachments--*.png` both show badge text `0 pages`. | The `Tabs` are now controlled by `activeTab`; the badge derives both its count and its noun from that tab. Measured after: Pages `2 pages`, Attachments `1 attachment`. |
| **F17 — FIXED 2026-11-30** | Render Note | both | **low** | The inline JSX editor is an empty white box with only line number `1` — no placeholder, hint, or starter source. | `specific.editorText="91›"` (line-number gutter only); screenshots `16-render-note--*.png`. | A CodeMirror `placeholder` shows a one-line JSX hint in the empty editor. It is a decoration, never document text: measured after `placeholderCount=1` while stored content stays `{"source":"","enabled":false}`. Nothing runs until rendering is enabled. |
| **F18 — FIXED 2026-11-30** | Badges throughout | both | **low** | All badges are uppercased by Mantine (`text-transform: uppercase`): `JAVASCRIPT OFF`, `RENDERING OFF`, `CONVERT TO NOTE`, `MARKDOWN NOTE` — shouty and inconsistent with sentence-case labels. | `badges[].style.textTransform === "uppercase"` on 27 screens. | One theme-level `Badge` default (`theme-factory.ts`, `defaultProps: { tt: 'none' }`) sets sentence case for every badge; explicit `tt="capitalize"` call sites still win. Measured after: 7/7 showcase badges `text-transform: none` (was `uppercase`). |

**Fix verification for F1/F2/F3 (2026-11-30).** The shared shell now gives `[role="toolbar"]` one fixed height (`--rtwiki-toolbar-height`, 40px) on every surface, and the surface-owned trailing controls are measured by `useToolbarOverflow` (`reservedWidth`) so they participate in the same split as the formatting controls. The Code Note's Language/Edit/Preview/Indent group is compact (tooltip labels, no wrap). Measured after the fix at both 1440×900 and 1000×1400: the bar is `1080×40` / `640×40`, starts at `y=40` (the tab strip's bottom edge), and `scrollWidth === clientWidth` on all three surfaces. All four Code Note controls and both Markdown view buttons are on the bar and inside its right edge at both widths; on the HTML source views the back arrow, JS gate and active-content badge are on the bar at 1000px, and the field switcher is reachable through the same overflow menu. Before/after screenshots are under `test-results/audit-ux-fix/` (gitignored). F4–F7 were fixed in the same branch; F8–F18 remain open.

**Fix verification for F4–F7 (2026-11-30).** F4: the Render Note is now a real JSX Note — JSX is stored in `content.source`, creating one page yields one tree row, the body-level `Run as` / `Refresh preview` / `Rendering off` controls are gone, and the one `Enable rendering` toggle is published into the shared 40px toolbar shell; edits recompile after `RENDER_COMPILE_DEBOUNCE_MS` and the isolated frame updates without a click (ADR-031). F5: dashboard cards render `pagePreviewText` (the registry's `extractPlainText`) with a neutral "No content yet" fallback; the stale Phase-3 string and its constant were removed. F6: the Favorites rail button and its dead state/handlers were removed — no favorites flag exists, so a real view would need a DB migration. F7: the HTML preview capability record declares only the field switch and Refresh, so the shell renders no disabled IDE commands; the full IDE set is unchanged on source views, every icon control keeps its tooltip, and the active-content badge is sentence case. Before/after screenshots are under `test-results/audit-ux-fix-f4-f7/` (gitignored).

**Fix verification for F8–F15 (2026-11-30).** A temporary headless Playwright harness (`tests/browser/zz-ux-f8-f15.pwspec.ts`, deleted after the run) drove the real UI at 1440×900 and 1000×1400 against a throwaway database and recorded DOM measurements plus viewport screenshots under `test-results/ux-f8-f15/` (gitignored). Before/after, measured: the HTML source status crumb changed from `HTML › UX HTML …` to `UX HTML … ›HTML …` (F8); the Diagram page changed from two toolbars (`template-bar` 958×32 plus a 108×22 strip) to one `diagram-toolbar` at 1080×40 / 640×40 with the template controls inside it (F9/F10); the File Note changed from zero toolbars to one 1080×40 / 640×40 shell carrying its actions (F9); Diagram and HTML fullscreen moved their one toolbar from `y=16/44` to `y=56` beneath a title/status strip (F11/F12); the overflow panel grew from a content-sized 161px strip to a bounded 360px labelled scrollable panel (F13); creating a Render Note from the dialog produced exactly one page (F14); and every measured Mantine close button changed from `aria-label: null` to `aria-label: "Close"` (F15). Full verification: `bun run typecheck` PASS, `bun test` 2402 pass / 0 fail, `bun scripts/verify-docs.ts` PASS (90 files, 678 links, 95 structural checks, 0 failures), `bun run format:check` PASS, `bun run lint` 0 errors (70 pre-existing warnings), `bun run build:web` PASS.

**Fix verification for F16–F18 (2026-11-30).** A temporary headless Playwright harness (`tests/browser/zz-ux-f16-f18.pwspec.ts`, deleted after the run) drove the real UI at 1440×900 and 1000×1400 against a throwaway database and recorded DOM measurements plus viewport screenshots under `test-results/ux-f16-f18/{before,after}/` (gitignored). Before/after, measured: the Trash header badge on the Attachments tab changed from `2 pages` to `1 attachment` while the Pages tab stayed `2 pages` (F16); the Render Note editor changed from `placeholderCount=0` / empty document to `placeholderCount=1` with the hint `Write JSX here, e.g. export default () => <h1>Hello</h1>`, while the stored content remained `{"version":1,"source":"","mode":"component","enabled":false}` — the hint is a CodeMirror decoration, not seeded executable source (F17); and all 7 theme-showcase badges changed from `text-transform: uppercase` to `none`, with the Trash count badge following suit and the two explicit `tt="capitalize"` type badges unchanged (F18). Full verification: `bun run typecheck` PASS, `bun test` 2402 pass / 0 fail, `bun scripts/verify-docs.ts` PASS, `bun run format:check` PASS, `bun run lint` 0 errors, `bun run build:web` PASS.

**Non-findings (checked, no defect):** "no virtual tree rows" now holds — the HTML tree has one `Doc HTML` row and no HTML/CSS/JS subfile rows; the earlier duplicate Code Note toolbar is gone (exactly one `[role="toolbar"]` with all four code controls inside it); the status-bar subfile crumb *exists* (its order is F8); F11 fullscreen works when focus is in the editor (the first capture missed it because focus was elsewhere); the `·` in "5 words · 22 chars" is a correct U+00B7 (the PowerShell console could not display it); tooltip labels visible in some screenshots are pointer artifacts, not app defects.

### New requirements

**R-A — One consistent toolbar shell.** Every page type renders the *same* toolbar shell with identical height, padding, grouping, divider treatment, overflow behaviour and control sizing. Controls slotted into the shell vary by page type; the shell does not. Concretely: one fixed bar height at every viewport; no control may wrap above the tab strip or paint outside the bar; trailing/view controls participate in the same measured overflow as formatting controls; fullscreen reuses the shell. Acceptance: at 1440×900 and 1000×1400, `[role="toolbar"]` has the same computed height on Rich, HTML, Markdown, Code, Diagram, File and JSX Note, and no `[data-toolbar-item]` rect exceeds the bar or viewport. This supersedes the current per-surface rows (`rich-toolbar-row`, `markdown-toolbar-row`, `code-toolbar-row`, `diagram-toolbar-row`, `source-toolbar`) as *different-looking* shells; their test ids may remain as aliases.

**R-B — Real JSX Note page type.** A JSX Note stores JSX source directly in its own page content. There is no companion Code Note, no link/source dropdown, no `Run as` selector, no manual `Refresh`, and no empty toolbar skeleton. One `Enable rendering` toggle controls execution; source edits recompile automatically (debounced) and the isolated frame updates without a user action. The sandbox, CSP, versioned message bridge, offline compiler and "disabled by default" rules from §4.6/ADR-028 are unchanged. Acceptance: creating one page yields one tree row; typing JSX produces a render without any extra click; the toolbar shell matches R-A; no second page is created.

### Status updates to existing requirements

- **"No virtual tree rows" (§4.3, Appendix A): HOLDS.** Measured: one `Doc HTML` tree row; CSS/JS are editor source views only. The old `Doc Render (source)` row was a real companion Code Note page, not a virtual subfile; R-B removed it, so a JSX Note now yields one tree row.
- **"One toolbar per page" (§4.4 / COMPREHENSIVE_AUDIT G4/D2): PARTLY HOLDS.** The duplicate Code Note toolbar is fixed (one `[role="toolbar"]`), but the shell's *appearance* is not shared (F1/F9). R-A is the remaining requirement.
- **Status-bar subfile crumb: REGRESSION CONFIRMED (F8).** The crumb is present but ordered `field › page`; earlier "fixed" status must be read as "present, order wrong".
- **Render Note workflow (§4.6): SUPERSEDED by R-B and IMPLEMENTED (ADR-031).** The measured 4–5 step workflow (companion Code Note → link → enable → refresh) is replaced by a single JSX Note with one toggle and debounced auto-recompile. Creating one page yields one tree row.
- **Dashboard card previews: MET (F5 fixed).** Cards render the registry's `extractPlainText` snippet; the Phase-3 placeholder string is gone.
- **Favorites rail control: REMOVED (F6 fixed).** No favorites flag exists in the data model, so the non-functional button was removed rather than left highlighting a view that never opened.

### Audit harness disposition

The temporary specs `tests/browser/visual-ux-audit.pwspec.ts`, `tests/browser/visual-ux-debug.pwspec.ts` and `tests/browser/visual-ux-fullscreen.pwspec.ts` are deleted after this report; no product test, source file, spec, or ADR was modified. Screenshots and DOM evidence remain in `test-results/audit-ux/` (gitignored) for the owner's review. No fix, commit, push or merge was performed.

**Documentation verification after the edit:** `bun scripts/verify-docs.ts` → **PASS** — 89 Markdown files scanned, 675 local links checked, 94 structural checks, 0 failures, 0 warnings.
