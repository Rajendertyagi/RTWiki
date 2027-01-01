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
- **Instrumentation status after `WP-2-B0`:**
  - `GET /api/pages` list/tree wire bytes and request count on seeded 1k / 5k corpora — **captured in §6.3–§6.4** (`src-tauri/tests/stage2_baseline_bench.rs`, `scripts/measure-stage2-baseline.ts`)
  - First-tree render and document-open latency (P50 / P95, 20 document-open samples) — **captured in §6.4**
  - Existing backlink-count query (`count_backlinks_by_target_core`) latency + `EXPLAIN QUERY PLAN` — **captured in §6.3** (proposed `GET /api/pages/tree` SQL will be benchmarked against this baseline in `WP-2-B3`)
  - Still uninstrumented (Stage 5 scope): 10k / 100k content-search corpus latency and `DbWorker` queue metrics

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

---

## 6. `WP-2-B0` Complete Performance Baseline (Pre-`WP-2-B` Production Changes)

**Audited code reference:** `0d73669` / plan `30a55ad` (zero production code changes)  
**Captured:** 2026-12-30  
**Release shell binary:** `src-tauri/target/release/rtwiki.exe` (`32,251,392` bytes, rebuilt at `30a55ad`)  
**Staged desktop package:** `67.6 MB` (`607` files under `web/`, `5` theme files)

### 6.1 Corrected Packaged Desktop Startup & RAM (5 Cold/Warm Pairs — Consistent WebView2 Readiness)

`scripts/ci/windows-smoke-desktop.ps1` was updated so both cold and warm runs wait for the frontend's `app_ready invoked` log line in `logs/rtwiki-shell.log` before sampling `Write-RamMetrics` (while keeping `time_to_health_ms` measured at `/health`). This eliminates the Pair 5 warm point-in-time anomaly from §3 (`5/5` runs `DESKTOP SMOKE TEST PASSED`, all processes cleaned, every cold and warm sample captured with all `6` WebView2 child processes / `7` combined processes).

#### Summary (Median & Range across 5 Pairs)

| Metric | Cold Median (Range) | Warm Median (Range) |
|---|---|---|
| `time_to_health_ms` | **3,250 ms** (`3,233–3,291 ms`) | **3,014 ms** (`3,013–3,023 ms`) |
| Shell Private WS (`MiB`) | **9.28 MiB** (`9.21–9.80 MiB`) | **9.63 MiB** (`9.34–9.78 MiB`) |
| WebView2 Private WS (`MiB`) | **137.46 MiB** (`136.55–138.55 MiB`) | **138.45 MiB** (`136.73–141.94 MiB`) |
| Combined Private WS (`MiB`) | **146.92 MiB** (`145.96–147.77 MiB`) | **148.08 MiB** (`146.37–151.71 MiB`) |

#### Raw Observations

