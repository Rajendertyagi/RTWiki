# Post-Migration Audit and Optimization

Read-only, phase-by-phase technical audit of the completed Rust backend migration (`docs/PLAN_RUST_BACKEND_MIGRATION.md`, ADR-060), covering Phases 0–10.

**Ground rules applied**

- RTWiki is a personal offline Windows desktop app. Priorities: speed, low Windows Private Working Set RAM, reliability, durability. Binary/exe size is not a goal.
- No license policing, `cargo-deny`, or enterprise compliance commentary.
- Every finding is checked against the actual code and the official APIs of the exact crate versions pinned in `src-tauri/Cargo.toml` (Tauri 2.12.7, Axum 0.8.9, rusqlite 0.43.0, utoipa 6.0.0, tokio 1, anydoc 0.2.5, pdf_oxide 0.3.78).
- Audit status: **complete** — Phases 0–10 are covered below.
- No Rust or TypeScript code was modified for this audit.

Item format: **file path(s) and function/struct** · current behaviour vs recommended improvement · expected impact (Speed / RAM / Durability / Reliability) · priority.

---

## Phase 0 — Baseline and route inventory

Phase 0 is a read-only documentation phase (`docs/PLAN_RUST_BACKEND_MIGRATION.md:656-677`): "Read-only audit; the only documentation output is the superseding ADR draft. Code changes: None." The plan records the measured inventory (lines 154-173, 455-458), but there is no explicit `Phase 0 results` block comparable to the Phase 1 block (`:710-727`).

### Gaps & Edge Cases

1. **`docs/PLAN_RUST_BACKEND_MIGRATION.md` (Phase 0 section)** · Current: the exit gate requires a reproducible route list, data inventory, parser corpus, API fixtures and CI baseline, but the plan contains no explicit Phase 0 completion/result record (only downstream Phase 1 results are recorded at `:710` onward) · Recommended: add a short Phase 0 results block listing the captured artifacts (openapi.json, ai-tools-on-all.json, route inventory, baseline measurements) and where they live · Impact: Reliability (traceability of the baseline) · Priority: **Low**

### Performance & RAM Optimizations

No material finding (no implementation in this phase).

### Durability & Reliability

No material finding beyond item 1 above.

### Official API / Idiom Improvements

No material finding.

---

## Phase 1 — Embedded server spike, DB compatibility, OpenAPI proof, parser harness, allocator benchmark

### 1. Gaps & Edge Cases

1. **`src-tauri/tests/db_spike.rs` (`source_db()`, test body `:44-99`, `create_synthetic_db()` `:56-74`)** · Current: the DB compatibility spike copies only `data/rtwiki.sqlite` (`std::fs::copy`) and opens the copy; it does not copy `-wal`/`-shm` nor checkpoint the source first, so on a live WAL database it can prove against an inconsistent snapshot · Recommended: copy the main DB plus its `-wal`/`-shm` as a consistent set, or produce the copy via `VACUUM INTO` / the SQLite backup API; at minimum detect WAL/sidecar presence and fail with an explicit reason · Impact: Reliability (soundness of the "opens the real DB" proof; Windows file-lock interactions) · Priority: **Medium**

2. **`src-tauri/src/spike.rs` `build_router()` (`:581-587`)** · Current: an OpenAPI serialization failure logs and serves `json!({})`, so `/openapi.json` and the derived `/api/ai/tools` silently become empty · Recommended: fail startup or return an explicit error response instead of serving `{}` · Impact: Reliability (silent contract loss) · Priority: **Low** for the spike, **Medium** as a production carry-over (see the same pattern in `src-tauri/src/http/openapi.rs` `generate_spec()` under Durability & Reliability item 2)

3. **`src-tauri/src/spike.rs` `spike_upload_attachment()` (`:404-420`)** · Current: reads the whole multipart file field and only counts bytes; no body limit, declared maximum, or content validation; the spike router has no host/origin/body-limit middleware · Recommended: none in the spike (it is explicitly non-production), but record "do not copy into production" · Impact: Reliability/Security only if copied · Priority: **Low**

4. **No material gap: port-collision, graceful-shutdown and rebind proofs** · Evidence: `src-tauri/tests/spike_server.rs` bounds every await/poll (`TIMEOUT = 5s`, `:24-28`, `:178-223`), proves collision as typed `Err(SpikeError::Bind)` (`:225-248`), and proves drain + rebind (`:250-346`); `serve_on()` uses Axum 0.8 `with_graceful_shutdown` on a `CancellationToken` (`spike.rs:141-151`).

### 2. Performance & RAM Optimizations

1. **`src-tauri/tests/alloc_probe.rs` (`import_workload()`, test `:115-192`)** · Current: the probe touches every byte and churns large `String`s, reporting Private Working Set/Commit at idle/after-workload/after-settle (good, Windows-relevant), but it does not isolate allocator effects from CPU/cache effects and its workload is synthetic rather than the real parser/document pipeline · Recommended: keep it as a coarse gate only (the plan already dropped mimalloc); if rerun, capture CPU time and use the real chunk sizes/allocation lifetimes · Impact: Speed/RAM decision confidence, not runtime · Priority: **Low**

2. **No material runtime finding** · `src-tauri/src/spike.rs` (`resolve_web_dir`, `:196-215`) is test scaffolding, not a hot path.

### 3. Durability & Reliability

1. **`src-tauri/src/core/db/worker.rs` `reopen()` (`:264-305`, especially `:272-280`)** · Current: when a worker is running, `reopen()` does `let _ = self.close(close_deadline).await;` and then spawns a new worker thread and stores its sender/handle, even if `close()` returned `closed=false` on timeout (a detached thread still owns/closes the connection) · Recommended: propagate close failure — if `close().closed == false` (or checkpoint/join fails per the caller contract) return an error and do not open a replacement worker; let the caller retry, refuse the restore, or surface a fatal state · Impact: Durability/Reliability (preserves the single-owner-connection invariant; avoids reopening during a detached checkpoint/close) · Priority: **High** · Note: one call site mitigates it (`src-tauri/src/features/backup/restore_service.rs` checks `close.closed` before moving files and reopens only after a successful rollback), but `reopen()` itself remains an unsafe public API.

2. **`src-tauri/src/core/db/pragmas.rs` `apply_pragmas()` (`:63-75`)** · Current: `PRAGMA journal_mode = WAL` is read via `query_row` but only checked with `debug_assert_eq!` (`:67-69`); in release builds a non-WAL result is silently accepted, and `foreign_keys`/`busy_timeout`/`synchronous` are set without readback · Recommended: return a `CoreError` (or log and fail startup) when the journal mode is not `wal` in all builds; optionally read back the other pragmas as the storage pragmas already do; keep the Bun ordering (storage pragmas before WAL) · Impact: Durability/Reliability (WAL is assumed by the concurrency and checkpoint design) · Priority: **Medium**

3. **`src-tauri/src/core/db/worker.rs` (`spawn_thread()`, `join_bounded()`, `close()` `:307-421`) and `src-tauri/src/core/db/checkpoint.rs` (`:40-83`)** · Current: the worker always runs `full_save_to_main_file(&conn, SHUTDOWN_FULL_SAVE_TIMEOUT_MS)` (3 s) after draining; `close(deadline)`/`join_bounded()` only bound the caller's wait and detach on timeout (`closed=false`); `wal_checkpoint(TRUNCATE)` does not honour `busy_timeout` (documented at `checkpoint.rs:5-15`) · Recommended: make the deadline story explicit (one shutdown budget passed through, or derive the checkpoint budget from the caller's deadline), keep documenting that `busy_timeout` is not an effective wait for the checkpoint, and surface "checkpoint busy" vs "worker did not join" distinctly (partly done via `close.closed`/`full_save`) · Impact: Reliability/Durability · Priority: **Medium**

4. **`src-tauri/src/core/db/worker.rs` `submit()` and `begin_shutdown()`/`close()` (`:166-207`, `:224-233`)** · Current: `submit()` clones the sender under the mutex, releases it, then sends; a submit that cloned before shutdown can enqueue work after shutdown began (drained later because the receiver lives until all clones drop) · Recommended: acceptable for a single-user desktop app; if tightened, use an atomic shutting-down flag checked under the same lock and reject once shutdown starts · Impact: Reliability (minor ordering edge; no data loss observed) · Priority: **Low**

5. **`src-tauri/src/core/db/pragmas.rs` `check_integrity()` (`:76-97`), used by worker startup (`worker.rs:345-356`)** · Current: true only for exactly one `ok` row and any query error is failure (good), but no `foreign_key_check` and no row cap. · Recommended: keep as the startup gate and consider adding `foreign_key_check` on open/restore paths (backup validation already does more); avoid loading huge corruption reports into memory · Impact: Durability · Priority: **Low**

### 4. Official API / Idiom Improvements

1. **`src-tauri/src/core/db/pragmas.rs` `apply_pragmas()` (`:67-75`)** · Current: the journal-mode result is discarded in release builds (Bun also executes without readback, `src/server/database/index.ts:118-140`) · Recommended: treat the `query_row` result as authoritative and error out on a non-`wal` mode (rusqlite 0.43.0 idiom: `query_row` returns `Result<String>`; propagate a typed `CoreError`) · Impact: Reliability/Durability · Priority: **Medium**

2. **`src-tauri/src/spike.rs` `build_router()` (`:581-587`) and `src-tauri/src/http/openapi.rs` `generate_spec()` (`:151-226`)** · Current: both fall back to `{}` / `"{}"` on serialization failure · Recommended: generate at startup and propagate `Result` (fail hard), or answer 500 with an explicit error log; never cache/serve an empty contract · Impact: Reliability · Priority: **Medium** for production, **Low** for the spike

