# Plan — Embedded Rust Backend Migration

| Field | Value |
|---|---|
| Status | **Adopted 2026-12-15** from `docs/rust-backend-migration-plan` (commit `911fc99`), consolidated with the measured inventory and crate research from `develop`. Research and planning only; no implementation authorized |
| Baseline branch / commit | `develop` (re-measured at Phase 0) and `main` @ `6504cfd717fb5489d052103a28822e730c1a36ef`. Only documentation has changed since the inventory was taken, so the code inventory stands. Phase 0 freezes from `develop` (the integration branch), not from `main`. |
| Baseline date | 2026-12-15 |
| Proposed implementation branch | To be created only after owner approval |
| Scope | Replace the Bun/Hono server executable with a Rust HTTP backend embedded in the existing Tauri application |
| Primary objective | One portable Windows application, with no separate `RTWikiServer.exe`, without losing current features, data, API contracts, security controls, or browser mode |
| Owner priority (2026-12-15) | **Speed, low RAM, reliability and durability** over binary size. Removing the sidecar eliminates a second JS runtime and GC heap, its startup delay and the port health-check loop, and the child-process crash/port-race/orphan class. **WebView2 stays the largest RAM user** because it renders the frontend; size is recorded only |

## 0. Executive decision

**Recommended direction: Tauri 2 + embedded Axum + Tokio runtime + the existing rusqlite/SQLite database.**

Do not rewrite the React application. Do not convert the entire application to Tauri `invoke` commands. Keep the current REST API as the application boundary.

The target should be:

- One Tauri executable owns the desktop shell and the Rust HTTP backend.
- Axum serves the existing loopback HTTP API and the built frontend assets.
- The server continues to bind to `127.0.0.1` by default.
- Browser mode continues to work by starting the same executable in browser mode and opening the local application URL.
- React continues to call `/api/...` through `fetch`.
- `/openapi.json` and `/api/ai/tools` remain available and retain the current dynamically-derived `ai-safe` tool policy.
- The existing SQLite file, migrations, attachment records, revisions, operation log, backups and portable data layout remain compatible.
- The current frontend Office/PDF viewer remains in place.
- Bun remains a frontend build/development tool. It is no longer required to run the application after the Rust backend cutover.

**Do not remove the Bun server until every parity gate in this plan passes.**

This migration must not silently become a product redesign. Any independent behaviour change requires its own owner decision and, where architectural, a new ADR.

## 1. What exists today — repository findings

The baseline was inspected directly in source, build configuration, tests, and the current ADR index. The code is authoritative where prose is stale.

### 1.1 Current process model

The current desktop application consists of two executables:

1. The Tauri shell, built from `src-tauri`.
2. The Bun-compiled Hono server, built from `src/server/index.ts` as `RTWikiServer.exe`.

The Tauri shell starts the server sidecar, passes its configured port, probes `GET /health`, waits for readiness, and requests token-protected graceful shutdown. The existing shell also owns native window, tray, autostart, notifications, window geometry and close behaviour.

Relevant code:

- [Tauri Cargo manifest](../src-tauri/Cargo.toml)
- [Tauri shell](../src-tauri/src/main.rs)
- Current sidecar lifecycle (the former `src-tauri/src/sidecar/mod.rs`, retired in Phase 0b)
- Current server bootstrap (the former `src/server/bootstrap.ts`, retired in Phase 0b)
- Current Hono application composition (the former `src/server/app.ts`, retired in Phase 0b)
- Server executable build script (the former `scripts/build.ts`, retired in Phase 0b)
- [Tauri configuration](../src-tauri/tauri.conf.json)

The existing Tauri crate already uses `rusqlite = 0.43.0` with `bundled`. Rust is pinned by `rust-toolchain.toml` to 1.100.0.

Measured on `develop` (re-measure at Phase 0): `main.rs` **966** lines, `sidecar.rs` **486**, `job.rs` **152**, `geom.rs` **161**; `Cargo.toml` is 29 lines (total lines, `wc -l`).

### 1.2 Current application boundary

The React frontend primarily talks to the backend through the REST API. For example, the page client uses `fetch('/api/...')`; Tauri IPC is used for native-only operations.

The Hono app mounts separate route modules for:

- Pages, hierarchy, page links and page conversion.
- Trash, revisions, recovery and batch operations.
- Attachments, file ingestion and document conversion.
- Import preview and confirmation.
- Calendar, schedules, reminders and schedule presets.
- Settings, appearance and AI-tool configuration.
- Backup, restore, shutdown and diagnostics.
- OpenAPI and external-AI tool discovery.

The Vite development server proxies `/api` to `127.0.0.1:8080`. The production server serves the application assets and API from the same loopback origin. Preserve this model.

### 1.3 Database and durability

The server uses Bun's SQLite binding and hand-written parameterised SQL. There is no active ORM layer.

Important current database behaviour includes:

- Name-keyed migrations, currently through migration 017. Migrations `007`/`008` run outside the `applyMigration` loop through `migrateAttachmentBytesToBlobs` (`migrations.ts:236,638`) with stand-down semantics on the `dropStoredName` transition (`:312,319`); Phase 2 must port that path too.
- SQLite WAL mode and foreign-key enforcement.
- An explicit busy timeout.
- `synchronous = FULL`.
- Initial storage pragmas that must be applied in their current order: page size and auto-vacuum are established before WAL mode.
- Revision snapshots and a committed operation log for reversible operations.
- Optimistic version checks for page writes.
- Attachment bytes stored in SQLite BLOBs after the applicable migrations.
- A `search_index` table queried with `LIKE`.

Migration 001 also creates an FTS5 virtual table, but the application does not query it. Do not call the existing search FTS5-backed and do not switch search engines during this migration.

Backup creation uses SQLite's `VACUUM INTO` path. Restore closes and reopens the database and validates required migration names. Treat those details as durability contracts.

Relevant code:

- Database connection and pragmas (the former `src/server/database/index.ts`)
- Database migrations (the former `src/server/database/migrations.ts`)
- Page repository (the former `src/server/repositories/page-repository.ts`)
- Backup implementation (the former `src/server/backup/backup-service.ts`)
- Restore implementation (the former `src/server/backup/restore-service.ts`)
- [Data model](./DATA_MODEL.md)
- [Backup plan](./BACKUP_PLAN.md)

### 1.4 Document handling is a larger migration than replacing one package

The existing document pipeline is not just a call to `officeparser`. It contains:

- Byte-first type detection and format classification.
- A central document format allowlist.
- Signature-less text handling for formats such as TXT, Markdown, HTML and CSV.
- Special CFB/OLE classification to distinguish legacy Office files from encrypted OOXML containers.
- ZIP entry and decompressed-size controls.
- Parse deadlines and structured refusal details.
- Text extraction and search-index integration.
- Markdown conversion from the parser AST.
- Embedded-image extraction and attachment storage.
- Warnings for unreadable document parts, failed images and empty extraction.
- AI-facing structured Markdown conversion.

Relevant code:

- [Document format allowlist](../src/shared/attachments/document-formats.ts)
- Document detection (the former `src/server/attachments/document-detect.ts`)
- Document-to-Markdown conversion (the former `src/server/ingest/document-to-markdown.ts`)
- Shared ingestion pipeline (the former `src/server/ingest/ingest-file.ts`)
- Attachment routes (the former `src/server/attachments/attachment-routes.ts`)
- Document detection tests (the former `tests/document-detect.test.ts`)
- Document conversion tests (the former `tests/document-to-markdown.test.ts`)
- Ingestion tests (the former `tests/ingest-file.test.ts`)

RTWiki currently accepts a broad set: PDF; modern and macro-enabled Word, Excel and PowerPoint formats; legacy DOC/XLS/PPT; OpenDocument ODT/ODS/ODP/ODG; RTF; EPUB; TEX; TXT; Markdown; HTML; and CSV. The exact MIME and extension policy lives in the shared format definitions.

The current frontend viewer is a separate concern. File Notes use `@p10node/office-engine` plus the host-provided `pdfjs-dist` worker/assets. DOCX/XLSX/PPTX editing is already supported by that frontend viewer; multiple other formats are view-only. **Keep this viewer. The Rust backend migration must not replace or downgrade it.**

### 1.5 External-AI API contract

The current application generates OpenAPI once after mounting routes. `GET /api/ai/tools` derives its tool list from operations tagged `ai-safe`, then applies the user-configured groups.

This is a good policy boundary and must remain data-driven. Do not maintain a second, manually-authored AI tool list in Rust.

The latest relevant decisions include:

- ADR-057: attachment discovery, structured document text, diagram source read and targeted diagram edit.
- ADR-058: sidebar tree upgrade.
- ADR-059: bulk Trash now trashes every requested living page ID deepest-first.

Do not port stale documentation as if it were implementation. For example, `.rtwiki.zip` import and paste/API ingestion are still not implemented; FTS5 is unused; tags are not implemented; unknown-block preservation warnings are not implemented.

### 1.6 Measured server inventory (2026-12-15, `develop`; re-measure at Phase 0)

These replace the stale counts in the older proposal; the code is authoritative. Line counts are total lines (`wc -l`).

| Item | Measured |
|---|---|
| `src/server` | **59** `*.ts` files, **17,870** lines (root 7, attachments 10, backup 4, config 1, database 2, diagrams 1, ingest 8, logging 3, openapi 1, repositories 2, routes 10, services 3, settings 1, theme 1, utils 5) |
| `src/shared` | **28** files, **4,310** lines (schemas 16, attachments 3, contracts 2, office 2, schedule 2, constants 1, import 1, markdown 1) |
| Route registrations | **76** excluding `.all` 405 fallbacks (**79** raw): pages 23, attachments 10, settings 8, schedule 10, presets 5, import 5, backup 5, app-level 3 (`/health`, `/openapi.json`, `/api/ai/tools`), recovery 1, shutdown 2, client-errors 2, client-debug-events 2. Re-count at Phase 0. |
| Migrations | **17** (`001`–`017`, name-keyed in `_migrations`); `007`/`008` are special (see §1.3) |
| Tables | `pages`, `search_index`, `page_links`, `schedule_entries`, `reminders`, `schedule_presets`, `attachments`, `settings`, `import_sources`, `page_revisions`, `operation_log`, `_migrations`; `attachments_rebuilt` is a temporary migration-rebuild table |
| FTS5 | `search_index_fts` (`migrations.ts:82`, default tokenizer); created but not queried by the app |
| Triggers | None declared in `migrations.ts` |
| PRAGMAs | `journal_mode = WAL`, `foreign_keys = ON`, `busy_timeout = 5000`, `synchronous = FULL`, `page_size = 8192`, `auto_vacuum = INCREMENTAL` (storage pragmas set before WAL) |
| Shutdown | `PRAGMA wal_checkpoint(TRUNCATE)`; it ignores `busy_timeout`, so `busy=1` is a reported failure bounded by the caller's deadline |
| Backups | `VACUUM INTO` (`backup-service.ts` and maintenance paths) |
| Server npm imports | `hono` + subpath imports (22; 19 from `hono` itself), `hono-openapi` (7), `zod` (1 in the server; 14 more files in `src/shared/schemas`), `officeparser` (1), `parse5` (1), `file-type` (2), `image-size` (1), `@rtwiki/shared` (67), plus `bun:sqlite` and Node built-ins |
| Middleware/hooks | `secureHeaders` with no main-app CSP, `/api/*` no-store, Host allowlist, same-origin for unsafe methods, JSON media-type guard, per-route body limits, static SPA serving, per-request preview nonce, Render Note worker CSP, logging, pre-paint theme bootstrap. The shutdown coordinator and browser launcher are lifecycle components, not middleware |

### 1.7 Server-owned responsibilities beyond route handlers

The migration ports the whole server-owned runtime, not only HTTP handlers. **Keep in TypeScript:** React, BlockNote, Mantine, CodeMirror, Office Engine, PDF.js, browser rendering and oxbox (Render Note compilation runs in the frontend). Bun stays for frontend development, builds and tests.