| Pair | Cold Health (ms) | Cold Shell (MiB) | Cold WebView2 (MiB, procs) | Cold Combined (MiB) | Warm Health (ms) | Warm Shell (MiB) | Warm WebView2 (MiB, procs) | Warm Combined (MiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3,291 | 9.80 | 137.46 (6) | 147.25 | 3,023 | 9.34 | 137.50 (6) | 146.84 |
| 2 | 3,269 | 9.27 | 137.43 (6) | 146.71 | 3,014 | 9.43 | 140.17 (6) | 149.59 |
| 3 | 3,250 | 9.28 | 137.64 (6) | 146.92 | 3,013 | 9.78 | 141.94 (6) | 151.71 |
| 4 | 3,233 | 9.21 | 138.55 (6) | 147.77 | 3,013 | 9.64 | 136.73 (6) | 146.37 |
| 5 | 3,236 | 9.41 | 136.55 (6) | 145.96 | 3,020 | 9.63 | 138.45 (6) | 148.08 |

### 6.2 Deterministic 1k / 5k Corpus Specification & Reproducible Commands

Both the Rust backend benchmark (`src-tauri/tests/stage2_baseline_bench.rs`) and the Chromium/Playwright browser harness (`scripts/measure-stage2-baseline.ts`) use the exact same deterministic SQLite seeder (`DbWorker::start` with locked production pragmas: `page_size=8192`, `WAL`, `auto_vacuum=INCREMENTAL`, `synchronous=FULL`, `foreign_keys=ON`):

- **1k corpus:** `1,000` pages (`980` living, `20` trashed), `3,000` `page_links` rows (including links from trashed sources; `2,900` living backlinks), 3-level hierarchy (`20` roots, `180` level-1, `800` level-2), valid Markdown JSON envelopes `{"version":1,"markdown":...}` (~2.1 KiB each), `6,152,192` bytes on disk.
- **5k corpus:** `5,000` pages (`4,880` living, `120` trashed), `15,000` `page_links` rows (`14,400` living backlinks), 3-level hierarchy (`20` roots, `180` level-1, `4,800` level-2), valid Markdown JSON envelopes (~2.1 KiB each), `29,278,208` bytes on disk.

Reproducible commands:

```bash
# Backend SQL, backlink-count, paginated list_pages, and get_page benchmarks (release profile)
cargo test --release --locked --manifest-path src-tauri/Cargo.toml --test stage2_baseline_bench stage2_baseline_benchmarks -- --ignored --exact --nocapture

# Live HTTP/Chromium initial load, wire bytes, first-tree render, and document-open latency
bun scripts/measure-stage2-baseline.ts
```

### 6.3 Backend SQL & Backlink-Count Baseline (`src-tauri/tests/stage2_baseline_bench.rs`)

`EXPLAIN QUERY PLAN` for `count_backlinks_by_target_core` (identical on 1k and 5k):

```text
SEARCH pl USING INDEX idx_page_links_target (target_id=?)
SEARCH p USING INDEX sqlite_autoindex_pages_1 (id=?)
```

| Tier | Benchmark | Samples | Min (ms) | P50 (ms) | P95 (ms) | Max (ms) | Notes |
|---|---|---:|---:|---:|---:|---:|---|
| 1k | `count_backlinks_by_target_core` (200 IDs) | 20 | 1.860 | **1.942** | 2.273 | 2.314 | Single page window |
| 1k | `count_backlinks_by_target_core` (all 980 living IDs) | 20 | 4.493 | **4.848** | 5.713 | 5.886 | 500-ID chunked `IN`, `sum=2,900` |
| 1k | Paginated `service::list_pages(limit=50)` full load | 10 | 167.151 | **172.996** | 211.282 | 211.282 | `20` calls, `2,326,658` B (`2.22 MiB`) JSON |
| 1k | `repo::get_page_core` + JSON serialize | 20 | 0.006 | **0.006** | 0.008 | 0.016 | Avg doc JSON `2,346` B |
| 5k | `count_backlinks_by_target_core` (200 IDs) | 20 | 14.451 | **14.977** | 16.970 | 17.597 | Single page window |
| 5k | `count_backlinks_by_target_core` (all 4,880 living IDs) | 20 | 71.789 | **73.115** | 80.905 | 99.871 | 500-ID chunked `IN`, `sum=14,400` |
| 5k | Paginated `service::list_pages(limit=50)` full load | 10 | 5,169.205 | **5,261.086** | 5,774.598 | 5,774.598 | `98` calls, `11,591,025` B (`11.05 MiB`) JSON |
| 5k | `repo::get_page_core` + JSON serialize | 20 | 0.004 | **0.004** | 0.005 | 0.006 | Avg doc JSON `2,346` B |

### 6.4 Live Browser Initial Load, Wire Payload, First-Tree Render & Document-Open Latency (`scripts/measure-stage2-baseline.ts`)

Measured in headless Chromium (`1440x900`) against staged release `RTWiki.exe --browser --no-open` + `build/web`:

| Tier | `/api/pages` Requests | Total `/api/pages` Wire Bytes | First-Tree Render P50 / P95 (n=5) | Document-Open P50 / P95 (n=20) | Document-Open Min / Max |
|---|---:|---:|---|---|---|
| 1k (`980` living) | **20** | **2,326,658 B** (`2.22 MiB`) | **1,019.08 ms** / **1,274.86 ms** | **100.39 ms** / **119.17 ms** | `83.21 ms` / `166.18 ms` |
| 5k (`4,880` living) | **98** | **11,591,025 B** (`11.05 MiB`) | **7,820.74 ms** / **8,539.85 ms** | **91.26 ms** / **105.67 ms** | `78.37 ms` / `107.02 ms` |

*(Why 20 and 98 requests on initial load: `GET /api/pages` currently serves pages in 50-item windows from `listAllPages`, transferring full document `content` on every row and paying repeated `OFFSET` scans across all 98 sequential requests on 5k. In `WP-2-B3`, `GET /api/pages/tree` will be benchmarked directly against these 1k/5k numbers.)*

#### Raw Browser Observations

- **1k first-tree render (`ms`, 5 fresh contexts):** `1127.16`, `1274.86`, `1019.08`, `1012.27`, `973.11` (all 5 reps: `20` `/api/pages` requests, `2,326,658` wire bytes).
- **1k document-open (`ms`, 20 distinct clicks `page-00000`–`page-00019`):** `119.17`, `102.34`, `100.39`, `91.30`, `104.99`, `89.33`, `97.29`, `166.18`, `105.06`, `84.83`, `103.25`, `116.00`, `95.14`, `101.88`, `98.94`, `88.86`, `96.02`, `83.21`, `94.34`, `106.32`.
- **5k first-tree render (`ms`, 5 fresh contexts):** `8539.85`, `7710.29`, `7820.74`, `7943.62`, `7782.62` (all 5 reps: `98` `/api/pages` requests, `11,591,025` wire bytes).
- **5k document-open (`ms`, 20 distinct clicks `page-00000`–`page-00019`):** `105.67`, `107.02`, `89.73`, `91.26`, `91.69`, `85.56`, `90.28`, `93.96`, `85.93`, `91.50`, `89.97`, `85.29`, `80.84`, `94.92`, `98.07`, `102.54`, `93.48`, `84.30`, `82.06`, `78.37`.

## 7. WP-2-B4 Post-Cutover Benchmark vs. WP-2-B0 Baseline

### 7.1 Backend Release SQL & Wire-Payload Comparison (`stage2_baseline_bench`)

Measured on commit `82b8472` (`cargo test --release --locked --manifest-path src-tauri/Cargo.toml --test stage2_baseline_bench stage2_baseline_benchmarks -- --ignored --exact --nocapture`) against the exact same 1k (`6,152,192` B) and 5k (`29,278,208` B) corpora used in §6.3:

| Tier | Benchmark | WP-2-B0 P50 (ms) | WP-2-B4 P50 (ms) | Delta | WP-2-B0 Wire Bytes | WP-2-B4 Wire Bytes | Wire Delta |
|---|---|---:|---:|---:|---:|---:|---:|
| 1k | `count_backlinks_by_target_core` (200 IDs) | 1.942 | **1.975** | +1.7% | — | — | — |
| 1k | `count_backlinks_by_target_core` (all 980 living IDs) | 4.848 | **5.136** | +5.9% | — | — | — |
| 1k | Paginated `list_pages(limit=50)` full load (20 reqs) | 172.996 | **69.927** | **2.47x faster (-59.6%)** | 2,326,658 B (`2.22 MiB`) | **419,114 B (`0.40 MiB`)** | **-82.0%** |
| 1k | `get_page_core` + JSON serialize (20 pages) | 0.006 | **0.008** | +0.002 ms | 2,346 B avg | **2,479 B avg** | +5.7% |
| 5k | `count_backlinks_by_target_core` (200 IDs) | 14.977 | **14.904** | -0.5% | — | — | — |
| 5k | `count_backlinks_by_target_core` (all 4,880 living IDs) | 73.115 | **74.145** | +1.4% | — | — | — |
| 5k | Paginated `list_pages(limit=50)` full load (98 reqs) | 5,261.086 | **1,601.101** | **3.29x faster (-69.6%)** | 11,591,025 B (`11.05 MiB`) | **2,092,241 B (`2.00 MiB`)** | **-81.9%** |
| 5k | `get_page_core` + JSON serialize (20 pages) | 0.004 | **0.004** | 0.0% | 2,346 B avg | **2,479 B avg** | +5.7% |

*(Raw WP-2-B4 release timings — 1k: backlinks-200 min `1.898` / p50 `1.975` / p95 `2.266` / max `2.425` ms; backlinks-980 min `4.700` / p50 `5.136` / p95 `5.793` / max `6.290` ms, `sum=2900`; list_pages min `63.456` / p50 `69.927` / p95 `77.512` / max `77.512` ms; get_page min `0.008` / p50 `0.008` / p95 `0.011` / max `0.019` ms. 5k: backlinks-200 min `14.239` / p50 `14.904` / p95 `16.147` / max `16.517` ms; backlinks-4880 min `71.339` / p50 `74.145` / p95 `76.995` / max `80.561` ms, `sum=14400`; list_pages min `1581.010` / p50 `1601.101` / p95 `1628.433` / max `1628.433` ms; get_page min `0.004` / p50 `0.004` / p95 `0.005` / max `0.015` ms.)*

### 7.2 Live Browser Initial Load, Wire Payload, First-Tree Render & Document-Open Comparison (`scripts/measure-stage2-baseline.ts`)

Measured in headless Chromium (`1440x900`, `2026-12-31T05:25:53Z`) against fresh release `src-tauri/target/release/rtwiki.exe` (`32,344,576` bytes) + `build/web` (with synchronous `effectiveSelectedPage` resolution and explicit `<Dashboard>` gating) on the exact same 1k and 5k corpora used in §6.4:

| Tier | Metric | WP-2-B0 | WP-2-B4 | Delta |
|---|---|---:|---:|---:|
| 1k (`980` living) | Initial page requests | 20 (`/api/pages`) | **1 (`/api/pages/tree`)** | **-95.0%** (`0` list calls) |
| 1k (`980` living) | Total initial wire bytes | 2,326,658 B (`2.22 MiB`) | **418,677 B (`0.40 MiB`)** | **-82.0%** |
| 1k (`980` living) | First-tree render P50 / P95 (n=5) | 1,019.08 / 1,274.86 ms | **1,037.21 / 1,175.04 ms** | **+1.8% P50 / -7.8% P95** |
| 1k (`980` living) | Document-open P50 / P95 (n=20) | 100.39 / 119.17 ms | **111.19 / 138.66 ms** (`min 89.94 / max 141.58`) | +10.80 ms P50 (on-demand `GET /api/pages/:id`) |
| 5k (`4,880` living) | Initial page requests | 98 (`/api/pages`) | **1 (`/api/pages/tree`)** | **-99.0%** (`0` list calls) |
| 5k (`4,880` living) | Total initial wire bytes | 11,591,025 B (`11.05 MiB`) | **2,089,913 B (`1.99 MiB`)** | **-82.0%** |
| 5k (`4,880` living) | First-tree render P50 / P95 (n=5) | 7,820.74 / 8,539.85 ms | **3,189.73 / 3,229.18 ms** | **2.45x faster (-59.2% P50)** |
| 5k (`4,880` living) | Document-open P50 / P95 (n=20) | 91.26 / 105.67 ms | **117.31 / 159.78 ms** (`min 93.10 / max 173.37`) | +26.05 ms P50 (on-demand `GET /api/pages/:id`; down from `1,340.57 ms` prior to fixing the transient `<Dashboard>` mount) |

#### Raw WP-2-B4 Browser Observations

- **1k first-tree render (`ms`, 5 fresh contexts):** `1166.96`, `984.35`, `1175.04`, `900.40`, `1037.21` (all 5 reps: `0` `/api/pages` list requests, `1` `/api/pages/tree` request, `418,677` wire bytes).
- **1k document-open (`ms`, 20 distinct clicks `page-00000`–`page-00019`):** `124.53`, `132.69`, `103.12`, `127.99`, `92.82`, `100.17`, `138.66`, `110.58`, `141.58`, `111.19`, `97.91`, `127.71`, `107.61`, `89.94`, `103.43`, `120.80`, `128.75`, `100.62`, `114.35`, `96.01`.
- **5k first-tree render (`ms`, 5 fresh contexts):** `3189.73`, `3029.11`, `3086.44`, `3229.18`, `3191.18` (all 5 reps: `0` `/api/pages` list requests, `1` `/api/pages/tree` request, `2,089,913` wire bytes).
- **5k document-open (`ms`, 20 distinct clicks `page-00000`–`page-00019`):** `132.60`, `113.14`, `98.80`, `114.75`, `96.16`, `114.63`, `136.47`, `128.22`, `93.10`, `93.99`, `173.37`, `137.18`, `111.46`, `159.78`, `131.18`, `113.46`, `126.48`, `117.31`, `138.81`, `98.62`.

### 7.3 Packaged Windows Desktop Startup & RAM Comparison (5 Cold/Warm Pairs)

Executed via `scripts/ci/package-desktop.ps1` + `scripts/ci/windows-smoke-desktop.ps1` against an isolated temp directory outside the repository (`5/5` runs `DESKTOP SMOKE TEST PASSED`, release `rtwiki.exe` `32,344,576` bytes):

| Metric | WP-2-B0 Cold Median (§6.1) | WP-2-B4 Cold Median (Range) | WP-2-B0 Warm Median (§6.1) | WP-2-B4 Warm Median (Range) |
|---|---|---|---|---|
| `time_to_health_ms` | 3,250 ms (`3,233–3,291 ms`) | **3,323 ms** (`3,313–3,465 ms`) | 3,014 ms (`3,013–3,023 ms`) | **3,026 ms** (`3,012–3,036 ms`) |
| Shell Private WS (`MiB`) | 9.28 MiB (`9.21–9.80 MiB`) | **9.43 MiB** (`9.39–10.20 MiB`) | 9.63 MiB (`9.34–9.78 MiB`) | **9.41 MiB** (`9.38–9.48 MiB`) |
| WebView2 Private WS (`MiB`) | 137.46 MiB (`136.55–138.55 MiB`) | **138.45 MiB** (`137.91–139.18 MiB`) | 138.45 MiB (`136.73–141.94 MiB`) | **139.41 MiB** (`138.29–143.77 MiB`) |
| Combined Private WS (`MiB`) | 146.92 MiB (`145.96–147.77 MiB`) | **147.88 MiB** (`147.34–149.38 MiB`) | 148.08 MiB (`146.37–151.71 MiB`) | **148.82 MiB** (`147.77–153.18 MiB`) |

#### Raw WP-2-B4 Desktop Smoke Observations

| Pair | Cold Health (ms) | Cold Shell (MiB) | Cold WebView2 (MiB, procs) | Cold Combined (MiB) | Warm Health (ms) | Warm Shell (MiB) | Warm WebView2 (MiB, procs) | Warm Combined (MiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3,365 | 10.20 | 139.18 (6) | 149.38 | 3,013 | 9.41 | 143.77 (6) | 153.18 |
| 2 | 3,313 | 9.49 | 138.21 (6) | 147.70 | 3,012 | 9.48 | 138.29 (6) | 147.77 |
| 3 | 3,465 | 9.42 | 138.45 (6) | 147.88 | 3,036 | 9.41 | 139.41 (6) | 148.82 |
| 4 | 3,323 | 9.39 | 138.90 (6) | 148.29 | 3,034 | 9.48 | 138.63 (6) | 148.12 |
| 5 | 3,321 | 9.43 | 137.91 (6) | 147.34 | 3,026 | 9.38 | 141.13 (6) | 150.51 |

---

## 8. WP-2-C Write-Reduction Benchmarks

Measured via the existing Stage 2 Rust benchmark harness (`src-tauri/tests/stage2_baseline_bench.rs`, test `wp2c_write_reduction_benchmarks`) on a `117,371`-byte Rich document containing internal links (`n = 20` saves per scenario):

```bash
cargo test --manifest-path src-tauri/Cargo.toml --locked --profile release-test --test stage2_baseline_bench wp2c_write_reduction_benchmarks -- --nocapture --include-ignored
```

| Scenario (`n = 20`, `117,371`-byte Rich doc) | Pre-WP-2-C Baseline | Initial WP-2-C (`b8310db`) | Hardened WP-2-C (`b332fe7`) | Final Post-Audit WP-2-C (`release-test`) | Delta vs. Pre-WP-2-C |
|---|---|---|---|---|---|
| Unchanged save (title + large content) | `p50 4.798 ms` / `p95 5.581 ms`, `139` changes (`7.0/save`), `version=21` | `p50 2.086 ms` / `p95 3.150 ms`, `0` changes (`0.0/save`), `version=1` | `p50 2.210 ms` / `p95 4.129 ms`, `0` changes (`0.0/save`), `version=1` | **`p50 2.236 ms` / `p95 3.156 ms`**, **`0` changes (`0.0/save`)**, `version=1` | **2.15x faster P50 (-53.4%), -100% SQLite writes** |
| Metadata-only save (large page) | `p50 2.663 ms` / `p95 3.542 ms`, `100` changes (`5.0/save`), `version=41` | `p50 3.066 ms` / `p95 5.771 ms`, `79` changes (`4.0/save`), `version=21` | `p50 2.554 ms` / `p95 4.087 ms`, `79` changes (`4.0/save`), `version=21` | **`p50 2.442 ms` / `p95 3.186 ms`**, **`79` changes (`4.0/save`)**, `version=21` | **-8.3% P50, -21.0% total changes (`-1.0/save`, skips `search_index` / `page_links` / `page_preview`)** |
| Mixed title + unchanged large content | `p50 4.755 ms` / `p95 7.233 ms`, `140` changes (`7.0/save`), `version=61` | `p50 4.641 ms` / `p95 6.381 ms`, `100` changes (`5.0/save`), `version=41` | `p50 3.815 ms` / `p95 7.465 ms`, `100` changes (`5.0/save`), `version=41` | **`p50 3.269 ms` / `p95 4.298 ms`**, **`100` changes (`5.0/save`)**, `version=41` | **1.45x faster P50 (-31.3%), -28.6% total changes (`-2.0/save`, single search extraction + skips `page_links` / `page_preview`)** |

*(Raw Final Post-Audit `release-test` timings — unchanged save: `min=2.024ms p50=2.236ms p95=3.156ms max=3.259ms | total_changes=0 (0.0/save) version_after=1`; metadata-only save: `min=2.180ms p50=2.442ms p95=3.186ms max=3.225ms | total_changes=79 (4.0/save) version_after=21`; mixed title + unchanged large content: `min=2.697ms p50=3.269ms p95=4.298ms max=12.766ms | total_changes=100 (5.0/save) version_after=41`.)*

---

## 9. WP-2-F Final Stage 2 Measurements (Before vs. After)

Captured on `2027-01-01` against final Stage 2 code commit `0566515` (`feature/rust-backend-migration`, `WP-2-0` through `WP-2-E` complete) under identical Windows release-build conditions as `WP-2-0` (`1880824`) and `WP-2-B0` (`0d73669`). Release shell binary: `src-tauri/target/release/rtwiki.exe` (`32,393,728` bytes); staged portable package: `71,127,650` bytes (`67.83 MiB`) across `607` files (`RTWiki.exe` + `606` files under `web/`, including `383` files in `web/assets/`, `4,031`-byte `web/index.html`, and `5` theme files).

### 9.1 Bundle Size Comparison (`bun scripts/measure-bundle.ts`)

| Bucket | WP-2-0 (`1880824`) Files / Raw / Gzip | WP-2-F (`0566515`) Files / Raw / Gzip | Delta (Raw / Gzip) |
|---|---|---|---|
| HTML-referenced JS | 42 / 2,057,532 B / 648,348 B | **40 / 2,105,838 B / 662,698 B** | +48,306 B / +14,350 B (+2.2% gzip; `@tanstack/react-query@5.109.0`) |
| Non-entry JS | 232 / 22,896,818 B / 6,934,196 B | **233 / 22,908,742 B / 6,938,525 B** | +11,924 B / +4,329 B (+0.06% gzip) |
| App JS total (non-worker `.js`/`.mjs`) | 274 / 24,954,350 B / 7,582,544 B | **273 / 25,014,580 B / 7,601,223 B** | +60,230 B / +18,679 B (+0.25% gzip) |
| Legacy all `assets/*.js` total | 277 / 29,656,540 B / 9,181,012 B | **276 / 29,716,770 B / 9,199,691 B** | +60,230 B / +18,679 B (+0.20% gzip) |
| HTML-referenced CSS | 6 / 347,304 B / 56,434 B | **6 / 347,345 B / 56,451 B** | +41 B / +17 B (+0.03% gzip) |
| Non-entry CSS | 23 / 516,220 B / 82,514 B | **23 / 516,220 B / 82,514 B** | 0 B / 0 B (0.0%) |
| CSS total | 29 / 863,524 B / 138,948 B | **29 / 863,565 B / 138,965 B** | +41 B / +17 B (+0.01% gzip) |
| Worker / WASM total (incl. 202 `pdf-assets/*`) | 208 / 10,797,635 B / 5,167,366 B | **208 / 10,797,635 B / 5,167,366 B** | 0 B / 0 B (byte-identical) |

### 9.2 Packaged Windows Desktop Smoke, Startup & RAM Comparison (5 Cold/Warm Pairs)

Executed via `scripts/ci/package-desktop.ps1` + `scripts/ci/windows-smoke-desktop.ps1` in an isolated temp directory outside the repository (`5/5` pairs `DESKTOP SMOKE TEST PASSED`, `0` leaked `RTWiki.exe` processes):

| Metric | WP-2-0 Cold Median (`1880824`) | WP-2-B0 Cold Median (§6.1) | WP-2-F Cold Median (Range) | WP-2-0 Warm Median (`1880824`) | WP-2-B0 Warm Median (§6.1) | WP-2-F Warm Median (Range) |
|---|---|---|---|---|---|---|
| `time_to_health_ms` | 3,439 ms | 3,250 ms (`3,233–3,291`) | **3,401 ms** (`3,387–3,407 ms`) | 3,021 ms | 3,014 ms (`3,013–3,023`) | **3,019 ms** (`3,008–3,028 ms`) |
| Shell Private WS (`MiB`) | 9.30 MiB | 9.28 MiB (`9.21–9.80`) | **9.61 MiB** (`9.52–10.16 MiB`) | 9.49 MiB | 9.63 MiB (`9.34–9.78`) | **9.52 MiB** (`9.31–9.63 MiB`) |
| WebView2 Private WS (`MiB`) | 137.75 MiB | 137.46 MiB (`136.55–138.55`) | **133.73 MiB** (`133.22–134.67 MiB`) | 137.91 MiB | 138.45 MiB (`136.73–141.94`) | **134.33 MiB** (`133.57–135.82 MiB`) |
| Combined Private WS (`MiB`) | 147.05 MiB | 146.92 MiB (`145.96–147.77`) | **143.25 MiB** (`142.84–144.83 MiB`) | 147.40 MiB | 148.08 MiB (`146.37–151.71`) | **143.89 MiB** (`143.07–145.35 MiB`) |

*(Combined Private WS improved by **-3.80 MiB** cold and **-3.51 MiB** warm vs. `WP-2-0`, and **-3.67 MiB** cold / **-4.19 MiB** warm vs. `WP-2-B0`, with warm startup health latency steady at `3,019 ms`.)*

#### Raw WP-2-F Desktop Smoke Observations

| Pair | Cold Health (ms) | Cold Shell (MiB) | Cold WebView2 (MiB, procs) | Cold Combined (MiB) | Warm Health (ms) | Warm Shell (MiB) | Warm WebView2 (MiB, procs) | Warm Combined (MiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3,393 | 10.16 | 134.67 (6) | 144.83 | 3,018 | 9.53 | 135.82 (6) | 145.35 |
| 2 | 3,387 | 9.62 | 133.22 (6) | 142.84 | 3,021 | 9.49 | 133.57 (6) | 143.07 |
| 3 | 3,401 | 9.56 | 133.86 (6) | 143.41 | 3,028 | 9.63 | 134.33 (6) | 143.95 |
| 4 | 3,402 | 9.61 | 133.31 (6) | 142.91 | 3,008 | 9.52 | 133.81 (6) | 143.33 |
| 5 | 3,407 | 9.52 | 133.73 (6) | 143.25 | 3,019 | 9.31 | 134.57 (6) | 143.89 |

### 9.3 Backend 1k / 5k SQL & Wire Benchmarks (`stage2_baseline_benchmarks`, `--release --locked`)

```bash
cargo test --release --locked --manifest-path src-tauri/Cargo.toml --test stage2_baseline_bench stage2_baseline_benchmarks -- --ignored --exact --nocapture
```

| Tier | Operation | WP-2-B0 P50 (ms) | WP-2-F P50 (ms) | Latency Delta | WP-2-B0 Wire Bytes | WP-2-F Wire Bytes | Payload Delta |
|---|---|---:|---:|---:|---:|---:|---:|
| 1k | `count_backlinks_by_target_core` (200 IDs) | 1.942 | **2.710** | +0.768 ms | — | — | — |
| 1k | `count_backlinks_by_target_core` (all 980 living IDs) | 4.848 | **5.961** | +1.113 ms | — | — | — |
| 1k | Paginated `list_pages(limit=50)` full load (20 reqs) | 172.996 | **84.191** | **2.05x faster (-51.3%)** | 2,326,658 B (`2.22 MiB`) | **419,114 B (`0.40 MiB`)** | **-82.0%** |
| 1k | `get_page_core` + JSON serialize (20 pages) | 0.006 | **0.005** | -0.001 ms | 2,346 B avg | **2,479 B avg** | +5.7% |
| 5k | `count_backlinks_by_target_core` (200 IDs) | 14.977 | **18.915** | +3.938 ms | — | — | — |
| 5k | `count_backlinks_by_target_core` (all 4,880 living IDs) | 73.115 | **101.875** | +28.760 ms | — | — | — |
| 5k | Paginated `list_pages(limit=50)` full load (98 reqs) | 5,261.086 | **2,274.927** | **2.31x faster (-56.8%)** | 11,591,025 B (`11.05 MiB`) | **2,092,241 B (`2.00 MiB`)** | **-81.9%** |
| 5k | `get_page_core` + JSON serialize (20 pages) | 0.004 | **0.005** | +0.001 ms | 2,346 B avg | **2,479 B avg** | +5.7% |

*(Raw WP-2-F release timings — 1k [`pages=1000, living=980, trashed=20, links=3000, db_bytes=6,152,192`]: backlinks-200 min `2.009` / p50 `2.710` / p95 `4.787` / max `5.581` ms; backlinks-980 min `4.987` / p50 `5.961` / p95 `8.068` / max `8.645` ms, `living_backlinks_sum=2900`; list_pages min `65.440` / p50 `84.191` / p95 `102.296` / max `102.296` ms; get_page min `0.004` / p50 `0.005` / p95 `0.005` / max `0.012` ms. 5k [`pages=5000, living=4880, trashed=120, links=15000, db_bytes=29,278,208`]: backlinks-200 min `16.592` / p50 `18.915` / p95 `27.388` / max `28.486` ms; backlinks-4880 min `80.026` / p50 `101.875` / p95 `126.430` / max `148.290` ms, `living_backlinks_sum=14400`; list_pages min `2,132.894` / p50 `2,274.927` / p95 `2,604.663` / max `2,604.663` ms; get_page min `0.004` / p50 `0.005` / p95 `0.005` / max `0.017` ms.)*

### 9.4 Live Chromium 1k / 5k Initial Load, Wire Bytes, First-Tree Render & Document-Open (`scripts/measure-stage2-baseline.ts`)

Measured in headless Chromium (`1440x900`, `2027-01-01T05:44:28Z`) against release `src-tauri/target/release/rtwiki.exe` (`32,393,728` bytes) + `build/web` on the exact same seeded 1k and 5k corpora:

| Tier | Metric | WP-2-B0 | WP-2-F (`0566515`) | Delta |
|---|---|---:|---:|---:|
| 1k (`980` living) | Initial page requests | 20 (`/api/pages`) | **1 (`/api/pages/tree`)** | **-95.0%** (`0` list calls) |
| 1k (`980` living) | Total initial wire bytes | 2,326,658 B (`2.22 MiB`) | **418,677 B (`0.40 MiB`)** | **-82.0%** |
| 1k (`980` living) | First-tree render P50 / P95 (n=5) | 1,019.08 / 1,274.86 ms | **1,105.01 / 1,183.53 ms** | +8.4% P50 / **-7.2% P95** |
| 1k (`980` living) | Document-open P50 / P95 (n=20) | 100.39 / 119.17 ms | **111.63 / 132.85 ms** (`min 95.80 / max 186.91`) | +11.24 ms P50 (on-demand `GET /api/pages/:id`) |
| 5k (`4,880` living) | Initial page requests | 98 (`/api/pages`) | **1 (`/api/pages/tree`)** | **-99.0%** (`0` list calls) |
| 5k (`4,880` living) | Total initial wire bytes | 11,591,025 B (`11.05 MiB`) | **2,089,913 B (`1.99 MiB`)** | **-82.0%** |
| 5k (`4,880` living) | First-tree render P50 / P95 (n=5) | 7,820.74 / 8,539.85 ms | **3,018.12 / 3,125.92 ms** | **2.59x faster (-61.4% P50 / -63.4% P95)** |
| 5k (`4,880` living) | Document-open P50 / P95 (n=20) | 91.26 / 105.67 ms | **109.90 / 131.10 ms** (`min 93.24 / max 133.40`) | +18.64 ms P50 (on-demand `GET /api/pages/:id`) |

#### Raw WP-2-F Browser Observations

- **1k first-tree render (`ms`, 5 fresh contexts):** `1105.01`, `918.75`, `1183.53`, `1164.59`, `905.72` (all 5 reps: `0` `/api/pages` list requests, `1` `/api/pages/tree` request, `418,677` wire bytes).
- **1k document-open (`ms`, 20 distinct clicks `page-00000`–`page-00019`):** `186.91`, `112.62`, `121.49`, `103.25`, `109.02`, `107.06`, `99.19`, `125.73`, `128.95`, `97.95`, `96.82`, `96.79`, `106.01`, `102.01`, `111.63`, `132.85`, `113.42`, `115.14`, `124.62`, `95.80`.
- **5k first-tree render (`ms`, 5 fresh contexts):** `3032.67`, `3125.92`, `3018.12`, `2906.67`, `2893.00` (all 5 reps: `0` `/api/pages` list requests, `1` `/api/pages/tree` request, `2,089,913` wire bytes).
- **5k document-open (`ms`, 20 distinct clicks `page-00000`–`page-00019`):** `131.10`, `128.56`, `116.07`, `119.41`, `133.40`, `101.24`, `96.61`, `98.42`, `114.56`, `104.66`, `96.48`, `111.36`, `109.90`, `93.24`, `98.27`, `125.46`, `105.03`, `100.98`, `113.39`, `95.66`.