3. **`src-tauri/src/core/db/worker.rs` `reopen()` (`:272-280`)** · Current: close status discarded · Recommended: match the `CloseResult` and bail with its detail before spawning a new connection owner · Impact: Durability/Reliability · Priority: **High** as a bug fix (same item as Durability 1)

4. **`src-tauri/tests/db_spike.rs` (`:86-99`)** · Current: raw file copy · Recommended: consistent snapshot via `VACUUM INTO` / the SQLite backup API, which also exercises the mechanism the spike claims to prove · Impact: Reliability of the proof · Priority: **Low/Medium**

### Residual notes

- `src-tauri/src/spike.rs` stays compiled and public (`pub mod spike` in `src-tauri/src/lib.rs`), but is no longer wired into the production shell (no `spike::start`/`spike::shutdown` call after the Phase 9 cutover). It is disposable scaffolding; the only production-relevant findings above are the carry-over patterns in `core/db` and `http/openapi.rs`.
- The parser harnesses under `spikes/` were not line-audited; the plan records their measured outcomes.
- Findings are source-evidence based; the audit round ran no builds or tests.

---

## Phase 2 — Rust backend foundation and SQLite compatibility

### Gaps & Edge Cases

1. **`src-tauri/src/core/db/worker.rs` `DbWorker::{close,reopen,abandon_failed_start}`** · Current: sender/handle/spec are taken under separate mutexes, so concurrent `close`/`reopen`/`submit` calls can interleave (e.g. a reopen spawning a new worker while an in-flight close joins an older handle); no single owner lock · Recommended: guard lifecycle transitions with one mutex/state enum, or document the single-owner invariant on the handle · Impact: Reliability · Priority: **Low** (desktop single-user; the restore path is controlled)

### Performance & RAM Optimizations

No material findings. The design intentionally serializes DB work on one owned connection (plan §3.2, accepted `tokio-rusqlite` non-adoption) and bounds admission (`DB_WORKER_QUEUE_CAPACITY = 64`). `core/db/pragmas.rs::check_integrity` collects pragma rows, but the normal case is one `"ok"` row and corruption is exceptional.

### Durability & Reliability

1. **`src-tauri/src/core/db/worker.rs` `join_bounded`/`close`** · Current: on deadline it returns `CloseResult { closed: false, … }` and detaches the `JoinHandle`; the detached thread still drains/checkpoints/closes, and callers can observe `closed=false` · Recommended: keep this contract explicit at every call site that moves DB files (restore), and consider surfacing `closed=false` as a typed blocking error where appropriate · Impact: Durability/Reliability · Priority: **Low** (already reported; only dangerous if a caller ignores it)

No material findings for WAL/checkpoint/integrity semantics: `core/db/checkpoint.rs::full_save_to_main_file` treats busy as a reported failure and restores `busy_timeout`; `PRAGMA wal_checkpoint(TRUNCATE)` is issued via a row-returning `query_row` (rusqlite 0.43 compatible) with `QueryReturnedNoRows` mapped; `check_integrity` treats non-`ok` rows and errors as failure, matching the amendment and Bun.

### Official API / Idiom Improvements

1. **`src-tauri/src/core/db/checkpoint.rs::full_save_to_main_file`** · Current: raw `PRAGMA wal_checkpoint(TRUNCATE)` row parsed manually as `(busy, log, ckpt)` · Recommended: if the rusqlite `wal` surface is enabled, prefer `Connection::wal_checkpoint_v2(None, CheckpointMode::TRUNCATE)` (rusqlite 0.43) for typed busy/frame results; otherwise keep the PRAGMA · Impact: Reliability/maintainability · Priority: **Low**
2. **`src-tauri/src/core/db/pragmas.rs::check_integrity`** · Current: collects all rows into a `Vec<String>` · Recommended: a small PRAGMA helper that asserts the single `ok` row without collecting · Impact: RAM/clarity (corruption-only) · Priority: **Low**

---

## Phase 3 — Domain models, validation and persistence

### Gaps & Edge Cases

1. **`src-tauri/src/features/pages/repo.rs::duplicate_page_core` (~:804-860)** · Current: manual `BEGIN IMMEDIATE` … `COMMIT`; on a failed `COMMIT` it propagates without a best-effort `ROLLBACK`, unlike `with_immediate_tx` (used by update/soft-delete/restore/permanent-delete/move/prune), so the worker connection can be left in a failed transaction state for later jobs · Recommended: route through `with_immediate_tx`, or apply the same `match commit { Ok => …, Err => { let _ = conn.execute_batch("ROLLBACK"); return Err(…) } }` pattern · Impact: Durability/Reliability · Priority: **High** (also under Durability below)
2. **`src-tauri/src/features/pages/models.rs::PageError`** · Current: `From<rusqlite::Error>` maps into `PageError::Database(CoreError::Database(err))`, so the raw SQLite error is retained; the type is stable but the underlying text can cross the service boundary · Recommended: keep the raw error for logs/diagnostics only and map service-visible variants to stable messages/codes so the Phase 4 HTTP mapping never exposes SQLite text · Impact: Reliability/API hygiene · Priority: **Medium**

CAS/hierarchy/restore invariants sampled: no material findings (`repo.rs::update_page_core` returns `PageError::VersionConflict`; structure-version, idempotence, soft-delete/restore and batch semantics are covered by `tests/pages_repo.rs` and `tests/pages_service.rs`).

### Performance & RAM Optimizations

1. **`src-tauri/src/features/pages/search.rs::extract_searchable_html`** · Current: `scraper::Selector::parse("body").expect(…)` runs on every extraction · Recommended: one-time static selector (`OnceLock`/`LazyLock`) · Impact: Speed/RAM (small, on HTML indexing/search paths) · Priority: **Low**
2. **`src-tauri/src/features/pages/service.rs` restore flow** · Current: searchable text is computed for snapshot content and again for current content inside the transaction · Recommended: compute once per needed content source and reuse where semantics are identical · Impact: Speed/RAM (small) · Priority: **Low**

### Durability & Reliability

1. **Same as Gaps item 1: `duplicate_page_core` commit-failure rollback** · This is the main Phase 3 durability contradiction: the Phase 3 amendment hardened `with_immediate_tx`, but the one manual-transaction duplicate path missed it · Impact: Durability/Reliability · Priority: **High**

No other material findings: extraction is bounded (UTF-16 caps, block-depth caps, visual-page block caps), malformed stored content is surfaced as `PageError`/`None`, and the iterative parser plus `release_stored_json` are preserved.

### Official API / Idiom Improvements

1. **`src-tauri/src/features/pages/search.rs::extract_searchable_html` (scraper 0.24)** · Current: selector reparsed each call · Recommended: static selector reuse · Impact: Speed/RAM (minor) · Priority: **Low**

No material findings for pinned-version API misuse: `serde_json =1.0.154` `preserve_order` matches the documented deviation already accepted, rusqlite 0.43 primitives are used in supported ways, and tokio bounded mpsc/oneshot usage is idiomatic for the single-worker model.

---

## Phase 4 — Axum HTTP API and OpenAPI compatibility

### Gaps & Edge Cases

1. **`src-tauri/src/features/pages/routes.rs::restore_page` (`:1252-1269`) vs `src/server/routes/pages.ts:809-826`** · Current: resolves `latest_pre_delete_revision_id` in one DB job, then restores in a second; Bun runs both in one event-loop turn, so a concurrent prune/restore can interleave and turn a would-be restore into a 410 · Recommended: one service entry point that resolves and restores inside one DB job/transaction · Impact: Reliability · Priority: **Medium**
2. **`src-tauri/src/features/pages/service.rs::update_page` (`:971-979`)** · Current: title-only updates compute `search_content_for_page_core` twice (new search value + revision capture), each with attachment lookups; Bun does the same, so parity, but pure duplicate work · Recommended: compute once and reuse in the `None` branch · Impact: Speed · Priority: **Medium**
3. **`src-tauri/src/http/middleware/limits.rs::read_json_with_limit`/`collect_body_limited` (`:120-145,169-172`) vs `src/server/utils/read-json.ts:75-77`** · Current: the ceiling is on raw bytes, while Bun measures the UTF-8-decoded text (invalid UTF-8 expands to U+FFFD), so Rust can accept a body Bun refuses at the boundary · Recommended: keep the raw fast pre-check, add the decoded-text length check for exact parity · Impact: Reliability (parity edge) · Priority: **Low**
4. **`src-tauri/src/http/static_assets.rs::serve_static` HEAD path (`:375-405`)** · Current: HEAD reads the whole file and builds a body hyper discards · Recommended: headers + `Content-Length` only for HEAD · Impact: Speed · Priority: **Low**
5. **`src-tauri/src/http/router.rs::build_router`** · Current: only per-route body ceilings; no global request backstop (recorded in `AGENTS.md` §9 as unbuilt); `tower-http` `limit` is compiled but unused in production · Recommended: `tower_http::limit::RequestBodyLimitLayer` above the 100 MB upload ceiling, keeping per-route readers for Bun's exact bodies · Impact: Reliability · Priority: **Low**
6. **`src-tauri/src/features/pages/routes.rs` (`percent_decode` `:296`, `query_first` `:335`, `js_number` `:355`, `is_integer` `:369`) vs `src-tauri/src/http/query.rs`** · Current: three modules (pages, attachments, schedule) carry private copies of the shared query helpers; violates AGENTS.md §5 (define once) · Recommended: fold every copy into `http/query.rs` · Impact: maintainability · Priority: **Low**

### Performance & RAM Optimizations

