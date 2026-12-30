# RTWiki — Stage 2 Pre-Modernization Baseline & Consumer Inventory (`WP-2-0`)

**Baseline commit:** `1880824` (code identical to `e9235fe` / `4a5a45b` — zero production edits)  
**Branch:** `feature/rust-backend-migration`  
**Captured:** 2026-12-30  
**Plan reference:** [`docs/RTWiki_Stage2_Implementation_Plan.md`](RTWiki_Stage2_Implementation_Plan.md) §3 (`WP-2-0`)

---

## 1. Environment & Toolchain

| Field | Value |
|---|---|
| OS | Microsoft Windows 11 Pro (`10.0.26300`) |
| CPU | 12th Gen Intel(R) Core(TM) i3-12100 (4C/8T) |
| RAM | 31.6 GB |
| WebView2 Runtime | `159.0.4402.78` |
| Bun | `1.5.0` |
| Rust / Cargo | `rustc 1.100.0 (0ef1bc386 2026-11-09)` / `cargo 1.100.0 (3acc79c0c 2026-11-05)` |
| Release Shell Binary | `src-tauri/target/release/RTWiki.exe` (`32,242,688` bytes) |
| Staged Desktop Package | `67.6 MB` (`607` files under `web/`, `5` theme files) |

---

## 2. Bundle Baseline (`bun scripts/measure-bundle.ts`)

| Category | Files | Raw Bytes | Gzip Bytes |
|---|---:|---:|---:|
| HTML-referenced JS | 42 | 2,057,532 | 648,348 |
| Non-entry JS | 232 | 22,896,818 | 6,934,196 |
| App JS total (non-worker `.js`/`.mjs`) | 274 | 24,954,350 | 7,582,544 |
| Legacy all `assets/*.js` total | 277 | 29,656,540 | 9,181,012 |
| HTML-referenced CSS | 6 | 347,304 | 56,434 |
| Non-entry CSS | 23 | 516,220 | 82,514 |
| CSS total | 29 | 863,524 | 138,948 |
| Worker/WASM total (incl. 202 `pdf-assets/*`) | 208 | 10,797,635 | 5,167,366 |

Individual worker/runtime breakdown:
- `assets/office-engine.worker-*.js`: `1,972,553` B raw / `620,874` B gzip
- `assets/graphviz-worker-*.js`: `1,365,092` B raw / `488,918` B gzip
- `assets/viz-*.js`: `1,364,545` B raw / `488,676` B gzip
- `render-compiler-worker.js`: `1,333,067` B raw / `1,095,048` B gzip
- `assets/pdf.worker.min-*.mjs`: `1,271,915` B raw / `375,954` B gzip
- `diagram-runtime.js`: `121,166` B raw / `44,596` B gzip
- `pdf-assets/*` (`202` files): `3,369,297` B raw / `2,053,300` B gzip

---

## 3. Packaged Windows Desktop Startup & RAM (5 Cold/Warm Pairs)

Executed via `scripts/ci/package-desktop.ps1` + `scripts/ci/windows-smoke-desktop.ps1` against an isolated temp directory outside the repository (`5/5` runs `DESKTOP SMOKE TEST PASSED`, all processes cleaned).

### Summary (Median & Range across 5 Pairs)

| Metric | Cold Median (Range) | Warm Median (Range) |
|---|---|---|
| `time_to_health_ms` | **3,439 ms** (`3,364–3,476 ms`) | **3,021 ms** (`3,020–3,117 ms`) |
| Shell Private WS (`MiB`) | **9.30 MiB** (`9.20–10.51 MiB`) | **9.49 MiB** (`8.54–9.67 MiB`) |
| WebView2 Private WS (`MiB`) | **137.75 MiB** (`137.38–138.88 MiB`) | **137.83 MiB** (`2.83*–142.80 MiB`) |
| Combined Private WS (`MiB`) | **147.05 MiB** (`146.58–149.39 MiB`) | **147.40 MiB** (`11.38*–152.47 MiB`) |

*\*Pair 5 warm sampled while only 2 WebView2 child processes had spawned (`2.83 MiB`), illustrating `windows-smoke-desktop.ps1`'s point-in-time sampling caveat (not a peak measurement).*

### Raw Observations