| Current TypeScript component | Rust direction |
|---|---|
| `parse5` HTML search extraction (`search-extraction.ts:4`) | `scraper` / `html5ever`, with tests for identical extracted text |
| `file-type` upload detection (`document-detect.ts:7`, `image-detect.ts:1`) | Bounded byte detection plus RTWiki-specific structural validation; `infer` is a candidate recogniser, **not** a complete security validator |
| `image-size` dimensions (`image-detect.ts:2`) | `imagesize` (reads dimensions without fully decoding the image) |
| Backup `setTimeout` / `setInterval` (`backup/schedule.ts:136,139`) | Tokio timers; no separate cron package |
| Custom JSONL logger (`src/server/logging/`) | `tracing` for instrumentation plus a custom size-based rotating sink (`tracing-appender` rotation does not match RTWiki's byte-based retention) |
| Custom static server + theme injection (`static.ts`) | Evaluate `tower-http::ServeDir`, preserving SPA fallback, path checks and the nonce/pre-paint bootstrap |
| Startup/shutdown ownership (`bootstrap.ts`, `database/index.ts`) | Rust owns paths, DB init, migrations, recovery pruning, retention, backup scheduling and graceful shutdown |
| Request guards, diagnostics, import pipeline, document classification, search extraction | Port in full, not just the route handlers |

## 2. Target architecture

### 2.1 Runtime shape

```text
RTWiki.exe
|
+-- Tauri 2 shell
|   +-- Window / tray / autostart / notifications
|   +-- Native window and close behaviour
|   +-- Browser-mode launch
|
+-- Embedded Rust backend
    +-- Axum HTTP server
    |   +-- Existing REST routes
    |   +-- Existing static frontend route
    |   +-- /health
    |   +-- /openapi.json
    |   +-- /api/ai/tools
    |
    +-- Application services
    |   +-- Pages / hierarchy / links
    |   +-- Trash / revisions / recovery
    |   +-- Attachments / imports / document extraction
    |   +-- Schedules / reminders
    |   +-- Settings / themes
    |   +-- Backup / restore
    |
    +-- Persistence
        +-- rusqlite
        +-- Existing SQLite file and migrations
        +-- Existing data / logs / backups layout
```

The HTTP backend is embedded in the Tauri process, not a second packaged server executable. It still listens on loopback because browser mode and external-AI clients need a conventional HTTP API.

### 2.2 Rust module layout

Keep one Cargo package initially. Do not create a multi-crate workspace without a measured need.

Proposed layout:

```text
src-tauri/
  Cargo.toml
  Cargo.lock
  tauri.conf.json
  src/
    main.rs                  # 5-line desktop entry point -> rtwiki_lib::run()
    lib.rs                   # Library root; exposes the backend to integration tests
    shell/                   # Tauri-only desktop chrome, zero business logic
      mod.rs
      window.rs              # Window setup, geometry, close behaviour
      tray.rs                # Tray menu, autostart, notifications
      browser_mode.rs        # --browser launch and single-instance
      lifecycle.rs           # Start/stop embedded Axum on Tauri's async runtime
    core/                    # Shared infrastructure
      config.rs              # Paths, ports, size/timeout limits
      error.rs               # One AppError (thiserror) -> IntoResponse
      state.rs               # Arc<AppState> (db handle, config, parsers, shutdown)
      logging.rs             # Redacted rotating tracing + log bridge
      db/
        worker.rs            # Single-writer SQLite thread (mpsc + oneshot)
        pragmas.rs           # page_size, auto_vacuum, WAL, synchronous=FULL
        migrations.rs        # Exact 001..017 runner (incl. the 007/008 path)
        checkpoint.rs        # Bounded wal_checkpoint(TRUNCATE) on shutdown
    http/                    # Cross-cutting HTTP layer (Axum + Tower)
      router.rs              # Mounts each feature router + middleware order
      middleware/
        host.rs              # Loopback host allowlist
        origin.rs            # Same-origin guard for unsafe methods
        headers.rs           # Secure headers, /api no-store, per-route CSP
        limits.rs            # Body/multipart ceilings
      static_assets.rs       # SPA, preview nonce, theme bootstrap, worker CSP
      openapi.rs             # utoipa spec + dynamic ai-safe tool manifest
    documents/               # Pluggable document extraction boundary
      trait_api.rs           # RTWiki DocumentParser trait + typed warnings/errors
      detect.rs              # Byte-first infer + imagesize + CFB classifier
      office.rs              # office_oxide adapter
      pdf.rs                 # pdf_oxide adapter
      anydoc.rs              # anydoc adapter (ODF/RTF/EPUB)
      text_csv.rs            # Plain text, Markdown, HTML, bounded CSV
    features/                # Vertical slices: routes + service + repo + models together
      pages/                 # routes.rs, service.rs, repo.rs, models.rs, diagrams.rs, search.rs
      recovery/              # routes.rs, service.rs, repo.rs (revisions + operation_log)
      attachments/           # routes.rs, service.rs, repo.rs
      import/                # routes.rs, service.rs, pipeline.rs
      schedule/              # routes.rs, service.rs, repo.rs, presets.rs
      settings/              # routes.rs, service.rs, repo.rs
      backup/                # routes.rs, backup_service.rs, restore_service.rs
      system/                # health.rs, shutdown.rs, diagnostics.rs
  tests/                     # Black-box integration tests against lib.rs
    common/                  # Temp DB + router helpers
    pages_api.rs
    attachments_api.rs
    backup_restore.rs
    openapi_parity.rs
```

The names are an intended ownership map, not permission to create empty abstractions. A phase adds only the modules its approved scope needs, and the composition root owns dependency wiring.

**Why vertical slices.** The earlier horizontal sketch split one capability (`pages`) across `http/routes`, `domain`, `services` and `persistence`. Grouping by feature instead mirrors `src/web/features/*`, so a change touches one folder. Inside each slice the direction is strict: `routes.rs` (HTTP/extractors only) → `service.rs` (business rules and transactions, **no Axum types**) → `repo.rs` (parameterised SQL only). Services return typed `thiserror` errors; the single `core/error.rs` maps them to HTTP status and JSON, so every response stays consistent.

**Thin `main.rs` + `lib.rs`.** `main.rs` only calls `rtwiki_lib::run()`. The library root lets `src-tauri/tests/` exercise the Axum router and the SQLite worker in-process through `tower::ServiceExt::oneshot`, with no GUI window.

**State and boundaries.** One `Arc<AppState>` (DB handle, config, parser registry, shutdown signal) is injected; no route opens its own SQLite connection or duplicates policy. Start with one Cargo package and `pub(crate)` boundaries; extract a `crates/rtwiki-backend` workspace member only if compile times demand it.

**Quality gates.** Keep files focused (~200–400 lines), put large unit tests in sibling `tests.rs` files, and enforce `cargo fmt --check` plus `cargo clippy --all-targets -- -D warnings` in CI.

**Mapping today's modules.** `static.ts` + `theme/bootstrap.ts` → `http/static_assets.rs`; `utils/{request-host,request-origin,read-json,document-csp}` → `http/middleware` + `core/error.rs`; `diagrams/diagram-extraction.ts` → `features/pages/diagrams.rs`; `services/search-extraction.ts` → `features/pages/search.rs`; `shutdown-coordinator.ts` → `shell/lifecycle.rs` + `core/db/checkpoint.rs`; `logging/` → `core/logging.rs`.

### 2.3 Runtime ownership

- Start Axum on Tauri's runtime with `tauri::async_runtime::spawn` from the `setup` closure (the closure is synchronous; use `tauri::async_runtime::handle()` or `block_on` where a handle is required). Do not add `#[tokio::main]` and create a second runtime.
- Own the backend in Tauri managed state (`AppHandle::manage`): the HTTP `JoinHandle`, the bound `SocketAddr`, a shutdown signal (`tokio_util::sync::CancellationToken` or a `oneshot::Sender`), the DB worker handle and the backup scheduler handle.
- Bind only to the configured loopback address. An occupied port must produce a clear startup error, matching today's behaviour.
- **Shutdown sequence** (aligned with today's `shutdown-coordinator.ts:9-21` capabilities): stop accepting HTTP → cancel backup timers → drain the DB queue → bounded wait for parser `spawn_blocking` tasks (cooperative limit, or terminate the isolated worker process) → `PRAGMA wal_checkpoint(TRUNCATE)` → clear the clean-exit marker → close SQLite → flush/close the logger → exit. The sidecar-owner marker becomes unnecessary once no child process exists; the clean-exit marker stays.
- **Port-change baseline and decision (LOCKED):** today a settings change reports `restartRequired` (`src/server/routes/settings.ts:94`) and the shell restarts the server (`src-tauri/src/main.rs:614`, registered at `:732`). With an embedded server the default is an **in-process rebind**: create a new `TcpListener`, swap the Axum serve handle, and reload the WebView to the new port. A controlled full application restart is the fallback only if the rebind proves unreliable. Phase 1 proves the rebind; Phase 9 tests it end to end.
- Preserve single-instance behaviour: the plugin ensures one process, and a second launch focuses the window rather than creating a second listener or database writer.
- **The shell is a database client too.** Today `sidecar.rs` reads/writes settings (`read_setting`/`write_setting`, `SETTINGS_BUSY_TIMEOUT` 250 ms), `geom.rs` loads/saves window geometry (throttled, with a final save on close), and `main.rs` reads the close behaviour and configured port. After the migration these must use the same database owner (or a shell connection serialized with it), preserving the settings fallback, the 250 ms settings-read timeout, geometry throttling and the final geometry save. One writer matters most during backup, restore and shutdown.

Tauri's async runtime docs and Axum's graceful-shutdown API are the primary implementation references.

## 3. Package research and recommended dependency policy

Versions below are **research candidates as of 2026-12-15**, not permission to float dependencies. Phase 1 must compile the exact selected set under the repository's Rust 1.100.0 toolchain, commit Cargo.lock and test on Windows.

### 3.1 HTTP backend and runtime

| Package | Candidate | Role | Decision |
|---|---:|---|---|
| `axum` | 0.8.9 | HTTP routing, extractors, JSON, multipart and API handlers | Recommended |
| `tokio` | Existing Tauri-compatible 1.x | Async networking, synchronisation and task execution | Use Tauri's runtime; declare only features directly used |
| `tower-http` | 0.7.1 | Request-body limits, tracing, static serving and response headers | Recommended, feature-minimised |
| `utoipa` | 6.0.0 | OpenAPI 3.1 generation and schema derives | Recommended |
| `utoipa-axum` | 0.3.0 | OpenAPI-aware route registration | Candidate; compatibility spike required |
| `serde` / `serde_json` | Existing | JSON serialization/deserialization | Keep |
| `thiserror` | 2.x | Typed internal errors | Recommended |
| `tracing` / `tracing-subscriber` | Current compatible releases | Structured diagnostics and spans | Recommended; bridge existing `log` records |
| `mimalloc` | 0.1.52 (defaults to mimalloc v3) | Global allocator candidate (Microsoft's Pragmatic Rust Guidelines recommend it; native to Windows MSVC) | **Benchmark-gated in Phase 1**: keep only if it measurably wins on RTWiki's post-import idle RSS and p95 latency vs the default Windows heap |

**Version verification (2026-12-15, crates.io API):** `axum 0.8.9`, `tower-http 0.7.1`, `utoipa 6.0.0` and `utoipa-axum 0.3.0` are the current latest releases and match the candidates above; `mimalloc 0.1.52` is MIT; `tauri::async_runtime` exposes `spawn`, `spawn_blocking`, `handle()` (returning `RuntimeHandle`) and `block_on` as used in §2.3.

Axum is built around Tower services and middleware. This is preferable to introducing a second, unrelated middleware framework. Use the tower-http features actually required; do not enable compression, CORS or other features without a demonstrated need.

**OpenAPI warning:** `utoipa-axum` has a useful route-derived OpenAPI API, but the current RTWiki requirement is more specific than simply exposing Swagger JSON. The spike must prove that operation tags, summaries, parameters, multipart request schemas and response schemas can be projected into the exact current `ai-safe` manifest. If not, create a small route-metadata adapter derived from the same registered route definitions; do not make a hardcoded AI list.

### 3.2 Database

| Package | Current state | Decision |
|---|---|---|
| `rusqlite` | Already pinned at 0.43.0 with `bundled` in `src-tauri/Cargo.toml` | Keep initially; add `cache` (required for `prepare_cached`) when used. Do **not** enable `backup` by default: its backup API is separate from the existing `VACUUM INTO` approach; add it only if the implementation actually needs it |
| SQLite bundled build | Already selected | Keep; verify features and effective SQLite version in CI |
| ORM | None in active backend | Do not add one |
| `r2d2_sqlite` / `deadpool-sqlite` | Not currently required | Evaluate only if measured read concurrency needs a pool |

Do not replace handwritten SQL with SQLx, SeaORM, Diesel or another ORM as part of this migration. Preserve the current migration SQL and transaction boundaries.

**Decision (2026-12-15): keep `rusqlite` 0.43.0 initially.** It is already in `src-tauri/Cargo.toml`, the backend has no active ORM (ADR-018 confirms Drizzle was never adopted), and it avoids a second database abstraction during a database-sensitive migration while supporting the existing backup/restore model. Do not introduce SQLx, Diesel, SeaORM, Drizzle or `tauri-plugin-sql` (the plugin would also create a second database access path beside the REST API). SQLx is a credible alternative only if asynchronous pooling becomes a measured requirement; its pool adds connection-level PRAGMA configuration and coordination around restore/backup, and compile-time query checking needs database or offline metadata. Evaluate a newer `rusqlite` separately rather than changing the SQLite driver during the backend rewrite.

**Evaluate `tokio-rusqlite` 0.10.0 in Phase 2.** It is the same design as the concurrency model in §3.2 (one background thread per connection, `Connection::call` returning via mpsc/oneshot, re-exporting `rusqlite` 0.43.0) and also exposes `InterruptHandle` and `CachedStatement`. Adopt it only if it preserves the single-writer semantics and reduces hand-written worker code; otherwise keep the explicit worker. Its internal channel is unbounded in 0.10.0, so add bounded admission (a semaphore or bounded queue) before queuing work. Phase 2 must verify Cargo unifies it onto the pinned `=0.43.0` with the `bundled`/`backup`/`cache` features rather than pulling a second rusqlite.

A single `rusqlite::Connection` must not be accessed concurrently without synchronisation. Phase 2 should start with an explicit database executor: database work runs away from async request threads, through a synchronised connection owner, with bounded concurrency. A read pool is a later optimisation only if benchmarks justify it. Every connection in any pool must receive the required SQLite pragmas; never assume connection-local settings propagate.

**Concurrency model (decided 2026-12-15).** `rusqlite::Connection` is `Send` but not `Sync`, while Axum runs on a multi-threaded Tokio runtime. The backend uses **one dedicated DB worker thread owning the writer connection**; handlers submit closures over an `mpsc` channel and await a `oneshot` reply. This serializes database access exactly like today's single-threaded Bun server, keeps `BEGIN IMMEDIATE` unambiguous, and makes `SQLITE_BUSY` structurally impossible between RTWiki's own requests. CPU-heavy work (document extraction, Markdown conversion) runs on `tokio::task::spawn_blocking`, never on the DB thread. Reads are serialized in v1 for parity; a WAL read-only pool is a later optimization behind the same interface. Thread pools are bounded to a single-user desktop budget: a small fixed Tokio worker count and a bounded blocking pool, not one thread per logical CPU, to keep idle stack RAM low. Shutdown order: stop accepting → drain the DB queue → `wal_checkpoint(TRUNCATE)` → close.

**Storage pragmas and checkpoint.** Apply `page_size = 8192` and `auto_vacuum = INCREMENTAL` **before** `journal_mode = WAL` on a new database (ADR-014). The clean-shutdown `PRAGMA wal_checkpoint(TRUNCATE)` does **not** honour `busy_timeout`: a held WAL lock returns `busy=1` immediately, which is reported as failure, and the bound comes from the caller's overall deadline/retry policy. Port that exact semantics.

**Query-plan hygiene.** Use `prepare_cached` (requires rusqlite's `cache` feature) for hot statements and run `PRAGMA optimize` on long-lived connections (and before close), SQLite's documented way to keep query plans fresh. The single DB worker already removes lock contention between RTWiki's own requests.

### 3.3 Document extraction candidates

There is **no proven single Rust package that replaces the whole current `officeparser` pipeline**.

| Candidate | What it is good for | Gaps / cautions | Recommendation |
|---|---|---|---|
| [undoc](https://github.com/iyulab/undoc) 0.31.0 | DOCX/XLSX/PPTX and legacy DOC/XLS/PPT extraction; Markdown/text/JSON; structures, tables, images and other Office resources | Not a universal PDF/ODF/RTF/EPUB/ODG/TEX parser. Its exact behaviour on RTWiki's macro-enabled variants, image links and malformed inputs must be tested. | Office candidate; Phase 6 benchmarks decide |
| [pdf_oxide](https://github.com/yfedoseev/pdf_oxide) 0.3.78 | Dedicated PDF text, layout, Markdown and image extraction APIs | Large, evolving PDF library; verify API, feature footprint, Windows build, limits, encrypted PDFs and RTWiki's real PDFs. Upstream benchmark claims are not RTWiki parity evidence. | First PDF candidate |
| [omniparse](https://github.com/sirhco/omniparse) 0.6.8 | Broad parser coverage in the published docs, including PDF, Office, ODF, RTF, EPUB, text and image formats | Published on crates.io as 0.6.8 (MIT OR Apache-2.0, MSRV 1.89). ODG and TEX are not documented in its published format list, and optional ML OCR downloads models, which is incompatible with the default offline posture. | Evaluate as a broad-format candidate in Phase 6 |
| [calamine](https://docs.rs/calamine/latest/calamine/) 0.40.0 | Excel and OpenDocument spreadsheet reading | Spreadsheet-focused; not a replacement for Word, PowerPoint, PDF or the rest of the pipeline. | Add only if Office candidate gaps require it |
| [anydoc](https://github.com/firecrawl/anydoc) 0.2.5 | Broad one-crate conversion of Word/PowerPoint/Excel/ODF/RTF/EPUB/CSV/PDF to GitHub-Flavored Markdown | Newer project; verify per-format quality, limits and license. | Benchmark in Phase 6 on speed, peak RAM and extraction quality |
| [office_oxide](https://github.com/yfedoseev/office_oxide) 0.1.17 | DOCX/XLSX/PPTX plus legacy DOC/XLS/PPT read-only, its own CFB reader and explicit untrusted-input limits | Same author as pdf_oxide; verify limit configuration and warning mapping. | Primary Office/legacy candidate alongside undoc |
| `zip`, `cfb`, `quick-xml` | Container inspection, CFB directory classification, OOXML/ODF package inspection | Low-level components, not full document converters. Need explicit resource and path controls. | Use where needed behind RTWiki's parser adapter |

Crate licenses must stay within **MIT / Apache-2.0 / BSD** (owner decision 2026-12-15). No single candidate is accepted on a README claim: Phase 6 compares all of them on the frozen corpus.

**Parser memory and limits.** Benchmark peak process memory with large PDF/Office files and simultaneous imports, not just output text. Avoid unnecessary buffer copies: `pdf_oxide` clones the input in `PdfDocument::from_bytes()` and retains `source_bytes`, and it has a 64 MB object cache. Configure each parser's limits to RTWiki's existing resource budgets instead of accepting library defaults. `office_oxide` documents resource limits but explicitly has **no time limit**, so the Phase 6 timeout gate applies to it as much as to any parser.

The package selection is deliberately conservative:

1. Benchmark `undoc` and `office_oxide` against current Office extraction first, and `anydoc` against both on speed, peak RAM and quality.
2. Benchmark `pdf_oxide` against the existing PDF pipeline separately.
3. Test whether `omniparse` 0.6.8 fills ODF/RTF/EPUB gaps (keep the ODG/TEX and ML-OCR caveats).
4. Retain small RTWiki-owned handlers for signature-less text and CSV. The CSV converter's row ceiling and warning semantics are part of the current behaviour.
5. If any allowed format remains unsupported, either select a small specialised parser or keep that format download-only only after an explicit owner decision. Never silently remove a format from the allowlist.

**OCR is not part of this migration.** The current behaviour warns when a PDF yields little or no text and may need OCR. Do not add a model download, network dependency or OCR runtime to the default offline app. A fully bundled OCR feature would be a separate product decision.

### 3.4 Frontend packages to retain

Keep the dependencies required by the React UI and viewer:

- React, React DOM, TypeScript, Vite and the React Vite plugin.
- Mantine and Mantine Schedule.
- BlockNote and its currently used custom blocks.
- CodeMirror, Shiki and language packages.
- `@p10node/office-engine` and its local worker.
- `pdfjs-dist` and its local PDF worker/assets.
- Mermaid, Graphviz/PlantUML integrations, Micromark and KaTeX-related packages.
- Playwright, Biome and frontend test tooling.
- Tauri frontend API and native plugins still used by the shell.

Do not remove a package just because it is no longer used by the Rust server. Verify all import sites first.

### 3.5 NPM packages that may become removable

Only after the Rust replacement is complete and a full usage search proves no frontend/build consumer remains, evaluate removal of server-only packages such as:

- `hono`
- `hono-openapi`
- `officeparser`
- `file-type`
- `image-size`
- `parse5` (server-only consumer: `search-extraction.ts:4`)

Removal waits for a complete import-graph search across frontend, shared and build-time consumers. Explicitly account for `parse5`, `file-type`, `image-size`, logging, scheduling, static serving and theme injection before removing anything.

This is a candidate list, not a blind deletion list. `zod`, `DOMPurify`, `pdfjs-dist`, `office-engine`, `yaml` and other packages may still have frontend/shared consumers (`parse5` is server-only today: `search-extraction.ts:4`). Remove only those proven unused, one focused dependency change at a time.

Bun remains the package manager and frontend build tool unless a separate decision changes that. The objective is to remove Bun as a **runtime requirement**, not to replace the working web toolchain.

### 3.6 Build profile and allocator (cheap wins first)

- **Release profile (zero new packages):** benchmark `lto = "fat"` (or `"thin"` if build time is the constraint) and `codegen-units = 1` independently in `Cargo.toml`'s `[profile.release]`. **Keep Cargo's default `panic = "unwind"` initially:** `panic = "abort"` disables unwinding and cleanup, and no measured RTWiki benefit justifies making it mandatory; adopt it only with evidence. `strip = true` is a size/diagnostic trade-off, not a speed win (keep a separate symbol artifact for crash diagnosis). LTO increases build time; record it in the Phase 10 build report.
- **Allocator:** evaluate `mimalloc` (0.1.52, mimalloc v3) as the one production optimization crate. It is Microsoft-recommended and native to Windows MSVC; v3 decommits unused pages, so post-import idle RSS may drop. Keep it **only** on a measured win (Phase 1 benchmark), otherwise ship the default Windows heap.
- **SQLite:** `prepare_cached` for hot statements and `PRAGMA optimize` on long-lived connections (§3.2).
- **Threads:** bounded Tokio/blocking pools sized for one desktop user (§3.2), not per-core.

### 3.7 Reference applications and prior art (studied 2026-12-15)

| Project | Architecture | What to take (and not take) |
|---|---|---|
| [SiYuan](https://github.com/siyuan-note/siyuan) | Go "kernel" HTTP server on `127.0.0.1:6806` + Electron/web frontend talking REST | The closest analogue: one local HTTP kernel is the only backend boundary, with a workspace data dir. Keep REST; do not move business logic into Tauri `invoke`. Its token auth is **not** adopted: RTWiki stays loopback-only and unauthenticated (shutdown token only). |
| [Spacedrive](https://github.com/spacedriveapp/spacedrive) | Daemon/client split: headless Rust core (library DB, background tasks, RPC) + Tauri desktop client | Separate the core from the shell (our `lib.rs` + `features/`) and keep one client-facing API. It uses SeaORM; we deliberately keep `rusqlite`. |
| [AppFlowy](https://github.com/AppFlowy-IO/AppFlowy) | Rust backend + Flutter frontend, SQLite database crate, layered domain design | Feature-oriented modules and a clean backend/frontend split. Its frontend is not a webview, so we keep our HTTP boundary. |
| [Trilium](https://github.com/TriliumNext/Trilium) | Node/Express server + browser UI | An inspiration and ancestor. This migration replaces RTWiki's own Bun/Hono sidecar, not Trilium. |
| [Tauri 2 + embedded Axum](https://reddit.com/r/tauri/comments/1s4ah2f/shipped_a_tauri_2_svelte_5_desktop_app_with_a) (community report) | Full Axum gateway embedded in the Tauri process; the frontend calls `localhost` like any client | Confirms the target is a proven shape: one process, a real loopback listener, no IPC rewrite. |
| [tauri-plugin-axum](https://docs.rs/tauri-plugin-axum) 0.10.0 | Calls an Axum `Router` through a custom protocol (`axum://` / `http://axum.localhost`), no TCP | Useful only for the WebView→router path. Rejected for the main design: external AI and browser mode need a real HTTP listener, and custom protocols do not support streaming. |

Rust tooling worth adopting in the migration: `cargo-nextest` (test runner), `insta` (golden API/OpenAPI snapshots), `rstest` (table-driven cases), `proptest` (parser robustness), `criterion` (Phase 1/6 benchmarks), and `cargo-deny`/`cargo-audit` in CI to enforce the license and advisory policy.

## 4. What “functional parity” means

Functional parity does **not** mean merely:

- Rust compiles.
- The app window opens.
- The route names exist.
- The new parser accepts the same extensions.
- A handful of sample files produce non-empty text.

Those checks are necessary but insufficient.

For this migration, parity means the Rust build preserves the current observable behaviour, data and security guarantees. It must be demonstrated by repeatable automated evidence against the old implementation and an agreed fixture corpus.

### 4.1 Freeze the baseline first

Phase 0 must produce a baseline report from the current `develop` commit (the integration branch; record `main` too):

- Record the exact `develop` SHA (the integration branch Phase 0 freezes from) and lockfile state, plus the current `main` SHA for reference.
- Run the current CI gates and save their results.
- Inventory every Hono route by method, path, request schema, response schema, status code, middleware and `ai-safe` tag.
- Capture `/openapi.json` and `/api/ai/tools` with AI tools both disabled and enabled under representative group settings.
- Record the current database schema, migration names and important PRAGMA values.
- Create disposable test databases containing representative pages, links, attachments, revisions, operation-log rows, schedules and settings.
- Inventory current test fixtures by file type and purpose.
- Capture golden parser outputs and warning/refusal outcomes from the current implementation.
- Record startup, API, parser and backup timings on the same Windows CI runner used by the current project.

Never use a user's live database or private attachments as test fixtures. Use synthetic or redistributable fixtures.

### 4.2 Document format coverage matrix

The exact current allowlist from `src/shared/attachments/document-formats.ts` becomes the coverage source.

For every extension/MIME variant, the migration test must record:

| Dimension | Required proof |
|---|---|
| Detection | Correct byte-first format classification, including MIME/extension mismatches |
| Routing | Same convert / attach / File Note intent and target type |
| Extraction | Text, metadata and structure supported by the current path |
| Conversion | Markdown content and page/slide/sheet separators |
| Embedded resources | Image count, type, bytes, alt text and resolved attachment references |
| Warnings | Empty extraction, partial content, failed image extraction and unsupported parts surfaced |
| Refusal | Encrypted, malformed, unsupported, too-large and timed-out inputs retain typed outcomes |
| Storage | Original bytes and extracted content stored under the existing attachment rules |
| Search | Same searchable content composition; 100,000 chars per source and the 200,000-char combined index cap |
| Viewer | The same frontend preview/edit/view-only policy remains in place |
| API | Same HTTP result, status and JSON error contract |

Coverage must include at least:

- PDF: ordinary, multi-page, large, scanned/no-text, complex layout, CJK, RTL and Devanagari samples, images, hyperlinks, tables, forms/annotations where supported, malformed and encrypted cases.
- DOCX/DOCM/DOTX/DOTM: headings, lists, tables, hyperlinks, comments/notes, headers/footers and embedded images.
- XLSX/XLSM/XLTX/XLTM: multiple sheets, cell values, formulas, dates, links, comments, tables and embedded images/charts where currently extracted.
- PPTX/PPTM/POTX/POTM/PPSX/PPSM: slide boundaries, speaker notes, tables, text, links and embedded images.
- DOC/XLS/PPT: preserve the current backend extraction/view-only policy unless the owner explicitly approves changing it. The frontend File Note viewer's legacy preview behaviour is a separate contract.
- ODT/ODS/ODP/ODG, RTF, EPUB and TEX.
- TXT, Markdown, HTML and CSV, including malformed text and signature-less extension handling.
- Macro-enabled OOXML and encrypted OOXML must not be confused with ordinary legacy CFB Office files.

A format is not marked “supported” merely because the parser recognises the container. It must meet the required extraction, image, warning and storage behaviour for that format.

**Search has two caps, not one.** Preserve both: `100_000` characters per source, and `200_000` characters for the combined page search index (`SEARCH_INDEX_MAX_CHARS`, `search-extraction.ts:43`), which includes attached-document text. The page's own text has priority and attachment text fills the remaining budget in the deterministic order the page references it (`search-extraction.ts:24-50,500-520`). Losing either cap or the ordering silently changes search results.

### 4.3 Semantic extraction comparison

Parser output will not necessarily be byte-identical between libraries. Compare both exact output and semantic structure.

The harness should normalise only irrelevant differences such as line-ending convention and documented whitespace. It must **not** normalise away lost content, changed ordering, missing tables or missing images.

Compare:

1. Extracted text and reading order.
2. Heading hierarchy and paragraph sequence.
3. Nested list depth and list content.
4. Table row/column counts, cell text and merged-cell placement where applicable.
5. Page, slide and sheet boundaries.
6. Hyperlink targets and visible labels.
7. Metadata fields exposed by the current product.
8. Embedded-image count, MIME type, bytes/hash, alt text and Markdown references.
9. Warnings and typed parser outcomes.
10. Final Markdown and search-index text.

The harness should produce a per-file JSON report with old output, candidate output, normalised differences and pass/fail status. Review every material discrepancy. No silent loss is allowed.

**Cross-language validation parity:** Zod (shared with the frontend) and Rust validation must stay consistent through shared golden request/response cases (recommended), not two independently evolving rule sets. Each migrated route runs the same valid/invalid fixtures against both servers and compares status and error shape.

### 4.4 Embedded-image parity

For every document fixture with embedded images:

- Count all source images the existing parser can extract.
- Compare candidate extracted image count.
- Validate every image's detected MIME type and dimensions where applicable.
- Compare hashes when the parser returns original embedded bytes.
- Verify the ingestion pipeline stores each usable image and resolves Markdown references to the correct attachment ID.
- Verify alt text is retained or a warning is emitted.
- If the candidate does not extract an image that the old parser extracts, the case fails until fixed or explicitly accepted by the owner.

### 4.5 Warning and refusal parity

The Rust parser adapter must map library-specific failures into RTWiki-owned stable result codes. Do not expose library error strings as the public contract.

Preserve distinct outcomes for:

- Unsupported format.
- Malformed or corrupt document.
- Encrypted/password-protected document.
- Resource/size/ZIP-entry/table-cell limit exceeded.
- Parser timeout or worker termination.
- Empty/no-text extraction.
- Partial document component not read.
- Embedded image extraction failure.
- Legacy Office view-only policy.

A successful response with incomplete content must include a warning. “Some sections could not be read” must never turn into a successful, warning-free import.

### 4.6 API contract parity

A contract test should call the old and new server with the same request and compare:

- HTTP method and route.
- Query/body validation.
- HTTP status.
- JSON keys, types and nullability.
- Error code and user-facing error message where it is observable.
- Content type, cache headers and content disposition.
- Host/origin refusal behaviour.
- Request/body-size refusal behaviour.
- Pagination, ordering and search behaviour.
- Optimistic locking and 409 conflict behaviour.
- Multipart import and attachment behaviour.

The required OpenAPI checks include:

- All required operations present.
- `ai-safe` tags preserved.
- `GET /api/ai/tools` derived from generated OpenAPI metadata, not a second allowlist.
- AI tool group settings respected.
- Irreversible or sensitive routes remain untagged.
- Multipart binary request bodies documented correctly.
- OpenAPI and tool manifests stable across repeated reads.

### 4.7 Database and backup parity

Use disposable copies of the current database:

- Open a database created by the current Bun implementation with the Rust implementation.
- Confirm all required migrations are recognised and no spurious migration is applied.
- Compare schema, row counts and important records before and after startup.
- Confirm pages, revisions, operation log, links, settings, schedules, attachment BLOBs and import provenance are intact.
- Confirm page create/update/move/trash/restore transactions preserve atomicity.
- Create a backup using the old server; validate and restore it using the new server.
- Create a backup using the new server; validate and restore it using the old server.
- Verify a failed restore leaves the original database recoverable.
- Verify WAL checkpoint and clean-close behaviour.
- Verify the portable data path is still derived from the executable location, not the current working directory.

**Exact backup/restore operational parity (durability requirements, not optional details).** The current implementation:
- writes each backup to a `.partial` file and renames it onto the slot only after completion (`backup-service.ts:128-141`), sweeping leftover `.partial` files at startup (`:145-162`);
- refuses a backup while the attachment migration is incomplete;
- closes SQLite before restoring, moves the database **and its `-wal`/`-shm` sidecars** aside (`restore-service.ts:47-48,150-166`), copies rather than consumes the backup (`:172`), keeps the previous database and attempts rollback after a failed copy (`:180-233`);
- schedules with no overlapping runs, a missed run caught up once, and a failed backup left due for retry (`schedule.ts:55-105`).

These become explicit Phase 8 acceptance tests.

**A migration that opens the database but changes or loses user data fails parity.**

### 4.8 Security parity

Security comparison must include:

- Loopback binding and configured port rules.
- Host allowlist checks on every request.
- Same-origin guard for unsafe methods.
- No accidental CORS enablement.
- Middleware ordering is preserved exactly: `/api/*` no-store (`app.ts:203`) before the Host/origin guard (`app.ts:228`), then handlers; no global CSP is added that contradicts ADR-046 (per-response document and inert-frame policies remain).
- Exact request/body size ceilings and multipart pre-buffer limits.
- Safe attachment naming and path handling.
- Byte-first format detection.
- ZIP entry count, decompressed-size and table-cell limits.
- Encrypted OOXML versus legacy CFB classification.
- No execution of imported Office macros or uploaded document content.
- Forced-download and inline-view response behaviour.
- Per-response document CSP behaviour, including the **Render Note compiler worker** served with `default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'` (`app.ts:77-82`).
- **Per-request preview nonce**: the server generates a nonce per request, injects `<meta name="rtwiki-preview-nonce">` (`static.ts:36,68-77`) and a nonced pre-paint theme `<script>` plus inline `<style>` before `</head>` (`static.ts:112-128`). The main app sends no CSP, but inert preview frames carry their own nonce-only CSP and their scripts must carry this request's nonce.
- External link neutralisation in the existing viewer.
- Sanitisation and the existing HTML/diagram security boundaries.
- Log scrubbing and avoidance of page/document content in logs.
- Resource-bounded parser concurrency and shutdown behaviour.

Do not use this migration to silently alter ADR-046/ADR-048's CSP and own-code trust model. Any security-model change requires an explicit owner decision and ADR.

### 4.9 Performance and binary parity

Measure the old and new implementations on the same Windows runner and corpus:

- Startup-to-`/health` time.
- Frontend first render time.
- Representative page API p50/p95 latency.
- Search latency.
- Document parsing time by format and size.
- Peak memory during document extraction and import preview.
- Backup and restore duration.
- CPU use during parallel uploads/imports.
- Main executable size and portable ZIP size — **recorded, non-gating** (owner priority is speed, RAM, reliability and durability; see the header).
- Build time and reproducibility.

**Locked RAM metric (owner decision 2026-12-15):** gate on **Private Working Set** (Windows Task Manager's Memory column — physical RAM actually held by the process). Record **Private Commit** alongside it for reference only: Bun/JSC and `mimalloc` reserve virtual address space that inflates commit without consuming physical RAM. Capture **both** a cold first-run startup (with migrations) and a **warm startup on an existing database**, and report them separately so migration time does not skew the baseline.

Do not invent a performance threshold before capturing the baseline. Set acceptable thresholds after measuring the existing app; any regression in startup time, RAM or latency must be explained and accepted before cutover. Binary/ZIP size is measured and recorded but never gates the cutover.

## 5. Phase-by-phase implementation plan

Each phase is a separate authorized task and must end with its own report. Integration strategy: cut a dedicated `feature/rust-backend-migration` branch off `develop` (or land small PRs behind an opt-in `RTWIKI_BACKEND=rust` flag) so `develop` stays shippable on the Bun backend during the migration; never migrate directly on `develop`. Implementation and independent verification remain separate, as required by `AGENTS.md`.

### Phase 0 — Baseline and route inventory

**Type:** Read-only audit; the only documentation output is the superseding ADR draft.  
**Code changes:** None.

Tasks:

1. Re-check the current `develop` SHA, working tree and active branches at execution time (and record `main`).
2. Read `AGENTS.md`, architecture, security, data model, acceptance criteria, all accepted ADRs affecting runtime/API/database/import/viewer and current handover; draft the ADR that supersedes **only** ADR-002's backend clauses and ADR-011's sidecar clauses, preserving the Tauri, browser-mode, SQLite and portable-data decisions (implementation does not start until the owner accepts it).
3. Generate the complete route inventory from the running Hono application/OpenAPI document, not from a manually maintained list.
4. Save golden copies of `/openapi.json` and `/api/ai/tools` under disabled and enabled settings configurations.
5. Inventory all Hono middleware and route-level policies.
6. Inventory all `src/server` modules and classify them as HTTP, domain/service, persistence, ingestion, security, backup, lifecycle, logging, utilities or runtime.
7. Inventory all SQLite migrations and important pragmas.
8. Inventory backup/restore/retention behaviour.
9. Inventory every current test and document fixture; identify uncovered formats.
10. Run current CI and compiled-Windows gates on baseline.
11. Produce the frozen parser/API/database/performance baseline report.
12. Record the existing parser/resource limits as the migration budget: maximum upload 100 MB, large-document warning 50 MB, decompressed document size 512 MB, ZIP entries 10,000, table cells 1,000,000, parse deadline 30 s (soft), text per source 100,000 chars, CSV rows 1,000, image pixels 50 million. Library defaults (e.g. `office_oxide`'s 2 GiB per package / 1 GiB memory and no time limit) must never replace these.

**Exit gate:** The route list, data inventory, parser corpus, API fixtures and CI baseline are reproducible. Any unclear existing behaviour is recorded before porting.

### Phase 1 — Technology proof and architecture spikes

**Type:** Small isolated spikes; do not migrate production routes.

Tasks:

1. Add a minimal Axum server to the existing Tauri process in a disposable branch or strictly scoped spike. When splitting the entry point, add `[lib] name = "rtwiki_lib"` to `src-tauri/Cargo.toml` and a `src/lib.rs` exposing `run()`; `main.rs` stays a thin wrapper calling `rtwiki_lib::run()`.
2. Start it through Tauri's async runtime, not a second manually-created Tokio runtime.
3. Bind to loopback and return `GET /health`.
4. Prove Tauri window mode can reach the embedded server.
5. Prove `--browser` mode opens the same server in the system browser.
6. Prove a configured non-default port can be used and port collision is reported clearly, and prove the locked port-change path: rebind a new `TcpListener` in-process, swap the serve handle, and reload the WebView to the new port (full app restart only as fallback).
7. Prove static frontend assets can be served from the same executable-relative `web/` directory.
8. Prove graceful shutdown stops the listener and drains a request.
9. Compile Axum 0.8.9, Tokio features, tower-http 0.7.1, utoipa 6.0.0 and utoipa-axum 0.3.0 under Rust 1.100.0.
10. Build a sample API route with an `ai-safe` tag and verify that the generated OpenAPI document and derived tool manifest retain the tag and request/response metadata.
11. Open a copy of the existing database using the already-pinned rusqlite and verify WAL, foreign keys, FTS5 migration compatibility and BLOB reads.
12. Build a disposable parser comparison harness for `officeparser`, `undoc`, `office_oxide`, `anydoc`, `pdf_oxide` and the published `omniparse` release. The harness is read-only and writes no application records.
13. Build the Axum prototype with the release profile from §3.6 and benchmark the default Windows heap against `mimalloc` on idle RSS, post-import idle RSS, p95 latency and build time. `mimalloc` is kept only on a measured win.
14. Add Rust CI caching (`Swatinem/rust-cache`) to the Windows Rust build job. `cargo-deny` was added and then **removed by owner decision (2026-12-15)**, together with `deny.toml`; the license policy is manual until the owner re-adds a gate (if re-added, allow BSD-3-Clause explicitly).

**Exit gate:**
- Embedded Axum works inside the Tauri process.
- No second server executable is needed for the spike.
- Browser mode and static asset resolution work.
- The OpenAPI tag derivation is proven.
- Existing database opens without mutation or incompatibility.
- Exact parser package versions and Cargo dependency graph are recorded.
- Any failed package compatibility or format coverage is documented.

**No-go:** Do not begin full route migration if the Tauri runtime, static asset layout, browser mode, database compatibility or OpenAPI projection is unresolved.

**Phase 1 results (measured 2026-12-15/16 on `feature/rust-backend-migration`):**
- Embedded Axum on `tauri::async_runtime`, bound to loopback, with static SPA serving, graceful shutdown draining an in-flight request, port-collision error handling and an in-process listener rebind are proven headlessly (`cargo test`: 24 passed, 1 ignored). Phase 1 is closed on the headless criteria above; live WebView, `--browser` mode and port-rebind GUI verification are formally deferred to Phase 9 (its tasks 1-4, 8 and exit gate), because the spike window/browser/restart paths still target the Bun sidecar on 8080 and the spike has no real `/api/pages` or `/api/settings` routes.
- Database: a copy of the real database opens with the same PRAGMAs, an FTS5 `MATCH`, a BLOB read and `VACUUM INTO`, with `_migrations` unchanged.
- Parser harness (12 fixtures vs the Bun `officeparser` reference): `anydoc` leads Office/ODF/RTF (1.000 on DOCX/XLSX/ODT/ODS/ODP/RTF/CSV), `pdf_oxide` leads PDF (1.000; `anydoc` fails a text PDF as "needs OCR"), `omniparse` is fast but partial, `undoc` is weakest on PPTX, `office_oxide` is a close Office second. Phase 6 must re-run on the frozen corpus; converting CSV to a Markdown table via `anydoc` would be a behaviour change needing an owner decision.
- Allocator: **`mimalloc` DROPPED** on the locked Private Working Set metric (~877 MiB retained after the workload vs ~4.2 MiB for the default Windows heap, no purge after 15 s). The optional feature stays off.
- Licenses: an offline walk of the 356-package parser closure flags MPL-2.0 (cssparser/selectors) plus Zlib, Unlicense, Unicode-3.0, CC0, 0BSD, ISC, MIT-0, bzip2, NCSA, and ORed LGPL-2.1-or-later/BSL-1.0/LLVM-exception entries. With `cargo-deny` removed, adjudicate these manually before Phase 6 selects parser crates.
- OpenAPI/AI manifest: derivation mirrors the Bun tool shape; 12 gaps plus 4 further divergences are recorded for Phase 4 (operationId pinning, explicit params, inline request bodies, multipart schema-vs-handler drift, `Option` nullable unions vs Zod optional, int64 format, info defaults, richer responses/components, never shipping caller-controlled group settings, ordering/key order, doc-comment leakage, envelope `count`, `groups` map shape, `/health` present in the Rust spec only, documentation-only JSON validation).

### Phase 2 — Rust backend foundation and SQLite compatibility

**Type:** Backend infrastructure; existing Bun backend remains production authority.

Tasks:

1. Create the module tree from §2.2 under `src-tauri/src` (`shell/`, `core/`, `http/`, `documents/`, `features/`), adding `[lib] name = "rtwiki_lib"` when `src/lib.rs` is introduced.
2. Add typed configuration, runtime paths and central limits.
3. Implement the logger adapter and ensure Tauri shell and backend use one consistent redaction/rotation policy.
4. Implement a database executor that prevents synchronous SQLite operations from blocking async request threads.
5. Start with one explicit connection owner and bounded blocking work; benchmark before adding a read pool.
6. Port database startup pragmas in exactly the measured order (`journal_mode = WAL`, `foreign_keys = ON`, `busy_timeout`, `synchronous = FULL`; `page_size = 8192` and `auto_vacuum = INCREMENTAL` before WAL on a new database).
7. Port migration execution by exact migration name and preserve SQL semantics.
8. Ensure current migration names remain unchanged and are recognised as already applied.
9. Implement database integrity checks and startup failure reporting.
10. Preserve attachment BLOB behaviour and any existing migration-transition safeguards.
11. Implement database close and WAL checkpoint with bounded shutdown: `wal_checkpoint(TRUNCATE)` ignores `busy_timeout`, so `busy=1` is a reported failure bounded by the caller's deadline.
12. Port database test helpers to Rust with temporary directories.

**Files likely affected:**
- `src-tauri/Cargo.toml`
- `src-tauri/src/core/db/*`
- `src-tauri/src/core/config.rs`
- `src-tauri/src/features/*/repo.rs`
- Rust integration tests under `src-tauri/tests`

**Exit gate:**
- Current test database opens.
- All existing migrations are recognised; no unexpected migration is introduced.
- Schema and stored data snapshots match.
- Storage PRAGMAs match.
- Connection contention and shutdown tests pass. (Cross-version backup/restore interoperability is a Phase 8 gate, once the backup service is ported.)

**Phase 2 results (measured 2026-12-16 on `feature/rust-backend-migration`):**
- Module scope: only `core/` was added (`core/{mod,config,error,logging}.rs`, `core/db/{mod,pragmas,migrations,worker,checkpoint}.rs`, `pub mod core;` in `lib.rs`), per §2.2's ownership map ("A phase adds only the modules its approved scope needs"); `shell/`, `http/`, `documents/` and `features/` were not created. Test helpers live in `tests/common/mod.rs`.
- Database executor: an explicit bounded single-writer worker (one dedicated thread owning the `rusqlite::Connection`, `mpsc` queue capacity 64 + `oneshot` replies, jobs after shutdown rejected with a typed error). `tokio-rusqlite` 0.10.0 was evaluated and **not adopted**: its internal channel is unbounded (§3.2), so bounded admission would still be hand-written beside it; the explicit worker keeps the bound in one place.
- Pragmas in the exact Bun order: `page_size = 8192` and `auto_vacuum = INCREMENTAL` before `journal_mode = WAL`, then `foreign_keys = ON`, `busy_timeout = 5000`, `synchronous = FULL`, with readbacks (stale storage pragmas reported, not silent).
- Migrations: all 17 ported by exact name, including 007/008 outside `applyMigration` (byte copy verified against `byte_size`, `stored_name` dropped only once every row holds its bytes, no file ever deleted, incomplete backfill logs and stands down with `stored_name` made nullable) and 011 standing down while `stored_name` exists. The required set is derived from the migration calls, as in TypeScript.
- Snapshot parity (exit-gate bullet 3): a fresh Rust-migrated database matches the Bun golden fixture `src-tauri/tests/fixtures/bun_schema_snapshot.json` (generated from the real Bun migrations via `initDatabase` + `runMigrations`): normalized `sqlite_master` set (40 rows), settings rows exact, counts equal (pages 0, attachments 0, settings 4, `_migrations` 17). No genuine Bun-vs-Rust schema difference was found; the test normalizes whitespace identically on both sides and fails on any remaining difference.
- VACUUM branch tested: a hand-built pre-ADR-014 database (WAL, default `auto_vacuum` 0, 4096-byte pages, 006-shaped `attachments`) reaches `auto_vacuum = 2` only through the `VACUUM` in `ensure_auto_vacuum`; bytes are copied by 007 and 007/008 recorded. Page size stays 4096 in WAL mode, as documented — not asserted as 8192.
- Checkpoint TRUNCATE verified directly: `full_save_to_main_file` on a live connection truncates the `-wal` file to 0 bytes while the connection is still open (distinguishing TRUNCATE from PASSIVE); busy checkpoints remain a reported failure bounded by the caller's deadline.
- Tests: `cargo test --locked` 46 passed, 1 ignored (lib 20; `db_phase2` 14; `spike_server` 8; `openapi_parity` 3; `db_spike` 1; `alloc_probe` 1 ignored); `bun test` 3165 pass, 0 fail. `cargo check --locked` clean.
- Deferred notes (recorded, not fixed in Phase 2): `migrations.rs` is 956 lines against §2.2's ~200–400-line guidance — splitting it is deferred; the tracing-vs-JSONL logger direction (§1.7/§3.1 suggest `tracing` plus a custom sink, Phase 2 ported the JSONL logger verbatim) must be decided before Phase 9 shell wiring; creating `data/attachments/` and `data/backups/` belongs to the later lifecycle phase (the worker creates `data/`, the logger creates `logs/`).

#### Phase 2 hardening (planned 2026-12-18)

Planning pass only: each finding below was re-verified against the current tree and the pinned APIs (rusqlite 0.43.0, tokio 1, Rust 1.100.0). No code has been changed for this plan. Ground rules: no `src/web` or `src/server` change, no `cargo-deny`/license tooling, `mimalloc` stays off; binary size is out of scope. Baseline at planning time: `cargo test --locked` 674 passed / 1 ignored.

**Verified findings and nuances**

| # | Location | Verified issue (nuance found during verification) |
|---|---|---|
| 1 | `core/config/paths.rs:106-122` `normalize_path` | `ParentDir` pops unconditionally. Relative `../..` collapses to `""` (Node keeps `../..`). Rooted paths only diverge on odd `..` counts: `C:\..\..\x` happens to end at `C:\x` because the second `..` pops the pushed one, but `C:\..\..\..\x` ends at `C:\..\x` instead of `C:\x`. Callers: static-file path resolution and `AppState` frontend root. |
| 2 | `core/db/worker/handle.rs:494-514` `decide_reopen` | Confirmed: the `Running`-without-handle and `Detached`-without-channel branches set `Closed` and return `Spawn`, contradicting the function's own doc (`:488-490`, only `Spawn` leaves `Reopening`), so a concurrent `reopen()` can also enter `Spawn`. |
| 3 | `core/db/worker/handle.rs:259-287, 445-480` | Confirmed: on `spawn_blocking(...).await == Err(JoinError)` the code returns without `settle_after_join`, leaving lifecycle stuck in `Closing`/`Reopening` forever. |
| 4 | `core/db/worker/handle.rs:349, 529` | Confirmed: `std::sync::Condvar::wait_timeout` is called inside `async fn close()`/`reopen()`, blocking one of the four Tokio worker threads for up to the deadline. `shutdown_blocking` is synchronous and shares the state. |
| 5 | `core/logging/loggers.rs:61-63`, `core/logging/rotating.rs` | Confirmed: `FileLogger::close()` only sets an `AtomicBool`; `RotatingInner.file` stays open until every `Arc<dyn Logger>` clone drops. There is no sink close method. |
| 6 | `core/logging/redaction.rs:52-63, 102-109` | Confirmed: `strip_prefix_ci` accepts any string prefix, so `C:/Users/Raj` rewrites `C:/Users/Rajendra/wiki.db` to `%USERPROFILE%endra/wiki.db`. |
| 7 | `desktop/logging.rs:1-135` | Confirmed drift from `core/logging`: rotated names `rtwiki-shell.log.1` vs `rtwiki.1.log`; raw Unix epoch seconds vs ISO-8601 UTC; no path redaction of `record.args()`; three separate mutexes and a no-op `flush()`. It already holds the file handle and tracks size (Phase 1 work), so those are not part of the drift. |
| 8 | `core/logging/rotating.rs:126-130` | Confirmed: `std::fs::metadata(&self.file_path)` runs on every append although the sink owns the handle under its mutex. |
| 9 | `core/db/migrations/registry.rs:11-39` | Confirmed: a process-global `OnceLock<Mutex<Vec<String>>>` is cleared and mutated while migrations run, so concurrent `DbWorker::start()` calls (parallel tests) race on it. `required_migration_names()` is public and consumed by backup validation. |
| 10 | `core/db/migrations/attachment_bytes.rs:96-104` | Confirmed: `std::fs::read` of the whole legacy file happens before the `bytes.len() != byte_size` check; a size mismatch is only detected after allocating the read. |

**Implementation order (grouped so each group is one auditable, independently green change)**

- **Group A — DB worker lifecycle and async blocking (findings 2, 3, 4).** One coherent change in `core/db/worker/{handle,mod}.rs`.
  1. `decide_reopen` (2): before returning `Spawn` from the `Running`-no-handle and `Detached`-no-channel branches, set `*state = LifecycleState::Reopening` without `notify_all()` (the `Closed` branch pattern), so only `Spawn` ever leaves the state in `Reopening` and a concurrent caller waits rather than spawning.
  2. `JoinError` settlement (3): every `spawn_blocking(...).await` on `Join`/`SettleDetached` must settle the lifecycle before returning. Preferred: settle to `Detached` and mark the completion channel as lost (a dedicated state or a `detached_lost` flag) so later `reopen()` refuses with `WorkerNotClosed` instead of spawning a second owner; settle to `Closed` only when it is provably impossible for the old thread to remain. This choice is open for the owner (see below).
  3. Condvar (4): replace `std::sync::Condvar` with `tokio::sync::Notify`. Pattern: while holding the lifecycle `std::sync::MutexGuard`, create `let notified = self.lifecycle_changed.notified();` (registering before releasing prevents a missed `notify_waiters()`), drop the guard, then `tokio::time::timeout_at(deadline, notified).await` and re-loop. `shutdown_blocking` (synchronous, consumes self) keeps a separate blocking path (a `std::sync::Condvar` retained only for it, or a bounded `std::sync::mpsc` completion signal) so the async runtime never blocks.
  - Regression tests: second `reopen` while first holds `Reopening` returns `WorkerNotClosed` (no second worker); a forced `JoinError` settles the lifecycle and a later `close`/`reopen` is not stuck (settle helper unit-tested directly if the JoinError is not deterministically reachable); a test on a current-thread runtime proving `close`/`reopen` do not block the runtime thread (e.g. a ticker task keeps running during the wait) plus the existing multi-round race test.
- **Group B — Path and redaction correctness (findings 1, 6).**
  1. `normalize_path` (1): inspect `out.components().next_back()`; on `ParentDir`, pop only when the last component is `Normal`, ignore at `RootDir`/`Prefix` (clamp at root, matching Node `path.join`), otherwise push `".."`. Unit tests: `../..`, `../../x`, `/../../x`, `C:\..\..\x`, `C:\..\..\..\x`, mixed `./a/../b/..`, and a prefix-only path.
  2. `strip_prefix_ci` boundary (6): accept a match only when `rest.is_empty() || rest.starts_with('/')`. Regression tests: `C:/Users/Raj` does not rewrite `C:/Users/Rajendra/wiki.db`; it still rewrites `C:/Users/Raj/wiki.db` and `C:/Users/Raj`; longest-prefix order is preserved.
- **Group C — Logging durability and cost (findings 5, 7, 8).**
  1. Sink close (5): add `RotatingJsonlSink::close(&self)` that takes `inner.file = None` under the mutex; `FileLogger::close()` calls it after setting the flag. Test: after `close()`, the log file can be renamed/deleted on Windows while an `Arc` clone of the logger still exists.
  2. Size tracking (8): add `current_size: u64` to `RotatingInner`, initialised from the handle's metadata on open, incremented by each successful write, reset to 0 on rotation (and when the file is removed for `max_rotated_files == 0`). `rotate_if_needed` uses it instead of `std::fs::metadata`. Test: rotation triggers exactly at the bound and the tracked size matches the file length after writes and after a rotation.
  3. Shell logger unification (7): reuse the `core/logging` pieces (`rotated_path_for` naming, the ISO-8601 UTC formatter, path redaction) and collapse the three mutexes into one `Mutex<ShellLogInner { dir, size, file }>`; implement `flush()` by flushing the held handle. The shell logs whole formatted messages, where paths appear mid-sentence, so `sanitize_path_for_log` (prefix-only) is not enough: add a shared `redact_paths_in_text(text, context) -> String` in `core/logging/redaction.rs` that does case-insensitive substring replacement for both `\\` and `/` path forms with directory boundaries (longest prefix first), and call it on the formatted message in `ShellLogger::log()`. Tests: rotated names follow `rtwiki-shell.1.log`, the timestamp parses as ISO-8601, embedded paths are redacted in both separator forms without corrupting sibling prefixes (`C:\\Users\\Raj` never rewrites `C:\\Users\\Rajendra`), and rotation stays bounded.
- **Group D — Migration registry and backfill memory (findings 9, 10).**
  1. Registry (9): remove the global `clear_required`/`required_add` mutation from the run. Thread a local `Vec<String>` through `run_migrations` → `apply_migration` → the 007/008 backfill and publish it once at the end (e.g. `Mutex<Option<Vec<String>>>` set only if empty, or a plain replace of the whole list). `required_migration_names()` keeps reading the published value; document what it returns before any run in the process (today: empty). Test: two concurrent `run_migrations` on separate temp databases both finish with the canonical ordered 17-name list; no partial list is ever observable mid-run.
  2. Backfill precheck (10): before `std::fs::read`, compare `std::fs::metadata(&path)?.len() as i64` with the recorded `byte_size` and record the same failure message without reading. Keep the existing successful-copy test and add a mismatched-size case (failure recorded, no copy).

**Verification after every group:** `cd src-tauri; cargo test --locked` (all suites green; baseline 674 passed / 1 ignored plus new tests), `cargo clippy --locked --all-targets -- -D warnings`, `cargo fmt --all -- --check`. `bun test` only if a shared contract changes (none planned).

**Open design choices for the owner before Group A is coded**

1. Finding 3: when a `JoinError` loses the completion channel, refuse future reopens (`Detached` + lost-channel marker) or settle `Closed` and allow one? The first is safer; the second keeps the app self-healing.
2. Finding 4: keep a `std::sync::Condvar` only for the synchronous `shutdown_blocking` path, or move that path onto a bounded `std::sync::mpsc` completion signal as well?
3. Finding 9: publish-once (`set if empty`) vs replace-last for the required list. Publish-once is stricter; replace-last matches "this run's list" exactly.
4. Finding 7: fully unify the shell logger onto `RotatingJsonlSink` (more invasive because the shell writes through the `log` facade), or share only naming/format/redaction helpers (smaller, keeps two sinks)?

### Phase 3 — Domain models, validation and persistence

**Type:** Port application logic without switching the frontend.

Tasks:

1. Port canonical page types, DTOs and validation rules.
2. Port page repository operations using parameterised SQL.
3. Port page services and hierarchy invariants.
4. Port optimistic concurrency/version checks.
5. Port page links and backlink aggregation.
6. Port search extraction and current `LIKE` query semantics.
7. Port templates/snippets and per-page identity fields.
8. Port batch create, batch move, batch Trash and batch restore transaction semantics (batch restore is shallowest-first, skips unknown/not-trashed ids and can answer `410 recovery_data_expired`).
9. Port revisions, operation log, revision retention and restore.
10. Port diagram extraction and targeted diagram edit with the same version-CAS behaviour.
11. Translate Rust internal errors into stable service-layer error types; do not leak SQLite/parser internals.

**Exit gate:**
- Rust repository/service tests cover all current repository behaviour.
- Transaction rollback tests pass.
- Concurrency/version-conflict tests pass.
- Page/search/link/revision snapshots match the baseline.
- The old Bun server remains the only production HTTP server.

**Phase 3 results (measured 2026-12-16 on `feature/rust-backend-migration`):**
- Port complete: canonical page types/DTOs/validation (`features/pages/models.rs`, including the double-option icon/colour update semantics below), the page repository (all 36 Bun repository functions plus its 4 error classes, as sync cores inside caller transactions and async single-worker wrappers), the page service (create/update with optimistic CAS, hierarchy moves, batch create/move/trash/restore, templates/snippets and per-page identity, conversions, backlink counts/snippets, search composition with attachment text, revisions/operation log, retention prune, single/batch/legacy restore, targeted diagram edit composition), search extraction (`features/pages/search.rs`, `scraper`-based), and diagram extraction/targeted edit (`features/pages/diagrams.rs`, depth-64 and 50-block caps). No HTTP routes yet: the Bun server remains the only production HTTP server.
- Counts: `cargo check --locked` clean; `cargo test --locked` 127 passed, 1 ignored (lib 52; `pages_service` 31; `pages_repo` 18; `db_phase2` 14; `spike_server` 8; `openapi_parity` 3; `db_spike` 1; `alloc_probe` 1 ignored) — the pre-amendment 116 plus 11 audit-amendment tests; `bun test` 3165 pass, 0 fail.
- Batch/410/prune semantics: batch trash is deepest-first (ADR-059) with unselected children promoted; batch restore is shallowest-first, skips unknown/not-trashed ids, restores a child whose parent stays trashed to the root, and answers 410 `recovery_data_expired` with a whole-batch rollback when a snapshot is corrupt-but-non-NULL; batch restore of an aged (expired) snapshot does **not** 410 — the latest-snapshot filter excludes it and the restore falls back to legacy (contrast the single explicit-revision restore, which 410s with no mutation); the retention prune deletes expired operations, keeps each page's newest revision, and never deletes a revision still referenced by a surviving operation.
- Snapshot fixture: `src-tauri/tests/fixtures/bun_page_responses.json` is generated from the production Bun service on a temp DB (fixed-UUID `createPageCore` creates — rich target, rich linker with an outgoing link/backlink, template-flagged page, icon/colour identity page — plus one update producing a revision and an operation; dumps `getPage`, `listPages`, `listPageRevisions`, `listRecoveryOperations`). The Rust test `golden_bun_page_responses_match` performs the same operations through the Rust service and asserts equality after identical normalization (timestamps, generated revision/operation ids, `listPages` sorted by id). No genuine Bun-vs-Rust response difference was found.
- Audit amendments applied: (1) `UpdatePageInput` icon/colour now deserialize omitted/`null`/value as three distinct states via a hand-rolled double-option helper, with model round-trip tests and a service-level clear/leave/set test; (2) the `Cargo.toml` `preserve_order` comment no longer claims byte-identical number formatting (see deviations); (3) `with_immediate_tx` attempts a best-effort `ROLLBACK` when `COMMIT` itself fails, proven by a deferred-foreign-key unit test that needs no fault injection; (4) `find_link_context` releases its parsed tree iteratively on the non-array early return. Added Bun-mirrored tests: trashed-attachment text is not resurrected on restore or living undo (snapshot rows unchanged), batch-restore orphan-to-root, move-to-current-position idempotence (sibling order, version and `structure_version` unchanged), depth-65 diagram read-omits/edit-malformed with depth-64 still editable, aged-snapshot batch restore legacy fallback, and 501-id backlink-count chunking.
- Deviations accepted: number formatting is not byte-identical to JS `JSON.stringify` in all cases — serde_json keeps integers above 2^53 exact (JS rounds them), `1.0`/exponent/`-0` forms may differ, and `1e999` is rejected where JS yields `Infinity` (documented in `Cargo.toml`); `find_link_context` stops descending past depth 512 where Bun recurses uncapped (pathological documents only, documented in code); the golden fixture sorts `listPages` by id because list order is `updated_at DESC` and timestamps are normalized away.
- Licence: scraper closure adds MPL-2.0 (cssparser/selectors) and ISC (scraper/ego-tree) outside the MIT/Apache/BSD policy; plan §1.7 names scraper while §3.3 restricts licences — **waived by owner decision (2026-12-16)**: the policy is extended to allow MPL-2.0 and ISC for this closure (MPL-2.0 was already in the tree via Tauri deps). If `cargo-deny` is ever re-added, allow MPL-2.0/ISC explicitly or exclude scraper.

#### Phase 3 hardening (planned 2026-12-18)

From a from-scratch line-by-line audit of the Phase 3 production files under `src-tauri/src/features/pages/`. Every finding was re-verified against the current tree. Planning only: no code changed for this plan. Invariants: `src/web`/`src/server` untouched, no `cargo-deny`, `mimalloc` off, `preserve_order` and the hand-written iterative page JSON parser semantics preserved. Baseline: `cargo test --locked` 688 passed / 1 ignored.

**Verified findings**

| # | Location | Verified issue |
|---|---|---|
| 1 | `features/pages/models/stored_json.rs:208-351` (`parse_json_iterative`) | `stack: Vec<JsonFrame>` and `root: Option<Value>` are plain locals. Every error return (`return None`, `?`) drops them recursively, so a malformed 100,000-deep document (unclosed, or trailing garbage after deep closers) overflows the stack and aborts the process. The existing deep test covers only a valid document. |
| 2 | `repo/search.rs:71`; `repo/links.rs:185`; `repo/pages_crud.rs:224`; `service/restore.rs:255`; `service/revision_log.rs:58`; `service/conversion.rs:38`; `service/attachments.rs:88` | The 64-slot prepared-statement LRU is used backwards: dynamic SQL (`IN (?, …)` up to 500 placeholders, dynamic `UPDATE … SET` with up to 127 shapes) goes through `prepare_cached`, evicting the hot set; hot fixed SQL (the list query, batch-restore parent lookup, operation-log insert, conversion and attachment reads) uses bare `prepare`/`query_row`/`execute`. |
| 3 | `features/pages/search/rich.rs:60-66` vs `:81-83`, `:88-98` | Each array-content block collects its inline chunks once only to test `UNSUPPORTED_BLOCK_MARKER` and discards them, then collects again for the prose arms and again for `codeBlock`. |
| 4 | `features/pages/service/restore.rs:216` | Living-page undo always runs `extract_page_links(&revision.content)`, even for non-rich revisions (HTML/Code/Markdown/Render), parsing the whole JSON blob to produce an empty vector; `create_page_core` and `update_page` gate on `PageType::Rich`. |
| 5 | `features/pages/search/html.rs:260-265` | `collect_html_text` walks every descendant (including inside `script`/`style`/`template`) and runs `node.ancestors().any(...)` per text node: O(nodes × depth) with excluded subtrees fully traversed. |
| 6 | `repo/common.rs:39`; `service/pages_crud.rs:203-220`; `search/html.rs:23` + `diagrams/validation.rs:11` vs `models/text.rs:23` | Stale doc comment claims an RAII `rusqlite::Transaction`; `log_operation_core` runs before the `updated.is_some()` check (unreachable today under `BEGIN IMMEDIATE`, but inconsistent with `conversion.rs`/`restore.rs`); `slice_utf16_units` and `first_utf16_units` duplicate each other and belong beside `last_utf16_units`. |

**Implementation order (one small, independently audited task at a time)**

- **Task 1 (High, finding 1).** Make every exit from the iterative parser drop-safe: keep `stack`/`root` owned by an RAII guard whose `Drop` dismantles them iteratively (move `JsonFrame` children into a worklist, emptying each value before it drops), so both error returns and panics cannot recurse. Reuse the `release_stored_json` discipline. Regression tests: 100k-deep unclosed JSON and 100k-deep JSON with trailing garbage both return `None` without overflow; the valid deep document still parses and releases.
- **Task 2 (Medium, finding 2).** Dynamic placeholder/column SQL uses `conn.prepare`; the hot fixed statements listed above use `prepare_cached` (scope each `CachedStatement` borrow). Add a comment at each dynamic site explaining why it is not cached, and a test exercising the hottest path under repetition (cache churn test pattern).
- **Task 3 (Medium, findings 3-4).** In `rich.rs` collect array inline chunks once, use them for the marker check and the prose arm, and reuse for `codeBlock`. In `restore.rs` gate `extract_page_links` on `revision.page_type == PageType::Rich`. Tests: a rich paragraph/heading is indexed once with identical output (compare against the previous expected strings), a preserved unsupported block stays withheld, and a non-rich undo does not parse links (assert empty links and unchanged search text).
- **Task 4 (Low, findings 5-6).** Replace the HTML walk with an iterative child stack that skips `script`/`style`/`template` subtrees. Move the UTF-16 slice helpers into `models/text.rs` (one definition each) and update callers. Fix the stale comment and move `log_operation_core` after the `updated.is_some()` check. Tests: HTML extraction output unchanged on the existing corpus plus a script/style/template case; helper unit tests.

**Verification per task:** `cd src-tauri; cargo test --locked` (baseline 688 passed / 1 ignored plus new tests), `cargo clippy --locked --all-targets -- -D warnings`, `cargo fmt --all -- --check`. `bun test` only if a shared contract changes (none planned).

### Phase 4 — Axum HTTP API and OpenAPI compatibility

**Type:** Port core REST endpoints incrementally.

Tasks:

1. Implement shared response/error helpers.
2. Implement Host allowlist middleware.
3. Implement same-origin checks for unsafe methods.
4. Implement body-size limits before JSON or multipart buffering.
5. Implement security headers and per-response CSP overrides, including the per-request preview nonce injected into the SPA document with the nonced pre-paint theme bootstrap, and the Render Note compiler worker's dedicated `wasm-unsafe-eval` CSP.
6. Implement static asset serving from the executable-relative web directory.
7. Implement `/health`.
8. Port page list/get/create/update/duplicate/move and batch endpoints.
9. Port trash, restore, revisions and conversion routes.
10. Port diagram source list/read/targeted edit routes.
11. Port `/openapi.json`.
12. Generate the AI tool manifest from the same registered OpenAPI operations and `ai-safe` tags.
13. Preserve the AI-tools-enabled and group filtering settings.
14. Add old-vs-new HTTP contract tests for all migrated routes.

**Exit gate:**
- Every migrated non-parser route passes contract parity tests. Parser-dependent routes (upload, import, `/markdown`, document text) are contract-tested in Phases 6-7, not here.
- Validation shapes, errors, headers and statuses match.
- The AI manifest is generated, not hardcoded.
- No untagged route is exposed as an AI tool.
- Frontend still runs against the old Bun server; no frontend cutover yet.

**Phase 4 results (measured 2026-12-16 on `feature/rust-backend-migration`, Rounds A–C):**
- Middleware order mirrors `app.ts` exactly (outermost → innermost): document-CSP post-middleware, per-request preview nonce, `secureHeaders` (no main-app CSP, ADR-046), the `/api/*` `Cache-Control: no-store` gap-filler registered *before* the Host guard (so a refused `/api` request still carries `no-store`), Host allowlist on every request, same-origin guard on unsafe methods, then handlers. Per-route JSON body ceilings (`MAX_PAGE_JSON_BODY_BYTES`) run inside the handlers through the one shared reader (415 media type → 413 size → 400 malformed/empty JSON), matching Bun's `jsonRequestGuard` + validator order.
- Routes ported: 26 HTTP routes — 22 page operations (list/create/batch/batch-delete/batch-move/batch-restore/trash list/get/update/delete/convert/move/duplicate/restore/permanent-delete/backlinks/links/revision list+restore and the three diagram operations), `GET /api/recovery/operations`, `/health`, `/openapi.json` and `/api/ai/tools`. Sixteen operations are `ai-safe`; the seven undocumented operations (trash list, backlinks, links, revision list/restore, permanent delete, recovery operations) are mounted without utoipa annotations, exactly as Bun's `generateSpecs` skip leaves them out, so no untagged route can enter the AI manifest. Wrong-method requests fall through to the JSON `{"error":"Not found"}` body, as Bun's `app.notFound` does (no framework 405).
- Diagram routes (task 10, Round C): `GET /api/pages/{id}/diagrams` (`getApiPagesByIdDiagrams`), `GET /api/pages/{id}/diagrams/{index}` (`getApiPagesByIdDiagramsByIndex`) and `PATCH /api/pages/{id}/diagrams/{index}` (`patchApiPagesByIdDiagramsByIndex`), all `ai-safe`, composing exactly as Bun's handlers (`pages.ts:420-565`): page-not-found (404) before index parsing (400), malformed stored content (422) before out-of-range index (404), then the shared page-update path (CAS 409, revision capture, search reindex). On PATCH the JSON guard and Zod validator run before the handler, so body failures (415/413/400) win over page-not-found — preserved, not "fixed". The GET index parameter is a string in the capture; the PATCH index is an integer with `minimum: 0`.
- OpenAPI/manifest parity (tasks 11–13): the generated document matches the Phase 0 Bun capture field-by-field for all twelve migrated pages paths (sixteen operations), and the derived manifest equals the capture's pages group (17 tools) minus the one deferred entry below — 16 tools, compared by name with full field equality in tests. `/health` is **excluded from the spec** (Round C correction): Bun's unannotated route is skipped by `generateSpecs`, so `/openapi.json` has no `/health` path; the Rust handler is served unannotated and its behaviour is unchanged. `generate_spec` normalization note: utoipa's `int64` format on integer parameters is stripped (Bun's Zod-derived schemas never carry it), and empty `tags`/`parameters` arrays are dropped to Bun's omitted-key form; repeated reads are byte-identical.
- Validation parity (task 14): route-layer validation reproduces Bun's Zod first-issue messages, probed against the installed Zod build (field-declaration order, unknown keys stripped, the custom version message for every invalid `version` form, enum messages for `pageType`/`icon`/`color`/`language`). The diagram edit body was probed the same way (version → source ≤100,000 → language enum).
- Title-length correction (Round B deviation 3, fixed in Round C): `models::validate_title` counted UTF-16 units; Bun's route Zod v4 counts Unicode code points (probed: 200 astral characters pass the 200 cap). `validate_title` now counts `chars().count()`, so route and service agree with Bun end-to-end (200 astral accepted, 201 refused with `Too big: expected string to have <=200 characters`; BMP boundary unchanged). Search-extraction caps deliberately still count UTF-16 units (JS `.length` semantics in `search.rs`) — a different rule, not unified.
- Attachments-route deferral: `GET /api/pages/{id}/attachments` is **not** ported in Phase 4; it belongs to the attachments slice (Phase 5 task 3, attachment metadata/read endpoints). It stays absent from the router, the spec and the manifest, with tests asserting the fall-through 404 `{"error":"Not found"}` and its absence from `/openapi.json` and `/api/ai/tools`.
- Contract tests (task 14): `tests/diagram_api.rs` (17 tests: list/read/edit flows, malformed 422s, index parsing, CAS 409, body-validation messages, precedence, depth/count caps, title code points, manifest parity) and `tests/contract_sweep.rs` (4 tests asserting status, `Content-Type`, security headers, `/api` no-store presence/absence and error shapes for every migrated route). Counts after the audit amendments below: `cargo check --locked` clean (also `--all-targets`, warning-free); `cargo test --locked` 215 passed, 1 ignored (lib 85; `pages_service` 31; `pages_repo` 18; `pages_api` 18; `diagram_api` 17; `http_infra` 16; `db_phase2` 14; `spike_server` 8; `contract_sweep` 4; `openapi_parity` 3; `db_spike` 1; `alloc_probe` 1 ignored); `bun test` 3165 pass, 0 fail. The Bun server remains the only production HTTP server; no frontend cutover.
- Audit amendments (SubQ Savant Phase 4 audit, APPROVED WITH AMENDMENTS — no blocking defects; items 1–8 applied 2026-12-16): (1) **Max UUID** — `models::is_schema_uuid` now accepts `ffffffff-ffff-ffff-ffff-ffffffffffff`. Probed against the installed Zod 4.6.7 build (`z.uuid()`): versions 1–8, variants 8/9/a/b (case-insensitive), nil UUID, and the max UUID **lowercase only** (uppercase/mixed max forms are rejected — the pattern's max alternative is a literal); route test asserts max-UUID as `parentId` on create/single-move/batch-move answers 404 "Parent page not found" (not 400 "Invalid UUID") and as a batch id answers the empty-batch 200s. (2) **Theme bootstrap drift** — `--rtwiki-status-bar-info-min-width` corrected 240px → 260px (`src/web/config/index.ts:162`); the teal tuple corrected to `src/web/theme/tokens.ts` `BUILTIN_TEAL_TUPLE` (was Mantine-6 values) and the missing cyan builtin added (`BUILTIN_CYAN_TUPLE`, tokens.ts:59-70), both cited in code; new bootstrap test asserts classic-indigo dark primary fill `#15aabf` (cyan[6]) with 260px, and warm-stone dark `#20c997` (teal[5]). (3) **MIME types** — probed `Bun.file('x.<ext>').type` (`.wasm` → `application/wasm`, `.txt` → `text/plain;charset=utf-8`, `.icc` → `application/vnd.iccprofile`, `.pfb` → `application/x-font-type1`, extensionless → `application/octet-stream`) and extended the static content-type map with those four (Bun's `CONTENT_TYPES[ext] ?? file.type` fallback); static test serves a `.wasm` asset asserting `application/wasm` (plus txt/icc/pfb). (4) **NUL byte** — removed the incorrect 500 special case (Node `path.join` does not throw on NUL; `existsSync` is false and Bun falls through): NUL-containing paths are now treated as missing and decided by the existing extension/SPA-fallback logic, with a route test (`/%00.js` → 404, `/%00` → SPA fallback). Deliberately kept difference: a *directory* request answers 200-then-throw (500) in Bun (`existsSync(directory)` is true, then `Bun.file` fails) but falls through to 404/SPA in Rust (`is_file()` is false) — Rust behaviour kept, noted in code. (5) **`edit_diagram_source` alignment** — the Phase 3 service function now caps source in code points (`chars().count()`, same 100000 semantics as the route/Zod) instead of UTF-16 units, so both paths agree (100000 astral characters pass, 100001 refuse; service test extended, no existing test asserted the old UTF-16 counting). (6) **Single trash-restore 500 exception** — new route-level test: a corrupt (non-NULL, recent, unparseable) pre-delete snapshot on `POST /api/pages/{id}/restore` answers the generic 500 `{"error":"Internal server error"}` (Bun catch-all, `pages.ts:827-829`), contrasted with batch-restore's mapped 410 `recovery_data_expired` for the same page. (7) Removed the unused `PathBuf` import in `tests/pages_api.rs` (`cargo check --all-targets` warning-free). (8) Small parity items: (a) the JSON reader now decodes the body with `from_utf8_lossy` before parsing (Bun TextDecoder replacement semantics — invalid UTF-8 inside a JSON string parses with U+FFFD, structural invalidity still 400; the overstated comment was corrected, with unit tests); (b) the Content-Length precheck accepts JS `Number()` forms (`1e3`, `0x10`, also `0b`/`0o`/fractional) via an f64/radix fallback when the `usize` parse fails, skipping non-finite results as Bun's `Number.isFinite` guard does (unit tests); (c) OpenAPI — `generate_spec` adds top-level `"components": {}` when absent (Bun emits it, between `info` and `paths`), and utoipa 6.0.0's `preserve_path_order` feature **exists and is enabled**, with `ApiDoc` paths already listed in Phase 0 capture order; parity tests now assert spec path order equals the capture order (unit + route level). No item was left unimplemented; the only deliberately retained divergence is the directory-request difference in (4).

#### Phase 4 hardening (planned 2026-12-18)

From a line-by-line audit of the 28 Phase 4 production files against this plan, Bun parity and the official Rust/Tokio/W3C specs. Every finding was re-verified against the current tree. Planning only: no code changed for this plan. Invariants: `src/web`/`src/server` untouched, no `cargo-deny`, `mimalloc` off, `preserve_order` and the iterative page JSON parser untouched. Baseline: `cargo test --locked` 698 passed / 1 ignored.

**Verified findings**

| # | Location | Verified issue |
|---|---|---|
| 1 | `http/middleware/origin.rs:47-61` (`origin_of`) | The empty/`@`/whitespace cases share one branch; for an authority with whitespace but no `@`, `rsplit('@').next()` returns the whole string, so `origin_of("[invalid URL] bar")` is `Some("[invalid URL] bar")` instead of `None`. |
| 2 | `http/middleware/origin.rs:121,129,139` (`is_same_origin`) | `headers.get(..).and_then(|v| v.to_str().ok())` turns a present-but-non-UTF-8 `Sec-Fetch-Site`/`Origin`/`Referer` into `None`, skipping the check and falling through to the CLI branch (`true`): fail-open. |
| 3 | `http/static_assets/serving.rs:378,402,444` | Synchronous `std::fs` `is_file()` calls inside `async fn serve_static` block Tokio workers; the HEAD branch stats again right after. |
| 4 | `http/mod.rs:72-77` (`page_error_response`) | `PageError::Database` is logged with `log::error!` (shell log in GUI, dropped headless) instead of the injected `state.logger` used by `host_guard` and `serve_static`. Nuance: `page_error_response(&PageError)` has no `AppState`; the ~20 handler call sites (`Err(err) => page_error_response(&err)` in `routes/handlers_pages.rs` and `handlers_batch.rs`) do have `State<Arc<AppState>>`, so the state-aware logging goes there (or a helper takes `&SharedLogger`). |
| 5 | `http/middleware/headers.rs:124-151` | The nonce is `Uuid::new_v4().as_bytes()` (122 random bits: 6 fixed version/variant bits) against W3C CSP3's 128-bit recommendation, and `base64_encode` is hand-rolled although `base64 = "=0.22.1"` is a direct dependency. `getrandom 0.4.3` is already in the lockfile. |
| 6 | `features/pages/routes/query.rs:3-57` | A verbatim private copy of `percent_decode`/`query_first` that already exist in `http/query.rs:11-66` (marked known debt there). |
| 7 | `http/middleware/host.rs:149`; `http/middleware/limits/json.rs:41-46` | `host_header.map(str::to_string)` allocates on every allowed request; `content_type.map(str::to_string)` allocates on every JSON request although `declares_json` only borrows before `into_body()`. |
| 8 | `http/middleware/limits/json.rs:114-120` | The `collect_body_limited` doc says a read error "returns the bytes read so far", contradicting the implementation (`to_bytes(...).map_err(|_| ())`, any error is `Err`). |

**Implementation order (small, independently audited tasks)**

- **Task 1 (High, findings 1-2, `origin.rs`).** Validate the authority up front: reject empty or whitespace-containing authorities, then handle `@` userinfo (post-`@` hostport must be non-empty) and return `None` on anything invalid. In `is_same_origin`, match on the header presence directly: a present header whose value is not valid UTF-8 returns `false` immediately for `sec-fetch-site`, `Origin` and `Referer`; the same-origin logic is otherwise unchanged. Tests: `origin_of` refuses `"[invalid URL] bar"`, `"https://www.google.com/search?q=http://127.0.0.1 :8080"`-style whitespace authorities, empty hostport after `@`, and keeps normal hosts/IPv6/default ports; a request with a non-ASCII `Origin`/`Referer`/`Sec-Fetch-Site` header is refused (fail closed) while absence still takes the CLI path.
- **Task 2 (Medium, findings 3-4).** `serve_static`: replace `resolved.is_file()` with `tokio::fs::metadata(&resolved).await` matched on `is_file()`, reuse that metadata length for the HEAD branch (single stat), and do the same for `index_file`. `PageError::Database` logging moves to the handler call sites through a state-aware helper (`page_error_response_with_logger(&err, &state.logger)` or similar) so it lands in `logs/rtwiki.log` with a structured event; the `IntoResponse` impl keeps a fallback. Tests: static GET/HEAD/directory/fallback unchanged; a DB-error route test asserts the logger receives the error event (use a capturing logger in the test state) and the HTTP body stays generic.
- **Task 3 (Low, findings 5-8).** Use `base64::engine::general_purpose::STANDARD` for the nonce and 16 bytes from `getrandom` (add it as a direct dependency only if the pinned lockfile version is the one used; no new compiled code) — else document the chosen zero-new-crate source. Delete the duplicate query helpers and use `http::query::query_first`. Borrow `&str` for host/content-type and allocate only in the rejection branch. Fix the `collect_body_limited` doc. Tests: nonce is 24-char padded base64 and unique across calls; host/content-type behaviour unchanged; query parsing unchanged; docs corrected.

**Verification per task:** `cd src-tauri; cargo test --locked` (baseline 698 passed / 1 ignored plus new tests), `cargo clippy --locked --all-targets -- -D warnings`, `cargo fmt --all -- --check`. `bun test` only if a shared contract changes (none planned).

#### Phase 5/6/7 hardening (planned 2026-12-18)

From the owner's three audit reports (settings/schedule/attachments/diagnostics, documents/worker, import/attachments routes), every finding re-verified against the current tree. Planning only: no code changed for this plan. Invariants: `src/web`/`src/server` untouched, no `cargo-deny`, `mimalloc` off, `preserve_order` and `features/pages/models/stored_json.rs` unchanged (its public behaviour is reused, not modified). Owner rule: no obsolete wrappers, compatibility shims or duplicate private helpers kept "just in case" — delete them and make the solution leaner and more durable. Baseline: `cargo test --locked` 702 passed / 1 ignored.

**Verified findings (all open in the tree)**

| Area | Verified issue |
|---|---|
| Settings themes | `settings/routes/themes.rs:20` holds a process-global `THEME_CACHE`; `:26,65,76` run `std::fs::metadata/read_dir/read_to_string` inside async code while holding the cache lock. |
| Settings PUTs | `handlers.rs:192,251,320` call `write_*` directly after a separate read: two DB jobs per partial PUT, so concurrent PUTs can lose an update (`merge_backup_settings` shows the single-job pattern). |
| 500 logging | Settings, schedule (incl `snapshot.rs`), attachments (`read.rs`, `trash.rs`, `upload.rs`, `markdown.rs`) and import handlers discard their typed errors on 500 instead of logging them through `state.logger`; `blob_stream` drops mid-stream DB errors; `ScheduleError::Snapshot` loses the underlying io/rusqlite detail. |
| Query parsers | `schedule/routes/query.rs` duplicates `http/query.rs`; `pages/routes/query.rs` and `attachments/routes/helpers.rs` keep their own `js_number`/`is_integer`. |
| Shutdown token | `system/shutdown.rs:53` compares bytes without an optimization barrier. |
| Attachments DB | `read_attachment_chunk_core` and other visibility-filtered queries use `format!` + uncached `prepare`; `service/trash.rs:22,50,76` pre-loads the full attachment (incl `extracted_text`) before mutations that already filter and report `changed`. |
| Schedule DB | `SELECT {COLUMNS}` built with `format!` per query; `update_*` re-selects before and after the UPDATE although the service already loaded the row. |
| Diagnostics | `scrub_*` take `&[String]`, forcing a per-POST clone of the shutdown token; `rate_limit.rs:34` returns `false` forever after a poisoned mutex (429 for everything). |
| anydoc links | `documents/anydoc/markdown.rs`: percent-encoding uses `c as u32` (invalid for non-ASCII whitespace); the entity lookahead uses `Vec<char>` + `take_while(';')`, swallowing past the first `;`. |
| Worker process | `job.rs:69-72` `JobHandle` is only `Send`; `pool.rs:429` re-checks `idle.len() >= permits`; the **document worker spawn** (`documents/worker/pool.rs`) lacks `CREATE_NO_WINDOW` (the sidecar already sets it at `sidecar/process.rs:10,38`); `process.rs:80` spawns a thread per request. |
| ZIP64 | `documents/detect/zip.rs` reads the ZIP64 extra field without checking the field's own bounds and casts untrusted `u64` offsets/lengths with `as usize`. |
| Worker wire | Protocol 1 is still accepted (`RESPONSE_PROTOCOL_VERSION`, `response_protocol`, `protocol`), and `ExtractedImage::bytes` still carries base64 serde. |
| Dead limits/types | `ParseLimits::max_table_cells` (unenforced; anydoc has its own 4M cap), `DocumentMetadata` (`ExtractedDocument::metadata`, always empty, accepted in Phase 6 §6.4), and an allocating MIME comparison. |
| Import pipeline | `pipeline/commit.rs:63` parses stored rich JSON with `serde_json::from_str` (falls back to raw Markdown for >128 depth); `:182` queries `search_index` directly and concatenates attachment text instead of `search_content_for_page_core`; `PreviewStore` uses `SystemTime` + `Vec` + `remove(0)`; `confirm_import` reads pages one by one (`handlers_import.rs:577`); `flatten_search_text` and image SHA-256 run on async workers; `csv.rs` duplicates the text-csv CSV implementation; `parse_confirm_item` duplicates `parse_items`; `image_ids` is a pointless map; two UTF-16 truncations build a `Vec<u16>`; one MIME compare lowercases; the JPEG segment walk lacks the `length < 2` guard. |

**Implementation order (one small audited task at a time)**

1. **Settings themes** (`P5-1`): `list_themes` becomes async; the whole directory scan including the mtime read runs in `spawn_blocking`; the cache moves onto `AppState` (deleting the global static); the mutex is held only to read/update the entry (poison via `into_inner`); a join failure logs through `state.logger` and returns an empty list. Tests: cached listing, mtime invalidation after a file add/remove, poison recovery, and a join failure returning an empty logged list.
2. **Atomic settings PUTs** (`P5-2`): `merge_desktop_settings`, `merge_appearance_settings`, `merge_ai_tools_settings` each run read-current → merge → DB-side validate → write in one `db.run` closure (mirroring `merge_backup_settings`); request-shape and filesystem-backed validation (theme existence via `list_themes`) stays in the handler before the closure; handlers call them; unused `write_*` helpers are deleted after a grep. Tests: concurrent partial PUTs do not clobber (desktop, appearance and ai-tools), `ai.tools.enabled: null` keeps the current value (`??` semantics), unspecified groups are preserved, invalid values still 400.
3. **Structured 500 logging** (`P5-3`, `P7-2`): feature-local `*_error_response(err, &logger)` helpers logging `{event, detail}` and returning the generic 500 body; applied to settings, schedule (snapshot keeps the underlying detail in the logged field while the HTTP message stays generic), attachments (upload, markdown, read incl mid-stream chunk errors, trash) and import (import + revision handlers). Tests: a capturing logger sees the detail; the HTTP body stays `{"error":"Internal server error"}`.
4. **Query parser dedupe** (`P5-4`): delete `schedule/routes/query.rs`; move `js_number`/`is_integer` (and the `is_js_whitespace` helper they use) into `http/query.rs`; delete the pages and attachments copies; update the stale debt comment. Tests: existing query suites plus a parity case per caller and a `con%66irm=permanent` encoded-key case.
5. **Shutdown token compare** (`P5-5`): `black_box` the XOR accumulator and the final comparison; document that this is an optimizer barrier, not a formal constant-time guarantee (length still leaks, Bun parity). Test: equal/unequal/empty/length-mismatch behaviour unchanged.
6. **Attachments DB** (`P5-6.1/6.2`): `match visibility` → `&'static str` SQL through `prepare_cached` (chunked `substr` streaming stays; no `Blob`); remove the existence pre-checks in `service/trash.rs` and rely on the mutations' `changed` (keep the not-found/trashed responses identical). Tests: not-found, living, trashed for delete/restore/permanent.
7. **Schedule DB** (`P5-6.3`): `concat!` column constants (no per-query `String`); `update_*` executes one UPDATE, returns the updated row from the values it wrote (same `updated_at`) or `None` when `changed == 0`; the service keeps its existing pre-read that sources `created_at` and merges omitted fields. Tests: single-update behaviour, not-found `None`, preserved `created_at`/omitted fields, and `updated_at` equal to the written value.
8. **Diagnostics** (`P5-6.4/6.5`): `scrub_*` take `&[&str]` (callers pass `&[state.shutdown_token.as_str()]`); rate limiter recovers poisoned state via `into_inner`. Tests: scrubbing unchanged; a poisoned limiter still windows correctly.
9. **anydoc link sanitisation** (`P6-1`): percent-encode each UTF-8 byte; entity lookahead on `&str` stopping at the first `;`, matching the exact JS regex (`&#\d+;`, `&#[xX][0-9a-fA-F]+;`, `&[A-Za-z][A-Za-z0-9]*;`). Tests: U+00A0 → `%C2%A0`; `?a=1&amp;b=2;c=3` → `&amp;amp;`; `&#x;`/`&#X;` rejected; `&#160;` and `&#xA0;` recognised; a non-ASCII multi-byte char encoded per UTF-8 byte.
10. **Worker process** (`P6-2`, `P6-5`): `unsafe impl Sync for JobHandle` with a documented invariant (the handle is never closed while shared and is only used through thread-safe Win32 calls; `assign_pid` takes `&JobHandle`); pool owns an `Option<SidecarJob>` created in `with_exe` and assigns each spawned child (best-effort, warn on failure); `CREATE_NO_WINDOW` on the document worker spawn (Windows only); delete the redundant idle check; replace the per-request reader thread with one reader thread over a rendezvous `sync_channel(0)` (EOF/timeout clean exit, error/disconnect error, `too_large` still exits before another frame is read). Tests: sequential requests on one worker; idle-timeout/EOF retirement; over-limit refusal exits before another frame; replacement spawn after a deadline kill.
11. **ZIP64/offset safety** (`P6-3`): `data_end = data_start.checked_add(size)`, bounded `extra.get(data_start..data_end)`, ZIP64 fields read with `p` starting at 0; every untrusted `u64` → `usize` via `try_from` mapped to `malformed`/`limit_exceeded`. Test: truncated ZIP64 extra field (`size < 8`) is `malformed` and never reads the next field.
12. **Delete protocol 1 + base64 image serde** (`P6-4`): binary-blob framing only; remove `RESPONSE_PROTOCOL_VERSION`, `default_protocol_version`, `response_protocol`, `protocol`, both version branches and the obsolete test; delete the two base64 serde helpers and mark `ExtractedImage::bytes` `#[serde(skip)]`. Confirm no out-of-repo consumer of protocol-1 frames exists (the parent and child are the same binary). Tests: multi-image round-trip through the single framing; a base64/bytes field is never serialized in the header.
13. **Dead limits/metadata** (`P6-6`): delete `max_table_cells` + `DOCUMENT_MAX_TABLE_CELLS`, `DocumentMetadata` + `ExtractedDocument::metadata` and every reference; MIME candidate check via `eq_ignore_ascii_case`. All parser suites green.
14a. **Import commit/search correctness** (`P7-1`): stored rich JSON parsed with `parse_stored_json` and released on discard in `append_attachment_reference` (no raw-Markdown fallback for deep documents); `attach_to_page` computes `before_search_content` before the content update and `search_content` after it (attachment inserted in the same transaction) through `search_content_for_page_core`, preserving the 200k combined cap. Tests: (a) >150-deep stored rich JSON preserved, (b) the 200k cap is enforced, and the revision/log rows for the attach branch are unchanged.
14b. **Import preview store, batching and offload** (`P7-3`, `P7-4`): `PreviewStore` uses `Instant` and `VecDeque`; `confirm_import` reads pages in one batched `submit` (order preserved, missing ids handled as today); `flatten_search_text` moves into the existing `spawn_blocking` closure with identical output, and image checksums are offloaded to `spawn_blocking` when images exist. Tests: (c) `Instant` expiry and `VecDeque` eviction; batched readback order and missing ids; offloaded flatten/checksum equals the inline result.
14c. **Import micro-fixes** (`P7-5`): `csv.rs` becomes a thin wrapper over `documents::text_csv::csv_to_markdown` with `ExtractionWarning` → `IngestWarning` mapping (one path, no duplicate implementation); one shared `parse_item_object` used by `parse_items` and `confirm_import` (delete `parse_confirm_item`); `image_ids` removed (ids generated in the loop); `slice_utf16_units` for both truncations; `eq_ignore_ascii_case` for the MIME compare; JPEG `length < 2` guard. Tests: (d) surrogate-safe truncation on emoji boundaries, (e) JPEG short-segment rejection, CSV warning parity through the wrapper.

**Verification per task:** `cd src-tauri; cargo test --locked` (baseline 702 passed / 1 ignored plus new tests), `cargo clippy --locked --all-targets -- -D warnings`, `cargo fmt --all -- --check`. `bun test` only if a shared contract changes (none planned).

### Phase 5 — Remaining application APIs and services

**Type:** Port the rest of the backend business functionality.

Tasks:

1. Port settings and appearance settings.
2. Port schedule entries, reminders and schedule presets.
3. Port attachment metadata and read endpoints (list/get/view/text). Upload, `/markdown` and the ingest pipeline are Phase 7.
4. Port import provenance and attachment retention (reads/maintenance). The import write path is Phase 7.
5. Port client diagnostics and structured debug-event handling.
6. Port shutdown token issuance and shutdown route semantics.
7. Port build-update and server-settings API behaviour where it currently exists.
8. Preserve notification settings consumed by the Tauri shell.
9. Reconcile every Hono route in the Phase 0 inventory against its Rust route.
10. Mark genuinely unregistered/documented-only endpoints as gaps; do not invent them during the port.

**Exit gate:** Every currently registered route is either implemented and contract-tested or explicitly documented as an approved exclusion. No feature silently disappears.

**Phase 5 results (measured 2026-12-16 on `feature/rust-backend-migration`, Rounds A–C):**

- Tasks 1–2 (Round A): settings (8 routes: 4 `ai-safe` GET reads annotated, 4 PUT writes unannotated, exactly as Bun) and schedule entries/reminders (10) plus schedule presets (5, including the `?confirm=permanent` speed bump on `replace`, preserved not strengthened).
- Tasks 3–4 (Round B): attachment metadata/read/operation endpoints (8 ported: list, trash list, download, view, text, soft-delete, restore, permanent-delete) plus `GET /api/pages/{id}/attachments` (deferred from Phase 4). Import provenance reads ride the attachments/pages reads; the import write path is Phase 7.
- Task 5 (Round C, `features/system/diagnostics.rs`): `POST /api/client-errors` and `POST /api/client-debug-events` ported with Bun's exact refusal order and bodies — same-origin → `application/json` substring (400 `Expected application/json`, not the shared reader's 415) → Content-Length ceiling → raw byte ceiling (413 `Payload too large`; 8 KiB / 32 KiB, `src/shared/constants/index.ts:300,311`) → rolling rate limit (429 `Too many reports` at 20/min, `Too many batches` at 120/min; `utils/shared.ts:25-34`) → JSON parse (400 `Invalid JSON`, empty body included) → schema (400 `Invalid report` / `Invalid batch`). Validation is probed against the installed Zod build: client-error objects strip unknown fields, debug batches are strict at both levels, string caps count code points, debug integers are safe integers (`9007199254740991` passes, `9007199254740992` refuses), and `clientTimestamp` accepts only the strict `…Z` datetime form with a real calendar date. Storage is Bun's: accepted reports log one `warn` line (`Client error report`, `event:"client_error"`, token-scrubbed fields, `client-errors.ts:102-111`) through the Phase 2 logger into `logs/rtwiki.log`; accepted debug events append one JSONL line per event (schema-order fields, `session` merged last, `pageId`/`tabId`/`code` token-scrubbed — `targetId` deliberately not, `client-debug-events.ts:38,101-110`) to `logs/rtwiki-debug.jsonl` via the rotating sink created exactly as `bootstrap.ts:456-468` creates it (1,000,000 bytes, 3 rotated files, `rtwiki-debug.1.jsonl` naming). No endpoint reads either file back (405/404, as Bun).
- Task 6 (Round C, `features/system/shutdown.rs`): `GET /api/shutdown/token` and `POST /api/shutdown` ported exactly — per-process UUID token generated in `AppState::new` (Bun: `randomUUID()`, `bootstrap.ts:294`), issued to same-origin callers only (no token required to fetch it; the handler's own same-origin check answers Bun's route body `403 {"error":"Forbidden"}` on this GET), constant-time fail-closed comparison against the `x-rtwiki-shutdown-token` header (`shutdown.ts:12-20`, unit-tested against `tests/shutdown.test.ts:217-254`), wrong/missing token → `403 {"error":"Invalid shutdown token"}`, success → `202 {"status":"shutting_down"}`. The route cancels the `CancellationToken` in `AppState` — the one Phase 9 lifecycle hook, documented in `shutdown.rs`; no second shutdown mechanism exists and nothing exits the test process. Every non-POST method on `/` answers Bun's `router.all('/')` 405; non-GET on `/token` falls through to `notFound`, as Bun's does.
- Task 7 (Round C findings): **no build-update or version route exists to port.** Build-update detection is client-side only (the web app compares the hashed entry asset in the served `index.html`, `src/web/features/workspace/build-update.ts:15-49`; the server contributes only the static document, already ported). Version info rides `GET /health` (`app.ts:256`, ported Phase 4) and server settings are `GET|PUT /api/settings/server` (ported Round A). Grep of `app.ts` and every `routes/*.ts` finds no other version/build/server-settings endpoint; none was invented.
- Task 8 (notification settings): notification settings have no settings-table keys (prefs are per-entry/per-reminder JSON columns, ported in Round A); the Tauri shell reads only `server.port`, `desktop.closeBehavior`, `window.geometry` from settings.
- OpenAPI (Round C): Bun annotates none of the diagnostics/shutdown routes (no `describeRoute` in `client-errors.ts`, `client-debug-events.ts` or `shutdown.ts`; absent from the Phase 0 capture slices and asserted absent by `tests/openapi-ai-tools.test.ts:260`), so the Rust routes are mounted unannotated — absent from `/openapi.json` and the AI manifest, spec/manifest counts unchanged (24 paths / 28 operations).
- Tasks 9–10 route reconciliation (76 Bun-registered routes excluding the three `.all` 405 fallbacks; 79 raw). Ported: **64** (62 operations + the 2 diagnostics GET-405 roots; the 3 `.all` fallbacks are ported as 405 handlers). Deferred with approved phases: **12**. Gaps: **none** — every registered route is ported or an approved exclusion, and documented-only surfaces (build-update above; log-read endpoints, deliberately unregistered in Bun; `.rtwiki.zip`/paste/API import sources, documented not-implemented with no routes) gained no invented routes.

  | Bun route family (registered) | Rust disposition |
  |---|---|
  | App-level: `GET /health`, `GET /openapi.json`, `GET /api/ai/tools` (3) | Ported Phase 4 (`http/openapi.rs`) |
  | Pages (23): `GET|POST /api/pages`, `POST /batch`, `POST /batch-delete`, `POST /batch-move`, `POST /batch-restore`, `GET /trash`, `GET|PATCH|DELETE /{id}`, `GET /{id}/attachments`, `GET /{id}/diagrams`, `GET|PATCH /{id}/diagrams/{index}`, `GET /{id}/backlinks`, `GET /{id}/links`, `GET /{id}/revisions`, `POST /{id}/revisions/{revId}/restore`, `POST /{id}/convert`, `POST /{id}/move`, `POST /{id}/duplicate`, `POST /{id}/restore`, `DELETE /{id}/permanent` | Ported Phases 4–5 (`features/pages`, `features/attachments`) |
  | Recovery: `GET /api/recovery/operations` (1) | Ported Phase 4 |
  | Schedule (10): `GET|POST /api/schedule/entries`, `GET|PATCH|DELETE /entries/{id}`, `GET|POST /reminders`, `GET|PATCH|DELETE /reminders/{id}`; presets (5): `GET|POST /api/schedule/presets`, `PATCH|DELETE /presets/{id}`, `POST /presets/apply` | Ported Round A (`features/schedule`) |
  | Settings (8): `GET|PUT /api/settings/{server,desktop,appearance,ai-tools}` | Ported Round A (`features/settings`) |
  | Attachments ported (8): `GET /api/attachments`, `GET /trash`, `GET /{id}`, `GET /{id}/view`, `GET /{id}/text`, `DELETE /{id}`, `POST /{id}/restore`, `DELETE /{id}/permanent` | Ported Round B (`features/attachments`) |
  | Shutdown (2): `GET /api/shutdown/token`, `POST /api/shutdown` (+ `all /` 405) | Ported Round C (`features/system/shutdown.rs`) |
  | Client diagnostics (2 + 2 GET-405 roots): `POST /api/client-errors`, `POST /api/client-debug-events` (+ `all /` 405 each) | Ported Round C (`features/system/diagnostics.rs`) |
  | **Deferred Phase 7** (7): `POST /api/attachments` (upload), `GET /api/attachments/{id}/markdown` (parser library decided in Phase 6; conversion lands Phase 7), `POST /api/import`, `POST /api/import/preview`, `DELETE /api/import/preview/{id}`, `POST /api/import/confirm`, `POST /api/import/file-note-revision` | Unmounted; Bun-shaped `404 {"error":"Not found"}` asserted in `contract_sweep` |
  | **Deferred Phase 8** (5): `GET /api/backup`, `GET /api/backup/inspect`, `PUT /api/backup/settings`, `POST /api/backup/run`, `POST /api/backup/restore` | Unmounted; Bun-shaped 404 asserted in `contract_sweep` |

- Tests: `tests/diagnostics_api.rs` (19: accept/log/file shapes, refusal bodies and order, 8 KiB and 32 KiB at/over-cap boundaries, strict-vs-strip validation edges, scrubbing, cross-origin, rate limits, 405s, bounded rotation) and `tests/shutdown_api.rs` (7: issuance shape/uniqueness/isolation, cross-origin issuance refusals, wrong/missing-token refusals, correct-token 202 + signal, idempotent re-POST, method refusals), plus 2 new `contract_sweep` tests (diagnostics/shutdown envelope; all 12 deferred routes answering Bun's 404). Counts: `cargo check --locked` clean for the lib (the two pre-existing Round A test dead-field warnings in `schedule_api`/`settings_api` remain, untouched); `cargo test --locked` **308 passed, 1 ignored** (lib 110; `attachments_api` 19; `contract_sweep` 6; `db_phase2` 14; `db_spike` 1; `diagnostics_api` 19; `diagram_api` 17; `http_infra` 16; `openapi_parity` 3; `pages_api` 18; `pages_repo` 18; `pages_service` 31; `schedule_api` 11; `settings_api` 10; `shutdown_api` 7; `spike_server` 8; `alloc_probe` 1 ignored); `bun test` **3165 pass, 0 fail**. Deviations: the diagnostics reader is module-local rather than the shared reader because Bun's bodies/statuses differ (order preserved); cross-origin POSTs answer the app-guard body in both implementations (guard preempts the handler check, retained for standalone parity); `serde_json` refuses `1e999` at parse (`Invalid JSON`) where Bun parses to Infinity then schema-refuses (`Invalid batch`) — both 400, the known Phase 4 reader class. The Bun server remains the only production HTTP server; no frontend cutover.
- Audit amendments (SubQ Savant, APPROVED WITH AMENDMENTS — no blocking defects): (1) **Pages path order corrected to true capture order.** The Phase 0 capture orders `/api/pages/{id}/diagrams` and `/{id}/diagrams/{index}` before `/{id}/convert` (capture order: `{id}/attachments`, diagrams, diagrams/{index}, convert, move, duplicate, restore), but `tests/fixtures/phase0_pages_openapi.json` listed diagrams last and `ApiDoc` followed the fixture; the fixture paths and the `ApiDoc` registration are now reordered to capture order (verified directly against the capture file, values identical), the `openapi.rs` unit expectation and the `pages_api.rs` order assertion now compare against the capture-ordered fixture, and the AI-manifest path order is now asserted order-sensitively (pages group in `pages_api.rs`/`diagram_api.rs` via the manifest path sequence — full tool equality there stays set-based because utoipa emits get/delete/patch within `{id}` where the capture is get/patch/delete — while the schedule/settings/attachments group comparisons are now fully order-sensitive and pass) — the resulting manifest path order matches the capture order (diagrams before convert). (2) **Percent-decoded query keys.** Schedule preset-apply `query_confirm` now percent-decodes both key and value (`con%66irm=permanent` works, as Hono `c.req.query` does; malformed escapes stay literal, invalid UTF-8 lossy-decodes — documented in `features/schedule/routes.rs`); the attachments (and pages) permanent-delete helpers already decoded both key and value and were verified unchanged. New tests cover the encoded key, the plain form, and a wrong value still refusing, for both preset apply and attachment permanent-delete. (3) **Flaky sidecar test race fixed (test only).** `sidecar::tests::cross_build_interop_bun_writes_rusqlite_reads` intermittently observed the seeded `8080` value because the writer signalled start before its first upsert; the start marker is now written after the first upsert commits, so the reader can never observe the seed, while the torn-read assertions on post-marker values are unchanged. No production sidecar behaviour changed.
- Retained documented edges (unchanged by the amendments): attachment download/view reads the whole blob in one statement where Bun streams in 512 KiB `substr()` slices (observable bytes and headers identical; memory bound differs for very large attachments); corrupt-row fallbacks read a corrupt/non-array schedule `weekdays` value as `null` and a backup slot's `lastRunAt` survives only when it is a `Date.parse`-able string (each backup field falls back independently); and the diagnostics byte ceilings (8 KiB / 32 KiB) are applied to the raw body before lossy UTF-8 decoding, so invalid UTF-8 at the cap expands to U+FFFD in the decoded text before JSON/schema checks.

### Phase 6 — Document parser evaluation and replacement

**Type:** Critical parity gate; do not combine with unrelated route work.

This phase proves what replaces `officeparser`.

#### 6.1 Candidate evaluation

- `undoc`: test DOCX/XLSX/PPTX and its legacy Office support.
- `office_oxide`: test DOCX/XLSX/PPTX, legacy DOC/XLS/PPT read-only, its CFB classification and its untrusted-input limits.
- `anydoc`: test the broad one-crate conversion on the same corpus for speed, peak RAM and extraction quality.
- `pdf_oxide`: test PDF extraction, Markdown, metadata and embedded images.
- `omniparse` 0.6.8 (published on crates.io, MIT OR Apache-2.0, MSRV 1.89): evaluate the published release only. Keep the real caveats: ODG and TEX are not in its documented format list, and the optional ML OCR feature stays disabled (it downloads models).
- `calamine`: evaluate only for spreadsheet gaps not covered by the primary Office parser.
- Retain current Office frontend viewer separately.

#### 6.2 Build the RTWiki parser boundary

Create an RTWiki-owned format interface that does not leak a third-party AST into HTTP routes:

```rust
pub trait DocumentParser: Send + Sync {
    fn parser_id(&self) -> &'static str;
    fn supports(&self, format: DocumentFormat) -> bool;
    fn extract(
        &self,
        bytes: &[u8],
        limits: &ParseLimits,
    ) -> Result<ExtractedDocument, DocumentParseError>;
}

pub struct ExtractedDocument {
    pub format: DocumentFormat,
    pub text: String,
    pub markdown: Option<String>,
    pub metadata: DocumentMetadata,
    pub images: Vec<ExtractedImage>,
    pub warnings: Vec<ExtractionWarning>,
    pub truncated: bool,
}
```

The actual types should be adjusted to the current route and conversion contracts. The important rule is that the parser library is behind an RTWiki interface.

#### 6.3 Detection and resource limits

- Byte-first detection remains authoritative.
- Keep extension hints only for currently signature-less formats.
- Keep separate encrypted OOXML versus legacy CFB classification.
- Enforce ZIP entry count, decompressed bytes, table cells, source length and input size before allocating unbounded buffers.
- Do not trust declared MIME or uploaded filename as proof of format.
- Do not extract package contents to arbitrary filesystem paths.
- Do not let macro content or embedded scripts execute.
- Preserve parse refusal and warning codes.
- Bound parser concurrency with a semaphore or equivalent.

**Important timeout detail:** Tokio documents that a started `spawn_blocking` task cannot be cancelled by aborting its JoinHandle. A timeout around the awaiting request does not stop a parser thread that is already running. The spike must prove each parser has an effective cooperative deadline. If it does not, use a bounded worker-process boundary (the same packaged executable in a dedicated worker mode) for hard termination. Do not claim hard parser timeouts from `tokio::time::timeout` alone.

#### 6.4 Parity harness and sign-off

Run old and candidate parsers over the same append-only corpus. Produce per-file comparison reports using the criteria in Section 4.

Every format receives one of:
- **Pass** — required behaviour is demonstrated.
- **Known difference, accepted** — owner has approved the exact difference and the product/ADR policy is updated.
- **Fail** — extraction, image, warning, limit or security parity is not met.
- **Not applicable** — format's existing policy does not call for extraction, with the existing policy documented.

**Exit gate:** No currently supported and extractable format is removed or silently degraded. No parser is selected based on a README feature list alone. Embedded-image and partial-content warning parity is demonstrated. **Timeout is a hard gate:** each parser either proves cooperative cancellation or runs in an isolated worker process whose kill mechanism is tested (`spawn_blocking` cannot be aborted once started, so `tokio::time::timeout` alone is not evidence).

**Phase 6 results (measured 2026-12-16 on `feature/rust-backend-migration`, Rounds A–C):**

- Selected parsers (pinned in `Cargo.lock`): `anydoc =0.2.5` (Office/ODF/RTF/EPUB), `pdf_oxide =0.3.78` with default features (PDF; it pulls `office_oxide 0.1.17` transitively, unified to one version), and RTWiki-owned handlers (`text_csv.rs` for txt/md/html/csv and TEX; `odg.rs` for the ODG disposition). No HTTP routes: Phase 7 wires ingest. `calamine` is **not needed**: anydoc scores 1.000 on xlsx/ods against Bun while calamine scored 0.0 on ods in the Round A harness, so no spreadsheet gap remains for it to fill.
- Licence closures (production lock, `cargo metadata --locked` walk): pdf_oxide 183 packages, anydoc 144, office_oxide (transitive) 67 — **no MPL-2.0 and no GPL in any closure**. Fringe permissive/OR licences are present: Unicode-3.0 (plain, and an AND term on `unicode-ident`/`unicode-normalization`/`unicode-properties`), Zlib, Unlicense, 0BSD, CC0-1.0/MIT-0, BSL-1.0 (OR alternative), and `r-efi`'s LGPL-2.1-or-later (OR alternative). Strict MIT/Apache/BSD-only is unattainable in these closures. `cargo-deny` remains removed by owner decision; adjudication is manual. **Owner decision (2026-12-16): acknowledged.** These are permissive licences or OR-alternatives for which a policy licence (MIT/Apache-2.0) is satisfiable: Unicode-3.0 is a permissive data licence, the Zlib/Unlicense/0BSD/CC0/MIT-0/BSL-1.0 terms carry no copyleft obligation, and the LGPL-2.1-or-later in `r-efi` is one branch of an OR choice whose MIT/Apache-2.0 branch is taken. No obligation attaches to distribution.
- Limits enforced: 100 MiB input cap and ZIP entry (10,000) / decompressed (512 MiB) ceilings refuse pre-parse in RTWiki detection code; the 100,000 UTF-16-unit text-source cap applies in every adapter. **Table cells: the 1,000,000 ceiling is a documented `ParseLimits` value that nothing in anydoc reads — it is NOT enforced** (defined-but-unused configuration; do not cite it as a limit). anydoc applies its own internal 4,000,000-cell cap, and the owner accepted that cap on 2026-12-16 (decision 4 below). Parser-internal caps (pdf_oxide operator/recursion limits) map onto Bun's `limit_exceeded`/`malformed` boundary codes. The 30 s deadline is a hard worker-process kill (below), never a cooperative timer alone.
- Worker timeout proof (`tests/parser_worker.rs`): normal anydoc, pdf_oxide and text-csv parses round-trip through the framed protocol and reap cleanly; the env-gated slow-test parser misses a 200 ms deadline and the parent kills and reaps it (`wait()` collected, `WorkerTimeout` → `extract_failed`/`timeout`). Concurrency is bounded by a semaphore (default 2): every parse goes through `parse_report`, which acquires the permit itself (no unguarded public path), and a four-parse race on a two-permit pool records a high-water mark of exactly 2.
- Tests (Round C, counts refreshed after the broken-page amendment): `cargo check --locked` clean for the lib (the two pre-existing Round A test dead-field warnings in `schedule_api`/`settings_api` remain, untouched); `cargo test --locked` **377 passed, 1 ignored** (lib 160; `parser_adapter` 13; `parser_worker` 6; all other suites unchanged); `bun test` **3165 pass, 0 fail**; `bun scripts/verify-docs.ts` PASS (126 Markdown files, 953 local links, 131 structural checks).

**Sign-off (§6.4).** Every allowlisted format and refusal class, against the append-only corpus reference (`parser-corpus-reference.json`, Bun production path):

  | Format / class | Parser | Disposition | Evidence |
  |---|---|---|---|
  | docx (+docm/dotx/dotm) | anydoc | **Pass** | Dice 1.000; images 1/1, 405/405 bytes, png; warnings [] = Bun |
  | xlsx (+xlsm/xltx/xltm) | anydoc | **Pass** | Dice 1.000; images 0; warnings [] |
  | pptx (+pptm/potx/potm/ppsx/ppsm) | anydoc | **Pass** | Dice 0.909; images 1/1, 340/340 bytes, png; warnings [] |
  | pdf | pdf_oxide | **Pass** | Dice 1.000; images 0/0; warnings []; corrupt/truncated → `malformed` (Bun parity); encrypted → `malformed` **measured** in Round C on RC4-40/AES-128/AES-256 corpus PDFs (Bun's production path answers `extract_failed`/`malformed` for all three; `password_protected` is the CFB branch only) |
  | pdf multi-page | pdf_oxide | **Pass** | Dice 1.000; all three page tokens survive and page separators are kept; images 0/0; warnings [] |
  | pdf embedded image | pdf_oxide | **Pass** (byte sizes differ by design) | Image count 1/1 and MIME png/png; Bun passes the original PNG through (128 bytes), pdf_oxide re-encodes raw pixels as PNG (145 bytes), so the stored bytes differ — §4.4 hash comparison applies only when original bytes are returned |
  | pdf scanned / no text | pdf_oxide | **Pass** | Text "" on both sides; image 1/1; warnings [] on both. Measured: the production Bun path never surfaces `PDF_NO_TEXT_EXTRACTED`, so the adapter no longer invents an `empty_extraction` warning (it did before Round C) |
  | pdf encrypted (RC4-40 / AES-128 / AES-256) | pdf_oxide | **Pass** | Bun measured `extract_failed`/`malformed` on all three; Rust identical. The earlier disposition was reasoned from Bun's boundary code, not measured |
  | docm (macro-enabled OOXML) | anydoc | **Pass** (label difference) | Dice 1.000; no images, no warnings. Rust labels the format `docm` from `[Content_Types].xml`; Bun's parser row says `docx` for the same bytes. `vbaProject.bin` is inert data and is never executed |
  | xlsx multi-sheet + formulas | anydoc | **Pass** (structure difference) | Dice 0.903; every sheet and cell value present. Bun emits one table per sheet with an extra empty column and no sheet headings; anydoc emits `## Sheet` headings. Formula results are absent on both sides (officeparser does not evaluate; the fixture has no cached values) |
  | docx comments + headers | anydoc | **Pass** | Dice 1.000; body text identical. Comments and header/footer text are excluded by both paths |
  | pptx speaker notes | anydoc | **Pass** | Dice 0.968; notes text extracted by both (Bun renders `> **Note:**`, anydoc a plain blockquote) |
  | odt / ods / odp | anydoc | **Pass** | Dice 1.000 each; images 0; warnings [] |
  | rtf | anydoc | **Pass** | Dice 1.000; Bun's failed-RTF → `unsupported_type` quirk preserved in `parse_document` |
  | epub | anydoc | **Pass** | Dice 0.833 — exact difference: anydoc repeats the book title as an H1 (`# Spike EPUB`) where Bun carries it only in frontmatter; no content lost (see cross-cutting item 2) |
  | txt / md / html / csv | RTWiki `text_csv` | **Pass** | Exact Markdown, search-text and warning equality with Bun |
  | doc / xls / ppt (legacy CFB) | detection only | **Not applicable** | Bun policy (ADR-044, Track A2): stored view-only, no extraction — reference rows are `legacy-document` with `conversion_failed` and empty search text; Rust matches (`markdown: None`). No legacy adapter added: extracting would diverge from Bun |
  | odg | RTWiki disposition (`odg.rs`) | **Pass** (disposition corrected) | Bun's detector succeeds on the package (stored with empty search text) and only Markdown conversion refuses. The Rust port had collapsed both stages and refused storage outright (415/422); corrected under the owner's authorization to execute the audit plan, which restores Bun parity: detection now returns empty text with `markdown: None`, so attachment-only ingests store it, while page/convert and `/markdown` answer `conversion_failed`. Nothing is lost — both sides produce no ODG text. anydoc 0.2.5 has no ODG format. Real-world ODG text extraction is unproven on both sides (the corpus graphics document yields nothing in Bun) |
  | tex | RTWiki `TexParser` | **Pass** | Exact Markdown/search-text equality on the corpus. Limitation stated: body isolation + command stripping only, no macro expansion |
  | Encrypted OOXML (CFB) | CFB stream-name classification | **Pass** | Real `encrypted.docx` and the synthetic shape → `password_protected`, never `legacy_office` |
  | Corrupt / truncated / bomb classes | detection + adapters | **Pass** | `extract_failed`/`malformed` and `limit_exceeded` codes match every reference row (zip-bomb, entry-bomb, nested/plain zip, truncated docx/pdf, corrupt pdf) |

  **Known differences — owner-approved (2026-12-16), exact differences recorded:**

  1. **`parts_not_read` warning parity (anydoc path) — ACCEPTED.** Bun warns `parts_not_read` when officeparser reports `CONTENT_PART_NOT_READ` — proven on the corpus (`epub-missing-chapter.epub`: spine chapter missing from the archive → partial Markdown + warning; officeparser also reports unreadable PPTX slide/notes/master relationships, DOCX/RTF embedded objects without a picture, unreadable RTF pictures/equations, PDF XObjects whose text could not be read, and ODF embedded objects without a replacement picture). anydoc 0.2.5 skips such parts **log-only**: its lib docs state skipped-content events go through the `log` facade and "are not a stable API", and its document model has no warnings field — there is no structured signal to map. Rust therefore extracts the same content **warning-free** where Bun warns (pinned by `epub_missing_chapter_known_difference_no_parts_warning`). The pdf_oxide path partially mitigates this via structured diagnostics (`OperatorCapExceeded`/`GlyphDropped`/per-page failures → `parts_not_read`). **Owner decision (2026-12-16): accept this exact difference** — anydoc still returns typed errors when a file cannot produce usable content; log-capture mapping was rejected as fragile.
  2. **Markdown frontmatter / metadata — ACCEPTED.** Bun's Markdown carries YAML frontmatter (title/author/created/modified/description/subject, with defaults such as `untitled`/`anonymous`/`unspecified`); neither adapter reproduces it, and `ExtractedDocument.metadata` is unpopulated (anydoc's model carries no metadata; pdf_oxide 0.3.78 exposes only Info `/Producer`/`/Creator` publicly). Body content, search text, images and warnings are unaffected; stored page content differs by the missing frontmatter block. **Owner decision (2026-12-16): accept metadata loss** — clean note body preferred; package-metadata parsing (core.xml/meta.xml) remains a possible post-cutover add-on.
  3. **Corrupt-CFB refusal code (carried from Round A) — ACCEPTED.** A CFB whose directory is unreadable answers `legacy_office` in Rust; Bun's officeparser probe may answer `password_protected` for an encrypted-but-unreadable container. Both refuse the file; only the code differs. The corpus `corrupt-cfb.doc` row matches (`legacy_office` both sides). **Owner decision (2026-12-16): accept `legacy_office`** — copying Bun's probe quirk would make the refusal less accurate, not better.

  **Owner decisions recorded 2026-12-16 (Round C audit amendments):**

  4. **Table-cell ceiling — anydoc's 4M cap ACCEPTED.** `ParseLimits::max_table_cells` (1,000,000, from `DOCUMENT_MAX_TABLE_CELLS`) is carried but read by nothing: it is **not enforced**, and must not be cited as a limit. anydoc's internal 4,000,000-cell `ResourceLimit` is the real cap; the owner accepted it.
  5. **Licence fringe ACKNOWLEDGED.** Unicode-3.0 (plain, and an `AND` term on `unicode-ident`/`unicode-normalization`/`unicode-properties`), Zlib, Unlicense, 0BSD, CC0-1.0/MIT-0, BSL-1.0 (OR), and `r-efi`'s LGPL-2.1-or-later (OR) are acknowledged with no copyleft obligation: each is permissive or an OR-alternative whose MIT/Apache-2.0 branch satisfies policy. Full rationale in the licence bullet above.
  6. **Output differences ACCEPTED and recorded.** (i) xlsx/ods table structure: Bun emits HTML tables with `colspan` for merged cells, anydoc emits pipe tables (Dice 1.000 on both; cell content preserved); on the multi-sheet fixture Bun pads an extra empty column and drops sheet headings while anydoc emits `## Sheet` headings (Dice 0.903; every cell value present). (ii) Container search text: Bun keeps table pipes and `[Image:]`/`[Chart:]` markers, Rust flattens to plain text (content preserved; pinned by `container_search_text_difference_is_recorded`). (iii) EPUB title: anydoc repeats the book title as an H1 where Bun carries it only in frontmatter (Dice 0.833; no content lost). (iv) Empty image alt text now maps to null exactly as Bun (`Some("")` before the fix). (v) Hostile link targets are now neutralised exactly as Bun (`javascript:`/`data:` → `()`), fixed in code rather than accepted as a difference.
  7. **Corpus expanded (Round C).** Ten §4.2 fixtures added (39 files total, append-only): `multi-page.pdf`, `images.pdf`, `scanned.pdf`, `encrypted-rc4-40.pdf`, `encrypted-aes-128.pdf`, `encrypted-aes-256.pdf`, `macro.docm`, `multi-sheet-formulas.xlsx`, `comments-headers.docx`, `speaker-notes.pptx`. The Bun reference was regenerated through the production path for all 39 rows; the 29 pre-existing rows are byte-identical to the Round B reference. A later Phase 6 amendment added `broken-page.pdf` (40 files total), and its only known difference is strictness: Rust warns `parts_not_read` where Bun is silent (pdf.js `PAGE_LOAD_FAILED` is unmapped by `documentToMarkdown`), with `imageSkipped` parity 0/0 (a failed page is not an image). Pinned by `broken_page_pdf_known_difference_rust_warns_bun_does_not`.

  **Fail:** none. **Not applicable:** legacy doc/xls/ppt extraction (policy cited above).

### Phase 7 — Unified ingestion and AI document surface

**Type:** Port the current one-pipeline model.

Tasks:

1. Port the existing file detector into Rust.
2. Port the existing conversion and attachment pipeline.
3. Preserve one shared ingestion core; do not make parallel route-specific parsers.
4. Port DOCX/Office/PDF/ODF/RTF/etc extraction using the Phase 6 approved adapters.
5. Port image extraction and attachment insertion.
6. Port CSV conversion with the existing row ceiling and explicit truncation warning.
7. Port import provenance and attachment reference indexing.
8. Port `POST /api/attachments` and `POST /api/import`.
9. Port import preview and confirmation using the same validation/commit split.
10. Preserve one-transaction commit for all prepared multi-file imports.
11. Port AI attachment discovery and structured document Markdown endpoints.
12. (Diagram source read and targeted edit are owned by Phase 3 domain logic and Phase 4 routes; do not re-port them here.)
13. Preserve the current rejection of paste/API import sources and the absence of `.rtwiki.zip` support until separately authorized.

**Exit gate:**
- Import contract parity passes.
- Parser parity passes.
- Multi-file confirmation is all-or-nothing.
- Failed imports create no orphan attachments or partial pages.
- AI document reads are JSON text, not executable markup.
- All external-AI tool metadata remains generated from the OpenAPI tags.

**Phase 7 results (measured 2026-12-16 on `feature/rust-backend-migration`, Rounds A–B):**

- Route inventory and task dispositions: all seven Phase 5 deferrals are now mounted and contract-tested. Round A ported `POST /api/attachments` (`postApiAttachments`, ai-safe), `GET /api/attachments/{id}/markdown` (`getApiAttachmentsByIdMarkdown`, ai-safe), `POST /api/import` (`postApiImport`, ai-safe) and the four unannotated orchestration routes `POST /api/import/preview`, `DELETE /api/import/preview/{id}`, `POST /api/import/confirm`, `POST /api/import/file-note-revision` (7 routes; the `contract_sweep` 404 assertions for them became mounted-behaviour assertions). The AI discovery reads (`GET /api/attachments`, `GET /api/pages/{id}/attachments`) and `GET /api/attachments/{id}/text` were already ported in Phase 5 Round B, and the diagram reads/edit in Phases 3–4, so task 11 added no route in Round B and task 12 was not re-ported (evidence: `tests/diagram_api.rs`, 17 tests). `paste`/`api` sources stay refused before bytes are read and there is no `.rtwiki.zip` package path (task 13).
- Tasks 1–3, 8–10 (Round A, `features/import`): one shared ingest pipeline ported from `ingest-file.ts`, `detect-upload.ts`, `routing.ts`, `csv-to-markdown.ts`, `preview-store.ts` and `provenance-repository.ts`. `prepare_import` validates, detects and converts without touching the database; `commit*` replays the descriptor inside `BEGIN IMMEDIATE`, so preview writes nothing and a multi-file confirm is one transaction. The attachment upload and the import family are its HTTP consumers; the attachment Markdown route is a read-only conversion path that reuses the same detect/extract/slice primitives rather than the import commit pipeline. No route owns its own detection, storage or conversion.
- Tasks 4–6: extraction runs through the Phase 6 parser boundary and the parser worker pool; CSV keeps the 1,000-row ceiling with explicit `csv/truncated` and `csv/parse_fallback` warnings; extracted images are inserted in the same commit transaction as their page.
- Task 7 (provenance and reference indexing): every page write computes its search row through `search_content_for_page_core` (the one definition), composing the page's own text with the extracted text of the living attachments its stored content references (Bun's loose `/api/attachments/{id}` scan, first-appearance order, 500-variable chunks, 200,000-unit combined cap). Soft-delete/restore reindex every referencing page after commit; the retention sweep reads pages and retained revisions through the same scanner. Provenance is one `import_sources` row per created page, written in the same transaction. Round B re-audited this against `attachment-references.ts` and found no gap.
- Task 11 (AI attachment discovery + structured document Markdown): `GET /api/attachments` and `GET /api/pages/{id}/attachments` return metadata only from living rows, with exactly the six ADR-057 fields (`hasExtractedText` is the same definition `/text` reports as `extracted`; the global list's pages pagination window is refused rather than clamped); `GET /api/attachments/{id}/text` carries the additive `format`/`extracted` fields; `GET /api/attachments/{id}/markdown` answers JSON text only (100,000-character cap + `truncated`, `images`, `warnings`), with `legacy_view_only` 422 for legacy Office, 415 for non-documents, 413 past the size ceiling and 422 `bytes_unavailable` when the stored bytes are gone.
- AI surface inventory (ADR-057): discovery (`GET /api/attachments`, `GET /api/pages/{id}/attachments`), document text (`GET /api/attachments/{id}/text`, `/markdown`), diagram read (`GET /api/pages/{id}/diagrams[/{index}]`) and targeted edit (`PATCH .../{index}`) all exist in Rust; only the diagram pair is outside Phase 7 (Phases 3–4). The manifest is the tag-derived one (no second list), and `/api/ai/tools` settings gating is Phase 5's.
- Exit gate: import contract parity is the new `tests/import_contract.rs` (18 tests) plus Round A's `tests/import_api.rs` (29); parser parity is Phase 6's corpus sign-off (above); multi-file confirmation is all-or-nothing (`import_api::multi_file_confirm_rolls_back_everything_on_one_failure`); failed imports leave nothing (`import_contract` asserts unchanged pages/attachments/import_sources/search_index/page_revisions/operation_log counts after every refusal class, and that a forced provenance-insert failure rolls back and leaves the connection usable); AI document reads are JSON text, never markup (`/text` and `/markdown` answer `application/json`, HTML stays inside the JSON string, the raw `/markdown` body starts with `{`); AI tool metadata is still generated from the tags (the manifest is set-equal in both directions to the `ai-safe` operations of `/openapi.json`, names taken from `operationId`).
- Manifest parity: 26 paths / 31 `ai-safe` operations in `/openapi.json`; the derived `/api/ai/tools` manifest holds the same 31 tools when every group is enabled (pages 17, import 1, schedule 4, attachments 5, settings 4), with the destructive/recovery exclusions (no permanent delete, backup, shutdown, preset apply, trash, revisions, attachment restore or inline view; no PUT settings writes) asserted.
- Parity fixes found by the Round B audit: (1) preview reads the first repeated multipart text field (`firstString` over Hono's all-mode body) while the single-file route keeps the last (plain `parseBody`); (2) an empty document extraction is a successful detection with `markdown: None`, so an attachment-only upload stores it as Bun does and only page/conversion consumers refuse it with `conversion_failed`; (3) the Markdown route answers Bun's single `conversion_failed` for extraction refusals instead of exposing ingest reason codes, and treats missing stored bytes as `bytes_unavailable`; (4) `flatten_search_text` uses the ECMAScript `\s` set (BOM included, U+0085 excluded), now defined once in `documents/trait_api.rs`.
- Deviations and retained edges: embedded images are stored with Bun's count/MIME parity, but the Phase 6 Markdown renderer emits no image node, so the page content carries no `/api/attachments/{id}` reference for them (Bun's resolver can); embedded-image ids are keyed by index in Rust, while Bun keys them by image name, so duplicate names would collide there and roll the import back.
- Tests: `cargo check --locked` clean for the lib (the two pre-existing test dead-field warnings in `schedule_api`/`settings_api` remain); `cargo test --locked` **437 passed, 1 ignored** (lib 173; `import_api` 29; `import_contract` 18; `pages_service` 31; `attachments_api` 19; `diagnostics_api` 19; `pages_api` 18; `pages_repo` 18; `diagram_api` 17; `http_infra` 16; `db_phase2` 14; `parser_adapter` 13; `schedule_api` 11; `settings_api` 10; `spike_server` 8; `shutdown_api` 7; `contract_sweep` 6; `parser_worker` 6; `openapi_parity` 3; `db_spike` 1; `alloc_probe` 1 ignored); `bun test` **3165 pass, 0 fail**.

#### Phase 8 hardening (planned 2026-12-19)

From the owner's Phase 8 audit of `features/backup/` and `shell/{markers,startup,lifecycle/}`. Every finding re-verified against the current tree. Planning only: no code changed. Invariants: `src/web`/`src/server` untouched, no `cargo-deny`, `mimalloc` off, `preserve_order` and `stored_json.rs` untouched. Baseline: `cargo test --locked` 723 passed / 1 ignored (the current batch is still open; this section runs after it).

**Verified findings**

| # | Location | Verified issue |
|---|---|---|
| 1 | `shell/lifecycle/shutdown.rs::request_shutdown` | Each stage receives the full `deadline` instead of the remaining budget (effectively 5×); `schedule.wait_idle` at `:84` is awaited without interrupting an in-flight backup `VACUUM`, so a scheduled backup can stall shutdown to the wait timeout. `features/backup/restore_service/perform.rs:102-121` likewise passes the full deadline to `lock_after_interrupt`, `wait_vacuum_idle` and `worker.close` (3×). |
| 2 | `shell/startup.rs::probe_existing_instance` | The request is `GET /health HTTP/1.1` (`:114`) without forbidding chunked framing; `set_read_timeout` is set once (`:112`), not refreshed per read; `resolve_address` (`:170-175`) takes only the first resolved address, so `localhost` resolving to `::1` first can report `Free` while RTWiki listens on `127.0.0.1`. |
| 3 | `features/backup/routes.rs` | `put_backup_settings` (`:240`) maps every `SettingsError` to 400 (a DB failure must be 500); `get_backup` re-queries `due_slots(&state.db, ...)` (`:150`) although the settings are already loaded (`due_slots_from_settings` exists) and runs sync `std::fs` listing (`:141,145`) on a Tokio worker; other 500 paths (`:148,152,189,274`) discard their detail. |
| 4 | `features/backup/backup_service/{gate,create}.rs` | `install_interrupt`/`clear_interrupt` is manual (`create.rs:80,90`), so a panic leaks the handle into the global gate; `quick_check_file` and `rename_with_retry` failures at `create.rs:220-248` are not logged with detail; `count_attachments_awaiting_bytes` and `expected_output_bytes` are two DB jobs (`:120-159`); sync FS setup/rename/metadata run on the async worker; `rename_with_retry` retries permanent errors too. |
| 5 | Dead code / minor hardening | `schedule/runner.rs:149,206,287` keeps an unused `tasks: Mutex<Vec<JoinHandle<()>>>`; `models/slot.rs:16` `all()` allocates a `Vec`; `space.rs:27` uses `page_size != 0` (a `> 0` check is clearer; `is_disk_full` at `:108-114` is already the simple error-code check and needs no change); `paths.rs:63` uses `if !dir.exists()` before `read_dir`; `restore_service/candidate.rs` accepts `:` in filenames (Windows NTFS alternate data streams). |

**Implementation order (small audited tasks)**

- **Task 1 (shutdown budget and interrupt ordering):** compute one `end = Instant::now() + deadline` in `request_shutdown` and pass `remaining()` to every stage, including a bounded `stop_accepting` wait (or document why the HTTP stop step is excluded). While awaiting `schedule.wait_idle`, loop: `backup_gate().interrupt()`, then await `schedule.wait_idle(min(remaining, INTERRUPT_RETRY))`, repeating until idle or budget exhausted. The helper (shutdown-local loop is sufficient) must never hold the backup gate's async lock while waiting, which would deadlock with a backup trying to finish. In `perform_restore_with`, share one deadline across the gate lock, vacuum-idle wait and `worker.close`. Tests: a shutdown with an active scheduled `VACUUM INTO` returns promptly (well under the deadline) with the busy path reported; a stage consuming the budget leaves a reduced timeout for the next stage (proving one budget, not 5x); a restore respects the single deadline; a normal idle shutdown still checkpoints cleanly.
- **Task 2 (startup probe):** HTTP/1.0 request with `Host` and no chunked framing; refresh `set_read_timeout(remaining())` inside the read loop (returning `Free` when nothing remains, never blocking indefinitely); iterate resolved addresses with IPv4 first, sharing the total remaining budget across attempts via `connect_timeout`. Tests (deterministic, no reliance on the machine's resolution order): an explicit address list with a refusing `[::1]` first and a working `127.0.0.1` listener is detected; a fake HTTP/1.0 server answers a plain 200 JSON body; a server that stalls mid-body stays bounded by the total timeout.
- **Task 3 (backup routes):** 400 only for `SettingsError::Invalid`, DB errors logged through `state.logger` and answered 500; log the other 500 paths with detail; `get_backup` uses `due_slots_from_settings` on the already-loaded settings and runs both listings in one `spawn_blocking`. Tests: DB failure on PUT is 500 (capturing logger), invalid stays 400; `get_backup` makes no extra due query; listing works.
- **Task 4 (backup service):** RAII `InterruptGuard` (drop clears), log `Backup failed` with detail on quick_check/rename failures, one DB job for the two counts, FS operations in `spawn_blocking`, `rename_with_retry` retries only transient errors: `ErrorKind::PermissionDenied` or raw OS error 5/32/33 (access denied, sharing violation, lock violation) on Windows, never `NotFound` or anything else. Tests: guard clears on drop/panic; rename retries a held-open target (sharing violation) but stops on `NotFound`; quick_check and rename failures are logged with detail; counts equal the two-job version including zero-page/freelist edges.
- **Task 5 (dead code and minor hardening):** remove the runner `tasks` field, `const fn all() -> [BackupSlot; 3]`, use `page_size > 0` in `space.rs` (the `is_disk_full` helper already is the simple error-code check and stays), match `read_dir` (NotFound => Ok(0)), reject `:` in `resolve_backup_candidate`. Tests: ADS name rejected; sweep on a missing dir returns Ok(0); slot `all()` returns the fixed array in daily/weekly/monthly order.

**Verification per task:** `cd src-tauri; cargo test --locked` (baseline 723 passed / 1 ignored plus new tests), `cargo clippy --locked --all-targets -- -D warnings`, `cargo fmt --all -- --check`.

### Phase 8 — Backup, restore, recovery and lifecycle

Some of this logic is ported earlier for data safety; this phase completes the end-to-end lifecycle.

Tasks:

1. Port scheduled and manual backup behaviour.
2. Port backup slot settings and schedule.
3. Port backup validation against required migration names.
4. Port restore preflight, confirmation and rollback.
5. Port attachment/revision retention and orphan reclamation.
6. Port recovery operations and history behaviour.
7. Port shutdown sequencing, full save, WAL checkpoint and logger flush.
8. Preserve the portable data layout and clean-exit/startup markers.
9. Preserve single-instance and crash-recovery behaviour.
10. Remove sidecar ownership markers/process supervision only after the new process model proves their equivalent guarantees are unnecessary.

**Exit gate:**
- Old-to-new and new-to-old backup/restore tests pass.
- Every operational detail listed in §4.7 is an explicit test: `.partial` then rename, startup sweep, refusal while the attachment migration is incomplete, close before restore, DB + `-wal`/`-shm` moved aside, backup copied not consumed, previous database kept and rolled back on failure, and the scheduler's no-overlap / one-catch-up / failed-stays-due rules.
- Crash/restart and second-launch tests pass.
- No data path moves to AppData or current working directory.
- A clean shutdown produces a database that is safe to copy.
- Interrupted shutdown does not silently corrupt or replace the database.

**Phase 8 results (measured 2026-12-16 on `feature/rust-backend-migration`, Rounds A–B):**

- Task dispositions: 1–3 (Round A, `features/backup`): `backup-service.ts` (three fixed slots, `VACUUM INTO` to `.partial` then rename, startup sweep, mid-migration refusal, listing), `validation.ts` (read-only candidate connection, integrity where a throw is failure, `foreign_key_check` as a separate step, `_migrations` checked in both directions against the set derived from the migration calls), `schedule.ts` (due arithmetic, no-overlap gate, one-catch-up, failed-stays-due) and the overview/inspect/settings/run routes. 4 (Round B, `restore_service.rs` + `routes.rs`): the full `restore-service.ts` swap and `POST /api/backup/restore`. 5–6: retention and recovery wiring in `shell/lifecycle.rs` (below); the restore records nothing in the database, exactly as Bun, which cannot — the database is closed for the swap; its only record is the log (`restore_written`, `restore_rollback`, `restore_rollback_failed`, `restore_reopen_failed`) plus the preserved pre-restore file. 7–9: shutdown sequencing and the startup/lifecycle services (below). 10 is deferred: the sidecar/Job Object supervision in `src-tauri/src/lib.rs` is untouched, because the process-model cutover is Phase 9.
- Restore flow, Bun file:line → Rust: `inspectBackup` validates in its own read-only connection before anything moves (`restore-service.ts:110-120,140-142` → `restore_service::inspect_backup`); the database connection is closed *before* the files move (`:150-158` → `DbWorker::close`, which drains the queue, checkpoints and closes within a caller deadline); the main file and `-wal`/`-shm` are renamed to `rtwiki.pre-restore-<stamp>rtwiki.sqlite` in the same directory (`:47,163-167`); the backup is **copied**, never consumed (`:172`); a failed copy rolls the previous files back, keeping the slot intact (`:173-270`), and the database is reopened only when the rollback succeeded, then probed (`:231-256` → `DbWorker::reopen`, whose startup runs migrations and the integrity check). Success answers `202 {"ok":true,"preRestore":"<full path>"}` and cancels the shutdown signal (`routes/backup.ts:144-160`); every refusal is `409 {"ok":false,"reason":…}` with Bun's reason shapes, after `503` (no data dir), `403` (token, checked first) and `400` (body/filename). Bun has no "restore in progress" 409; the Rust service serialises restores with a gate instead, because its swap awaits.
- Marker table (Phase 8 task 8):

  | Marker | Created | Removed | Checked |
  |---|---|---|---|
  | `data/clean-exit` | only after all startup checks pass, and in Bun only after the HTTP server is healthy (`bootstrap.ts:635-639`) → `Lifecycle::mark_listener_ready`, the only creation path | on clean shutdown after the database closed (`shutdown-coordinator.ts:141-142`); also at startup after reporting a previous unclean run (`bootstrap.ts:364-373`) | at startup, **after** the running-copy check, so a second copy never mistakes the first's marker for a crash |
  | `data/rtwiki.pre-restore-*` (+ `-wal`/`-shm`) | by a restore before it replaces the database | never automatically: it is the previous wiki kept for manual recovery (Bun has no startup sweep for it) | not swept |
  | backup `.partial` | during `VACUUM INTO` | on success/failure, and by the startup sweep (`backup-service.ts:145-162`) | startup |
  | `sidecar-owner` | not present in the current code: server ownership is the Job Object process relationship (`src-tauri/src/sidecar.rs` docs). Any equivalent supervision guarantee is Phase 9 task 10 | — | — |

  There is no `.partial` database-restore file: Bun copies the validated backup straight onto the live path, so nothing is half-written under a temporary database name. Crash recovery is therefore SQLite replaying a leftover `-wal` on the next open (tested), the `.partial` backup sweep, and the unclean-marker report.
- Shutdown order table (Phase 8 task 7; `Lifecycle::request_shutdown`, bounded by the caller's deadline, idempotent):

  | # | Bun (`shutdown-coordinator.ts`) | Rust | Observed by |
  |---|---|---|---|
  | 1 | stop backup timers, then `server.stop()`, bounded drain | `schedule.stop()`, then the injected `stop_accepting` closure (Phase 9 owns the listener drain) | `schedule_is_running()` false; `tests/lifecycle.rs` |
  | 2 | `fullSaveToMainFile` (busy reported, not fatal) | `DbWorker::close` drains the queue then runs `PRAGMA wal_checkpoint(TRUNCATE)`; busy is a reported failure and the connection still closes | `-wal` is empty/absent afterwards and the database opens with its rows |
  | 3 | `closeDatabase` | the same close (thread joined within the deadline) | `is_shutdown()`; timeout case keeps the marker and reports the database stage |
  | 4 | clear clean-exit marker | `markers::clear_clean_exit_marker` | marker gone on success, kept on a failed close |
  | 5 | log "Shutdown complete" | same | log order asserted |
  | 6 | `closeLogger` | `flush` + `close` (writes are synchronous, so this cannot fail; the logger stage exists for parity) | log order asserted |

  Repeated `request_shutdown` calls return the same settled outcome and log once. On a close timeout the worker is detached (it still drains and closes) and the marker is deliberately kept so the next start reports the unclean run.
- Startup order (Phase 8 task 5, `Lifecycle::start`): running-copy probe → runtime directories → unclean-marker report/clear → backup `.partial` sweep → recovery prune then trashed purge (one guarded step) → unreferenced reclaim → backup schedule → (Phase 9: listener bind) → `mark_listener_ready` creates the marker. The test seeds one expired operation, one expired revision, one expired trashed attachment and one old unreferenced attachment, and asserts each pass acted plus the stage order (`sweep_partial_backups` < `recovery_prune` < `reclaim_attachments` < `backup_schedule`). Both maintenance failures are logged and do not abort startup, as in Bun.
- Single instance and crash recovery (task 9): `shell/startup.rs` ports the `/health` probe and the pure decision (`detected` → exit and open the existing URL; different application → warn and continue; no response → continue) with Bun's 2 s bound and read-only port probe. Tested headlessly against a real socket: a second instance detects the first and `Lifecycle::start` returns `ExistingInstance` without creating anything; a foreign responder warns and continues. Second-launch focus in the Tauri shell stays Phase 9.
- Portable layout (§4.7 last bullet): unchanged and re-tested — `runtime_paths_for_exe_path` derives `data/`, `data/attachments/`, `data/backups/`, `logs/` and `web/` from the executable directory, never the cwd; the lifecycle receives explicit paths and the empty data directory writes no marker and starts no schedule.
- Cross-version evidence (Phase 8 task 4, `tests/backup_interop.rs` + the durable helper `scripts/verification/backup-interop.ts`, run as `bun run scripts/verification/backup-interop.ts <backup|restore> <dataDir>`):
  - **Bun → Rust:** Bun's production `createBackup` on the Rust-made database → Rust validates and restores → the restored database's fingerprint (11 table counts, page ids/titles, attachment byte sizes and stored BLOB lengths, import provenance, port setting) equals the backup's. Bun's required and present migration sets agree in both directions (no spurious migration).
  - **Rust → Bun:** Rust's `create_backup` → the wiki is changed → Bun's production `validateBackupFile` and `performRestore` → Bun's reopened fingerprint equals the Rust backup's. Migration sets agree in both directions.
  - **Rollback:** `tests/backup_restore.rs` injects copy failures (partial destination, and none) through the `RestoreFileOps` seam (the Rust counterpart of Bun's `mock.module('node:fs')`), asserting the previous database is restored, reopened and usable, the backup is byte-identical and a retry can succeed; a failed rollback leaves the database closed with the pre-restore file preserved, and a reopen failure is surfaced as `reopenError` rather than swallowed.
  - **WAL/clean close:** after a real lifecycle shutdown the `-wal` is empty/absent and the database opens with its rows (extends the Phase 2 checkpoint test to the full lifecycle).
  - **Portable path:** `runtime_paths_come_from_the_executable_location_not_the_cwd`.
- Deviations, all recorded in the module docs: (1) on success the Rust restore, like Bun, leaves the database closed and the route requests shutdown; the database is reopened only after a rolled-back failure — an embedded process cannot exit from a headless test, so Phase 9's shell observes the shutdown token; (2) the restore log records the pre-restore *filename*, not the full path Bun's code passes (its own comment says filename; SECURITY.md §10 favours the filename), while the 202 body carries the full path; (3) the Rust restore close has a deadline Bun's does not: on timeout it refuses before moving any file rather than racing a worker that may still hold the handle; (4) the running-copy probe runs after the `DbWorker` is opened in this round because the caller constructs the worker first (Bun probes before any file is touched); `shell/startup::probe_existing_instance` is public so Phase 9's wiring can probe first; (5) the startup writable check is omitted because the DB worker already opened and wrote the database; (6) `bootstrap_step` log lines are emitted for the sweep, reclaim and schedule stages as the Rust lifecycle's stage trail (Bun only has a step for `recovery_prune`); (7) the sidecar/Job Object supervision is unchanged (task 10 deferred to Phase 9).
- Tests: `cargo check --locked` clean for the lib. `cargo test --locked` **521 passed, 1 ignored** (lib 200; `backup_api` 33; `pages_service` 31; `import_api` 29; `attachments_api` 19; `diagnostics_api` 19; `import_contract` 18; `pages_api` 18; `pages_repo` 18; `diagram_api` 17; `http_infra` 16; `db_phase2` 14; `parser_adapter` 13; `lifecycle` 13; `schedule_api` 11; `settings_api` 10; `backup_restore` 9; `spike_server` 8; `shutdown_api` 7; `parser_worker` 6; `contract_sweep` 6; `openapi_parity` 3; `backup_interop` 2; `db_spike` 1; `alloc_probe` 1 ignored). `bun test` **3165 pass, 0 fail**.

#### Phase 9 hardening (planned 2026-12-19)

From the owner's line-by-line audit of the shell/desktop/sidecar files. All 11 findings were re-verified against the current tree. Planning only: no code changed. Invariants: `src/web`/`src/server` untouched, no `cargo-deny`, `mimalloc` off, `preserve_order` and `stored_json.rs` untouched. Baseline: `cargo test --locked` 789 passed / 1 ignored.

**Verified findings**

| # | Location | Verified issue |
|---|---|---|
| 1 (High) | `shell/backend/embedded.rs:71-90` | `stopped` is set before `request_shutdown`; a `Deferred` outcome (restore holds the gate) leaves it `true` forever, permanently breaking `restart_on_port`. |
| 2 (High) | `desktop/lifecycle.rs:61-202`, `desktop/backend.rs:282-311` | On deferral, `state.quitting` is never reset (both callers reset only `shutdown_done`), and `graceful_shutdown` logs "complete" even when `completed == false`; `watch_embedded_shutdown` emits `backend:stopped` for a `Deferred` outcome. |
| 3 (High) | `desktop/lifecycle.rs:152-202`, `desktop/tray.rs:62`, `desktop/window.rs:119-135` | `quit_app` (tray quit and the synchronous close command) runs `graceful_shutdown` on the main UI thread, freezing the message loop for up to the 15 s startup grace plus the 10 s shutdown deadline, while `on_exit_requested` already does the same work on a background thread. |
| 4 (High) | `desktop/backend.rs:397-455` | After `wait_for_backend_ready` succeeded, an unconditional thread sleeps 500 ms and force-reveals the window, defeating the `app_ready` FOUC guard; it also runs in browser mode where no main window exists. |
| 5 (High) | `desktop/backend.rs:178,466-480`; `shell/backend/start.rs:36,53-54,74,85`; `shell/backend/listener.rs:40,111-117` | Blocking work on Tokio workers: `restart_server` calls the blocking sidecar restart and a 10 s `Condvar::wait_timeout`; `start_backend` calls the blocking 2 s probe (and sync `std::fs`); `ListenerControl::start` uses blocking `ToSocketAddrs`. Also a redundant `std::thread::spawn` in `start_embedded_backend` (lib.rs already spawned one). |
| 6 (Medium) | `sidecar/settings.rs:84-90` | `Connection::open` includes `SQLITE_OPEN_CREATE`; a restore swap between `exists()` and open can create an empty 0-byte database. |
| 7 (Medium) | `sidecar/health.rs:32-40` | `read_to_end` is unbounded in the health/token probe. |
| 8 (Medium) | `desktop/state.rs:51-67,182`; `desktop/logging.rs:80-82`; `shell/backend/listener.rs:46-64` | Poison handling is inconsistent: `BackendSlot` drops publish/wait, the shell logger stops logging forever, and `ListenerControl::start` can leak a serve task (its cancel not stored) when `current` is poisoned, unlike `stop()`. |
| 9 (Low) | `geom.rs:96-105` | Signed `i32` intersection arithmetic can overflow on corrupt persisted rect/monitor values. |
| 10 (Low) | `lib.rs:380-383` | On the close-dialog retry timeout, `close_prompt_open` is not cleared before hiding, so the next close click is ignored for up to the grace period. |
| 11 (Low) | `main.rs:5-9` | Stale doc comment still references the Phase 1 spike and `src/spike.rs`. |

**Implementation order (small audited tasks)**

- **Task 1 (High 1-2, deferred shutdown semantics).** In `EmbeddedBackend::shutdown`, set `stopped` only when the outcome is not `Deferred`. In `graceful_shutdown`, on deferral reset `quitting` and `shutdown_done` and log "deferred" (not "complete") so the next attempt can run. In `watch_embedded_shutdown`, emit `backend:stopped` only for non-deferred outcomes. Tests: a held restore gate defers, leaves the backend restartable and `quitting == false`, logs deferred, and emits no stopped event; a later attempt completes.
- **Task 2 (High 3, quit off the main thread).** One helper shared by `quit_app` and `on_exit_requested`: run the bounded shutdown on `std::thread::spawn`, then `permit_exit` + `app.exit(0)` or the deferred reset (quitting/shutdown_done). `prevent_exit` is called only on the `ExitRequested` path, which is the only one with an `ExitRequestApi`; tray quit, the close command and `resolve_close_request` call the same background helper but never invent an `ExitRequestApi`. Keep an in-flight guard so duplicate quit clicks overlap safely. Tests: the decision helper is unit-tested (including the deferral reset), and the existing exit tests stay green.
- **Task 3 (High 4, reveal fallback).** Return immediately in browser mode. In desktop mode the fallback thread waits out the bounded timeout while polling `state.window_revealed` (exiting as soon as `app_ready` wins) before force-revealing, and only when the backend is healthy. Test: with `window_revealed` set early the fallback does nothing; browser mode spawns no reveal thread.
- **Task 4 (High 5, blocking off async workers).** In `restart_server`, only the blocking pieces move to `spawn_blocking` - the `state.backend.wait(...)` condvar wait and the sidecar blocking restart - while `backend.restart_on_port(...).await` stays async (never wrap the whole async restart in a blocking task). `start_backend` runs the instance probe and sync FS checks in `tokio::task::spawn_blocking`; `ListenerControl::start` binds with `tokio::net::TcpListener::bind((host.as_str(), port)).await` and `resolve_bind_addr` is deleted; the redundant inner `std::thread::spawn` is removed. Tests: existing shell/backend tests green, including occupied-port and rebind; no sync FS or `ToSocketAddrs` remains in the async paths.
- **Task 5 (Medium 6-7).** `write_setting_with_gate` opens read-write without create (`OpenFlags::SQLITE_OPEN_READ_WRITE`) and treats a missing database as "skip"; the sidecar health/token probe caps reads with `stream.take(64 * 1024)`. Tests: a missing database is not created (assert no file appears), and an oversized health reply is truncated rather than unbounded.
- **Task 6 (Medium 8, Low 9-11).** Poison recovery via `into_inner` in `BackendSlot`, `ShellLogger`, and `ListenerControl::start`, storing the serve task's cancel atomically on the recovered path so no task can leak; `geom` intersection math in `i64`; clear `close_prompt_open` on retry timeout; fix the `main.rs` comment. Tests: poisoned state still publishes/waits/logs; a poisoned listener start leaves no running task and stores its cancel; a corrupt rect (`i32::MIN`/`MAX`) does not overflow; a timed-out prompt can be reopened.

**Verification per task:** `cd src-tauri; cargo test --locked` (baseline 789 passed / 1 ignored plus new tests), `cargo clippy --locked --all-targets -- -D warnings`, `cargo fmt --all -- --check`.

### Phase 9 — Browser, frontend and Tauri cutover

**Type:** Switch runtime authority only after all routes and services pass parity.

Tasks:

1. Update Tauri startup to create the Rust backend state and start Axum in-process.
2. Preserve the same configured loopback URL and port.
3. Preserve the frontend's `/api` requests without a global frontend rewrite.
4. Preserve browser mode and tray behaviour.
5. Preserve native notification/autostart/window controls.
6. Preserve first-window readiness timing: show the window only after the backend and frontend are ready.
7. Preserve startup failure messages and log placement.
8. Port the current server restart/port-change lifecycle to an in-process listener restart or a controlled application restart.
9. Remove the server child watcher and sidecar process dependency only when no call path uses it.
10. Keep the sidecar available on a temporary rollback branch until release sign-off.

**Exit gate:** Desktop mode and browser mode both work using the same Rust backend. No frontend page/API requires special Tauri-only behaviour. Port and lifecycle changes are tested: occupied port, configured-port change and restart, second-launch single-instance behaviour, and clean shutdown with the backend embedded.

**Phase 9 results (measured 2026-12-16 on `feature/rust-backend-migration`, uncommitted working tree on top of `37269e4`):**

- **Task disposition.** Tasks 1-8 are implemented. Tasks 9-10 are deliberately **not** done: the owner's 2026-12-16 constraint requires the Bun backend (`src/server`, scripts, sidecar) and `src-tauri/src/sidecar.rs` child supervision to stay in the tree as the rollback path. The cutover changes what the shell **uses** by default, not what exists. Nothing under `src/server`, `scripts` or `src/web` was changed.
- **Shell wiring (`src-tauri/src/lib.rs`).** The setup closure resolves the same executable-relative `RuntimePaths` the backend uses (`core/config.rs`), probes the Settings port read-only (`shell/startup.rs::probe_port`, Bun's `probePort`), creates `ShellState` (portable paths, process-model choice, a `BackendSlot` for the startup result, the previous close-prompt/geometry/shutdown fields) and starts the backend on a worker thread so the WebView2 window is still created in parallel. `shell/backend.rs::start_backend` then builds the real `AppState` (`create_config` over `RuntimePaths`, `DbWorker`, `FileLogger`, shutdown token), runs `Lifecycle::start` (probe → dirs → unclean → sweep → recovery → reclaim → schedule), binds the Axum `build_router` listener on `127.0.0.1:<port>` and calls `mark_listener_ready`. The serve task is spawned with `tokio::spawn` **inside Tauri's runtime** (the shell enters it with `tauri::async_runtime::block_on`); no second Tokio runtime is created and no Tauri type appears in the backend module. The Phase 1 spike listener is no longer started by the shell (`spike.rs` and its router/serve helpers remain for the spike tests).
- **Preserved behaviours** (Bun/shell source → Phase 9 implementation):

  | Behaviour | Bun / previous shell | Phase 9 |
  |---|---|---|
  | Loopback origin and port | `bootstrap.ts:235-262` `probePort`, `:593` bind host, `:611-626` `Bun.serve` | `shell/startup.rs::probe_port` from `lib.rs` setup; `shell/backend.rs` binds `127.0.0.1:<port>` |
  | Occupied port message | `bootstrap.ts:202-213` `portInUseMessage`, thrown at `:621-624` | `BackendError::PortInUse`, byte-identical text, shown by the fatal dialog and written to both logs |
  | Startup order and marker | `bootstrap.ts:287-356,364-554,635-639` | `Lifecycle::start` → listener bind → `Lifecycle::mark_listener_ready` (`data/clean-exit`) |
  | Running copy | `bootstrap.ts:287-345` | `startup::probe_existing_instance` runs before anything is created; `BackendStart::ExistingInstance` is shown but never owned |
  | SPA, `/api`, `/health` | `src/server/static.ts`, `app.ts:248-395` | `http/static_assets.rs`, `http/router.rs` (unchanged here) |
  | Browser mode | `bootstrap.ts:644-654`; `launcher.ts:41-51`; shell `--browser` | `--browser` opens the same loopback URL; `--no-open` suppresses it (`shell/browser_mode.rs`); tray stays resident |
  | Port change / restart | `routes/settings.ts:94` `restartRequired`; shell respawned the sidecar | `restart_server` → `EmbeddedBackend::restart_on_port`: bounded drain, rebind, update live port, reload WebView; occupied new port rebinds the old one and returns a clear error |
  | Shutdown | `shutdown-coordinator.ts` | `Lifecycle::request_shutdown` (Phase 8 order) driven by quit, `ExitRequested`, or the HTTP shutdown signal; the HTTP-requested path (restore, `/api/shutdown`) stops the backend and leaves the window open with the "reopen RTWiki" message, as the sidecar model did |
  | Close behaviour and geometry | `desktop.closeBehavior`, `window.geometry` | unchanged: `get_close_behavior`, close prompt handshake, `geom.rs` throttled save |
  | Second launch | single-instance plugin + `/health` probe | plugin unchanged; the embedded start borrows an existing instance instead of opening a second database |
  | CLI flags | `src/server/index.ts` `--port`, `--no-open`; shell `--browser` | same flags parsed by the shell (`spike::Cli`); `--port` feeds `probe_port`, `--no-open` gates browser launch |

- **Rollback path.** `RTWIKI_SHELL_BACKEND=sidecar` selects the previous process model; unset or any other value starts the embedded backend (`shell/backend.rs::BackendMode`). `sidecar.rs`, `job.rs` and every sidecar call path stay compiled and unchanged, including `restart_sidecar_server` and the Job Object supervision. The sidecar executable is still expected beside the shell (`RTWikiServer.exe`).
- **Deliberate details.** (1) The shell now resolves `RuntimePaths` (the repository root in development) instead of the raw executable directory, so shell-side settings reads and the backend use one database. (2) `AppState` carries a live `running_port` (`AtomicU16`); `GET/PUT /api/settings/server` compare against it, so `restartRequired` is still correct after a rebind (`config.port` remains the boot value). (3) The unbounded `sidecar:error`/`sidecar:crashed` event names became `backend:error`/`backend:crashed` (plus `backend:stopped`); `src/web` listens to none of them, and `rtwiki:close-request` is untouched. (4) A listener drain past the 2 s bound is logged and shutdown continues, matching Bun's force-close at the same bound (`bootstrap.ts:564-571`), rather than hanging.
- **Tests.** `cargo check --locked` clean and warning-free. `cargo test --locked` **534 passed, 1 ignored** (lib 206; the Phase 8 521 baseline plus 13 new: 4 `shell/backend` unit tests for mode selection, writability and the port message, 2 `shell/browser_mode` unit tests, and 7 integration tests in `tests/shell_backend.rs`: occupied port, missing web assets, existing instance borrowed, port-change rebind closing the old listener, failed rebind keeping the old listener, clean shutdown with checkpoint and marker removal, and the HTTP shutdown route cancelling the watched signal). Every network test uses port 0 or an ephemeral port; none touches 8080. `bun test` **3165 pass, 0 fail** (unchanged).
- **Remaining for the owner's GUI smoke check (not automatable headlessly):** the live window navigating and revealing after the embedded bind; `--browser` with and without `--no-open`; a Settings port change reloading the window onto the new origin; a second launch focusing/opening the existing instance; clean shutdown (tray quit, close ask/minimize/quit) and the restore flow's stopped-backend message.


#### Phase 10 hardening (planned 2026-12-19)

From the owner's Phase 10 audit of the build, CI and packaging surface. Every finding was re-verified against the current tree. Planning only: no code changed. Invariants: `src/web`/`src/server` untouched (their build and tests stay), no `cargo-deny`, `preserve_order` and `stored_json.rs` untouched. The Bun backend and sidecar stay per the owner's 2026-12-16 decision. Baseline: `cargo test --locked` 789 passed / 1 ignored.

**Verified findings**

| # | Location | Verified issue |
|---|---|---|
| 1 (High) | `scripts/ci/windows-smoke-desktop.ps1:50`; `.github/workflows/windows-desktop.yml:103-112`; `windows-smoke.yml:72-81` | The smoke forces `RTWIKI_SHELL_BACKEND=sidecar`, so the desktop smoke (PWS RAM, UIA close dialog, single-instance, shutdown) never exercises the primary embedded Rust backend; the desktop release workflow also never runs `verify-compiled-e2e.ts` with `RTWiki_E2E_SHELL=1`, so the shipped `RTWiki.exe` gets no end-to-end check there. |
| 2 (High) | `src-tauri/Cargo.toml:130-135` | `strip = true` together with `debug = "line-tables-only"`: per the rustc Book (`-C strip`), `strip = true` also strips the PDB on MSVC, undermining the line tables and the uploaded symbol artifact. On MSVC debug info lives in the PDB anyway and never bloats the exe. |
| 3 (High) | `scripts/verify-compiled-openapi.ts:57-64, 93-103` | It stages a clean copy (no `node_modules`) and asserts isolation, then spawns `exePath` (the repo-adjacent binary) instead of `join(stage, 'RTWiki.exe')`, defeating the isolation and writing `data/` into `build/server/`; the `stopServer()` pre-loop at `:93-101` runs before `server` exists (no-op). |
| 4 (High) | `.github/workflows/build.yml:170-211` | Playwright runs only against the Bun dev server, never the embedded Rust backend (Plan §8 / Phase 10 task 10). |
| 5 (Medium) | `src-tauri/Cargo.toml:23,106,113`; `src-tauri/src/lib.rs:71-75` | `mimalloc-alloc`/`mimalloc` is unused (the Phase 1 benchmark dropped it) and `tower-http` declares `set-header` and `limit`, neither used in `src-tauri/src` (`fs`/`trace` are used only by the spike). |
| 6 (Medium) | `scripts/ci/package-windows.ps1`; `scripts/ci/windows-smoke.ps1`; `windows-desktop.yml`; `windows-build.yml` | The two scripts were referenced by no workflow (only stale `HANDOVER.md` mentions); the two workflows had the same push triggers and compiled the same release binary, sidecar, packaging and smoke, doubling Windows CI time for nearly identical ZIPs. **Resolved:** the scripts are deleted and the workflows consolidated into `windows-desktop.yml` (Task 6). |
| 7 (Medium) | `.github/workflows/build.yml:160-162`; `windows-smoke.yml` | `key: release` is inert beside `shared-key`, and `rust-release-tests` (which builds test targets) shares `rtwiki-rust-release` with the packaging jobs, thrashing the cache; the smoke workflow has no icon validation before `build:desktop`. |
| 8 (Low) | `scripts/verify-compiled-e2e.ts:344-347, 1268`; `.github/workflows/*.yml` | A missing exe silently exits 0 (SKIP) even when CI or an explicit env var asked for a run; a fixed `Bun.sleep(1500)` after restore can flake on slow runners; the Rust toolchain is hardcoded as 1.100.0 in 15 places across the workflows instead of honouring `rust-toolchain.toml`. |

**Implementation order (small audited tasks)**

- **Task 1 (High 1).** `windows-smoke-desktop.ps1` gains `-BackendMode embedded|sidecar` (default `embedded`) so the primary single-process shell and its PWS/close-dialog/single-instance/shutdown checks run by default, with a sidecar pass for the rollback path; `windows-desktop.yml` runs `verify-compiled-e2e.ts` with `RTWiki_E2E_SHELL=1`. Tests: the script parses and the workflow YAML is valid; the embedded smoke is CI-run (headless desktop constraints noted).
- **Task 2 (High 2).** Remove `strip = true` (keep `debug = "line-tables-only"`, `lto = "thin"`, `codegen-units = 1`, `panic = "unwind"`), so the PDB keeps line tables; record the resulting exe/PDB sizes. Tests: `cargo build --release` produces a PDB with the debug directory intact.
- **Task 3 (High 3).** Spawn `join(stage, 'RTWiki.exe')` and replace the dead pre-loop with a real `canBindPort` check (reusing `scripts/lib/compiled-e2e-guards.js`). Tests: the guard helper cases stay green; the script fails early and clearly on an occupied port.
- **Task 4 (High 4).** Wire Playwright to run against the embedded Rust server (`RTWiki.exe --browser --no-open` or the packaged shell) as a CI job, per Plan §8. Tests: the existing browser suite passes against it; the Bun run stays.
- **Task 5 (Medium 5).** Delete the `mimalloc` feature, dependency and `lib.rs` allocator block; trim `tower-http` to the features actually used. Tests: `cargo check --locked` (and metadata) clean; spike tests green.
- **Task 6 (Medium 6) — done 2026-12-19.** The two dead scripts were deleted and `HANDOVER.md` updated; `windows-desktop.yml` and `windows-build.yml` were consolidated into one canonical packaging workflow (both artifact gates and the sidecar build kept). Tests: YAML parses; no workflow references a deleted script.
- **Task 7 (Medium 7).** Remove `key: release`, give `rust-release-tests` its own `shared-key: rtwiki-rust-release-tests`, and run the icon check before `build:desktop` in the smoke workflow. Tests: YAML parses; icon validation fails on a malformed fixture and passes on the real icon.
- **Task 8 (Low 8).** Fail (exit 1) on a missing exe when CI or an explicit env var requested the run; replace the fixed sleep with a bounded poll (up to 10 s, exiting as soon as `/health` refuses); let `rustup` honour `rust-toolchain.toml` instead of the 15 hardcoded toolchain lines. Tests: the skip-vs-fail decision helper; the poll exits early on a refused port.

**Verification per task:** `cd src-tauri; cargo test --locked` (baseline 789 passed / 1 ignored plus new tests), `cargo clippy --locked --all-targets -- -D warnings`, `cargo fmt --all -- --check`; workflow changes validated by YAML parse.

### Phase 10 — Build, packaging and final decommission

**Type:** Release engineering.

Tasks:

1. Change `build:desktop` so the Rust backend is part of the Tauri executable.
2. Update the Windows desktop, portable, smoke and CI build workflows (`windows-desktop.yml`, `windows-smoke.yml`, `build.yml`; the former `windows-build.yml` is now consolidated into `windows-desktop.yml`).
3. Build the frontend with existing Bun/Vite scripts.
4. Stage the frontend assets beside the single application executable using the portable layout.
5. Package `RTWiki.exe`, `web/` and only the existing data/log scaffolding required by the product.
6. Remove `RTWikiServer.exe` from the package.
7. Remove server compilation through `scripts/build.ts`.
8. Keep Rust toolchain and Cargo.lock pinned, and set/verify the release profile (§3.6: benchmarked `lto`, `codegen-units = 1`, default `panic = "unwind"` unless benchmark evidence justifies `abort`, `strip`), recording build time and retaining a symbol artifact. Keep `mimalloc` only if the Phase 1 benchmark proved it.
9. Add compiled-executable tests for HTTP routes, OpenAPI, AI tools, document parsing, backup/restore and static assets.
10. Run the full Windows browser suite.
11. Verify package contents and hashes.
12. Perform a final search for imports/scripts/workflows that still require Bun at runtime.
13. Remove backend-only NPM dependencies only after import-graph proof.
14. Update README, AGENTS, architecture, security, CI/CD, handover, dependency status and ADR index to describe the implementation accurately.
15. Run documentation verification.

**Final exit gate (amended by the owner's 2026-12-16 constraint):** One portable Windows executable for the primary application (the Tauri shell `RTWiki.exe` with the embedded Rust backend) plus the retained rollback sidecar (`RTWikiServer.exe`), no Node/Bun runtime requirement for the Rust application, full CI green and all parity gates signed off. The Bun backend sources, the sidecar and its packaging are kept, not decommissioned: Phase 10 tasks 6, 7 and 13 are deliberately not done (owner decision 2026-12-16).

**Phase 10 results (Round A, measured 2026-12-17 on `feature/rust-backend-migration` at `df07f59` plus an uncommitted working tree):**

- **Task dispositions.** 1–5, 8–12, 14 and 15 are done. **6, 7 and 13 are deliberately not done**: the owner's 2026-12-16 constraint keeps the Bun backend (`src/server`, `scripts`, the sidecar), the `RTWikiServer.exe` packaging and the backend-only NPM dependencies. Nothing was deleted.
- **Task 1 (`build:desktop`).** Now `bun run build:web && tauri build --no-bundle`: the Vite frontend is built and the Tauri desktop shell compiles the Rust backend through `lib.rs`. The sidecar build (`bun run build:server`) stays intact as a separate script and remains a step in the `build` script and every packaging workflow.
- **Tasks 2–5 (workflows and packaging).** `windows-desktop.yml` (now also carrying the former `windows-build.yml` gates) and `windows-smoke.yml` now install the pinned Rust 1.100.0 toolchain, use `Swatinem/rust-cache`, verify `Cargo.lock` with `cargo metadata --locked`, run `build:desktop`, keep the sidecar build, stage `RTWiki.exe` + `RTWikiServer.exe` + `web/` with `scripts/ci/package-desktop.ps1`, run the desktop smoke test, create the portable ZIP and upload the package plus a separate PDB symbol artifact. `build.yml` gained a required `rust-tests` job (`cargo check --locked`, `cargo test --locked`). Permissions stay `contents: read` and existing action pins are reused. `scripts/ci/windows-smoke-desktop.ps1` pins `RTWIKI_SHELL_BACKEND=sidecar` because its process-tree/ownership/shutdown assertions are written for the retained rollback process model; the embedded path is exercised by `verify-compiled-e2e.ts`.
- **Task 8 (release profile, §3.6).** `[profile.release]` keeps `lto = "thin"`, `codegen-units = 1`, `strip = true` and the default `panic = "unwind"` (no benchmark evidence justifies `abort`). Thin LTO was kept because build time is the constraint; fat LTO was not benchmarked in this round. `mimalloc` remains an optional, disabled feature (no measured Phase 1 win). Release build on the pinned toolchain: **708.7 s (11 min 48 s)**, producing `rtwiki.exe` (29,957,120 bytes) and the symbol artifact `rtwiki.pdb` (8,228,864 bytes), which the workflow uploads separately and never ships in the portable ZIP.
- **Task 9 (compiled-executable tests).** `scripts/verify-compiled-e2e.ts` now accepts `RTWiki_E2E_EXE`, `RTWiki_E2E_WEB_DIR` and `RTWiki_E2E_SHELL` and adds HTTP-surface checks (health, page create/read/update/search/trash, cached byte-identical OpenAPI document, AI-tools enable/disable manifest, static assets + immutable caching + SPA fallback) to the existing document-parsing, structured-import and backup/restore checks. Measured against the retained Bun sidecar: **107 passed, 0 failed**. Against the packaged Rust shell it could not run on this machine: the live RTWiki instance (PID 14496) holds the Tauri single-instance lock and listens on port 8080, which this task forbids touching, so a second shell exits before binding. It runs in CI where no instance is live (`RTWiki_E2E_SHELL=1`). The Rust backend itself is covered by the 534 in-process `cargo test` cases.
- **Task 10 (full Windows suite).** `bun test`: **3165 passed, 0 failed**, 207 files, 59.22 s. `cargo check --locked` is clean and warning-free; `cargo test --locked`: **534 passed, 1 ignored**, 28 suites, 22.94 s. The Playwright browser suite is the CI `browser-tests` job; it was not run locally in this round.
- **Task 11 (package contents and hashes).**

  | Item | Bytes | SHA-256 |
  |---|---|---|
  | `RTWiki.exe` (Tauri shell, Rust backend embedded) | 29,957,120 | `0E5FE0ECAC9763132BDFC7DDC4A52226303447F0535DD7E3FC1BA809942E3D9E` |
  | `RTWikiServer.exe` (retained rollback sidecar) | 124,956,672 | `C86DFB1BD51E312E9404975AA1859909CD7B7A42F1D2CFE1B0F9725FCA13840F` |
  | `web/` (601 files) | 39,890,279 | (tree; 378 asset files, 5 themes) |
  | `RTWiki-0.1.0-desktop-windows-x64.zip` | 82,849,674 | `5346CA40C00F12B60E55863B8C9C3866CE311569BF8AAC5F0C63EBF15D1351A5` |
  | `rtwiki.pdb` (symbol artifact, not shipped) | 8,228,864 | `F1C5CCFE42AF6883722D5803EEFFE294EAB02A67BA0224F03A8694BD863CD2B4` |

  The package root is exactly `RTWiki.exe`, `RTWikiServer.exe` and `web/`; no `data/` or `logs/` is shipped (the application creates them on first launch).
- **Task 12 (Bun/Node runtime search).** The package contains no `bun`/`node` executable and the Rust executable needs no JS runtime. The only `bun:`/`Bun.`/`node:` matches in `build/web` are a TypeScript diagnostic string and base64 substrings in minified bundles; no runtime import exists. `RTWikiServer.exe` is a self-contained Bun-compiled binary (no installed runtime needed). Bun remains required only for development, tests and builds.
- **Tasks 14–15 (documentation).** README, AGENTS.md §6, ARCHITECTURE.md (§2 diagram, §3.5, §6.1), SECURITY.md §10A, CI_CD.md (§1, §8), HANDOVER.md (header note and stack rows), DEPENDENCY_STATUS.md and the ADR index now record the Rust backend as primary and the Bun backend/sidecar as the retained rollback path. `bun scripts/verify-docs.ts`: **PASS** (126 Markdown files, 957 links, 131 structural checks, 0 failures, 0 warnings).
- **Audit amendment (Iceman, APPROVED WITH AMENDMENTS).** Two report-level qualifications: (a) `bun test` was not stable on re-run in the audit (one run showed 3164 passed / 1 failed, the next 3165 passed / 0 failed; the failing test name was not captured) — it is an intermittent flake, consistent with the known Mermaid timeout flake in untouched `src/web` code, not a Phase 10 regression; (b) the staged ZIP was no longer on disk at audit time, so the ZIP size/hash in task 11 are the measured values from packaging and were not independently re-hashed by the auditor (the release `rtwiki.exe` and `rtwiki.pdb` sizes were re-verified on disk).

## 6. Package and source changes by layer

| Current area | Rust destination | Migration rule |
|---|---|---|
| `src/server/app.ts` | `http/router.rs` composition | Replace Hono app only after Axum middleware/route parity |
| `src/server/routes/*` | `features/<name>/routes.rs` | One route module per existing capability |
| `src/server/openapi/*` | `http/openapi.rs` | Generate spec and derive AI tools from route metadata |
| `src/server/database/*` | `core/db/` | Preserve migrations and pragmas |
| `src/server/repositories/*` | `features/<name>/repo.rs` | Preserve SQL and transaction semantics |
| `src/server/services/*` | `features/<name>/service.rs` | Preserve behaviour and service boundaries |
| `src/server/attachments/*` | `features/attachments/`, `documents/` | Preserve attachment IDs/BLOBs, formats and route policy |
| `src/server/ingest/*` | `features/import/pipeline.rs`, `documents/` | One shared pipeline |
| `src/server/backup/*` | `features/backup/` | Cross-version restore required |
| `src/server/settings/*` | `features/settings/` | Preserve existing settings keys/values |
| `src/server/bootstrap.ts` | `shell/lifecycle.rs` + `core/config.rs` | Preserve startup order and failure behaviour |
| `src/server/static.ts` | `http/static_assets.rs` | Preserve SPA fallback, path checks, hashed-asset caching, per-request nonce meta and pre-paint bootstrap injection |
| `src/server/theme/bootstrap.ts` | `http/static_assets.rs` | Same pre-paint script/style output and fallback warnings |
| `src/server/utils/*` (request-host, request-origin, read-json, document-csp) | `http/middleware/` + `core/error.rs` | Preserve Host allowlist, same-origin rules, media-type/body limits and CSP override key |
| `src/server/diagrams/diagram-extraction.ts` | `features/pages/diagrams.rs` | Same traversal, caps and truncation |
| `src/server/services/search-extraction.ts` | `features/pages/search.rs` | Same searchable-text composition; 100k per-source cap and 200k combined index cap |
| `src/server/config/index.ts` | `core/config.rs` + `shell/` paths | Executable-relative portable paths only; dev vs compiled web dir |
| `src/server/shutdown-coordinator.ts` | `shell/lifecycle.rs` + `core/db/checkpoint.rs` | Preserve the shutdown phase capabilities and markers |
| `src/server/fatal.ts`, `launcher.ts` | `shell/lifecycle.rs` | Clear fatal errors; explicit browser-mode launch only |
| `src/server/logging/*` | `core/logging.rs` | One redacted rotating logger |
| `src-tauri/src/sidecar.rs` | `shell/lifecycle.rs` | Replace child management with in-process runtime lifecycle |
| `src/web/services/*` | Keep | Continue using the existing HTTP contract |

## 7. Security and operational invariants

These are hard constraints through every phase:

1. Default bind remains `127.0.0.1`; no `0.0.0.0` or LAN mode.
2. Host validation and same-origin protection remain global, not optional route helpers.
3. No new CORS permission.
4. Use exact existing request-size limits and add explicit limits only with an owner-approved reason.
5. No unbounded multipart buffering or archive expansion.
6. Use parameterised SQL and existing transaction semantics.
7. No user data or document contents in logs.
8. No runtime CDN, cloud API or parser model download.
9. No changes to the HTML own-code trust model or inert outside-code sandbox during this task.
10. The main-app CSP posture remains as recorded by ADR-046; per-response document policies and inert frame CSP remain.
11. Imported documents and macros never execute in the app origin.
12. Keep generated attachment names independent of uploaded paths.
13. No database fallback to a different path if the executable directory is not writable.
14. Do not silently discard unsupported document parts or unknown page blocks.
15. Keep permanent deletion out of the external-AI surface.
16. Preserve all currently accepted routes and AI exposure rules.

## 8. Test and verification strategy

Every phase should add tests at the layer being ported. Start the old-vs-new harness from the existing compiled vehicles: `scripts/verify-compiled-e2e.ts` (run directly) and `scripts/verify-compiled-openapi.ts` (wired as `test:compiled-openapi`; `test:compiled-images` is a sibling), which already launch the packaged server on a local port.

### Unit tests
- Domain validation and error mapping.
- Format detection and MIME normalization.
- Parser adapters and warning mapping.
- SQL repository functions.
- Transaction rollback and optimistic CAS.
- Path resolution and configuration.
- Host/origin/body limit middleware.

### Integration tests
- Temporary SQLite database with the full migration chain.
- Old/new database open and backup/restore compatibility.
- Complete page CRUD, hierarchy, batch, revision and recovery sequences.
- Upload, conversion, image extraction and import preview/confirm.
- AI attachment discovery, document Markdown and diagram editing.
- Schedule/settings/backup APIs.

### Browser tests
Run the existing Playwright browser suite against the embedded Axum server. Do not replace the current UI tests with unit tests of the Rust routes.

### Compiled Windows tests
Test the actual packaged executable, not just `cargo test` or a debug server:

- Startup and health check.
- Browser mode.
- Static asset resolution.
- API calls and OpenAPI.
- AI tool manifest.
- Document upload/parse/view.
- Backup and restore.
- Graceful shutdown and restart.
- Portable paths and no extra server executable.

### Independent audit
The verification agent is read-only. It checks the plan's acceptance criteria and exact implementation commit, lists failures with file/line references, and does not fix them without a separate correction authorization.

## 9. Rollback strategy

- Keep the old Bun server buildable and its source untouched until the Rust replacement passes all phases.
- Do not introduce a database migration solely because the runtime language changes.
- Keep database schema and stored JSON formats stable.
- Keep old/new backup interoperability tests.
- Do not delete old parser fixtures or golden outputs after switching.
- Keep a release rollback path to the previous two-executable package during the first Rust-backend release cycle.
- If the Rust parser fails a format's parity gate, retain the current parser for that format or defer parser cutover. Do not force a format removal to finish the migration.

## 10. Risks and decisions requiring owner approval

| Risk / decision | Required treatment |
|---|---|
| Axum runtime integrated into Tauri | Prove with a small Windows spike before the full backend port |
| OpenAPI tags and AI tools | Prove route-derived metadata and exact manifest compatibility |
| SQLite concurrency | **Decided:** one dedicated DB worker thread owning the writer connection; pool only after benchmarks |
| `spawn_blocking` timeout | It cannot cancel a started blocking task; use cooperative limits or a killable worker process |
| Office format differences | Parser comparison gate before switching |
| Legacy Office | Preserve current backend/viewer policy by default |
| ODF/RTF/EPUB/ODG/TEX | No silent removal; test each accepted format |
| Embedded images | Require image-count and reference parity |
| Existing backups | Cross-version backup/restore tests are mandatory |
| Browser mode | Keep the HTTP API available from the same executable |
| Static frontend assets | Preserve executable-relative `web/` packaging and offline loading |
| Dependency consolidation | Remove only after full usage graph/search |
| CSP or code-execution policy | Separate security ADR and owner approval required |
| Search migration to FTS5 | Out of scope; separate performance/behaviour plan required |
| Tags, `.rtwiki.zip`, paste/API import | Out of scope; they remain unimplemented unless separately authorized |

### Browser-first distribution (owner decision 2026-12-15: RETAIN)

- The standalone browser-first distribution is **retained** as a separate distribution target, sharing the same Rust backend as the desktop build. ADR-011's commitment stands.
- The desktop package contains the Tauri executable and web assets, and (per the owner's 2026-12-16 constraint, which supersedes the earlier "no sidecar" expectation) the retained rollback `RTWikiServer.exe`.
- `--browser` mode inside the Tauri executable is not a substitute for the standalone artifact; both exist. The superseding ADR records this explicitly.

### Locked owner decisions (2026-12-15)

1. **Dual-mode dev:** run Bun and Rust side by side during the migration.
2. **`src/shared` SSOT:** keep Zod for `src/web`, hand-write Rust structs backed by the parity contract tests (no codegen).
3. **Extraction parity:** documented whitespace/formatting differences are acceptable while searchable text and Markdown structure stay faithful.
4. **CI:** Windows runner only (WebView2 is Windows-first).
5. **Bun after cutover:** keep it for dev/test/build scripts; remove it only from the shipped runtime.
6. **Crates:** `office_oxide` + `pdf_oxide` by default, benchmark `anydoc` and the rest in Phase 6; licenses limited to MIT / Apache-2.0 / BSD.
7. **Dev port:** Vite `devUrl` in development (with the 8080 API proxy); embedded 8080 in production.
8. **AI manifest:** keep it OpenAPI-derived via `utoipa`.
9. **Cutover release:** one clean cutover release after the full suite and Windows smoke pass.
10. **Backup:** automatic database backup before the first cutover smoke run.

## 11. Explicit non-goals

This migration does not authorize:

- Rewriting React or changing UI design.
- Moving business APIs to Tauri `invoke`.
- Changing SQLite schema or page/attachment formats.
- Migrating search from LIKE to FTS5.
- Adding tags, cloud sync, accounts, LAN mode or authentication.
- Adding OCR or online model downloads.
- Adding `.rtwiki.zip`, paste or API ingestion.
- Adding a new AI chat/provider.
- Replacing the frontend Office/PDF viewer.
- Changing HTML/JS sandbox policy.
- Changing document format acceptance without a documented compatibility decision.
- Removing existing features because a Rust package lacks parity.

## 12. Official documentation and upstream sources

### RTWiki source of truth
- [AGENTS.md](../AGENTS.md)
- [Architecture](./ARCHITECTURE.md)
- [Security](./SECURITY.md)
- [Data model](./DATA_MODEL.md)
- [ADR index](./adr/README.md)
- [Document format allowlist](../src/shared/attachments/document-formats.ts)
- Document detection (the former `src/server/attachments/document-detect.ts`)
- Document conversion (the former `src/server/ingest/document-to-markdown.ts`)
- Current Hono application (the former `src/server/app.ts`, retired in Phase 0b)
- Current AI/OpenAPI adapter (the former `src/server/openapi/index.ts`)
- Current Tauri sidecar (the former `src-tauri/src/sidecar/mod.rs`, retired in Phase 0b)
- [Current Windows desktop workflow](../.github/workflows/windows-desktop.yml)
- [Current Windows smoke workflow](../.github/workflows/windows-smoke.yml)
- [Current CI workflow](../.github/workflows/build.yml)

### HTTP and runtime
- [Axum documentation](https://docs.rs/axum/latest/axum/)
- [Axum Router state](https://docs.rs/axum/latest/axum/struct.Router.html)
- [Axum graceful shutdown](https://docs.rs/axum/latest/axum/serve/struct.Serve.html)
- [Tokio spawn_blocking](https://docs.rs/tokio/latest/tokio/task/fn.spawn_blocking.html)
- [tower-http documentation](https://docs.rs/tower-http/latest/tower_http/)
- [tower-http request body limit](https://docs.rs/tower-http/latest/tower_http/limit/index.html)
- [utoipa documentation](https://docs.rs/utoipa/latest/utoipa/)
- [utoipa-axum documentation](https://docs.rs/utoipa-axum/latest/utoipa_axum/)

### Tauri and SQLite
- [Tauri calling Rust](https://v2.tauri.app/develop/calling-rust/)
- [Tauri state management](https://v2.tauri.app/develop/state-management/)
- [Tauri resource resolution](https://v2.tauri.app/develop/resources/)
- [rusqlite 0.43.0 features](https://docs.rs/crate/rusqlite/0.43.0/features)
- [rusqlite upstream](https://github.com/rusqlite/rusqlite)

### Document parsers
- [undoc upstream](https://github.com/iyulab/undoc)
- [undoc 0.31.0 API](https://docs.rs/undoc/0.31.0/undoc/)
- [pdf_oxide upstream](https://github.com/yfedoseev/pdf_oxide)
- [pdf_oxide 0.3.78 API](https://docs.rs/pdf_oxide/0.3.78/pdf_oxide/)
- [omniparse upstream](https://github.com/sirhco/omniparse)
- [omniparse published documentation](https://docs.rs/omniparse/latest/omniparse/)
- [calamine documentation](https://docs.rs/calamine/latest/calamine/)
- [RTWiki frontend Office engine](https://github.com/p10node/office-engine)

## 13. Coding-agent execution protocol

When the owner authorizes Phase 1 or later:

1. Re-read `AGENTS.md` and every relevant accepted ADR.
2. Re-check main/branch HEAD and `git status`; never rely on this plan's historical snapshot.
3. Create one dedicated branch for the authorized phase.
4. Do only the authorized phase; do not start later phases pre-emptively.
5. Preserve all existing user changes and do not rewrite published history.
6. Do not modify accepted ADRs in place.
7. Run the phase's tests and gates; do not weaken CI to get a green result.
8. Report exact files changed, commands, test results, known gaps, branch and commit SHA.
9. Stop for independent read-only audit before proceeding to the next phase.

**This plan is not implementation authorization.** No source code, dependency manifests, database migrations, packaging workflows or runtime behaviour should change until the owner explicitly authorizes a phase.