1. **`src-tauri/src/http/static_assets.rs::serve_static` (`:381-404`) vs `src/server/static.ts:227-238`** · Current: every non-HTML asset is fully buffered (`tokio::fs::read` → `Body::from(Vec)`), where Bun streams `Bun.file`; the WebView loads many chunks concurrently at startup · Recommended: stream via `Body::from_stream(tokio_util::io::ReaderStream::new(tokio::fs::File::open(...)))` (enable tokio-util `io`) or `tower_http::services::ServeFile` · Impact: RAM (peak), Speed · Priority: **Medium**
2. **`src-tauri/src/http/static_assets.rs::html_response` (`:203-307`), `build_theme_bootstrap` (`:1006`), `read_theme` (`:996-1002`)`** · Current: every SPA response does a DB round trip, a synchronous theme file read on the async thread, resolves surface sets twice, and rebuilds ~68 CSS variables plus two scheme blocks, when only the nonce is per-request · Recommended: cache the built bootstrap in `AppState` keyed by (theme id, scheme, mtimes), invalidated by the appearance PUT; use `tokio::fs` in `read_theme` meanwhile · Impact: Speed (every navigation), Reliability (no blocked Tokio worker) · Priority: **Medium**
3. **`src-tauri/src/http/middleware/limits.rs::collect_body_limited` (`:169-172`)** · Current: `axum::body::to_bytes` returns `Bytes`, then `.to_vec()` makes a full second copy (up to 4 MB per page save) · Recommended: parse from `Bytes` (`serde_json::from_slice`), converting to `String` only on invalid UTF-8 · Impact: RAM/Speed · Priority: **Medium**
4. **`src-tauri/src/http/openapi.rs::openapi_json` (`:235`), `ai_tools` (`:343-350`)** · Current: `/openapi.json` clones the whole spec string per request; `/api/ai/tools` re-derives (deep-clones) the manifest before reading settings · Recommended: store the spec as `bytes::Bytes` (O(1) clone); pre-derive the tool list once in `build_router` and read settings first (early return when disabled) · Impact: Speed/allocations · Priority: **Low**
5. **`src-tauri/src/http/middleware/headers.rs::security_headers_middleware` (`:146-158`)** · Current: rebuilds `HeaderName`/`HeaderValue` for 12 headers per response · Recommended: static table with `HeaderName::from_static`/`HeaderValue::from_static` · Impact: Speed · Priority: **Low**
6. **`src-tauri/src/http/static_assets.rs::serve_static` (`:326`), `middleware/{host,headers}.rs`** · Current: `normalize_path` runs per request; Host is cloned and the configured host lowercased per request; the cache middleware copies the path · Recommended: precompute normalized root and lowercased host in `AppState` · Impact: Speed · Priority: **Low**
7. **`src-tauri/src/features/pages/repo.rs::list_pages_core` (`:1435-1487`, `PAGE_COLUMNS` `:57`)** · Current: list ships full page `content` for up to 50 pages (Bun parity) · Recommended: check frontend usage; if unused, add a metadata projection (owner/frontend sign-off needed) · Impact: Speed/RAM · Priority: **Low-Medium (conditional)**
8. **`src-tauri/src/features/pages/service.rs::list_backlinks` (`:1553-1574`)** · Current: one `get_page_core` per backlink row for the snippet (Bun parity) · Recommended: JOIN `pages` in `list_backlinks_core` · Impact: Speed · Priority: **Low-Medium**

### Durability & Reliability

1. **`src-tauri/src/core/db/worker.rs::spawn_thread` job loop (`:370-372`)** · Current: `job(&mut conn)` has no panic containment; a panic unwinds the worker thread and drops the receiver, after which every submit returns `WorkerShutdown` and every route answers 500 until restart. Request-path `expect()`s exist (`features/attachments/service.rs:184`, `attachments/routes.rs:225,244`, `settings/routes.rs:256,344`, `pages/repo.rs:1672`, `pages/service.rs:1688,1692`, `pages/diagrams.rs:647,807,836`, `system/diagnostics.rs:689`) · Recommended: wrap each job in `catch_unwind(AssertUnwindSafe(...))`; on `Err`, `ROLLBACK` when `!conn.is_autocommit()` (rusqlite 0.43), log, keep serving · Impact: Reliability · Priority: **High**
2. **`src-tauri/src/features/pages/repo.rs::with_immediate_tx` (`:96-114`) and query call sites** · Current: `prepare_cached` is never used although rusqlite's `cache` feature is enabled (`Cargo.toml:78`) and plan §3.2 requires it (default capacity 16) · Recommended: convert hot statements to `prepare_cached`, raise capacity via `set_prepared_statement_cache_capacity(64)` if measured need · Impact: Speed · Priority: **Medium**
3. **`src-tauri/src/core/db/pragmas.rs::apply_pragmas` (`:63-75`)** · Current: no `PRAGMA cache_size`, so SQLite keeps ~2 MB (256 pages × 8 KiB) · Recommended: measured bump (e.g. `-8192` KiB) as a Speed vs Working Set trade-off; do not default without measurement · Impact: Speed/RAM · Priority: **Low**
4. **`src-tauri/src/core/db/worker.rs::spawn_thread` shutdown (`:374-390`)** · Current: `PRAGMA optimize` never runs, though plan §3.2 asks for it on long-lived connections and before close · Recommended: `PRAGMA optimize` before the checkpoint · Impact: Speed (query plans) · Priority: **Low**
5. **`src-tauri/src/core/db/worker.rs::join_bounded` (`:398-421`)** · Current: polls `is_finished()` with a 1 ms sleep, while `shell/backend.rs::ListenerControl::stop` (`:256`) uses `recv_timeout` · Recommended: channel the `FullSaveResult` back and `recv_timeout(deadline)` · Impact: Speed (minor), Reliability (simpler) · Priority: **Low**
6. **`core/db/checkpoint.rs::full_save_to_main_file` and `shell/lifecycle.rs::request_shutdown` (`:432-531`)** · Verified correct against §3.2 (busy reported not thrown, timeout restored, shutdown order) · No finding.

### Official API / Idiom Improvements

1. **`src-tauri/src/http/openapi.rs::openapi_json` (`:235`)** · Current: `Body::from((*spec_json).clone())` · Recommended: keep the spec as `bytes::Bytes` and clone O(1) · Impact: Speed · Priority: **Low**
2. **`src-tauri/src/http/middleware/headers.rs::SECURITY_HEADERS` (`:70-89`)** · Current: `&str` pairs re-parsed per response · Recommended: `HeaderName`/`HeaderValue` with `from_static` · Impact: Speed · Priority: **Low**
3. **`src-tauri/src/http/static_assets.rs::serve_static`** · Current: whole-file `Vec<u8>` bodies · Recommended: `Body::from_stream` (Axum 0.8) with `tokio_util::io::ReaderStream` · Impact: RAM · Priority: **Medium** (same as Performance 1)
4. **No other finding.** Already-correct idioms: `middleware::from_fn_with_state` for the Host guard, `MethodRouter::fallback` for Bun's JSON 404 instead of Axum's 405, `Path<(String, String)>` to reproduce Bun's messages, and `axum::body::to_bytes(body, limit)` as the official limit-aware collector.

---

## Phase 5 — Remaining application APIs and services

### Gaps & Edge Cases

1. **`src-tauri/src/features/settings/routes.rs::put_desktop_settings` (`:294`/`:307`), `put_appearance_settings` (`:349`/`:363`), `put_ai_tools_settings` (`:388`/`:427`)** · Current: read-modify-write split across two DB jobs; Bun is synchronous, so two concurrent PUTs interleave and one update is lost · Recommended: one `repo::run` closure (or transaction) that reads, merges, validates and writes · Impact: Reliability · Priority: **Medium**
2. **`src-tauri/src/features/system/diagnostics.rs::read_diagnostics_body` (`:191-202`)** · Current: lowercases Content-Type before `contains("application/json")`, while Bun's check is case-sensitive (`client-errors.ts:71`) · Recommended: drop the lowercase for exact parity, or document the relaxation · Impact: Reliability (parity edge) · Priority: **Low**
3. **`src-tauri/src/features/attachments/routes.rs::get_attachment_markdown` (`:513,536,553`)** · Current: three sequential DB jobs per request · Recommended: one job returning record + byte size, then read bytes · Impact: Speed · Priority: **Low**
4. **`src-tauri/src/features/attachments/routes.rs` (`:86-161`) and `schedule/routes.rs` (`:591-648`) vs `src-tauri/src/http/query.rs`** · Current: private copies of the query helpers · Recommended: one definition in `http/query.rs` · Impact: maintainability · Priority: **Low**
5. **`src-tauri/src/features/schedule/routes.rs::apply_preset` (`:934`), `service.rs::apply_preset` (`:315-323`)** · Current: `replace` needs only `?confirm=permanent` then deletes all entries/reminders with no undo (already an open product decision, `AGENTS.md` §9) · Recommendation: typed confirmation or pre-apply snapshot · Impact: Reliability · Priority: **Low**
6. **`src-tauri/src/features/settings/repo.rs::read_raw_core` (`:273-284`)** · Current: every SQL error reads as "no setting", so a disk error silently falls back to defaults (e.g. port 8080) · Recommended: keep the fallback but log the error · Impact: Reliability · Priority: **Low**

### Performance & RAM Optimizations

1. **`src-tauri/src/features/attachments/repo.rs::get_attachment_bytes_core` (`:202-223`), `routes.rs::serve_bytes`** · Current: whole BLOB in one statement, where Bun streams 512 KiB `substr()` slices (Phase 5 retained edge); with the 100 MB cap this is the app's largest single allocation · Recommended: Bun's chunked `substr(data, ?, 524288)` loop through an mpsc into `Body::from_stream` with `length(data)` as Content-Length; or rusqlite's `blob` feature with `Connection::blob_open` (0.43) · Impact: RAM · Priority: **Medium-High**
2. **`src-tauri/src/core/logging.rs::RotatingJsonlSink::append_line` (`:194-216`), `rotate_if_needed` (`:222-228`)** · Current: every log line opens, stats and closes the file (100 opens for a 100-event batch) · Recommended: hold the `File` in `RotatingInner` (unbuffered writes keep abrupt-termination durability), closing only around rotation · Impact: Speed · Priority: **Medium**
3. **`src-tauri/src/features/attachments/service.rs::referenced_ids_core` (`:453-475`)** · Current: collects every page's full content before scanning; startup reclaim holds all page bodies · Recommended: stream rows one at a time (`while let Some(row) = rows.next()?`) · Impact: RAM · Priority: **Medium**
4. **`src-tauri/src/features/attachments/repo.rs::METADATA_COLUMNS` (`:27-28`)** · Current: `extracted_text` (up to ~100k chars/row) is loaded by list/page-list/by-ids queries whose consumers need only a boolean or nothing · Recommended: list projection with `(extracted_text IS NOT NULL AND extracted_text <> '') AS has_extracted_text`, keeping the full column only for `get_attachment_core` · Impact: RAM · Priority: **Medium**
5. **`src-tauri/src/features/import/routes.rs::read_multipart_with_limit` (`:235-267`), `attachments/routes.rs::upload_attachment` (`:443-448`)** · Current: body `Bytes` → field `Bytes` → `to_vec()` → `bytes.clone()`, several full copies of the file · Recommended: carry `Bytes` end to end with an `into_last_file` ownership path · Impact: RAM (100 MB cap → hundreds of MB peak) · Priority: **Medium**
6. **`src-tauri/src/core/logging.rs::sanitize_path_for_log` (`:401-431`)** · Current: rebuilds/sorts rules, re-reads profile and temp dirs, allocates lowercase copies of the path and every prefix per call · Recommended: precompute normalized prefixes once (`OnceLock` or in `PathRedactionContext`) and compare case-insensitively without allocating · Impact: Speed · Priority: **Low**
7. **`src-tauri/src/core/logging.rs::FileLogger::write` (`:304-311`)** · Current: mirrors every line to stdout even in the GUI build with no console · Recommended: gate the mirror on a console/debug flag · Impact: Speed · Priority: **Low**
8. **`src-tauri/src/features/settings/routes.rs::list_themes` (`:60-85`)** · Current: reads and parses every theme JSON synchronously on each appearance GET and validate-on-PUT · Recommended: cache by directory mtime · Impact: Speed · Priority: **Low**
9. **`src-tauri/src/features/system/diagnostics.rs::RateLimiter::allow` (`:81-92`)** · Current: `Vec::retain` per hit · Recommended: `VecDeque` with `pop_front` · Impact: Speed (negligible) · Priority: **Low**

### Durability & Reliability

1. **`src-tauri/src/features/settings/repo.rs::write_desktop_settings_core` (`:363-384`), `write_appearance_settings_core` (`:388-414`)** · Current: two upserts per logical update, no transaction; a crash between them leaves a mixed pair (self-heals per key; Bun behaves the same) · Recommended (optional): wrap multi-key writes in a transaction · Impact: Durability · Priority: **Low**
2. **Shared DB worker** · No new finding in this phase; the panic-containment gap, `prepare_cached`/`cache_size`/`optimize` opportunities and polling join are the Phase 4 items above. The shutdown route only cancels the token; the lifecycle ordering was verified.
3. **`src-tauri/src/core/logging.rs::RotatingJsonlSink`** · Note: opening per append is what makes rotation safe on Windows; if Performance item 2 is implemented, rotation must close the cached handle before renaming · Impact: Reliability · Priority: **Low** (implementation caveat)

### Official API / Idiom Improvements

1. **One transaction helper instead of three** (`pages/repo.rs:96`, `attachments/repo.rs:51`, `schedule/repo.rs:43`) · Current: three copies of manual `BEGIN IMMEDIATE`/`COMMIT`/`ROLLBACK`, and a panic in the closure leaves an open transaction · Recommended: one `core::db` helper using rusqlite's `Connection::transaction_with_behavior(TransactionBehavior::Immediate)`, whose RAII `Transaction` rolls back on drop including unwind (also closes the panic case) · Impact: Durability/Reliability + one definition · Priority: **Medium**
2. **`std::sync::mpsc::Receiver::recv_timeout`** for the worker join, matching `ListenerControl::stop` · Priority: **Low**
3. **`Connection::prepare_cached` + `set_prepared_statement_cache_capacity`** (rusqlite 0.43) for hot statements · Priority: **Medium**
4. **`bytes::Bytes`** instead of `Vec<u8>` + `to_vec()` for request bodies and multipart payloads · Priority: **Medium**
5. **`VecDeque`** for the rate-limiter window · Priority: **Low**

---

## Phase 6 — Document parser evaluation and replacement

### Gaps & Edge Cases

1. **`src-tauri/src/documents/odg.rs::OdgParser::extract` → `features/import/pipeline.rs::detect_upload`/`extract_failure` → `features/attachments/routes.rs::upload_attachment`** · Current: detection eagerly runs a parser for every container and ODG answers `ConversionFailed`, so an ODG upload/import is refused (415 `extract_failed` on upload, 422 on `/api/import`); Bun never refuses ODG storage (`tryParseContainer` only builds the AST, `document-detect.ts:268-320`; `ast.to('md')` runs only when a page is created, `ingest-file.ts:288-341`), and the reference row is `ok:true, kind:"document", searchText:"", conversion:"conversion_failed"`. A format on the allowlist can no longer be stored at all · Recommended: split the stages as Bun does — ODG detection succeeds with empty text and `markdown: None` (like an empty DOCX), so attachment-only ingests store it and page/conversion and `/markdown` still answer `conversion_failed`; needs owner sign-off because the Phase 6 sign-off table records the current disposition · Impact: Reliability (supported format lost) · Priority: **High**
2. **`src-tauri/src/documents/detect.rs::read_zip_entry_bounded` (method-0 branch, `:379-380`)** · Current: only `uncompressed_size` is capped; for stored entries the returned slice is `compressed_size` long, so a hostile ZIP declaring 10 uncompressed bytes while storing the whole upload makes detection copy the entire file · Recommended: apply the same cap to `compressed_size` · Impact: RAM (hostile amplification) · Priority: **Medium**
3. **`features/import/pipeline.rs::escape_cell` vs `documents/text_csv.rs::escape_cell`** · Current: two definitions that disagree; `pipeline::escape_cell` does not reset `last_was_newline` on `|`, so `"a\n|\nb"` becomes `"a \|b"` where Bun's `escapeCell` (`csv-to-markdown.ts:85-87`) yields `"a \| b"` · Recommended: one implementation with the flag reset · Impact: Reliability (imported content differs from Bun) · Priority: **Medium**
4. **`documents/pdf.rs::PdfParser::extract` (`take_structured_warnings()` at `:193` before the image loop `:203-229`)** · Current: diagnostics raised during `extract_images` are never drained · Recommended: drain once at the end · Impact: Reliability (lost `parts_not_read`) · Priority: **Low**
5. **`documents/trait_api.rs::parse_document` (`:632-640`) and `features/import/pipeline.rs::prepare_import` (`:1290-1295`)** · Current: the `document_size_warning` rule exists in both places with different conditions and no dedupe (latent; production only reaches `prepare_import`) · Recommended: one definition or dedupe by code · Impact: Reliability (latent) · Priority: **Low**
6. **`src-tauri/tests/{import_api,import_contract}.rs`** · Current: no ODG upload test and no attachment-only warning-set assertion · Recommended: add both · Impact: Reliability · Priority: **Low**

### Performance & RAM Optimizations

1. **`documents/worker.rs::ParserWorkerPool::parse_report` (`Command::new(&self.exe)` `:370`)** · Current: every parse spawns a fresh full Tauri-linked process (CreateProcess + image load + AV scan dominant for small docs); a 50-file preview does up to 50 spawns · Recommended: a small pool of persistent workers speaking the framed protocol in a loop, killed and replaced on deadline (keeps the proven hard-kill guarantee), with an idle timeout · Impact: Speed (large for multi-file import), RAM · Priority: **Medium** (High for multi-file previews)
2. **`documents/worker.rs::parse_report` (`let bytes_owned = bytes.to_vec();` `:400`)** · Current: whole document (up to 100 MiB) copied for the writer thread · Recommended: `std::thread::scope` writing the borrowed bytes · Impact: RAM/Speed · Priority: **Medium**
3. **`documents/trait_api.rs::ExtractedImage` serde + `worker.rs::write_response`/reader** · Current: image bytes base64 in child, embedded in JSON, decoded in parent (~3-4 copies per image) · Recommended: binary frames (header + length-prefixed blobs) or `serde_bytes` · Impact: RAM · Priority: **Medium**
4. **`documents/anydoc.rs::AnydocParser::extract` (`:381-382`), `pdf.rs::PdfParser::extract` (three page loops `:164-229`)** · Current: anydoc parsed twice and PDF pages walked three times even when the consumer is an attachment-only upload that discards Markdown/images; anydoc 0.2.5 has no combined model+markdown call · Recommended: `want_markdown`/`want_images` flags in `WorkerRequest` set from the resolved intent, skipping unused work and its warnings; fold the PDF loops · Impact: Speed (halves Office parse on the attachment path), RAM · Priority: **High**
5. **`documents/anydoc.rs::plain_text_blocks` + `flatten_search_text`, `pdf.rs` raw text accumulation (`:162-172`)** · Current: full text built before the 100k cap · Recommended: incremental flattening that stops at the cap with identical cross-block whitespace semantics · Impact: RAM · Priority: **Medium**
6. **`documents/text_csv.rs::parse_csv` (`Vec<char>` `:305`), `latex_to_text` (`:150`)** · Current: whole input expanded to `Vec<char>` (~400 MB for 100 MB) and every CSV row retained though only the cap is rendered · Recommended: `char_indices()`/bytes; retain bounded rows + a count while still validating the whole file · Impact: RAM, Speed · Priority: **Medium**
7. **`documents/text_csv.rs::TextCsvParser::extract` (`raw_text.clone()` `:57`), `detect.rs::decode_text` (`:155-169`)** · Current: second full text copy, and decode allocates even for valid UTF-8 · Recommended: move `raw_text` into `markdown`; return `Cow<'_, str>` · Impact: RAM · Priority: **Medium**
8. **`documents/detect.rs::read_cfb_stream_names` (`fat: Vec<u32>` `:639-645`), `decode_utf16` (`:171-183`)** · Current: whole FAT materialised and UTF-16 buffered · Recommended: on-demand FAT entries; streaming UTF-16 decode · Impact: RAM · Priority: **Low**
9. **`features/import/pipeline.rs::detect_upload` (`:935-940`) → `documents::detect::detect_document`** · Current: ZIP scans, CFB walks, full text decoding, checksum and CSV conversion run synchronously on Tokio worker threads · Recommended: one `spawn_blocking` stage owning the bytes · Impact: Reliability (head-of-line blocking), Speed · Priority: **Medium**
10. **`documents/anydoc.rs::sanitize_markdown_links`/`closes_image_label` (`:300-326`)** · Current: quadratic scan of recorded destinations · Recommended: a single index into sorted destination spans · Impact: Speed · Priority: **Low**
11. **`ParserWorkerPool` semaphore (`worker.rs::CountingSemaphore::acquire`)** · Current: acquired synchronously inside the blocking task, so every queued parse already holds its full bytes copy and a blocking thread · Recommended: acquire asynchronously (`tokio::sync::Semaphore`) before cloning/spawning · Impact: RAM · Priority: **Medium**