| Pair | Cold Health (ms) | Cold Shell (MiB) | Cold WebView2 (MiB, procs) | Cold Combined (MiB) | Warm Health (ms) | Warm Shell (MiB) | Warm WebView2 (MiB, procs) | Warm Combined (MiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3,476 | 10.51 | 138.88 (6) | 149.39 | 3,021 | 9.67 | 142.80 (6) | 152.47 |
| 2 | 3,439 | 9.38 | 137.62 (6) | 147.00 | 3,021 | 9.39 | 137.21 (6) | 146.60 |
| 3 | 3,364 | 9.27 | 138.25 (6) | 147.52 | 3,020 | 9.49 | 139.93 (6) | 149.41 |
| 4 | 3,365 | 9.30 | 137.75 (6) | 147.05 | 3,032 | 9.57 | 137.83 (6) | 147.40 |
| 5 | 3,452 | 9.20 | 137.38 (6) | 146.58 | 3,117 | 8.54 | 2.83 (2) | 11.38 |

---

## 4. Non-Comparable / Uninstrumented Metrics (Not Invented)

- **Repository discrepancy:** `tests/browser/perf.pwspec.ts` referenced in the initial amendment does **not** exist in the repository.
- **Uninstrumented metrics (marked non-comparable until instrumented before `WP-2-B` / Stage 5):**
  - `GET /api/pages` list/tree wire bytes and request count on seeded corpora (1k / 5k pages)
  - First-tree render and document-open latency (P50 / P95, ≥20 samples)
  - 1k / 10k / 100k content-search corpus latency and `EXPLAIN QUERY PLAN` comparison for `GET /api/pages/tree` (`src-tauri/tests/sqlite_tuning_bench.rs` exists for Small 100 / Medium 1,000 / Large 5,000 SQLite tiers; release-profile run deferred to CI `release-test` or targeted `WP-2-B` SQL verification)
  - `DbWorker` queue metrics (no queue instrumentation exists yet; Stage 5 scope)

---

## 5. Complete Contract Consumer Inventory (`Page` / `PagesResult` / `.content`)

### 5.1 Summary-Safe Consumers (`PageSummary` — Zero `Page.content` Reads)

- `src/web/services/pages-api.ts`: `listAllPages` (`:127`, to be replaced by `GET /api/pages/tree`), `listPages` (`:161`), `listTrashedPages` (`:412`)
- `src/web/features/sidebar/page-tree.tsx`, `wb-adapter.ts`, `wb-tree-host.ts`, `src/web/layout/sidebar.tsx`
- `src/web/features/finder/quick-finder.tsx` (`:82` `listPages`)
- `src/web/features/pages/new-page-dialog.tsx` (`:94` `listPages({ template: true, limit: 100 })`)
- `src/web/features/trash/trash-view.tsx` (`:112` `listTrashedPages`)
- `src/web/features/workspace/workspace-session.ts`, `src/web/util/recent-pages.ts`, `src/web/hooks/pages-controller-utils.ts`
- `src/web/hooks/use-pages-controller.ts` (list/tree summary array; separates `selectedPage` document)

### 5.2 Document Consumers (Require `PageDocument` with `content`)

- `src/web/features/pages/page-workspace.tsx` (`:465–667`), `editor-header.tsx`, `use-workspace-conflict.ts` (`:70–362`), `src/web/services/pages-conflict.ts`
- `src/web/features/rich-editor/rich-editor.tsx` (`:616`)
- `src/web/features/markdown/markdown-workspace.tsx` (`:656–657`)
- `src/web/features/html-editor/html-editor.tsx`, `code-note-workspace.tsx`, `file-note-workspace.tsx`, `render-note-workspace.tsx`, `mermaid-workspace.tsx`
- `src/web/features/workspace/quick-edit-dialog.tsx`, `status-bar.tsx` (`:110` `pagePlainText(page)` on active document), `workspace-status-bar.tsx`
- `src/web/features/file-note/file-note-api.ts` (`:107` `PageSchema.safeParse`)
- `src/web/services/import-api.ts` (`:66`, `:73` `PageSchema`)

### 5.3 Cutover Surfaces Requiring Explicit `WP-2-B` Adaptation

| Surface | Current Call Site | Dependency | `WP-2-B` Cutover Plan |
|---|---|---|---|
| Dashboard `PageCard` | `src/web/features/dashboard/page-card.tsx:36` | `pagePreviewText(page)` (120 chars) | Read parity-verified `PageSummary.preview` (no `content` load) |
| Rich `LinkedPageBlock` | `src/web/App.tsx:389`, `rich-editor.tsx:600`, `linked-page-block.tsx:168` | `linkablePages[].preview` (120 chars) | Read parity-verified `PageSummary.preview` |
| Markdown `:::include` | `src/web/features/markdown/markdown-workspace.tsx:653` | Sync `linkablePages.find(id)?.content` | Shared TanStack Query `document(id)` fetch (no temp custom cache) |
| Rich `IncludeBlock` | `src/web/features/rich-editor/rich-editor.tsx:612`, `include-resolution.ts:103` | Sync `linkablePages` `content` | Shared TanStack Query `document(id)` fetch |
| `/snippet` completion & slash menu | `snippet-sources.ts` ← `code-note-workspace.tsx:178`, `markdown-workspace.tsx:478`, `slash-menu.tsx:126` | Sync `linkablePages` `content` for `isSnippet === true` | Shared TanStack Query `document(id)` fetch for snippet IDs |
| Markdown Export | `src/web/App.tsx:738–750` (`handleExportPage`) | Sync `controller.pages.find(id)?.content` | Async `queryClient.fetchQuery(pageQueries.document(id))` (or active document) |
| HTML Preview Bridge | `src/web/features/html/preview-document.ts:216` | Exposes `listPages()` to authored HTML | Verify documented contract fields in `WP-2-B` |

### 5.4 Mutation Response Shapes (`src/web/services/pages-api.ts`)

- Full `PageDocument` envelope (`PageEnvelopeSchema`): `createPage` (`:184`), `updatePage` (`:223`), `resolveConflictedUpdate` (`:310`), `duplicatePage` (`:375`), `restorePage` (`:420`).
- Composite envelopes carrying `PageDocument`: `movePage` (`:201`, `MoveReconciliationSchema`), `convertPage` (`:268`, `ConvertPageResultSchema`), `resolveConflictedConvert` (`:345`).
- ID/void responses (no `Page` body): `deletePage` (`:389`), `batchDeletePages` (`:398`), `batchRestorePages` (`:432`), `batchMovePages` (`:448`).

### 5.5 Exhaustive Rust Content-Writing SQL Sites (for Preview Storage Maintenance)

Grep of `INSERT INTO pages|UPDATE pages` across `src-tauri/src/` confirms **exactly 4 production SQL statements** write `content` or `page_type`:
1. `src-tauri/src/features/pages/repo/pages_crud.rs:30` — `create_page_core` (covers `create_page`, `create_pages_batch`, and `import`)
2. `src-tauri/src/features/pages/repo/pages_crud.rs:227` — `update_page_core` (covers `update_page`, `convert_page`, `update_diagram`, and file-note updates)
3. `src-tauri/src/features/pages/repo/pages_crud.rs:336` — `duplicate_page_core` (duplicates source row)
4. `src-tauri/src/features/pages/repo/restore.rs:315` — `restore_page_revision_core` (restores revision snapshot `content` + `page_type`)

*(All other `UPDATE pages` sites — `hierarchy.rs:98,117,181,272`, `pages_crud.rs:332`, `restore.rs:158`, `trash.rs:93` — modify only position/parent/structure_version/identity/deleted_at and never alter `content` or `page_type`.)*

### 5.6 Complete Fixture Inventory (`src-tauri/tests/fixtures/` — 15 Files)

- **12 Bun-era fixtures to retire:**
  - `WP-2-B`: `bun_page_responses.json` (`tests/pages_service/golden.rs:280`), `phase0_pages_openapi.json` (`tests/pages_api/openapi.rs:3`), `phase0_pages_ai_tools.json` (`tests/pages_api/openapi.rs:4`, `tests/diagram_api/manifest.rs:3`).
  - `WP-2-D`: `bun_schema_snapshot.json` (`tests/db_phase2/migrations.rs:176`), `phase0_{attachments,import,schedule,settings}_{openapi,ai_tools}.json` (`8` files across `tests/{attachments,import,schedule,settings}_api/manifest.rs`).
- **3 non-Bun fixtures — KEEP untouched:**
  - `diagnostics-parity.json` (`tests/diagnostics_api/parity.rs:4`), `error-catalog.json`, `parser-corpus-reference.json`.
