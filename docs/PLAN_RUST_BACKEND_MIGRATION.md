# Plan — Rust Backend Migration (Bun/Hono → embedded Rust HTTP server in Tauri 2)

- **Status:** Proposal for owner review (2026-12-15). **No implementation.**
- **Measured against:** `develop` @ `0ffdd75` (this document supersedes the stale counts in [RUST_SERVER_PROPOSAL.md](RUST_SERVER_PROPOSAL.md), which is left untouched).
- **Goal:** move `src/server` (Bun + Hono + `bun:sqlite`) into `src-tauri` as an embedded Rust HTTP server inside the Tauri 2 binary, and remove the Bun sidecar.
- **Primary objective (owner priority 2026-12-15): speed, low RAM, reliability and durability** — *not* binary size. Removing the sidecar eliminates a second JS runtime and GC heap, its startup delay and the port health-check loop, and deletes the sidecar crash / port-race / orphan-process class of failures. **Honest expectation:** WebView2 (Chromium) remains the largest RAM user because it renders the whole frontend (BlockNote, Office/PDF, Diagrams); the migration removes the server's RAM, startup and process fragility, not WebView2's. Size is recorded for information only.
- **Hard invariant:** `src/web` is not modified. All HTML/JSX/TSX, Render Notes, Diagrams and File Notes rendering stays in the WebView2 frontend; the Rust server must reproduce the `/api/...` HTTP contract exactly.

## 0. Invariant: rendering stays in src/web (verified)

The WebView owns rendering today and must keep it:

| Rendering surface | Where it lives now |
|---|---|
| Rich notes / BlockNote / custom blocks | `src/web/features/rich-editor/` (BlockNote + React) |
| Diagrams (Mermaid, PlantUML, Graphviz) | `src/web/features/rich-editor/blocks/diagram-render.ts` and `diagram-view.tsx` (browser Workers) |
| Diagram page workspace | `src/web/features/visual-pages/` |
| File Notes (DOCX/XLSX/PPTX/PDF/HTML) | `src/web/features/file-note/document-viewer.tsx` (`@p10node/office-engine` + pdf.js) |
| Render Notes | `src/web/features/render-note/` (compiler worker) |
| HTML pages / authored preview | `src/web/features/html-editor/`, `src/web/features/html/preview-frame.tsx` |
| Markdown preview | `src/web/features/markdown/` |

The Rust server therefore never renders a document, diagram or note. It stores bytes and JSON, extracts text for search/AI, and serves the SPA.

## 1. Current Server Inventory (Measured)

### 1.1 Size

| Area | Files | Lines |
|---|---|---|
| `src/server` (`*.ts`) | **59** | **17,929** |
| `src/shared` (`*.ts`) | **28** | **4,338** |

`src/server` by directory: root 7 · attachments 10 · backup 4 · config 1 · database 2 · diagrams 1 · ingest 8 · logging 3 · openapi 1 · repositories 2 · routes 10 · services 3 · settings 1 · theme 1 · utils 5.
`src/shared` by directory: attachments 3 · constants 1 · contracts 2 · import 1 · markdown 1 · office 2 · schedule 2 · schemas 16.

### 1.2 Route table (69 registrations measured by scanning route modules)

| Domain | Count | Examples (all under the mount shown) |
|---|---|---|
| Pages `/api/pages` | 23 | list/create/batch/batch-delete/batch-move/batch-restore, trash, get, attachments, backlinks, links, revisions (+restore), patch, move, convert, duplicate, restore, diagrams (+single/patch), delete, permanent delete |
| Attachments `/api/attachments` | 10 | list/create, trash, get, view, text, markdown, delete, restore, permanent delete |
| Settings `/api/settings` | 8 | server/desktop/appearance/ai-tools GET+PUT |
| Schedule `/api/schedule` | 10 | entries + reminders CRUD |
| Schedule presets `/api/schedule/presets` | 5 | list/create/patch/delete/apply |
| Import `/api/import` | 5 | import, preview, confirm, cancel preview, file-note revision |
| Backup `/api/backup` | 5 | list, inspect, run, restore, settings |
| Recovery `/api/recovery` | 1+ | operation log (and its restore family) |
| App-level | 2 | `GET /openapi.json`, `GET /api/ai/tools` |
| Diagnostics | mounted families | `/api/client-errors`, `/api/client-debug-events` |
| Shutdown | mounted | `/api/shutdown` (per-process token) |