### Durability & Reliability

1. **`documents/worker.rs::parse_report` (`Child` `:379`)** · Current: no `kill_on_drop`; if the parent unwinds between spawn and kill/reap, the child is dropped unkilled · Recommended: `command.kill_on_drop(true)` · Impact: Reliability · Priority: **Low**
2. **`ParserWorkerPool` has no shutdown path** · Current: no method kills/reaps live workers; shutdown does not wait for the pool and a parse can outlive the app · Recommended: track live children with a bounded `shutdown()` (or a Job Object), Impact: Reliability · Priority: **Low**
3. **`worker.rs::parse_report` (deadline set at `:432` after permit acquisition)** · Current: the 30 s deadline excludes the semaphore wait, so a request can wait unboundedly behind two 30 s parses · Recommended: apply the deadline to permit acquisition too · Impact: Reliability · Priority: **Medium**
4. **`worker.rs::MAX_RESPONSE_BYTES` (`:45`), `pdf.rs` PNG re-encode (`:214-217`)** · Current: parent allocates up to 512 MiB from the length prefix; a huge raw image encoded in the child can blow the cap and fail the whole import as malformed rather than skipping the image · Recommended: per-image byte/dimension caps counted as skipped (`images_not_imported`); lower the response ceiling · Impact: RAM, Reliability · Priority: **Medium**
5. **`worker.rs` (`stderr(Stdio::null())` `:375`)** · Current: worker panics and anydoc log events are discarded · Recommended: bounded stderr capture logged on refusal · Impact: Reliability (diagnosability) · Priority: **Low**

