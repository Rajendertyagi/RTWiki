# Post-Migration Audit and Optimization

Read-only, phase-by-phase technical audit of the completed Rust backend migration (`docs/PLAN_RUST_BACKEND_MIGRATION.md`, ADR-060), covering Phases 0–10.

**Ground rules applied**

- RTWiki is a personal offline Windows desktop app. Priorities: speed, low Windows Private Working Set RAM, reliability, durability. Binary/exe size is not a goal.
- No license policing, `cargo-deny`, or enterprise compliance commentary.
- Every finding is checked against the actual code and the official APIs of the exact crate versions pinned in `src-tauri/Cargo.toml` (Tauri 2.12.7, Axum 0.8.9, rusqlite 0.43.0, utoipa 6.0.0, tokio 1, anydoc 0.2.5, pdf_oxide 0.3.78).
- Audit status: **in progress** — Phase 0–1 round complete; later phases are appended as their rounds complete.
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