### 1.3 Middleware and cross-cutting hooks (in `src/server/app.ts` unless noted)

- `secureHeaders` with **no** main-app CSP (`app.ts:91`, ADR-046).
- Cache-Control `no-store` for `/api/*` (`app.ts:176`).
- Host allowlist (`app.ts:203`) and same-origin guard for unsafe methods (`app.ts:211`).
- JSON media-type guard and per-route body limits (`src/server/utils/read-json.ts`, `src/server/openapi/index.ts`).
- Static SPA serving with immutable hashed assets and SPA fallback (`src/server/static.ts`).
- **Per-request preview nonce + pre-paint theme bootstrap:** a nonce middleware (`app.ts:159-169`), `<meta name="rtwiki-preview-nonce">` injection (`static.ts:36,68-77`), and a nonced `<script>` plus inline `<style>` inserted before `</head>` (`static.ts:112-128`). The main app sends no CSP (ADR-046), but inert preview frames keep their own nonce-only CSP, so their scripts need this request nonce.
- **Render Note compiler worker CSP:** the dedicated worker is served with `RENDER_COMPILER_WORKER_CSP` = `default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'` (`app.ts:77-82`) because it compiles oxbox WASM off the main thread.
- Request logging/diagnostics (`src/server/logging/`), shutdown coordination (`src/server/shutdown-coordinator.ts`), browser launcher (`src/server/launcher.ts`), pre-paint theme bootstrap (`src/server/theme/bootstrap.ts`).

### 1.4 Persistence (measured from `src/server/database/migrations.ts`)

- **17 migrations** (`001`–`017`), tracked in `_migrations`.
- **Tables:** `pages`, `search_index`, `page_links`, `schedule_entries`, `reminders`, `schedule_presets`, `attachments`, `settings`, `import_sources`, `page_revisions`, `operation_log`, `_migrations`; `attachments_rebuilt` is a temporary migration-rebuild table, not a live table.
- **FTS5:** `search_index_fts` (`migrations.ts:82`, default tokenizer).
- **Triggers:** none declared in `migrations.ts`.
- **PRAGMAs** (`src/server/database/index.ts`): `journal_mode = WAL`, `foreign_keys = ON`, `busy_timeout = 5000`, `synchronous = FULL`, plus storage pragmas `page_size = 8192` and `auto_vacuum = INCREMENTAL` (`index.ts:50-53`, ADR-014). Both storage pragmas must be set **before WAL** on a new database so deleted BLOB space is actually reclaimed.
- **Clean-shutdown checkpoint:** `fullSaveToMainFile` runs `PRAGMA wal_checkpoint(TRUNCATE)` (`index.ts:224-257`). It does **not** honour `busy_timeout`: a held WAL lock returns `busy=1` immediately, which is reported as failure, and the bound comes from the caller's overall deadline/retry policy. The Rust port must keep that exact semantics and retry policy.
- **Backups:** `VACUUM INTO` in `src/server/backup/backup-service.ts` (also bootstrap/database/migrations/repository maintenance paths).

### 1.5 npm imports actually used by `src/server`

`hono` (22), `hono-openapi` (7), `zod` (1), `officeparser` (1), `parse5` (1), `file-type` (2), `image-size` (1), `@rtwiki/shared` (67), plus Bun/Node built-ins (`bun:sqlite` 13, `node:fs` 13, `node:path` 6, `node:crypto` 2, `node:os` 1, `node:util` 1). Everything else in `package.json` is frontend, tooling or Tauri.

### 1.6 Tauri shell (`src-tauri`, measured)

| File | Lines | Role |
|---|---|---|
| `src/main.rs` | 903 | Window/tray/single-instance/menu/commands |
| `src/sidecar.rs` | 445 | Spawns/health-checks/stops the Bun sidecar; settings reads/writes |
| `src/job.rs` | 138 | Windows job object so the sidecar dies with the shell |
| `src/geom.rs` | 146 | Window geometry persistence |
| `Cargo.toml` | 26 | `tauri 2.12.7` (tray-icon), `rusqlite =0.43.0` (`bundled`), serde, opener, plugins (autostart, dialog, notification, single-instance) |