Verified with no finding: the hard timeout is a real kill + `wait()` reap (proven by `parser_worker::worker_kills_and_reaps_a_child_that_misses_the_deadline`), the semaphore high-water mark is exactly 2, and worker mode is checked before Tauri/DB/port work.

### Official API / Idiom Improvements

1. **`std::thread::scope`** instead of `bytes.to_vec()` · Impact: RAM · Priority: **Medium**
2. **`Command::kill_on_drop(true)`** · Impact: Reliability · Priority: **Low**
3. **`BufWriter` around child stdin** so length + header are one pipe write · Impact: Speed (negligible) · Priority: **Low**
4. **No other material finding.** Verified against installed sources: anydoc 0.2.5 exposes no combined model+markdown call (double parse is an API constraint), and pdf_oxide 0.3.78's `PdfDocument::from_bytes(Vec<u8>)` requires owned bytes and clones internally (already recorded).

---

## Phase 7 — Unified ingestion and AI document surface

### Gaps & Edge Cases

1. **`features/import/pipeline.rs::iso_ftyp_mime` (`:796-806`), `detect_media_format` (`:809-844`)** · Current: any ISO-BMFF `ftyp` brand other than `M4A `/`qt  ` is accepted as `video/mp4`, so HEIC/HEIF photos, 3GP or JPEG-XL uploads succeed as "video"; Bun's `file-type` names the real MIME and `acceptedMediaFormatFor` refuses it · Recommended: match the allowlist brands explicitly and refuse the rest · Impact: Reliability (wrong stored kind) · Priority: **Medium**
2. **`features/import/pipeline.rs::prepare_import` (`:1310-1313`)** · Current: attachment search text is capped with the global `config::MAX_TEXT_SOURCE_CHARS` instead of `deps.limits.max_text_source_chars` · Recommended: use `deps.limits` · Impact: Reliability (testability/consistency) · Priority: **Low**
3. **`features/attachments/routes.rs::reject_ingest` (`:354-393`)** · Current: refusals are silent, while Bun logs `Attachment rejected` and, for `extract_failed`, `Document container refused` · Recommended: emit the same structured warn events · Impact: Reliability (diagnosability) · Priority: **Low**
4. **`features/import/pipeline.rs::extract_failure` (`:916-930`)** · Current: a worker `ConversionFailed` is reported as `extract_failed` with "That document could not be opened.", though the document opened and simply had no convertible content · Recommended: keep `conversion_failed` for that class · Impact: Reliability (message accuracy) · Priority: **Low**
5. **`features/import/routes.rs::preview_import` (`:951-977`)** · Current: all files are detected/converted before `PreviewStore::store` refuses an over-limit batch · Recommended: refuse on `files.len() > max` immediately · Impact: Speed · Priority: **Low**
6. **`features/import/routes.rs::read_multipart_with_limit` (`:235-237`)** · Current: every `to_bytes` error maps to `TooLarge`, including aborted streams and malformed chunked bodies · Recommended: inspect for `http_body_util::LengthLimitError` and only answer 413 for it · Impact: Reliability · Priority: **Low**
7. **`features/import/pipeline.rs::detect_media_format` (`:820-837`)** · Current: Ogg split by scanning for `theora` (Bun reports `audio/ogg` regardless) and WebM refused unless the literal `webm` occurs in the first 64 bytes · Recommended: document the intentional Ogg improvement and parse the EBML DocType instead of a fixed window · Impact: Reliability · Priority: **Low**

### Performance & RAM Optimizations

1. **`features/import/pipeline.rs` (`prepare_import` `:1422,:1333,:1253`; `commit_prepared_import_core` `:1544,:1567`), `import/routes.rs::ingest_input` (`:609`), `attachments/routes.rs::upload_attachment` (`:445`)** · Current: a 100 MiB file is copied at every stage (multipart buffer → `to_vec()` → `bytes.clone()` → `input.bytes.clone()` → `attachment.data.clone()`; images add four more copies); Bun moves the bytes · Recommended: carry `Bytes`/`Arc<[u8]>` end to end (or take values and `mem::take`), building `NewAttachment` by move · Impact: RAM (largest single win on the import path; several hundred MB peak per 100 MiB upload) · Priority: **High**
2. **`features/import/service.rs::PreviewStore::store`/`PreviewEntry::bytes` (`:88-98`)** · Current: retained bytes count only attachment/image data as Bun does, but the descriptor also holds `markdown`, the serialized `page.content` (embedding the markdown again) and `extracted_text`, so a preview can retain ~3× the counted budget; `markdown` is never read at confirm time · Recommended: drop `markdown` from the stored descriptor, count every retained representation, consider staging preview bytes on disk · Impact: RAM · Priority: **Medium**
3. **`features/import/pipeline.rs::sha256` (`:418-490`, `let mut padded = bytes.to_vec()` `:436`)** · Current: checksumming first copies the whole input to append padding, plus a `format!` per hex byte; the module comment says there is no hash package, but there is no direct `sha2` dependency only because none was declared: `sha2` is already compiled transitively (`cargo tree -i sha2` resolves 0.10.9 and 0.11.1 via pdf_oxide/wry), so adding it directly is a dependency choice, not new compiled code · Recommended: hash 64-byte blocks directly from the input, buffer only the tail, hex via a lookup table; optionally add `sha2` directly (no new compiled code) · Impact: RAM, Speed · Priority: **High** for the full-file copy
4. **`features/import/pipeline.rs::json_object`/`serialize_markdown_content`/`serialize_html_content_import`/`serialize_code_content` (`:1110-1148`)** · Current: build a `serde_json::Map`, clone every payload into a `Value`, then serialize a third buffer · Recommended: `#[derive(Serialize)]` camelCase structs serialized directly · Impact: RAM/Speed · Priority: **Medium**
5. **`features/attachments/routes.rs::get_attachment_markdown` (`:641-648`)** · Current: extracts full image bytes over IPC only to keep the name · Recommended: `want_images` names-only mode (Phase 6 Performance 4) · Impact: RAM/Speed · Priority: **Medium**
6. **`features/import/routes.rs::preview_import` (`preview_page_json` `:848-900`, `pages_value` `:967`)** · Current: preview JSON clones each stored descriptor's `markdown` · Recommended: borrow after storing or `take()` · Impact: RAM · Priority: **Low**
7. **`features/import/routes.rs::import_file` (`:775-792`)** · Current: three sequential readback DB jobs · Recommended: one DB closure · Impact: Speed · Priority: **Low**
8. **`features/import/routes.rs::preview_import` (`:952-965`)** · Current: sequential preparation though the pool bounds parses to two · Recommended: `buffered(2)` preserving order · Impact: Speed · Priority: **Low**

### Durability & Reliability

1. **`features/import/pipeline.rs::with_commit_tx` (`:1698-1717`)** · Current: manual BEGIN/COMMIT/ROLLBACK with no unwind guard (a fourth copy of the helper) · Recommended: `conn.transaction_with_behavior(TransactionBehavior::Immediate)` (rusqlite 0.43) whose RAII transaction rolls back on drop including unwind · Impact: Durability/Reliability · Priority: **Medium**
2. **Shared DB worker** · Cross-reference: the Phase 4 panic-containment item applies unchanged to the import commit path.
3. **`features/import/service.rs::PreviewStore::sweep`** · Current: expiry swept only on store/take/discard/size, so an idle app keeps expired previews · Recommended: acceptable; a lazy TTL check is enough if tightened · Impact: RAM · Priority: **Low**

Verified with no finding: preview writes nothing; confirm consumes the preview; multi-file confirm is one transaction with full rollback; every refusal class leaves counts unchanged; provenance is written in the same transaction; AI reads are JSON; the manifest is tag-generated and bidirectionally equal; paste/API are refused before bytes; no `.rtwiki.zip` path. Malformed multipart → 500 also matches Bun (probed: `formData()` throws on wrong/missing boundary, uncaught by Hono).

### Official API / Idiom Improvements

1. **rusqlite 0.43 `Connection::transaction_with_behavior(TransactionBehavior::Immediate)`** instead of `with_commit_tx`'s manual statements · Impact: Durability/Reliability · Priority: **Medium**
2. **Axum 0.8 / http-body-util `Limited`** (or the already-compiled `tower_http::limit::RequestBodyLimitLayer`) around the request body, with `Multipart` read directly from it, instead of `to_bytes` + rebuilding a `Request` (`routes.rs::read_multipart_with_limit` `:235-242`); keep the `Content-Length` fast refusal · Impact: RAM · Priority: **Medium**
3. **`bytes::Bytes`/`Arc<[u8]>` + `std::mem::take`** for descriptor payloads · Impact: RAM · Priority: **High** (within Performance 1)
4. **`serde` structs with camelCase renames** instead of `Map` + `json!` · Impact: RAM/Speed · Priority: **Medium**
5. **`Cow<'_, str>` from `decode_text` and `char_indices()` instead of `Vec<char>`** · Impact: RAM · Priority: **Medium**

---

## Phase 8 — Backup, restore, recovery and lifecycle

### Gaps & Edge Cases

1. **`features/backup/restore_service.rs` (`perform_restore_with` `:294`, gate `:304`) + `src/lib.rs` (`graceful_shutdown` `:424`, `quit_app` `:498-501`) + `shell/backend.rs` (`EmbeddedBackend::shutdown` `:342`)** · Current: restores are serialised against each other by the restore gate, but the quit path never takes it; quit during a restore runs the shutdown with a 2 s listener drain, then clears the marker, closes the logger and exits while the restore thread may still be renaming/copying, killing it mid-swap (pre-restore files survive, but the next start can create a fresh empty database) · Recommended: share the restore gate with the shutdown/quit path, or expose a shell-visible "restore in progress" flag and defer/refuse quit until the swap finishes · Impact: Durability/Reliability (data-loss class, narrow window) · Priority: **Medium**
2. **`features/backup/routes.rs::put_backup_settings` (`:190-248`; read `:208`, write `:243`)** · Current: read-modify-write split across two DB jobs; concurrent PUTs can lose an update · Recommended: one closure that reads, merges, validates and writes (as `record_backup_run_core` does) · Impact: Reliability · Priority: **Low**
3. **`features/backup/backup_service.rs::create_backup` (rename `:401`) vs `validation.rs::validate_backup_file_with_required` (`:182`, read-only handle `:213-237`)** · Current: on Windows a rename over a slot held open by a concurrent inspect/restore validation fails `write-failed` (previous slot survives, partial deleted); Bun has the same exposure · Recommended: accept as a safe failure, or retry the rename briefly / move the old slot aside first · Impact: Reliability · Priority: **Low**

### Performance & RAM Optimizations

1. **`features/backup/routes.rs::inspect_backup_route` (`:165-185`), `restore_service.rs::perform_restore_with` (validation `:306`, `ops.copy` `:348`)** · Current: whole-candidate `integrity_check` + `foreign_key_check` and the full file copy run synchronously on Tokio worker threads inside async handlers; on a multi-GB database this blocks a worker for minutes · Recommended: `tokio::task::spawn_blocking` around validation and copy (as `core/db/worker.rs:112,235,290` already does) · Impact: Reliability (head-of-line blocking), Speed · Priority: **Medium**
2. **`features/backup/backup_service.rs::create_backup` (`:303-305`) → `validation.rs::count_attachments_awaiting_bytes` (`:274-284`)** · Current: `SELECT count(*) … WHERE data IS NULL AND bytes_stored = 1` has no usable index (only `created_at`/`deleted_at` are indexed), so every backup scans the whole attachments table including BLOBs · Recommended: a partial index `ON attachments(id) WHERE data IS NULL` (a migration, owner-approved), or accept the cost since `VACUUM INTO` scans anyway · Impact: Speed · Priority: **Low**
3. **`features/backup/backup_service.rs` (`VACUUM INTO` job `:361-372`)** · Current: the vacuum occupies the single DB worker for its whole duration, so API requests queue behind a backup (still better than Bun blocking the server) · Recommended: if responsiveness matters, run `VACUUM INTO` on a short-lived read-only connection (consistent in WAL mode); an owner decision since it adds a second connection · Impact: Speed · Priority: **Low**
4. **`shell/backend.rs::start_backend` (probe `:413`) + `shell/lifecycle.rs::Lifecycle::start` (probe `:199`) + `shell/startup.rs::probe_existing_instance` (`:96-166`)** · Current: the `/health` probe runs twice per launch (2 s bound each) · Recommended: let `LifecycleOptions` accept an already-computed probe result · Impact: Speed · Priority: **Low**

### Durability & Reliability

1. **`features/backup/restore_service.rs` (`RealRestoreFileOps::copy` `:247-249`, swap `:335-350`) + `src/lib.rs` (`graceful_shutdown` `:424`)** · Current: after the sidecars are renamed away, the backup is copied straight onto the live path with `std::fs::copy`, which does not flush; a crash mid-copy leaves a truncated live DB, a crash between renames and copy leaves no live DB and the next start silently creates an empty wiki (migrations and integrity pass on an empty file), the copy is never fsynced, and the clean-exit marker is cleared afterwards so the loss is unreported · Recommended: copy to `rtwiki.restore-partial` beside live, `sync_all`, then rename onto live; detect leftover `rtwiki.pre-restore-*` at startup and warn/refuse instead of creating an empty database · Impact: Durability · Priority: **Medium**
2. **`shell/lifecycle.rs::Lifecycle::request_shutdown` (`:476-528`) + `core/db/checkpoint.rs::full_save_to_main_file` (`:41-83`)** · Current: a busy checkpoint is reported (`full_save_ok: Some(false)`) but the sequence still clears `clean-exit`, so a run whose WAL was not truncated is treated as clean next start (Bun behaves the same, but it contradicts the "safe to copy after a clean close" promise) · Recommended: bounded retry of the checkpoint within the deadline, and/or keep the marker when the full save failed · Impact: Durability · Priority: **Low**
3. **`features/backup/backup_service.rs::create_backup` (`:361-407`)** · Current: the fresh `.partial` is renamed onto the slot without verification; a disk-level corruption would replace a good slot with an unreadable file · Recommended: `PRAGMA quick_check` on the `.partial` before rename (or document Bun parity) · Impact: Durability · Priority: **Low**
4. **`shell/backend.rs::ListenerControl::stop` (`:247-265`) + `lifecycle.rs::request_shutdown` (`:476-526`)** · Current: on a 2 s drain timeout the serve future is detached but shutdown continues closing DB/logger; in-flight handlers then see `WorkerShutdown` and log into a closed logger (diagnostics lost, no writes possible) · Recommended: keep the bounded behaviour and consider tracking in-flight requests · Impact: Reliability (diagnostics) · Priority: **Low**

### Official API / Idiom Improvements

1. **`tokio::task::spawn_blocking`** for validation and copy · Impact: Reliability/Speed · Priority: **Medium** (same as Performance 1)
2. **`rusqlite::Connection::pragma_query_value` (rusqlite 0.43)** instead of manual prepare/query_map for `integrity_check`/`foreign_key_check` (`validation.rs:80-112`) · Impact: maintainability · Priority: **Low**
3. **`tokio::time::interval` with `MissedTickBehavior::Skip`** instead of sleep-in-loop for the periodic schedule (`schedule.rs:287-296`) · Impact: Speed (minor) · Priority: **Low**
4. **`File::open` + `std::io::copy` + `sync_all`** for the restore copy instead of bare `std::fs::copy` · Impact: Durability · Priority: **Medium** (same as Durability 1)

---

## Phase 9 — Browser, frontend and Tauri cutover

### Gaps & Edge Cases