`rusqlite` (bundled SQLite) is therefore already linked into the shell and can be reused by the embedded server.

## 2. Consolidated Rust Crate Stack & Gap Analysis

### 2.1 Proposed stack

| Responsibility | Rust crate(s) | Gap / risk vs today |
|---|---|---|
| HTTP routing/middleware | `axum`, `tower`, `tower-http` (ServeDir, TraceLayer, SetResponseHeader) | Hono middleware order must be re-created: Host allowlist, same-origin for unsafe methods, JSON media-type guard, per-route body limits, `/api/*` no-store, secure headers with no CSP |
| OpenAPI + AI manifest | `utoipa` + `utoipa-axum` (or `aide`) | Must reproduce tag-filtered `ai-safe` manifest, operation ids, path params, request bodies (JSON + multipart) |
| SQLite | `rusqlite` (`bundled`, `backup`) | Same DB file, same PRAGMAs (incl. `page_size`/`auto_vacuum`), FTS5 available in the bundled amalgamation (verify), `VACUUM INTO` backups, shutdown checkpoint semantics |
| DB concurrency | one dedicated DB worker thread (`tokio::sync::mpsc` + oneshot replies) plus `tokio::task::spawn_blocking` for CPU-heavy work | `rusqlite::Connection` is `Send` but not `Sync`; today's Bun server is single-threaded, so a serialized worker preserves semantics and avoids `SQLITE_BUSY` |
| Serialization/validation | `serde`, `serde_json`, `validator` (derive) | Zod schemas are the TS source of truth; Rust structs must match exactly (400 messages/status parity) |
| File detection | `infer`, `imagesize`, (CFB) `cfb` crate | Legacy Office CFB classification (`ADR-044`) and signature-less text detection must match `detect-upload.ts` |
| Document extraction | **Researched 2026-12-15:** `anydoc` 0.2.5 (Firecrawl; Word/PowerPoint/Excel/ODF/RTF/EPUB/CSV/PDF → GitHub-Flavored Markdown) as the primary one-crate converter; `pdf_oxide` 0.3.78 (MIT/Apache-2.0, MSRV 1.88; PDF text/Markdown + an `office` feature for DOCX/XLSX/PPTX) as the PDF-quality fallback; `office_oxide` 0.1.17 (MIT/Apache; DOCX/XLSX/PPTX plus legacy DOC/XLS/PPT read-only, its own CFB reader and untrusted-input limits) for legacy/CFB and structured Office; `pulldown-cmark` for Markdown. Avoid the heavy Tika-backed `extractous`/`kreuzberg`/`xberg`. | Highest-risk parity: officeparser in Bun vs these crates; Phase 0 diffs decide the final combination |
| CSV → Markdown table | `csv` crate | Match RTWiki's bounded table + row-cap warning |
| Markdown/HTML text | `pulldown-cmark`, `scraper` | Search text and `/markdown` output parity |
| Diagram source extraction | `serde_json` + a Rust walker mirroring `diagram-extraction.ts` | BlockNote JSON traversal, depth 64, 50-entry cap; **no rendering** (stays in WebView) |
| Mermaid/PlantUML/Graphviz | none server-side | Rendering stays in `src/web`; the server only returns source text |
| Logging | `tracing`, `tracing-appender`, `tracing-subscriber` | Match bounded rotation/redaction requirements |
| Time/UUID | `uuid`, `chrono`/`time` | Match stored ISO-8601 timestamps |
| Single instance / tray | `tauri-plugin-single-instance`, `tauri` tray (already present) | Keep the shell behaviour; delete sidecar spawn |
| Job object | `job.rs` only if a child process remains | The embedded server is a thread, so `job.rs` becomes removable with the sidecar |

Crate choices marked "verify" must be checked in Phase 0 for maintenance, license compatibility and Windows support before adoption (all crates named above were confirmed to exist on crates.io on 2026-12-15).

### 2.2 Consolidation (researched)