1. **`src/geom.rs` (`save` `:42`, `save_current` `:125`) + `src/lib.rs` (`get_close_behavior` `:913`) + `src/sidecar.rs` (`read_setting` `:90`, `write_setting` `:107`) vs plan §2.3 "The shell is a database client too"** · Current: the shell still opens its own SQLite connections (250 ms busy timeout) instead of using the backend's `DbWorker` or a serialised connection; during a restore the live path is renamed/replaced while the UI is live, so a geometry write (which can create `-wal`/`-shm`) inside the copy window can leave a WAL beside the restored database and a held handle can make rollback renames fail on Windows · Recommended: in embedded mode route shell settings through the backend worker with a bounded wait (fail fast during restore), or take a process-wide lock held by `perform_restore_with` for its swap · Impact: Durability/Reliability · Priority: **Medium**
2. **`src/lib.rs::restart_server` (`:944-993`, `block_on` `:964-967`), `graceful_shutdown` (`:424-496`, `block_on` `:465`), called from `RunEvent::ExitRequested` (`:1332-1342`), menu and window handlers** · Current: synchronous Tauri commands run inline on the main thread (Tauri 2: only async commands run on the async runtime), so a port change can freeze the UI for the drain (≤2 s) plus bind, and quit for ~7 s (2 s + 5 s DB deadline) · Recommended: make `restart_server` an `async fn` awaiting `restart_on_port` (not `#[tauri::command(async)]` with `block_on`, which panics); for `ExitRequested` use `ExitRequestApi::prevent_exit()` (Tauri 2.12.7 `app.rs:81-92`), run shutdown on a thread, then `app.exit(0)` · Impact: Reliability (UI responsiveness on quit/port change) · Priority: **Medium**
3. **`src/lib.rs::start_embedded_backend` (`:679-737`, quitting path `:711-725`) + `BackendSlot::wait` (`:273-290`)** · Current: if quit races startup, the startup thread shuts the backend down but never publishes to the slot, so `graceful_shutdown` waits the full 15 s grace even when the shutdown finished in 2 s · Recommended: publish a `Stopped`/`ShuttingDown` entry (or notify the condvar) when the quitting path completes · Impact: Speed (quit latency) · Priority: **Low**
4. **`src/lib.rs` single-instance callback (`:1095-1105`)** · Current: a second launch while the first runs in browser mode calls `show_main`, a no-op when no window exists (user sees nothing); the callback also now honours `--no-open` where the previous shell ignored it · Recommended: when no main window exists, open the browser at `shell_port(app)` · Impact: Reliability (UX) · Priority: **Low**
5. **`src/lib.rs::watch_embedded_shutdown` (`:747-773`), `graceful_shutdown` (`:424-496`)** · Current: the glue from `shutdown_signal` to the lifecycle (the path a restore or `/api/shutdown` takes) has no headless test; `tests/shell_backend.rs` stops at the cancelled token and calls `backend.shutdown` by hand · Recommended: extract the token→shutdown routine into a `shell` function and test it · Impact: Reliability (coverage) · Priority: **Low**

### Performance & RAM Optimizations

1. **`src/lib.rs::run` (no runtime configuration) vs Tauri 2.12.7 `async_runtime.rs::default_runtime`** · Current: Tauri's default `tokio::runtime::Runtime::new()`: worker threads = logical CPUs and up to 512 blocking threads, where §3.2 asks for a small fixed worker count and a bounded blocking pool · Recommended: install a custom runtime via `tauri::async_runtime::set()` (e.g. 2–4 workers, bounded blocking pool) or record why the default is kept · Impact: RAM (modest), Speed · Priority: **Low**
2. **`src/lib.rs::ShellLogger::log` (`:181-211`)** · Current: every line stats the log file and opens/appends/closes it (a second logger with the same pattern flagged in Phase 5) · Recommended: keep the handle, stat only around rotation · Impact: Speed · Priority: **Low**
3. **`src/lib.rs::wait_for_backend_ready` (`:823-848`)** · Current: polls `/health` over a fresh TCP connection every 50 ms even after `BackendEntry::Running` is published (the slot is published only after the listener bound) · Recommended: trust the slot and do one probe; fold in the double startup probe from Phase 8 · Impact: Speed (startup) · Priority: **Low**
4. **WebView2/tray** · No material finding: wry already disables the relevant feature flags by default, the window is hidden until the SPA's `app_ready`, and browser mode creates no webview.

### Durability & Reliability

1. **`shell/backend.rs::ListenerControl::stop` (`:247-265`)** · Current: blocks a thread with `mpsc::Receiver::recv_timeout` for up to 2 s from async callers; verified against axum 0.8.9 that the listener is dropped when the graceful signal fires, before connections drain, so a rebind is never blocked by the drain · Recommended: `tokio::sync::oneshot` + `tokio::time::timeout` in async context, or keep as is given the bound · Impact: Reliability (thread blocking) · Priority: **Low**
2. **`shell/lifecycle.rs` (`:446-448` stops timers, `:525-526` closes logger)** · Current: `BackupSchedule::stop` only cancels timers; an in-flight scheduled run continues after the DB closed and the logger closed, so its final `record_backup_run` fails and its error log is lost · Recommended: expose an awaitable idle, or keep the logger open until the in-flight run ends · Impact: Reliability (diagnostics) · Priority: **Low**

### Official API / Idiom Improvements

1. **`ExitRequestApi::prevent_exit()`** (Tauri 2.12.7) for the async shutdown path · Impact: Reliability · Priority: **Medium** (same as Gaps 2)
2. **`tokio::sync::oneshot` + `tokio::time::timeout`** for the listener drain instead of `std::sync::mpsc::recv_timeout` · Impact: Reliability · Priority: **Low**
3. **`tauri::async_runtime::spawn`** instead of `std::thread::spawn` + `block_on` where the work is purely async (`watch_embedded_shutdown` already does this); the `start_embedded_backend` thread is defensible only because `start_backend` performs blocking calls, which could move to `spawn_blocking` · Impact: clarity · Priority: **Low**
4. **`tokio::sync::watch`** for `BackendSlot` if its wait sites become async; the current `Mutex` + `Condvar` is correct for the synchronous quit path · Impact: maintainability · Priority: **Low**

### Residual notes

Findings are source-evidence based; this round ran no builds or tests. The restore/quit and shell-settings races are reasoned from code paths and verified Tauri/axum semantics, not reproduced by an existing test.

---

## Phase 10 — Build, packaging and final decommission

Audited: the Phase 10 plan section and results, §3.6, §4.9, `docs/CI_CD.md`, `package.json`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, `rust-toolchain.toml`, the five workflows, `scripts/ci/*.ps1`, `scripts/build.ts`, `scripts/verify-compiled-e2e.ts`, `scripts/serve-browser-tests.ts`, `playwright.config.ts`. No builds or processes were run in this round.

### Gaps & Edge Cases

1. **`.github/workflows/build.yml` job `rust-tests` (`:73-105`), `rust-toolchain.toml:1-3`** · Current: the Rust job runs only `cargo check --locked` and `cargo test --locked`; `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` are never run in any workflow although plan §2.2 (`:295`) requires them, and the minimal profile means the components are not even installed · Recommended: add `components = ["clippy", "rustfmt"]` to `rust-toolchain.toml` plus the two steps (or a lint job), then make them required · Impact: Reliability · Priority: **High**
2. **`windows-desktop.yml`/`windows-build.yml` triggers (`:13-16`, `:3-6`) vs `build.yml` (`:3-7`)** · Current: only push to main/develop or manual dispatch compiles the release profile (LTO, strip, `windows_subsystem`, `cfg(not(debug_assertions))` paths); PRs to main run only debug check/test, so release-only compile errors are found after merge · Recommended: add `cargo check --release --locked` (cheap) to `rust-tests`, or run `tauri build --no-bundle` on PRs · Impact: Reliability · Priority: **Medium**
3. **`playwright.config.ts` (`webServer` `:53-58`) → `scripts/serve-browser-tests.ts` (`:28,43-48`) → `src/server/bootstrap.ts`** · Current: the Playwright suite runs against the Bun/Hono server, not the embedded Rust backend, while plan §8 (`:1268`) says to run the suite against the embedded Axum server and Phase 10 task 10 says "full Windows browser suite" · Recommended: make the webServer command configurable and add a CI job running the same suite against the packaged Rust shell in `--browser --no-open` mode with a throwaway data dir (the `verify-compiled-e2e.ts` pattern), keeping the Bun run as the rollback comparison · Impact: Reliability · Priority: **Medium**
4. **`windows-desktop.yml` job `windows-desktop` (`:89-98`) + `scripts/ci/windows-smoke-desktop.ps1:50`** · Current: the smoke forces `RTWIKI_SHELL_BACKEND=sidecar`, so this workflow never launches the embedded backend; only `windows-build.yml` (`:87-91`) runs the shell e2e, and no passing shell-mode run is recorded in the results · Recommended: add the compiled shell e2e (or an embedded-mode smoke) to `windows-desktop.yml` and record one passing run · Impact: Reliability · Priority: **Medium**
5. **`windows-desktop.yml` "Create portable ZIP" (`:103-111`), `windows-build.yml` (`:111-120`)** · Current: the ZIP is created and hashed but never extracted; the smoke runs against the staging folder, while `docs/CI_CD.md` Stage 11 describes extracting and running it · Recommended: `Expand-Archive` to a temp dir and verify exe/sidecar hashes and `web/index.html` (or rerun the smoke from the extracted tree) · Impact: Reliability · Priority: **Low**
6. **Version literals: `package.json:3`, `src-tauri/tauri.conf.json:4`, `src-tauri/Cargo.toml:10`; artifact names `windows-desktop.yml:106,140,150`, `windows-build.yml:115,138,148`, `windows-smoke.yml:86,94`** · Current: `0.1.0` repeated in three manifests (Cargo.toml has a "Keep version in sync" comment) and hard-coded into ZIP names; nothing checks agreement · Recommended: read the version from one manifest in workflows and assert all three agree · Impact: Reliability · Priority: **Low**
7. **`docs/CI_CD.md` §3 Stages 8-10 and 9b (`:86-124`)** · Current: still describes the pre-migration pipeline (`bun run build:backend`, `build:exe`, `package` do not exist in package.json; Stage 9b says `build:desktop` bundles the sidecar + web/ when it now only builds the Vite frontend and the Tauri shell, with packaging in `package-desktop.ps1`) · Recommended: reconcile the design section with the implemented workflows · Impact: Reliability of documentation · Priority: **Low**
8. **`.github/workflows/` (no tag-triggered workflow), `docs/CI_CD.md` Stage 13 (`:143-149`)** · Current: artifacts live only in Actions (`retention-days: 7`); no workflow runs on a `v*` tag and no `.sha256` file is written beside the ZIP · Recommended: implement the release job or mark Stage 13 `Planned — not implemented`, and write the SHA-256 beside the ZIP · Impact: Durability/distribution · Priority: **Low**

### Performance & RAM Optimizations

1. **`src-tauri/Cargo.toml` `[profile.release]` (`:112-116`)** · Current: `lto = "thin"` kept without benchmarking `"fat"`; §3.6 (`:421`) and task 8 (`:1164`) require benchmarked LTO, and the 708.7 s build is well under the 60-minute timeout · Recommended: measure `lto = "fat"` once (build time, exe size, startup, a p95 API benchmark) and keep thin only if fat shows no measurable win · Impact: Speed · Priority: **Medium**
2. **"Cache Rust build" steps: `build.yml:96-99`, `windows-desktop.yml:50-53`, `windows-build.yml:42-45`, `windows-smoke.yml:37-40`** · Current: `Swatinem/rust-cache@v2` keyed by job id by default, so the three release-packaging jobs and the debug job each keep separate caches and recompile the same graph cold · Recommended: one `shared-key` for the release jobs, one for tests; consider `cache-on-failure: true` · Impact: Speed (CI wall time) · Priority: **Medium**
3. **`docs/PLAN_RUST_BACKEND_MIGRATION.md:648` (§4.9 locked metric) vs the Phase 10 results and `scripts/ci/windows-smoke-desktop.ps1` readiness poll (`:176-186`)** · Current: the owner-locked Private Working Set metric (cold and warm startup reported separately) is never measured for the packaged Rust app; the smoke poll waits up to 60 s for `/health` and asserts neither time-to-ready nor memory · Recommended: capture time-to-`/health` and Private Working Set (cold with migrations, warm on an existing DB) for `RTWiki.exe` embedded and the sidecar for reference, logged without a hard gate yet · Impact: RAM/Speed · Priority: **Medium**
4. **`build.yml` job `rust-tests`, "Test (locked)" (`:103-105`)** · Current: tests run only in the `test` profile (debug assertions and overflow checks on), while the shipped profile has both off (`core/db/pragmas.rs:69` relies on a debug-only assertion) · Recommended: add `cargo test --release --locked` (or a release run of the db/shell suites) · Impact: Reliability · Priority: **Low**
5. **`scripts/build.ts` `compileOptions` (`:26-43`)** · Current: the retained sidecar compiles with Bun defaults (no minify), so its embedded JS is parsed unminified at every sidecar start · Recommended: measure startup with `minify: true`; enable only on a measured win (rollback path) · Impact: Speed (sidecar only) · Priority: **Low**

No other material finding: `codegen-units = 1` is already strongest, `panic = "unwind"` matches the owner decision, `mimalloc` stays correctly disabled (Phase 1 measured ~877 MiB retained vs ~4.2 MiB), and `strip = true` is not a speed optimization.

### Durability & Reliability

1. **`[profile.release]` has no `debug` setting (`src-tauri/Cargo.toml:112-116`) + `rtwiki.pdb`** · Current: release uses `debug = false`, so the PDB may carry no line tables and crash stacks resolve to function names at best · Recommended: `debug = "line-tables-only"` (Cargo profile option, supported by 1.100.0); debug info goes to the PDB, not the loaded image, so speed and working set are unaffected · Impact: Durability (diagnosability) · Priority: **Medium**
2. **PDB upload steps (`windows-desktop.yml:125-132`, `windows-build.yml:123-130`)** · Current: with `strip = true` the PDB is the only symbol source, but the upload is `if-no-files-found: warn`, the artifact name is generic, its SHA-256 is never printed, and `retention-days: 7` deletes it with the ZIP · Recommended: `if-no-files-found: error`, version+exe-sha naming, print its hash beside the exe hash, keep the default 90 days (or attach to a release), and keep `strip = true` only once this is reliable · Impact: Durability · Priority: **Medium**
3. **`src-tauri/src/main.rs` (`:1-21`) + `run()`** · Current: the release binary is `windows_subsystem = "windows"` and nothing installs `std::panic::set_hook` (the only `catch_unwind` is `sidecar.rs:390`), so a main-thread panic exits silently with no console, log entry or dialog; a backend-thread panic writes to invisible stderr · Recommended: install a hook early in `run()` that appends payload, location and `Backtrace::force_capture()` to the log and shows the dialog plugin's error box; separate from the DB-worker containment recommendation · Impact: Durability/diagnosability · Priority: **Medium**
4. **`scripts/verify-compiled-e2e.ts` `freePort()` (`:288-299`), `const server = spawn(...)` (`:306-314`)** · Current: `freePort()` calls `stopServer()` before `server` is initialized; the TDZ `ReferenceError` is swallowed by `stopServer`'s `catch {}` (`:271-279`), so a stale listener on 8199 is never freed and the readiness poll (`:317-328`) can accept the stale server's `/health`, running the suite against a previous build · Recommended: probe the port before spawning and fail with the owning PID, or kill the owner explicitly; never rely on a not-yet-defined handle · Impact: Reliability (test integrity) · Priority: **Medium**
5. **`scripts/verify-compiled-e2e.ts` (`SOURCE_PATH` `:60-64`, staleness `:260-265`, `stdio: 'ignore'` `:306-314`)** · Current: the shell-mode staleness guard watches only `lib.rs` and only warns; the child's output is discarded · Recommended: hash build inputs (or fail when sources are newer than the exe) and redirect stdout/stderr to files printed on failure · Impact: Reliability (diagnosability) · Priority: **Low**
6. **Hash-reporting steps (`windows-desktop.yml:134-144`, `windows-build.yml:132-142`) and `Compress-Archive` (`:103-111`, `:111-120`)** · Current: hashes are printed but never compared between builds, and `Compress-Archive` stores timestamps, so the ZIP hash is not reproducible even if the exe is · Recommended: rebuild once and compare the exe hash if reproducibility matters, use a timestamp-normalized archiver, or label the ZIP hash informational · Impact: Durability · Priority: **Low**
7. **`rust-toolchain.toml:1-3` vs the "Select Rust 1.100.0 toolchain" steps (`build.yml:89-95`, `windows-desktop.yml:40-46`, `windows-build.yml:35-41`, `windows-smoke.yml:30-36`)** · Current: the toolchain is pinned in the file and installed again manually; a bump means five edits, and the manual `rustup default` is misleading because the file wins inside the repo · Recommended: let `rustup show` install from the file (or one `--from-file` step), adding components there for the fmt/clippy gates · Impact: Reliability (one pin) · Priority: **Low**
8. **`build.yml` "Test" step (`:68-69`) + the Phase 10 flake qualification (`docs/PLAN_RUST_BACKEND_MIGRATION.md:1196`)** · Current: the required `bun test` gate flaked once (3164/1 then 3165/0) and the failing test was unidentifiable because no test output is uploaded on failure · Recommended: upload test output (or JUnit) on failure and fix/quarantine the known Mermaid timeout flake so a required gate is not intermittently red · Impact: Reliability · Priority: **Medium**

### Official API / Idiom Improvements

1. **`Swatinem/rust-cache@v2` in the four workflows** · Current: the only action referenced by a floating tag (all others are SHA-pinned with a version comment) · Recommended: pin to a release commit when applying the `shared-key` change · Impact: Durability (CI reproducibility) · Priority: **Low**
2. **`package.json:12` `build:desktop` → `tauri build --no-bundle`** · Current: the compile does not receive `--locked` (workflows rely on a preceding `cargo metadata --locked`) · Recommended: `tauri build --no-bundle -- --locked` so the compile itself refuses a lockfile update · Impact: Reliability · Priority: **Low**
3. **`windows-desktop.yml`, `windows-build.yml`, `windows-smoke.yml`** · Current: three near-identical pipelines that have already drifted (ZIP names, compiled gates, uploads) · Recommended: a reusable workflow (`on: workflow_call`) or composite action for the common steps · Impact: Reliability (drift) · Priority: **Low**
4. **PowerShell-syntax steps without `shell:` (`windows-desktop.yml:62-63`, `windows-build.yml:48-49`, `windows-smoke.yml:41-42`)** · Current: `cargo metadata ... > $null` relies on the implicit `pwsh` default; under `cmd` it would create a file literally named `$null` · Recommended: declare `shell: pwsh` on every PowerShell step · Impact: Reliability · Priority: **Low**

### Verified with no finding

- `panic = "unwind"` matches the owner decision and is required by any `catch_unwind` containment.
- `mimalloc` stays optional/disabled; `strip`/LTO do not change runtime RAM.
- `scripts/ci/package-desktop.ps1` validates the complete `web/` tree and exact package root (`RTWiki.exe, RTWikiServer.exe, web`), never stages `data/`/`logs/`, and the sidecar reuses the single `web/` tree.
- `src-tauri/Cargo.lock` is committed and checked with `--locked`; Bun uses `--frozen-lockfile`.
- Every workflow uses `permissions: contents: read`; the PE-subsystem checks, executable identity hashes, Job Object ownership and shutdown-token redaction in `windows-smoke-desktop.ps1` are correct.
- `src-tauri/tauri.conf.json` `frontendDist: "frontend-dist"` is the embedded splash; the real UI is served from `<exeDir>/web`, verified by the smoke `GET /`.

Residual note: source-evidence based; no builds or tests were run in this round, and the shell-mode compiled e2e's CI outcome is not recorded in the repository.