- **One extraction facade in Rust** wrapping the chosen crates (`anydoc` → `pdf_oxide` → `office_oxide`), so the rest of the server depends on one RTWiki trait, not three crates. This mirrors today's single `documentToMarkdown` seam and keeps Phase 0 comparisons swappable.
- **`pdf_oxide` + `office_oxide` share one author and permissive licenses; `anydoc` is Firecrawl's and permissive (verify the exact SPDX).** All are pure Rust, so the only native dependency remains `rusqlite`'s bundled SQLite.
- **Detection stays lean:** `infer` + `imagesize` + `cfb` (or `office_oxide`'s CFB reader), not an extra file-type stack.
- **Do not also pull `calamine`/`lopdf`/`docx-rs` unless Phase 0 shows one format they do materially better**; duplicate parsers are what this consolidation avoids.
- **Since binary size is no longer the constraint (owner priority 2026-12-15), choose on accuracy, malformed-file safety and bounded peak memory:** `office_oxide`'s explicit untrusted-input limits and its own CFB reader plus `pdf_oxide`'s dedicated PDF quality are the default combination; `anydoc` is benchmarked in Phase 0 on speed, peak RAM and extraction quality on real files, not size.
- **Rejected on dependency-risk grounds (native Tika runtime / feature sprawl / MSRV), not size:** `extractous` (Apache Tika native), `kreuzberg` (tokio + many features), `xberg` (MSRV 1.99, 107 formats).

### 2.3 Explicit parity risks

1. **SQLite/schema compatibility:** reuse `migrations.ts` DDL verbatim as the single source (maybe generated into a Rust include), identical PRAGMAs, WAL, FTS5 default tokenizer and `VACUUM INTO`. Existing user databases must open with zero data migration. Rust must never re-order or re-timestamp migration rows.
2. **Byte sniffing and legacy CFB:** `file-type` + CFB directory-stream classification in Bun vs `infer` + `cfb`. Legacy `.doc/.xls/.ppt` stay view-only (`ADR-044`), and the `/view` and `/markdown` answers (`422 legacy_view_only`, `format`) must match.
3. **Document text extraction:** officeparser covers OOXML/ODF/RTF/EPUB/TeX/PDF. Rust equivalents are a patchwork; output text will differ in whitespace/ordering. Decide whether parity means "same searchable content" or "byte-identical Markdown" (owner question 3). The `/api/attachments/:id/markdown` and search-index contracts are the measurable surface.
4. **Diagram extraction and AI manifest:** the JSON walk is straightforward Rust, but `GET /api/ai/tools` derives from OpenAPI tag filtering; `utoipa` path/operation metadata must produce the same tool names, paths, parameters and bodies (contract snapshot test).
5. **Tauri embedding:** port binding (8080), single-instance, tray, `--browser` action, shutdown token, and clean removal of `sidecar.rs`/`job.rs`/`--no-open` semantics (the embedded server and WebView share one process; no browser launch is needed except the explicit tray/`--browser` action).
6. **Shared schema drift:** `src/shared` is TypeScript/Zod (28 files). Options: (a) keep Zod as SSOT and hand-write Rust serde/validator + contract tests; (b) export JSON Schema from Zod and generate Rust structs (`schemars`/`typify`) as a build step; (c) move to JSON Schema as SSOT for both. This is owner question 2 and must be decided before the pages phase.

### 2.4 Database and runtime concurrency model (decided)

`rusqlite::Connection` is `Send` but not `Sync`, while axum runs on a multi-threaded tokio runtime. The model is therefore:

- **One dedicated DB worker thread owns the writer connection.** Axum handlers submit a closure over an `mpsc` channel and await a `oneshot` reply. This serializes database access exactly like today's single-threaded Bun server, keeps `BEGIN IMMEDIATE` transactions unambiguous, and makes `SQLITE_BUSY` structurally impossible between RTWiki's own requests.
- **CPU-heavy work never runs on the DB thread or a tokio worker:** document extraction, Markdown conversion and hashing go to `tokio::task::spawn_blocking` (or a rayon pool). DB work stays short.
- **Reads are serialized in v1 for parity.** WAL allows a later read-only connection pool if p95 latency demands it; the worker interface stays the same.
- **Shutdown order:** stop accepting requests → drain the DB queue → `wal_checkpoint(TRUNCATE)` with the ported busy/deadline semantics → close.
- Backups (`VACUUM INTO`) run on the DB thread as one operation, exactly as the current synchronous path does.

## 3. Phase 0 — Measurement & Spike Gate (before any porting)

**Baseline measurements (same PC, Windows portable build; owner priority is speed, RAM, reliability, durability):**
- **Cold start:** process start → first successful `/health` `200`, and process start → first paint in WebView2.
- **RAM:** idle RSS after 60 s (shell + sidecar vs embedded), peak RSS during a document import, and peak RSS while loading a 50-page tree.
- **Request latency:** p50/p95 for page list, page get, search, attachment text and `/markdown` conversion.
- **Durability / crash recovery:** kill the process mid-write (and mid-`VACUUM INTO`), reopen, run `PRAGMA integrity_check`, confirm WAL recovery and zero data loss, no orphan process, and record recovery time.
- **Size:** portable folder and binaries recorded for information only, **not gating**.
- Current Tauri + Bun sidecar vs minimal Tauri + Axum prototype (health + static + one SQLite read). Run each 5 times and report median and range; state WebView2's share separately from the server's.

**Spikes:**
1. `rusqlite` `bundled` against a copy of a real RTWiki database: open, PRAGMAs, FTS5 query (`search_index_fts`), `VACUUM INTO`, backup API. Must prove zero data migration.
2. Extraction fixtures: run the existing office fixtures (`tests/fixtures/office-spike/` and `tests/utils/office-fixtures.ts`) through the candidate Rust crates; diff the text against the current officeparser output for DOCX/XLSX/PPTX/PDF/ODT/RTF/EPUB/TEX/HTML/Markdown/CSV. Record per-format similarity and the failure modes.
3. CFB legacy classification with the `cfb` crate on `buildCfbFixture()` output.
4. Diagram walker: port `walkDiagramBlocks` and compare output on the test corpus.
5. OpenAPI/AI manifest: `utoipa` output for 3 representative routes; compare the derived tools to the Bun manifest JSON.
6. Tauri embedding: bind 8080 from a thread inside `main.rs`, serve the built SPA, load `devUrl`/frontendDist.
7. Crate due diligence: `anydoc`, `pdf_oxide`, `office_oxide` (existence verified on crates.io 2026-12-15; the spike confirms maintenance cadence, exact license compatibility and Windows behaviour) plus the mainstream fallbacks.

**Go/no-go exit criteria (proposal, owner confirms):**
- DB spike passes (open/WAL/FTS5/VACUUM INTO) with no schema change.
- Extraction parity: every RTWiki-supported format either ≥95% text similarity or an accepted documented difference.
- **Speed:** embedded cold start to API-ready ≤ current, and p95 request latency within a small margin (numbers fixed after the baseline run).
- **RAM:** idle and peak RSS for the server component ≤ current server component (WebView2 excluded and reported separately); no memory growth over a repeated-request soak.
- **Reliability / durability:** crash-recovery drill passes with zero data loss, `integrity_check` ok, no orphan process; the sidecar-removal path leaves single-instance, tray and shutdown intact.
- Manifest and diagram spikes match.
Any failed criterion stops the migration (documented), or the owner accepts a revised scope.

## 4. Phased Migration Architecture (zero big-bang cutover)

**Principles**
- `src/server` (Bun) stays intact and is the default until the final cutover.
- The Rust server is additive (`src-tauri/src/server/…`), behind a dev flag (`bun run dev` vs a new `cargo run -- --server rust`-style mode or an env switch in the shell).
- One **contract-parity harness** runs the existing Bun HTTP suites and Playwright E2E against whichever server is up (`RTWIKI_TEST_BASE_URL`), so every phase is proven 1:1 before moving on.
- Same SQLite file, copied per test run; no data migration at any phase.
- DB access is serialized through one worker thread (parity with Bun's single thread); CPU-heavy extraction runs on blocking threads (§2.4).
- Each phase ends with: full parity suite green, `cargo test` green, a written parity report, and a rollback point.

**Phases**
- **A. Harness + skeleton:** base-URL adapter for the Bun tests, Playwright `webServer` switch, Rust Axum skeleton (health, static frontend with the per-request nonce meta and nonced pre-paint theme bootstrap, 404), SQLite open through `rusqlite` with the existing DB copy and the storage PRAGMAs. Exit: SPA loads from Rust, health/static tests pass against both servers.
- **B. Core DB + health/settings:** migrations runner parity, settings GET/PUT, the Render Note compiler worker route with its own `RENDER_COMPILER_WORKER_CSP`, secure headers, Host/origin guards, body limits, shutdown `wal_checkpoint(TRUNCATE)` semantics. Exit: settings and bootstrap suites pass against Rust.
- **C. Pages + hierarchy/batch/trash/recovery:** page CRUD, batch create/delete/move/restore, trash/restore, revisions/recovery, backlinks/links reads, diagram extraction, OpenAPI AI manifest for the pages group. Exit: pages, batch, recovery, diagram-extraction, openapi-ai-tools suites pass.
- **D. Search + links + schedule:** search index maintenance, `/api/pages?q=`, schedule entries/reminders/presets. Exit: their suites.
- **E. Attachments + ingest + backups:** upload/download/view with CSP + Content-Disposition, `/text`, `/markdown`, import preview/confirm, backups (VACUUM INTO, restore with shutdown token). Exit: attachment, import, backup suites and the compiled E2E on the Rust binary.
- **F. OpenAPI/AI surface:** full spec byte-comparable JSON (or documented deltas), `/api/ai/tools` equality, settings AI groups. Exit: manifest equality.
- **G. Tauri embedding & sidecar removal:** the server thread starts inside `main.rs`, `sidecar.rs`/`job.rs` and the Bun sidecar binary packaging are deleted, portable build updated. Exit: Windows smoke, single-instance, tray, shutdown, and the full Playwright suite against the embedded server.

## 5. Testing, Verification & Rollback

**Test layers**
- Existing `bun test` HTTP suites: add a base-URL transport so the same assertions run against Bun or Rust (`app.request` → `fetch` when `RTWIKI_TEST_BASE_URL` is set).
- Playwright E2E: `playwright.config.ts` `webServer.command` selectable (Bun or Rust), same specs.
- Rust: `cargo test` unit/integration (in-memory SQLite, migration fixtures, extractor golden files, JSON walkers, route handlers with `tower::ServiceExt`).
- Golden HTTP snapshots: record status, headers (Content-Type, CSP, Content-Disposition, Cache-Control) and JSON for a request corpus from the Bun server; replay against Rust.

**Rollback**
- Every Rust change is additive; the Bun sidecar and `sidecar.rs` stay until Phase G. Rollback for phases A–F = stop using the Rust server.
- Phase G rollback = revert the cutover commit and rebuild the previous portable artifact; the database is untouched (same file, WAL checkpointed on clean shutdown) and backups are taken before any smoke run.
- CI keeps building the Bun artifact until the cutover PR is merged.

## 6. ADR & Docs Impact

Owner-authorized supersession needed **before implementation**:
- **ADR-002** (Bun + Hono + SQLite architecture) — would be superseded by a Rust-server ADR.
- **ADR-011** (Tauri desktop wrapper) — its sidecar clauses only (the shell decisions stand).
- Possibly **ADR-005** (portable layout) only if the Rust server resolves paths differently; the layout itself must not change.
No ADR or doc is edited in this plan.

## 7. Owner decisions (LOCKED 2026-12-15)

1. **Dual-mode dev workflow:** run Bun and Rust side by side during migration.
2. **`src/shared` SSOT:** keep Zod for `src/web` and hand-write Rust structs backed by the parity contract tests (no codegen).
3. **Extraction parity:** documented whitespace/formatting differences are acceptable while searchable text and Markdown structure stay faithful.
4. **CI:** Windows runner only (WebView2 is Windows-first).
5. **Bun after cutover:** keep Bun for dev/test/build scripts; remove it only from the shipped desktop runtime.
6. **Crates:** `office_oxide` + `pdf_oxide` by default, benchmark `anydoc` in Phase 0; licenses limited to MIT / Apache-2.0 / BSD.
7. **Dev port:** Vite `devUrl` in development (with an 8080 API proxy); embedded 8080 in production.
8. **AI manifest:** keep it OpenAPI-derived via `utoipa`.
9. **Cutover release:** one clean cutover release once the full suite and Windows smoke pass.
10. **Backup before cutover:** automatic database backup before the first cutover smoke run.
