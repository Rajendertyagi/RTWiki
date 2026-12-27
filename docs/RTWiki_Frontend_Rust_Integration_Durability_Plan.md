# RTWiki — Frontend / Rust Backend Integration, Reliability and Performance Plan

**Status:** Proposed implementation plan  
**Repository:** [`Rajendertyagi/RTWiki`](https://github.com/Rajendertyagi/RTWiki)  
**Audited branch:** `feature/rust-backend-migration`  
**Audited HEAD:** `929e9b1f131b93100b5fd57d7b34f387d8a02ab0`  
**Audit date:** 19 December 2026  
**Reconciled:** 19 December 2026 against `7edaa6a` (see §0)  
**Current plan revision:** `11be4fc`  
**Code baseline:** `23b1124` - the intervening commit (`11be4fc`) changed the plan document only, so the code tree is the same at both  
**Reconciled again:** 21 December 2026 against `74163cb` - the Phase 2 implementation baseline; earlier line references are historical and were re-checked there  
**Scope:** TypeScript/React frontend, shared TypeScript contracts, Bun frontend toolchain (no backend runtime), embedded Rust/Axum backend, SQLite ownership, Tauri shell lifecycle, packages, API contracts, tests, CI and project documentation.  
**Repository modifications during audit:** None. This is a plan, not an implementation or a claim that all repository files have been exhaustively line-reviewed.

---

## 0. Reconciliation with the current tree (2026-12-19)

The plan was audited at `929e9b1` and reconciled at `7edaa6a`. The current plan revision is `11be4fc` with code baseline `23b1124`: the commits after `7edaa6a` touched the plan document only, so nothing below changes the plan's direction, and these facts remain current. The plan was reconciled a second time on 21 December 2026 against `74163cb`, the Phase 2 implementation baseline: Phase 2's evidence was re-checked against that tree and corrected where the code had moved (notably `restart_server` at `desktop/backend.rs:444`, `flushRef`/`flushQuietly` at `App.tsx:156`/`:170`, `useBuildUpdate()` at `App.tsx:826`, six window permissions in `remote-loopback.json`, and no `backend:crashed` event).

**Owner decision (a) - retirement timing (recorded 2026-12-19):** keep the Bun/sidecar retirement in Phase 0, before Phase 1. Accepted risk, explicitly: *"No runtime sidecar rollback during Phase 1 implementation; Git history and prior release builds serve as rollback."*

**Landed since the audit (do not re-plan as new work):**

- The dead Phase 1 `spike/` module and its three integration suites (`spike_server.rs`, `openapi_parity.rs`, `db_spike.rs`) were deleted, together with the `--spike-port` CLI surface and the then-unused `tower-http`/`utoipa-axum` dependencies. References to `/api/spike` or `openapi_parity.rs` in this plan are historical.
- `tokio::sync::Notify` waiters in the backup schedule/gate are now registered with `Notified::enable()` before the atomic check (lost-wakeup fix).
- `on_navigation` is pinned to the live loopback port through a pure `is_allowed_navigation` helper, and the remote-loopback capability points at the existing desktop schema.
- CI now has Rust `fmt`/`clippy -D warnings` gates and a release-profile test job, and the release PDB keeps line tables (symbols are uploaded separately).

**Current status of the plan's items (reconciled, not re-audited):**

| Item | Status now |
|---|---|
| P1.1 backup slot replaced between validation and gate acquisition | **Open.** Restore still validates the candidate before acquiring the backup gate. |
| P1.2 shutdown admission barrier | **Partial.** Shutdown waits for the restore gate inside a bounded pre-close budget, reserves time for the DB close and keeps the unclean marker on deferral, but the idle-check-then-`stopped` gap and an explicit admission state machine are not implemented. |
| P1.3 shell settings ownership | **Partial.** Shell settings fail fast while a restore swaps; they still open their own SQLite connections. |
| P1.4 restore supervision / operation journal | **Open.** The restore runs on an owned task, but its `JoinHandle` is not supervised and there is no operation journal. |
| P2.1 restore operation IDs | **Open.** |
| P2.2 page summaries vs documents | **Open.** The list endpoint still returns full page content. |
| P2.3 consistent tree snapshot | **Open.** |
| P2.4 frontend sequencing / version reconciliation | **Open.** |
| P2.5 autosave flush and portable drafts | **Open.** |
| Phase 0: inventory, baseline and Bun/sidecar retirement | **Planned.** Retirement approved 2026-12-19 (owner decision (a), recorded above) and scheduled before Phase 1 (`src/server/` and sidecar mode still exist today). |
| Phase 5: dead-code and legacy cleanup | **Planned** after Phases 1-4 (Bun/sidecar retirement is no longer here). |
| P2.6 no-op writes without revisions | **Open.** |
| P2.7 shared HTTP transport | **Open.** |
| P2.8 production contract conformance | **Open.** Not started; the old spike parity proof no longer exists. |
| P3.1 DB latency instrumentation | **Open.** |
| P3.2 search benchmark before replacing LIKE | **Open.** Search is still `LIKE` over `search_index`. |
| P3.3 documentation/package governance | **Partial.** CI and dependency documents have been updated several times; older audit statuses still drift. |
| Phase 0 baseline: lifecycle test deadline sensitivity | **Mitigated, not proven green.** The 60%-for-the-DB-close budget split (`351ef81`) is an ancestor of the audited HEAD, and the earlier CI failure recorded in §9 was at that same HEAD. The current run's Rust debug job is green, but one green run does not prove scheduler tolerance: its stuck-backup branch still passes only 50 ms total (30 ms left for the close). Phase 0 must make that deadline scheduler-tolerant (deterministic barrier, generous close budget) and record a debug **and** release run; do not weaken the production budget. |
| Phase 0 baseline: release suite | **Available as a CI job** (`rust-release-tests`). Record an actual local `cargo test --release --locked` result in the Phase 0 report; an "in progress" note is not a baseline. |

## 1. Executive decision

The Rust backend is a sound direction for RTWiki. **Do not rewrite the architecture or replace the HTTP API with Tauri IPC.** Keep the current structure:

```text
React + TypeScript UI
        |
        | same-origin HTTP /api/*
        v
Axum router (embedded Rust backend; primary desktop/browser runtime)
        |
        v
Feature routes -> validation -> services -> repositories
        |
        v
DbWorker (one SQLite connection owner, bounded job queue)
        |
        v
Portable data/rtwiki.sqlite + attachments + backups

Bun remains only the frontend/workspace build, package and unit-test toolchain (no backend runtime).
Tauri owns the desktop window, process and native shell lifecycle.
```

The migration has moved beyond the initial spike. The checked-in project already has production Rust feature routes, a dedicated SQLite worker, version-checked page writes, backup/restore lifecycle handling, generated OpenAPI, embedded-Rust browser testing, and a Windows packaging pipeline. The next work should harden the remaining seams and reduce unnecessary data transfer.

### Highest-priority work

1. **Restore/backup correctness:** a backup slot can still be replaced between candidate validation and the point at which the restore acquires the backup gate.
2. **Shutdown admission:** shutdown currently waits for an idle restore gate and releases it before closing restore admission. A restore can enter in that gap.
3. **Shell settings ownership:** window geometry and close-behaviour code opens SQLite connections outside `DbWorker`; a boolean `is_swapping()` check is not a lifetime-safe file lock.
4. **Restore supervision and user-visible outcome:** HTTP caller cancellation is handled, but the restore task's own panic and a lost HTTP response do not have a durable operation/status protocol.
5. **Page-list payloads:** tree/list state currently transfers and retains full page bodies even though the sidebar mostly needs metadata.
6. **Pagination and frontend sequencing:** offset pagination over a mutable `updated_at` ordering can omit records; one load error path does not check the request sequence token; selected-page freshness compares timestamps rather than the authoritative version.
7. **Autosave process-crash recovery:** pending snapshots are held in JavaScript memory; navigation flushing does not protect against a WebView/process crash or power loss.
8. **Parity and API contracts:** request schemas and OpenAPI are partly duplicated by hand. The old `/api/spike` proof has been deleted with the spike, and the remaining tests still do not constitute complete production route parity.

These items should be implemented in stages, with deterministic tests and separate ownership of the restore state machine. Do not combine them into one large migration commit.

---

## 2. Audit basis and confidence

This plan was prepared against GitHub source at the HEAD recorded above. The audit included the repository tree (1,656 entries), core project instructions, the migration and post-migration plans, architecture/data model/security/development/CI documents, the npm and Cargo manifests, the pinned Rust toolchain, the active workflow, and the principal frontend/Rust integration paths.

### Important documents reviewed

- `AGENTS.md`
- `docs/PLAN_RUST_BACKEND_MIGRATION.md`
- `docs/POST_MIGRATION_AUDIT_AND_OPTIMIZATION.md`
- `docs/DEPENDENCY_STATUS.md`
- `docs/ARCHITECTURE.md`
- `docs/DATA_MODEL.md`
- `docs/SECURITY.md`
- `docs/DEVELOPMENT_STANDARDS.md`
- `docs/ACCEPTANCE_CRITERIA.md`
- `docs/CI_CD.md`
- `docs/BACKUP_PLAN.md`
- ADR-020, ADR-025 and ADR-060, together with the surrounding accepted migration decisions.

The migration and post-migration documents are useful evidence of intent, but some statements in older phases are stale relative to the current source. The implementation plan below trusts the current code when it conflicts with an older progress note. The implementation agent must re-check the worktree and branch head before making edits, because the branch may advance after this audit.

### Main source areas inspected

| Boundary | Current source areas |
|---|---|
| Frontend service/API layer | `src/web/services/pages-api.ts`, `backup-api.ts`, `schedule-api.ts`, `import-api.ts`, `server-settings-api.ts`, related file-note/history services |
| Frontend page state | `src/web/hooks/use-pages-controller.ts` |
| Autosave | `src/web/features/rich-editor/autosave-controller.ts`, `use-autosave.ts`, autosave tests |
| Shared contracts and validation | `src/shared/contracts/pages.ts`, `src/shared/schemas/pages.ts`, related shared schemas |
| Rust database ownership | `src-tauri/src/core/db/worker/` |
| Rust page feature | `src-tauri/src/features/pages/` including route validation, models, services and repositories |
| Rust backup/restore | `src-tauri/src/features/backup/` including backup gate, restore gate, candidate inspection, file operations and startup leftovers |
| Rust lifecycle and shell | `src-tauri/src/shell/lifecycle/`, `src-tauri/src/shell/backend/`, `src-tauri/src/sidecar/settings.rs`, `src-tauri/src/geom.rs`, `src-tauri/src/lib.rs` |
| OpenAPI | `src-tauri/src/http/openapi/`, production API tests (the old `openapi_parity.rs` spike proof was deleted with the spike) |
| CI and packaging | `.github/workflows/build.yml`, Windows desktop workflow, Playwright configuration and compiled-app test scripts |

### Confidence labels used in this plan

- **Confirmed:** directly visible in current source or current workflow status.
- **Design requirement:** recommended target architecture; implementation should first map all call sites.
- **Benchmark-gated:** do not implement until a repeatable measurement demonstrates a problem.
- **Revalidate:** a historical report raised it, but current code may already have changed it.

---

## 3. Architecture and rules that must remain intact

### 3.1 Single backend runtime

- Embedded Axum/Rust inside `RTWiki.exe` is the sole backend runtime; sidecar mode is retired in Phase 0 before the hardening phases.
- Bun remains the frontend/workspace build, package and unit-test toolchain (`bun install`, `bun run build:web`, `bun test` for frontend/shared tests, Playwright runner, Biome, Vite, TypeScript). It is not a backend runtime.
- The React frontend continues to call the same-origin HTTP API. Do not add a parallel Tauri IPC data path for pages, attachments, search, schedule or settings.
- Tauri remains responsible for desktop-only concerns: window lifecycle, native shell, application exit and packaging.

### 3.2 Database ownership

- Preserve one authoritative SQLite writer/connection owner in `DbWorker`.
- Preserve the bounded worker queue (`DB_WORKER_QUEUE_CAPACITY = 64`) and lifecycle states.
- Do not introduce unbounded `spawn_blocking` fan-out or a general pool of arbitrary writers.
- Multi-step changes remain in one `BEGIN IMMEDIATE` transaction and one worker closure.
- `rusqlite::Connection` is not a shared concurrent handle; callers submit closures to the worker rather than sharing the connection.
- A read-only pool is a future optimisation only if queue-wait and query-duration measurements justify it.

### 3.3 Data integrity and compatibility

- Keep the page `version` compare-and-swap write contract. A stale version must remain a conflict, not silently re-baseline and overwrite.
- Conflict recovery is explicit and version-checked: a page's 409 latch is cleared only by the user's chosen action after a fresh server read (Phase 2 item 9). Error codes are additive stable identifiers on top of the preserved status/text contract (Phase 2 item 12): a 409 or 410 status alone never identifies the failure.
- Keep canonical content formats and unknown-block preservation. Do not change stored page formats as a side effect of this backend integration work.
- Keep validation, errors, ordering, defaults, empty values, null-vs-omitted values and HTTP status codes identical to the audited Bun behaviour while porting.
- Do not change migration history or rewrite historical database contents unless a separately reviewed migration requires it.
- The Bun backend and sidecar mode are retired in Phase 0; no new feature is implemented twice.

### 3.4 Local application and security assumptions

RTWiki is a local desktop/offline product, but local does not mean that all data-integrity controls can be discarded. Preserve input validation, path containment, request size limits, safe filesystem paths, origin/host protections, non-AI exposure of destructive restore/shutdown routes, and the rule that page content and user text are never written to logs. Optimise for dependable offline use and feature completeness without weakening these boundaries.

---

## 4. Current implementation: safeguards to preserve

The following are already present in the audited source. They are not new work items unless regression tests show a defect.

| Existing implementation | Current evidence | Instruction |
|---|---|---|
| Cancellation-safe `DbWorker` lifecycle | `src-tauri/src/core/db/worker/` uses shared worker state and RAII settlement around blocking lifecycle transitions | Preserve. Do not replace with detached ad-hoc SQLite connections. |
| Bounded DB admission | Worker uses a bounded Tokio MPSC queue (capacity 64) | Preserve and instrument before tuning. |
| Single DB writer | One dedicated worker thread owns the `rusqlite::Connection` | Preserve as the default concurrency model. |
| Optimistic page writes | `version` in request contract and CAS `UPDATE ... WHERE id = ? AND version = ?` | Preserve; add tests for semantic no-op writes without weakening conflict behaviour. |
| Transactional multi-step writes | `BEGIN IMMEDIATE` transaction wrapper and one worker closure | Preserve. |
| Backup isolation | Backup gate serialises backup jobs; VACUUM uses its own short-lived read-only connection registered with an interrupt handle | Preserve. |
| Backup output verification | Backup writes a `.partial`, checks it, then promotes it into the slot; old good slot survives failure | Preserve. |
| Atomic settings merge | Backup settings handler parses input, then one service/worker closure reads, merges, validates and writes | Preserve; prior lost-update concern is already fixed. |
| Restore task survives HTTP caller cancellation | `spawn_restore_with` owns its work independently of the request and signals shutdown on success | Preserve, then add task supervision and operation status. |
| Restore copy staging | `RealRestoreFileOps::durable_copy` writes `rtwiki.restore-partial`, calls `sync_all`, then renames to the live path | Preserve; do not regress to copying directly over `rtwiki.sqlite`. |
| Interrupted-restore startup guard | `assess_restore_leftovers` runs before DB open; startup refuses to silently create a fresh empty wiki when the live DB is missing but restore leftovers exist | Preserve and extend for journal/state recovery. |
| Rollback and fail-closed behaviour | Restore moves the previous DB aside, attempts rollback on copy failure, and leaves DB closed if rollback fails | Preserve; add injected-fault coverage around every stage. |
| Shutdown checkpoint policy | A failed full-save/checkpoint keeps the unclean-exit marker; close is still attempted | Preserve. |
| Bounded HTTP body handling | Shared JSON read path applies explicit caps; multipart uploads use bounded streaming/backpressure | Preserve the exact limits and error semantics. |
| Streaming attachment download | Response is streamed in bounded chunks rather than buffering a complete attachment | Preserve. |
| Browser verification | Current workflow has Playwright jobs against Bun and embedded Rust | After the Phase 0 retirement the embedded-Rust Playwright job is the single canonical browser gate; Bun stays for frontend/shared unit tests. |
| Locked/pinned toolchains | `bun install --frozen-lockfile`, committed `Cargo.lock`, `cargo ... --locked`, `rust-toolchain.toml` | Preserve. No opportunistic bulk upgrades. |

**Deliberately kept:** `src/web/theme/theme-files-bun.ts` (21 lines, used only by the `bun test` runner where Vite's `import.meta.glob` is unavailable; never bundled) and the `main.tsx` theme bootstrap order (`layers.css` first, Rust pre-paint script/style injection, `ThemeProvider` reading `data-rtwiki-theme` synchronously).

**Deliberately custom (do not replace with a crate):** the stored-JSON reader in `features/pages/models/stored_json.rs` (iterative parse plus iterative `Drop`; `serde_json` uses recursive descent and recursive drop and overflows on deeply nested documents) and the tiny loopback `health_ok` TCP probe (replacing it with `reqwest` would pull a large TLS stack for one `127.0.0.1/health` check). All other heavy Rust parsing already uses standard crates (`scraper`/html5ever, `anydoc`, `pdf_oxide`, `flate2`, `encoding_rs`, `base64`, `rusqlite`, `axum`, `utoipa`, `chrono`, `uuid`).

### Restore filesystem ordering already implemented

Current `perform_restore_with` moves the old DB and sidecars to a pre-restore name, copies the candidate through `rtwiki.restore-partial`, and `durable_copy` syncs the staged file before renaming it onto the live path. Startup assesses restore leftovers before `DbWorker::start`. This already addresses the old report's concern about copying a multi-GB file directly onto the live database and booting a fresh empty DB after an interrupted move. Do not reopen that old defect as if it were still current.

---

## 5. Findings and priority

### P1 — fix before considering the integration complete

#### P1.1 Restore validates a backup slot before excluding concurrent backup replacement

**Current files**

- `src-tauri/src/features/backup/restore_service/perform.rs`
- `src-tauri/src/features/backup/restore_service/candidate.rs`
- `src-tauri/src/features/backup/backup_service/gate.rs`
- Backup slot creation code under `src-tauri/src/features/backup/backup_service/`
- `src-tauri/tests/backup_restore/`

**Current ordering**

1. Acquire the restore gate.
2. Inspect and fully validate the candidate file.
3. Only after validation, acquire the backup gate and interrupt/wait for any active VACUUM.
4. Close the DB worker and perform the file swap.

Backup creation holds the backup gate while writing and promoting a slot (`backup_service/create.rs` takes it before the VACUUM and keeps it through the slot rename). Because restore validation happens before acquiring that gate, a backup job can replace the selected slot after validation but before the restore copies it. The restore could therefore consume bytes different from the bytes that passed integrity/foreign-key validation.

The existing deadline split is already right and must survive the reorder: `perform_restore_with` starts its deadline **after** validation, so the bounded gate wait and the worker close share one budget while a multi-GB `integrity_check` is not capped by it. Moving the lease earlier must not move validation inside the short close budget.

**Required design**

- Acquire the backup lease first, then resolve the candidate and copy it to the private staging name; validate the staged copy. The lease is `lock_after_interrupt` followed by `wait_vacuum_idle`, both bounded by the gate-wait budget, and it is held until the staged candidate exists or the restore exits.
- Interrupt and wait for a running VACUUM before validation, using a bounded gate-acquisition/wait policy.
- Do not apply the short DB-close/swap deadline to a multi-GB integrity check. Separate the bounded wait for the backup gate from the potentially long validation stage.
- Validate and consume the same immutable artifact. The in-process backup gate prevents RTWiki's own slot writer from replacing the file. For stronger protection against external file replacement, copy the selected file into a private staging name, validate the staged copy, and restore from that exact staged file; record/check its size and a cryptographic digest where appropriate.
  - Use a staging name distinct from `rtwiki.restore-partial` (for example `rtwiki.restore-candidate` in `data/`, same volume as the live database), because `durable_copy` owns the partial name for the final copy. Extend `assess_restore_leftovers` (and its startup message) to recognise the staging file; a stale one must be reported or swept, never silently migrated over.
  - If a digest is added, `sha2` is already in `Cargo.lock` transitively; declare it directly instead of introducing a new crate. Size + the lease is sufficient if the digest is judged unnecessary.
- Re-run path containment/canonical-path checks at the filesystem boundary. Do not rely on basename parsing alone if symlinks/reparse points can redirect a file. On Windows, check `FILE_ATTRIBUTE_REPARSE_POINT` on the candidate and its parent, not just `is_symlink`.
- Define the refusal contract once in `restore_service/types.rs`: a restore that cannot get the lease returns the existing 409 JSON with a classified reason (new kind or an existing `swap-failed` detail), and the route test asserts the exact body.
- Preserve the user's backup slot; never consume or delete the only validated backup while restoring.

**Tests**

- Deterministically pause restore after validation, attempt a backup slot replacement, then resume. The operation must either restore the same validated bytes or refuse; it must never restore a different unvalidated file. Add to `src-tauri/tests/backup_restore/swap.rs` using a gate-aware pause hook, not sleeps.
- Verify new backups cannot begin after restore acquires the backup lease (`src-tauri/tests/backup_restore/route.rs`, plus the `backup_service::gate` unit tests).
- Verify an active VACUUM is interrupted and drained before validation and that a stuck VACUUM refuses restore without moving the live DB.
- Verify source path traversal, symlink/reparse-point and missing-file behaviour (`restore_service/tests.rs` has the existing candidate-resolution cases; extend them for the staging path).

**Acceptance:** there is no point between successful candidate validation and the restore copy where RTWiki's backup writer can replace the candidate. The exact artifact restored is the artifact validated.

**Gate:** `cd src-tauri && cargo test --locked --test backup_restore && cargo test --locked --lib features::backup && cargo test --release --locked --test backup_restore`.

#### P1.2 Shutdown does not atomically close restore admission

**Current files**

- `src-tauri/src/features/backup/restore_service/gate.rs`
- `src-tauri/src/shell/lifecycle/shutdown.rs`
- `src-tauri/src/shell/lifecycle/types.rs`
- `src-tauri/src/shell/backend/embedded.rs`
- `src-tauri/src/shell/backend/start.rs`
- `src-tauri/src/desktop/lifecycle.rs` (quit latch and the deferral reset)
- Tauri exit wiring in `src-tauri/src/lib.rs`

`RestoreGate::wait_idle()` acquires the mutex and immediately releases it. `Lifecycle::request_shutdown()` then sets `stopped = true`. There is an admission gap between those operations: another restore can acquire the gate after the idle check but before the shutdown path stops the listener and closes the DB worker.

**Required design**

- Replace the idle-check-only API with an admission barrier/permit model.
- Model restore admission explicitly, at minimum: `Running`, `Quiescing` (new restores rejected), and `Stopped`. *(Superseded: admission is `Running`/`Stopped` plus the published `GatePhase`; there is no `Quiescing` state - the barrier closes admission and commits in one critical section. See [RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md](RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md) §9.2, `F9`.)*
- Shutdown atomically closes admission and obtains a guard/barrier, then waits for any already-admitted restore to release its permit.
- The admission check and the permit acquisition must be one critical section under the same mutex the permit holds. Do not implement it as an `AtomicBool` check followed by `lock()` - that is the current check-then-act race in another shape.
- `RestoreGate::acquire()` becomes fallible; every caller must handle the refusal. Map it to a typed `RestoreFailure` (and HTTP status/JSON reason) in `restore_service/types.rs`, and keep the route test asserting the exact body.
- Keep the barrier for the shutdown sequence once the restore is idle. Do not drop it between "idle" and "stopped".
- On a deferred shutdown timeout, define and test the recovery policy. Recommended behaviour: release/reopen admission only when the shutdown operation truly returns `Deferred`; an active restore continues to own its permit. This matches `desktop::lifecycle`'s existing `settle_graceful_shutdown`, which resets the quit latch and the `shutdown_done` CAS so a later quit can retry. Once the sequence has passed the barrier and begun stopping the listener/database, admission is terminal (`Stopped`) and is never reopened. *(Superseded by [RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md](RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md) §9.2: once shutdown is accepted, admission stays closed until terminal settlement and the persistent shutdown owner completes automatically after verified restore settlement without requiring a second quit click. The barrier is committed at acceptance, so only an orderly pre-acceptance drop reopens admission; tests that document the old reopen-on-drop policy are superseded. Round 4: the settlement wait accepts only `GatePhase::Settled` or `Idle { .. }` (`Settling` is not settled), and a caller timeout is `ShutdownWait::TimedOut` - it never reopens admission. Round 7: registration is slot-first and cancel-safe, and admission is a synchronous non-blocking claim (`try_acquire`) - a restore is refused, never queued.)*
- Apply the same barrier to `/api/shutdown`, successful restore shutdown, Tauri `ExitRequested`/quit, and any restart/rebind path that can retire the backend. Both shell quit (`graceful_shutdown` -> `EmbeddedBackend::shutdown`) and the HTTP path (`shutdown_on_signal`) converge on `Lifecycle::request_shutdown`, so put the barrier there rather than in each caller.
- Keep shutdown idempotence and the single global shutdown result.

**Tests**

- Use barriers/channels to pause shutdown immediately after it closes admission. Attempt a new restore and prove it is rejected, not queued to start after the idle check. Add to `src-tauri/tests/lifecycle/shutdown.rs` beside `a_restore_in_progress_defers_shutdown_until_it_finishes` (which already covers the Deferred-then-retry path). *(The `Deferred`-then-retry path is superseded: the consolidated plan defines `ShutdownWait::{Finished, TimedOut}` and the committed-barrier policy, and lists this test file among those that must be updated.)*
- Verify a restore admitted before quiescing completes and shutdown waits for it.
- Verify a timeout returns `Deferred`, preserves the logger/DB/listener and follows the chosen admission-reopen policy (`desktop/lifecycle.rs` unit tests already cover the latch reset; extend them if the policy changes). *(Superseded: the caller timeout is `ShutdownWait::TimedOut` and never reopens admission - see [RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md](RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md) §9.2.)*
- Verify once listener/database shutdown starts, later restore requests cannot enter.
- Cover Tauri close/exit and HTTP shutdown flows, not only a headless gate unit test.

**Acceptance:** shutdown has a linearization point after which no new restore can start. The process cannot close its DB/logger while a restore is moving files.

**Gate:** `cd src-tauri && cargo test --locked --test lifecycle && cargo test --locked --lib desktop::lifecycle && cargo test --locked --test backup_restore && cargo test --release --locked --test lifecycle`.

#### P1.3 Shell settings can open independent SQLite connections during the database swap

**Current files**

- `src-tauri/src/sidecar/settings.rs`
- `src-tauri/src/geom.rs`
- `src-tauri/src/desktop/window.rs` (the throttled geometry save and the `get_close_behavior` command)
- `src-tauri/src/lib.rs`
- `src-tauri/src/core/db/worker/`
- `src-tauri/src/features/settings/`
- `src-tauri/src/shell/lifecycle/`

`read_setting_with_gate` and `write_setting_with_gate` check `RestoreGate::is_swapping()` and then open their own `rusqlite::Connection`. The check does not protect the connection's lifetime. A shell read/write can pass the check before the swap flag is set and retain a DB handle while restore renames files. The raw settings connection also bypasses the one-owner `DbWorker` model. The issue applies to geometry and close-behaviour reads/writes. In sidecar mode the shell and sidecar are separate processes, so the embedded process's in-memory restore gate cannot coordinate those file opens at all.

The verified call sites today are: `lib.rs` setup (initial close-behaviour read) and the `CloseRequested` handler (fresh read); `desktop/window.rs::get_close_behavior` (invoked on every close-button press); `desktop/window.rs::maybe_save_geometry` (500 ms throttle, `geom::SAVE_THROTTLE`) and `save_geometry`; `desktop/backend.rs` geometry load at navigation; and `desktop/lifecycle.rs::graceful_shutdown` (final unthrottled save). `window.geometry` exists only in the shell's raw reader - the backend settings feature has no key for it.

**Preferred target design**

- Make the backend the sole owner of runtime settings I/O in the single embedded runtime.
- Load startup shell preferences through the backend's settings service before showing the window; avoid opening SQLite directly from a Tauri event callback. The pre-worker port probe is the one exception (below). Geometry load already happens after the listener is healthy, so it can use the worker/API there. For the initial close-behaviour value read in `setup()`, keep the safe `Ask` default in the in-memory cache until the backend publishes, then refresh the cache - do not add a second undocumented raw read.
- Keep the close behaviour in a small in-memory shell cache. Update that cache only after the settings API write succeeds; use the cached value synchronously in `CloseRequested` handling. The existing backend route is `/api/settings/desktop`. The cache must also be updated from the shell side immediately after a successful `PUT /api/settings/desktop`: pass a small observer (callback or shared cache handle) from the shell into the backend state, so a native close (Alt+F4, taskbar) never reads a stale startup value even when `get_close_behavior` was not called first. `get_close_behavior` may still refresh the cache through the worker as a second path.
- `window.geometry` has no backend settings key: add it to the settings repo/service with validation, or submit a dedicated worker closure for it. Either way the shell must not open a connection.
- Send throttled geometry snapshots to the backend/DbWorker asynchronously. Coalesce intermediate movement events; preserve the current 500 ms throttle intent.
- Add an explicit flush barrier for the latest geometry revision before `DbWorker::close` during shutdown. The final window-close save must not be fire-and-forget and then race DB shutdown. Model it like `stop_accepting`: an async hook in `LifecycleOptions` awaited immediately after the restore admission barrier and before the listener drain, bounded by the remaining pre-close budget. A queued settings job submitted before the close is drained by the worker; the hook is what guarantees the last revision was submitted. `flush` must bypass the 500 ms throttle: it wakes the writer immediately and persists the latest pending revision without waiting out the remaining throttle window.
- Load the saved geometry off the UI thread: in `navigate_and_reveal`, read it through the saver on the background thread before `run_on_main_thread`, and move the value into the main-thread closure for `geom::apply`. The UI thread must never block on `DbWorker`.
- Ensure failed/busy settings writes remain non-fatal and fall back to the last known in-memory value.
- Keep the pre-worker startup port probe as a deliberately separate read-only bootstrap exception; it runs before DB ownership starts and must not be mistaken for a general runtime settings API. It cannot move after the database opens because the running-copy probe needs the port before any file is touched.

**Alternative only if routing through the worker is blocked by shell architecture:** implement a true shared/exclusive DB-file lease held from before `Connection::open` until after the connection is dropped, and make restore acquire the exclusive lease before any file rename. Do not keep the current check-then-open pattern as the final design.

**Tests**

- Pause a geometry save after it starts, start restore, and prove restore waits for the settings operation to finish before rename.
- Pause restore at the swap boundary, attempt close-behaviour read and geometry write, and prove neither opens a raw DB handle against the changing path.
- Verify settings are still changed immediately in the UI and are durable across a clean close/reopen.
- Verify shutdown waits for the last queued geometry write or explicitly reports a skipped best-effort write; it must not silently race close.
- Verify a `PUT /api/settings/desktop` notifies the shell-supplied observer (the close-behaviour cache) after the DB write succeeds.
- Verify a geometry record immediately followed by `flush` is persisted without waiting out the 500 ms throttle.
- Add these to the shell settings and restore integration suites (`src-tauri/tests/settings_api/`, `src-tauri/tests/backup_restore/`), plus `geom.rs`/`desktop/window.rs` unit tests for the cache fallback.

**Acceptance:** no normal runtime shell settings path creates an independent SQLite connection or can hold a file handle across database replacement.

**Gate:** `cd src-tauri && cargo test --locked --test settings_api && cargo test --locked --test backup_restore && cargo test --locked --lib desktop && cargo test --release --locked --test settings_api`.

#### P1.4 Restore task panic is not supervised as a restore failure

**Current files**

- `src-tauri/src/features/backup/restore_service/perform.rs`
- `src-tauri/src/features/backup/restore_service/file_ops.rs`
- `src-tauri/src/features/backup/restore_service/leftovers.rs`
- `src-tauri/src/features/backup/routes.rs`
- `src-tauri/src/shell/backend/start.rs`

`spawn_restore_with()` starts a Tokio task and discards its `JoinHandle`. The request receiver notices a dropped oneshot sender if the task panics, but the app does not have an explicit supervisor response. A panic after the DB worker has closed or after the old DB has been moved can leave the current process running with an unavailable DB or an incomplete restore state. RAII drops release locks, but they do not perform file rollback.

Note the interaction with P1.2: a panic unwinds, so the restore permit is released **before** the task's `JoinHandle` resolves. The shutdown admission barrier therefore cannot tell a panic from a clean finish by itself; only the supervised outcome can. That is why shutdown must wait for the supervisor's settlement (below), not only for the admission barrier.

**Required design**

- Introduce an explicit restore operation state machine with observable stages: `accepted`, `validating`, `waiting_for_backup`, `closing_database`, `preserving_live_database`, `copying_candidate`, `committing`, `succeeded`, `rolling_back`, `failed`, and `needs_recovery`.
- Keep the supervisor's `JoinHandle`; monitor the actual restore task result. A `JoinHandle` can be awaited only once, so the supervisor records the outcome in shared state (a watch channel or the journal) and the route waits on that record instead of on the handle. Classify `JoinError::is_panic` separately from `is_cancelled`. A panic must be converted into a classified operation failure and logged with stage/operation ID (never user content or absolute user paths).
- If the panic occurs before any destructive stage, return a normal failure and reopen only when the worker was actually closed.
- If the panic occurs after file state may have changed, fail closed: inspect disk state using blocking filesystem work, preserve every recovery copy, avoid opening a new empty DB, and initiate controlled shutdown/restart recovery rather than serving on uncertain state.
- Add a small versioned journal outside the SQLite file (for example `data/restore-journal.json`) so it survives DB replacement. Write updates through temp-file + flush + atomic replace; avoid absolute paths and sensitive content in it. At minimum record: schema version, operation ID, stage, candidate **filename**, pre-restore filename, worker state, and a timestamp. Document it in ADR-005's data layout and `shell/markers.rs` as a recovery marker (not user content); exclude it from backups, and remove it only after a verified recovery.
- Extend `assess_restore_leftovers` to combine the journal with the on-disk files: the journal says what was attempted, the files say what exists, and startup acts only when both agree (or refuses when they disagree).
- Keep the existing `rtwiki.restore-partial` and pre-restore recovery behaviour. Extend it; do not replace the working durable copy primitive without proving equivalent guarantees on Windows.
- **Own the operation permit in the supervisor, not the restore task.** The supervisor holds a settlement permit that it releases only after it has (a) recorded the terminal outcome (`succeeded`, `failed` or `needs_recovery`) and (b) completed rollback or fail-closed recovery. This is required because unwinding is not a clean release: a panic drops the inner task's `RestoreGuard` (the P1.2 permit) before the `JoinHandle` resolves, so the admission barrier alone can report "idle" while recovery has not even started. Every shutdown path - HTTP `/api/shutdown`, Tauri `ExitRequested`/quit (not only the desktop Quit menu) and restore-triggered shutdown - must wait for this settlement **before** `DbWorker::close`, bounded by the remaining pre-close budget.
- Do not rely on the spawned task finishing after exit is requested. The Tokio `Runtime` documentation states that tasks spawned through `Runtime::spawn` "keep running until they yield. Then they are dropped. They are not *guaranteed* to run to completion", while `spawn_blocking` work is waited for (verified against the tokio 1.53.1 `Runtime` docs). Recovery must therefore complete inside the running runtime; a bounded join of the supervisor outcome belongs in the quit path after `request_shutdown` succeeds.

**Tests**

Inject panic/failure after each important transition: after validation, after worker close, after each WAL-sidecar move, during staged copy, after durable rename, during rollback and during worker reopen. Assert exact on-disk files, journal state, worker state and startup decision. The `RestoreFileOps` trait is the injection seam (a panicking `copy`/`rename`), and the startup decision is tested directly against `assess_restore_leftovers` + the journal reader. Put these in `src-tauri/tests/backup_restore/{rollback,swap,reopen,cancel}.rs`. Also inject a panic after the worker close and prove shutdown stays deferred until the supervisor records `needs_recovery` and finishes rollback/fail-closed recovery - covering HTTP shutdown and Tauri exit, not only desktop Quit - and that the DB is not closed and the runtime is not dropped during that window.

**Acceptance:** a restore panic cannot silently strand the running app or cause startup to create an empty database. Every ambiguous state has a deterministic fail-closed recovery path, and shutdown on every path waits for the supervisor's settlement before closing the database.

**Gate:** `cd src-tauri && cargo test --locked --test backup_restore && cargo test --locked --test lifecycle && cargo test --locked --lib features::backup && cargo test --release --locked --test backup_restore`.

### P2 — implement after P1 is stable

#### P2.1 Add restore operation IDs and resolve ambiguous frontend outcomes

**Current files:** `src/web/services/backup-api.ts`, backup UI caller(s), `src-tauri/src/features/backup/routes.rs`, restore service/supervisor, route tests.

Today `restoreBackup()` maps every fetch/network error to `restore-failed-network`. But the server deliberately allows restore to continue if the HTTP caller disconnects. A disconnect after the server has accepted the restore can therefore show “failed” even though the restore is still working or has completed. That may prompt a dangerous duplicate retry.

**Change**

- Add an idempotency/operation ID to restore requests.
- Keep `POST /api/backup/restore` as the start operation; return `202 Accepted` with the operation ID and initial state.
- Add a read-only status endpoint for that ID. Keep restore and status endpoints out of `ai-safe` tool exposure; restore is destructive and must never become an AI tool.
- Persist the operation state outside the database being replaced, using the journal from P1.4.
- The status endpoint cannot answer when startup refuses to launch on an ambiguous journal state, because the HTTP backend is exactly what has not started. The Tauri shell therefore reads the journal directly before starting the server and shows a shell-level recovery status - operation ID, stage and the files found - with explicit choices (retry recovery, restore the pre-restore copy, quit).
- Frontend state must distinguish `starting`, `running`, `succeeded`, `failed`, and `outcome-unknown`; an unknown result is not a normal failure.
- While state is unresolved, disable a second restore action and explain that the operation may still be running.
- On relaunch, query the last operation state and show the outcome/recovery message if the journal remains.
- The server must reject a duplicate operation ID without starting a second restore; it must also reject a different restore while one is active.

**Acceptance:** closing the response connection does not make the user think a successful restore failed; retry is safe and idempotent.

**Owner-decided contract (2026-12-20, implemented):**

- The client sends a UUID `operationId` in the existing POST JSON body; the server generates one when it is absent. Acceptance is journaled before the 202, overlapping restores are refused (never queued), and completed ids are retained so a delayed duplicate cannot run a second restore. An unknown outcome is never retried automatically.
- `GET /api/backup/restore/status?operationId=...` (the filter is optional) answers from the P1.4 journal, so it works while SQLite is closed for the swap. Restore and status stay out of the AI-safe surface.
- Shell recovery is a native two-step dialog built on Tauri's non-blocking dialog API: retry recovery (only when the live database validates and the journal agrees), restore the pre-restore copy (confirmed; the current database is moved aside, never deleted) or quit.
- The frontend has one `useRestoreOperation` hook. The Rust journal is authoritative; browser storage is convenience only (it is origin-specific and the port can change). The startup check runs outside the conditionally mounted Backup panel. States: `starting`, `running`, `succeeded`, `failed`, `outcome-unknown`; a second restore is disabled while unresolved.

#### P2.2 Split page summaries from page documents

**Current files**

- `src/shared/contracts/pages.ts`
- `src/shared/schemas/pages.ts`
- `src/web/services/pages-api.ts`
- `src/web/hooks/use-pages-controller.ts`
- Rust `src-tauri/src/features/pages/models/records.rs`
- Rust `src-tauri/src/features/pages/repo/search.rs`
- Rust `src-tauri/src/features/pages/routes/handlers_pages.rs`
- Rust page repositories/routes/services.

`Page.content` is required on the shared `Page` contract. The list endpoint selects `p.content`, including for search, and `listAllPages()` fetches the complete living collection in 50-row windows. The controller keeps the complete `Page[]` in React state. Sidebar hierarchy, sibling ordering and most tree operations need IDs, labels, parent/position, version, flags and metadata—not the full document bodies. The same `PageListResult` backs the trash list (`routes/handlers_recovery.rs`), so that endpoint changes with the list too.

This creates avoidable SQLite reads, JSON serialization, HTTP payload, browser heap and React state growth as the wiki gets larger.

**Change**

- Introduce a metadata-only `PageSummary` DTO and a separate `PageDocument` DTO (one name, used by Rust and TypeScript). Do not quietly make `content` optional on one large ambiguous type.
- `PageSummary` should include at least: `id`, `title`, `pageType`, `parentId`, `position`, `createdAt`, `updatedAt`, `deletedAt`, `version`, identity fields, template/snippet flags and optional `backlinkCount`.
- `PageDocument` contains the summary fields plus `content` and any document-specific full fields.
- List/tree/search endpoints return summaries only. Search should return a small snippet/preview if the UI needs a result excerpt; it should not return the entire page body.
- Keep `GET /api/pages/{id}` as the authoritative lazy-load path for selected page content.
- Controller stores summaries for the tree, `selectedPageId`, and a document cache keyed by page ID and server version. If a summary version changes, invalidate/refetch the cached document.
- Create/update/duplicate/import responses should return the minimum contract needed by the caller. Preserve full page document responses where a caller actually needs the new content.
- Update the Rust backend and the shared TypeScript contract in one coordinated change.
- Audit every consumer that assumes `pages[n].content` exists before changing the type. Add compile-time failures rather than hiding the change with casts.

**Acceptance**

- Page-tree/list network payload contains no page bodies.
- Selecting a page fetches its body once and reuses the cache while the version remains equal.
- Editing, restore, duplication, imports, tabs and all seven page types still behave correctly.
- The Rust route tests and contract sweep assert the exact JSON structure of both DTOs (the OpenAPI document describes the operations; it does not carry full response schemas today, so it is not the conformance authority).
- Measure list payload bytes, page-list load time and browser heap before and after; report the actual result.

#### P2.3 Replace mutable offset pagination with a consistent tree snapshot

**Current files:** `src/web/services/pages-api.ts`, `src/web/hooks/use-pages-controller.ts`, Rust page list repositories/routes, `tests/pages-pagination.test.ts` (imports `src/server`; retired in Phase 0 - its replacement is `tests/pages-snapshot.test.ts`).

Current pagination is offset-based and sorted by `updated_at DESC, rowid DESC`. The client deduplicates IDs, which prevents duplicate rows but cannot recover a page that moves from a later offset into an already-read window after its sort key changes. The current “all pages” loop can therefore produce a collection with omissions under concurrent edits.

**Preferred change**

- Prefer a dedicated metadata-only tree snapshot endpoint that reads a consistent result in one DB-worker job/transaction and returns the authoritative hierarchy/order required by the sidebar.
- If the tree becomes too large for a single response, add an explicit snapshot identity/high-water mark and cursor semantics. A cursor over a mutable `updated_at` field alone is not a consistent snapshot.
- Keep user search separately paginated. Search result pagination must have deterministic tie-breaking and documented consistency semantics.
- Choose a stable tie-breaker that survives `VACUUM INTO` if it affects user-visible ordering: use `id` (a UUID) after `parent_id, position` for the tree and after `updated_at` for flat lists. `rowid` is explicitly not preserved by VACUUM; do not assume it is a durable key. Any ordering change must be made in the Rust repository and the shared TypeScript contract together, and tested.

**Tests**

- Single-response snapshot design (the default): hold the snapshot's DB-worker job open with a barrier, mutate pages from another job (insert, delete, move, change `updated_at`), release it, and assert the response equals the pre-mutation snapshot with no missing or duplicated IDs.
- Between-window mutation tests (an unseen row's sort key changed between retrieval windows; insert/delete between windows) apply only if cursor pagination is implemented.
- Test equal timestamps, `position` ties, backup/restore round trips and tree movement; the `id` tie-break must keep the order deterministic and VACUUM-stable.

**Acceptance:** every tree refresh has a defined point-in-time or versioned consistency guarantee; deduplication is not presented as a substitute for snapshot consistency.

#### P2.4 Fix frontend load sequencing and version-based reconciliation

**Current file:** `src/web/hooks/use-pages-controller.ts`.

**Confirmed defects** (line references at `7edaa6a`)

- `loadPages()` checks the sequence token in `.then()` (`:219`), but its `.catch()` branch (`:224-229`) checks abort/name only. A stale request failure can overwrite the loading/error state for a newer request.
- Selected page synchronisation (`:277-287`) currently checks `updatedAt !== selectedPage.updatedAt`; `version` is the authoritative write/concurrency token and should also drive stale-document decisions. Once P2.2 lands, this effect must compare the summary's version with the cached document's version and refetch - never copy a summary (no content) over the selected document.
- `refreshPages()` (`:315-318`) creates a controller but does not retain it in the same abort ref used by search flow; all load paths should have consistent cancellation/sequence ownership.

**Tests:** extend `tests/search-phase3-controller.test.ts` (it already covers sequence tokens protecting a newly created page) with a stale success and a stale error resolved after a newer request, asserting neither mutates `pages`/`loading`/`error`; cover refresh-vs-search, stale finalisation and unmount as well; cover the version-based selection sync in the same hook test (the old `tests/pages-controller.test.ts` imports `src/server` and is retired in Phase 0).

**Change**

- Check sequence token and abort state in success, error and finalisation paths.
- Centralise current-load ownership so a newer request aborts/invalidates the previous request and its failure cannot mutate the new request's UI state.
- Compare `version` as well as metadata when deciding whether selected document content is stale.
- With P2.2, separate tree summaries from selected document content and make the selected document fetch independently cancellable.

**Acceptance:** stale success and stale failure responses cannot replace newer page state, clear a newer selection or show an obsolete error.

#### P2.5 Autosave flush on exit and portable crash-recovery drafts

**Current files:** `src/web/features/rich-editor/autosave-controller.ts`, `src/web/features/rich-editor/use-autosave.ts`, `src/web/components/close-dialog.tsx`, `src/web/components/window-chrome.tsx`, `src/web/App.tsx`, the Tauri close/tray commands (`src-tauri/src/desktop/{window,tray,lifecycle}.rs`), editor surfaces for Rich, HTML, Markdown, Code, Diagram and Render pages, `tests/autosave-controller.test.ts` and browser save-indicator/workspace tests.

The autosave controller tracks monotonic local revisions, coalesces saves, retains a pending snapshot after a failed request and exposes an explicit flush gate for internal navigation. Two gaps remain: the desktop close paths do not await a flush, and pending content exists only in JavaScript memory.

**Change (two parts, in this order):**

1. **Close / tray / Stop Server flush handshake (Phase 2).** In desktop mode Rust controls the close lifecycle, so there is **one** Rust-owned close-request state machine for window close, tray quit and Stop Server - never a second ad-hoc path. Window close always asks the frontend first, for every saved behaviour; tray Quit joins the same request instead of calling `quit_app` directly; Stop Server obtains a request in the same id sequence instead of flushing on its own. Rust allocates a monotonic `requestId` that is never reused (plus an `attemptId` per retry), owns the single pending slot, emits `{ requestId, attemptId, revision, sources, effectiveAction }`, and accepts each answer only from the current request in the right state: acks and keep-waiting match request id + attempt id; authorize additionally requires the effective action to still be `stop-server`; complete is accepted only while an authorized stop is resolving; a resolve matches request id + attempt id + effective action (only `cancel` may differ); retry matches the request id, is refused while resolving, and increments the attempt (a Stop Server retry after an attempted stop also needs `retryAllowed`). A late answer can never act on a newer request. The frontend acknowledges, runs `flushQuietly()` bounded by the ~3 s safety timeout, and only then resolves. On failure or timeout the app **stays open** with the unsaved-work error; only an explicit Force Quit leaves, and Force Quit bypasses only the flush, never the Rust database/restore barriers. A tray request shows the window first; a request that is never acknowledged expires and is rejected by id. The full state machine (duplicates, concurrency, expiry, reload/disconnect, retry, hidden window, Force Quit scope, capability accounting) is specified once in §6 Phase 2 item 8 - do not implement a different one here.
   - **Wiring `flushQuietly()` into `CloseDialog`:** today the flush gate lives in `App.tsx` (`flushRef`, `App.tsx:156`; `flushQuietly`, `:170`) while `CloseDialog` handles the close event and calls `resolve_close_request` (`close-dialog.tsx:80,96`). Pass it as an explicit prop - `<CloseDialog flush={flushQuietly} />` - and have `choose()` await it before any resolve; do not duplicate the ref or add a module-level bridge. (A context would work too, but the dialog is a direct child of App, so the prop is the smallest complete change.)
   No second draft copy is needed for this - the flush closes the normal-exit loss window.
2. **Portable crash-recovery drafts (optional, portable-only, Phase 4).** Only if process-crash / power-loss recovery is implemented, persist drafts inside RTWiki's portable `data/` directory through the Rust backend (never WebView2 `AppData` IndexedDB, which violates the single-portable-folder rule): use dedicated same-origin draft endpoints (for example `PUT`/`GET`/`DELETE /api/drafts/{pageId}`) owned by the Rust backend, storing one JSON file per page under `data/drafts/` written through a temp file + flush + atomic replace, with the directory documented in ADR-005 and a deliberate decision on whether drafts are included in backups. The record is keyed by `pageId`, with `baseServerVersion`, local monotonic revision, document snapshot, page type, captured timestamp and schema version. Clear a draft only after the server confirms that exact local revision (a late acknowledgement must not clear a newer draft); on reopen compare the base version with the server version and offer recovery/compare/discard (never silently overwrite a newer server document); keep the 409 latch and its draft available; handle schema migration and quota/storage-full as non-fatal and visible while retaining the in-memory snapshot. Define which data is a page draft and which binary attachment upload has its own recovery semantics; support every editor surface, including diagrams and file-note metadata where applicable. Keep the existing flush gate for internal navigation.

**Acceptance**

- Closing the window, quitting from the tray, or stopping the server after typing flushes the pending save (bounded) instead of dropping it; a failed or timed-out flush keeps the app open with a visible unsaved-work error and exits only on an explicit Force Quit, and OS logoff/shutdown is a best-effort flush that never blocks the OS.
- If portable drafts are implemented: a reload after typing but before server acknowledgement offers draft recovery, an older acknowledgement cannot clear a newer local revision, a stale draft cannot overwrite a newer server version, and storage failure is non-fatal and visible.

#### P2.6 Avoid creating revisions for effective no-op writes

**Current files:** Rust `src-tauri/src/features/pages/service/pages_crud.rs`, repository `pages_crud.rs`, `src-tauri/tests/pages_service/crud.rs`, repository tests.

Current services correctly treat a request with no fields as a no-op. But a request that supplies a field with the exact existing value can still compute search text, capture a full before-revision, bump `version`, update timestamps and log an operation. Autosave can repeatedly submit unchanged content, making history and storage grow without a user-visible change.

Two details the implementation must settle: the existing no-field shortcut (`service/pages_crud.rs:157-159`) returns before any version check, so a stale no-field request currently succeeds - validate the version first or document the parity decision explicitly; and the CAS (`repo/pages_crud.rs:219-237`) must remain the authority for conflicts, so a value-equality shortcut must never run before the caller's version has been validated.

**Change**

- Inside the same transaction/worker closure, resolve effective values and compare them with the current row before capturing a revision.
- If every supplied value is unchanged, return the existing page without inserting a revision/operation, changing `updated_at`, or incrementing `version`.
- Preserve explicit `null` clearing semantics and version conflict behaviour. A stale version should still be rejected even if the supplied value happens to equal the current one; do not bypass CAS based on a value comparison made before validating the caller's version.
- Implement in the Rust service/repository.
- Measure revision retention/storage for large documents before considering diff-based history or content deduplication. Do not redesign revision storage without evidence.

**Acceptance:** identical autosave writes do not grow revisions/operation log or bump version; real changes still capture the complete pre-change snapshot exactly once.

#### P2.7 Introduce a small, consistent frontend HTTP transport

**Current files:** `src/web/services/` including page, backup, schedule, import, server-settings and shutdown clients, plus `src/web/features/file-note/file-note-api.ts`, `src/web/features/page-history/page-history-api.ts`, `src/web/features/rich-editor/blocks/attachment-upload.ts` and the raw fetches in `src/web/features/trash/trash-view.tsx`. Diagnostics (`error-reporter.ts`, `debug-log.ts`) stay best-effort and must never throw.

The services repeat fetch/JSON/error handling. Some response bodies are cast directly; some error parsers assume JSON; backup APIs map many failures to `null` or generic strings; abort/timeout behaviour varies. Keep the service layer domain-specific, but extract repeated transport mechanics.

**Change**

- Add minimal `requestJson<T>()` and `requestForm<T>()` primitives with typed `ApiError` containing status, stable code/message, optional request ID and retryability.
- Handle non-JSON error bodies safely, empty responses, malformed JSON and network errors distinctly.
- Support `AbortSignal` consistently and use named timeout defaults by operation class. Long-running restore/backup operations must not use a short generic timeout.
- Add runtime response validation for critical contracts (page summaries/documents, restore status, backup overview, settings) with the already-installed `zod` 4.6.7 rather than relying only on `as` casts: put the response schemas beside the shared contracts and treat a validation failure as a typed `invalid_response` error, never a silent fallback.
- Retry only safe/idempotent reads (GET/HEAD, and only on network errors or 5xx). Do not auto-retry create, move, delete, import, backup-run or restore unless the endpoint has an explicit idempotency key.
- Keep domain-specific conflict mapping (especially `PageVersionConflictError`) in the page service.
- Callers with acceptance semantics (`startRestore`, `fetchRestoreStatus` in `backup-api.ts`) keep their own contract above the transport: a 202 is never a hard failure, and a submitted restore id survives malformed responses, disconnects and uncertain acceptance.

**Acceptance:** all API modules share stable parse/error/abort behaviour without a new overengineered client framework; error codes map to actionable UI states.

#### P2.8 Single-source contract conformance (Rust → TypeScript)

**Current files**

- `src/shared/schemas/`
- `src/shared/contracts/`
- Rust `src-tauri/src/features/*/routes/validation.rs`
- Rust `src-tauri/src/http/openapi/`
- `src-tauri/tests/contract_sweep/`
- `tests/openapi-ai-tools.test.ts` (imports `src/server`, so it retires in Phase 0; its assertions are ported to the Rust OpenAPI/AI-tools tests)

The Rust backend is now the only backend, so parity is no longer between two servers. The remaining risk is drift between the hand-written TypeScript contracts and the Rust DTOs (small mismatches such as `prePreset` or page-type descriptions have already appeared).

**Change**

- Create a production route inventory: method, path, query parameters, headers, body content type/limits, response schema, status codes, error shape, streaming behaviour, auth/origin assumptions and whether it is intentionally absent from OpenAPI/AI tools.
- Generate the TypeScript DTOs from the Rust structs with `ts-rs` (`#[derive(TS)]` and a checked-in export directory, CI drift check) rather than from `/openapi.json` alone: `ApiDoc` intentionally documents only the 31 public/AI-safe operations, so OpenAPI-based generation would miss every internal/destructive DTO (`BackupOverview`, `RestoreStatus`, `ServerSettings`, ...). Keep `utoipa` strictly for `/openapi.json` and `/api/ai/tools`. The Bun backend is retired, but `/openapi.json` is a public contract: do **not** remove the Bun-shape JSON normalisation in `spec.rs` merely because Bun is gone - preserve its output unless a deliberate contract change is approved, keeping what the AI-tool derivation needs.
- Export the representable shared Zod 4 contracts to JSON Schema fixtures using `z.toJSONSchema()` for the request corpus, and validate the Rust request/response DTOs against them. Where unknown fields must be rejected use `z.strictObject()` (or validation against the generated JSON Schema) - `z.object()` silently strips unknown keys and its `additionalProperties: false` output does not make the parser reject them. `satisfies` only proves one-directional assignability, not exact bidirectional type equality; pair it with an explicit equality assertion. Treat the JSON Schema as a contract interchange format, not an automatic replacement for custom rules; Zod transforms/custom checks and semantic DB rules need explicit handling.
- Run one input corpus through the Rust routes and compare status, relevant headers, JSON structure, omission/null/default behaviour, ordering and error codes with the generated schema. Normalise only intentionally nondeterministic fields (timestamps/UUIDs); do not normalise away real differences.
- Add tests for all production page, attachment, import, schedule, settings, backup, restore, diagnostics, OpenAPI and shutdown routes. Mark destructive or internal routes intentionally untagged and absent from AI tool discovery.
- Keep business invariants in Rust service/transaction code; JSON Schema is not a substitute for uniqueness, hierarchy, version, ownership or filesystem checks.

**Acceptance:** TypeScript contract drift from Rust is a compile/CI error for every shared production endpoint, and the Rust routes conform to the exported schemas.

### P3 — benchmark-led and documentation work

#### P3.1 Instrument database queue and operation latency

Add structured, privacy-safe diagnostics for:

- worker queue wait time and queue-depth high-water mark;
- DB job duration and slow-job classification;
- longest transaction duration;
- busy/locked/checkpoint outcomes;
- backup/restore stage durations and bytes processed;
- request correlation ID and route-level duration where useful.

Concrete home: a `WorkerMetrics` struct of atomics in `WorkerCore` (`core/db/worker/mod.rs`), updated in `WorkerCore::submit` (`handle.rs:345-368`) and in the worker loop (`thread.rs:102-130`): stamp each job with an `enqueued_at: Instant` when it is submitted and measure queue wait at **dequeue** (`dequeue_at - enqueued_at`); timing just before `sender.send().await` measures admission/backpressure (waiting for queue capacity), so record that separately as admission wait. Track queue depth with an atomic counter incremented on enqueue and decremented at dequeue, plus a high-water mark - not only `Sender::capacity()`/`max_capacity()`, which is a point-in-time sender view that misses jobs being processed. Around `job(&mut conn)` record execution time, panic count and the longest job. A slow-job threshold is one named constant. Expose a snapshot through `DbWorker` for tests and benchmarks (no new HTTP surface); log a summary at worker close and one structured line per slow job. Backup/restore stages time with `Instant` around the existing stage boundaries and log bytes from file metadata. If a request correlation ID is added, put it in an Axum middleware, capture it in a task-local at submit time and carry it with the job - never log page content, attachment contents or user text.

**Tests:** a unit test with a held job asserting queue wait/duration/high-water are recorded and that log lines contain no content; a slow-job classification test. **Gate:** `cd src-tauri && cargo test --locked --lib core::db::worker`.

Instrument before changing queue capacity, adding a read pool, or moving more work into separate connections.

#### P3.2 Benchmark search before replacing LIKE

Current search uses `LIKE '%term%'` over `search_index` (`repo/search.rs:46-72`); an FTS5 table exists in the schema (`core/db/migrations/runner.rs:59-61`) but is not the active search implementation. ADR-020 documents why FTS changes substring, tokenisation, Unicode/case and ranking semantics.

Benchmark with a repeatable harness and no new dependency: an `#[ignore]`d Rust integration test (`src-tauri/tests/search_bench/main.rs`) that builds deterministic temp databases of 1k/10k/100k pages (seeded generator: short notes, long documents, Unicode, punctuation, mixed page types), runs the real `list_pages_core` search branch through `DbWorker`, and interleaves writes (concurrent saves are interleaved jobs on the single worker). Query set: exact words, partial words, Unicode (Turkish dotted/dotless i, combining marks, CJK), punctuation, `%`/`_` (escaped), and empty/whitespace terms. Warm up, then record P50/P95/P99 per query and the worker queue impact (P3.1). The FTS5 table is not a reason to switch; only if the numbers miss a product target - which does not exist yet and must be approved by the owner - should a separate ADR compare FTS5 trigram, token FTS and other options with a semantic-conformance corpus. Do not switch to FTS5 merely because an unused FTS table exists. **Gate:** the recorded benchmark report plus `cd src-tauri && cargo test --locked --test search_bench -- --ignored`.

#### P3.3 Documentation and package governance cleanup

- Reconcile old/historical CI design in `docs/CI_CD.md` with the implemented workflow table. Label obsolete stages as historical rather than rewriting accepted decisions as if they never existed.
- Update `docs/POST_MIGRATION_AUDIT_AND_OPTIMIZATION.md` statuses after each completed workstream. Several older Phase 10 notes are stale: current CI already contains Rust fmt/clippy, Bun and embedded-Rust browser jobs; release symbols and durable restore staging are also present.
- Keep `docs/DEPENDENCY_STATUS.md` accurate about direct npm pins, `bun.lock`, Cargo.lock and the toolchain. Pin changes deliberately and run the exact locked gates.
- Do not bulk-upgrade Tauri, Axum, Tokio, rusqlite, utoipa, Zod, Vite, React, Playwright or editor packages during these correctness changes. Upgrade only with a concrete bug/security/advisory/API requirement, then validate the exact pinned API and run full Windows tests.
- Do not reintroduce `mimalloc`; its removal followed a measured Windows memory regression.

---

## 6. Implementation phases and dependency order

One linear, dependency-ordered plan replacing the earlier separate tracks. Each phase is a separately reviewable commit or small PR; do not combine them.

### Phase 0 - Inventory, baseline and Bun/sidecar retirement (do this first)

Architecture decision (2026-12-19, confirmed): Rust/Axum embedded in `RTWiki.exe` is the sole backend runtime. Keeping Bun as a rollback runtime, and implementing features twice, is cancelled. The retirement of the Bun backend and sidecar mode is scheduled **here**, right after the baseline and **before Phase 1**, so Phases 1-4 are 100% Rust-only with zero carryover (owner decision (a); the accepted risk - no runtime sidecar rollback during Phase 1 implementation, with Git history and prior release builds as rollback - is recorded in §0). Bun remains the frontend/workspace build, package and unit-test toolchain.

**0a - Inventory and baseline (report only; every item verified against the tree on 2026-12-19):**

- **Bun backend / sidecar candidates:** `src/server/` (59 files); `sidecar/` (`SIDECAR_FILENAME`, `spawn_sidecar`, `shutdown_sidecar`, settings/health/process), `job.rs` (the Windows Job Object that ties the spawned child to the shell), `RTWIKI_SHELL_BACKEND` / `BackendMode::Sidecar`, `start_sidecar_server` (defined in `desktop/backend.rs`) with its `spawn_sidecar`/`shutdown_sidecar` helpers (`sidecar/process.rs`), and the sidecar branches in `lib.rs`/`desktop/backend.rs`/`desktop/lifecycle.rs`/`desktop/state.rs`. Helpers to relocate: `base_url`, `open_in_browser`, `DEFAULT_PORT` (also in `core/config/constants.rs:14`), `CloseBehavior`, `health_ok`. `read_setting`/`write_setting`, `SETTINGS_KEY_WINDOW_GEOMETRY` and `database_path` remain for the `DbWorker` replacement in Phase 1. Also remove `RTWikiServer.exe`/`RTWikiServer` from `COMPILED_EXE_BASENAMES` (`core/config/paths.rs:8-9`) - the compiled-executable test must not keep recognising a retired executable.
- **Bun-backend-only tests:** the TS test files under `tests/` that import `src/server` today (count them at execution time), and the Rust/Bun interop shell-outs (`src-tauri/tests/backup_interop/`, which runs `bun` from PATH at `helpers.rs:250`, and `scripts/verification/backup-interop.ts`). Keep frontend, shared and Playwright tests. Keep the **Bun-to-Rust** backup direction as a checked-in legacy fixture (0b); retire only the **Rust-to-Bun** direction, which is the one that needs Bun.
- **Coverage gap check - category level, not an 89-row file map:** group the 89 files by area and record, per category, the surviving Rust suite or Playwright spec that covers it, or an explicit gap, in the Phase 0 report. Categories and mapping to verify: pages CRUD/hierarchy -> `pages_api`, `pages_service`, `pages_repo` + `tree-*`/`workspace-restore` Playwright; search -> `pages_repo/search.rs`, `pages_service/queries.rs` + `sidebar-filter`; attachments -> `attachments_api`, `import_api`, `parser_adapter` + `documents`/`images`; import -> `import_api`, `import_contract` + `audit-import`; schedule -> `schedule_api` (no Bun-only file in this set - state that explicitly); settings -> `settings_api` + `settings-nav`; backup/restore -> `backup_api`, `backup_restore` + the legacy Bun fixture; diagnostics/shutdown -> `diagnostics_api`, `lifecycle`, `shutdown_api`; OpenAPI/AI tools -> `http/openapi/tests.rs`, `contract_sweep`, `settings_api/ai_tools.rs` (the AI-tools derivation assertions exist only in the Bun file - an explicit gap: port them to the Rust suite before deleting it); misc/infra -> `http_infra`, `contract_sweep/infra.rs` + `theme-*` Playwright. A category without a verified successor is an explicit coverage gap in the report, never a silent deletion.
- **`package.json`:** scripts `dev`, `start`, `build`, `build:server`, `db:migrate`, `test:compiled-images`, `test:compiled-openapi`; dependency candidates `hono`, `hono-openapi`, `officeparser`, `parse5`, `file-type`, `image-size`, `trustedDependencies: ["tesseract.js"]`. Verified: `parse5`, `image-size` and `tesseract.js` have zero references outside `src/server`; every test importing `hono` also imports `src/server` (so `hono` goes with them) and `hono-openapi` is only in `src/server` + `scripts/build.ts`; `file-type` is imported only by `src/server` (all other mentions are comments) and `officeparser` only by `src/server` plus `scripts/ci/random-document-runner.ts` (deleted with that script - see Scripts).
- **Scripts:** delete with the Bun server: `scripts/build.ts`, `scripts/verify-compiled-openapi.ts`, `scripts/verify-compiled-image-detection.ts` (its premise is the compiled Bun executable) and `scripts/ci/random-document-runner.ts`. **Decision on `random-document-runner.ts`: delete it, together with `officeparser`, in Phase 0b - do not port it.** It is a manual (not `bun test`) fuzz harness; porting it would keep `officeparser` solely to generate random documents, and randomized fuzzing harnesses are an owner-declared non-goal (§13). The Rust parser-corpus suite (`src-tauri/tests/parser_adapter/corpus.rs` with `tests/fixtures/parser-corpus/manifest.json`) is the retained parser-robustness coverage; randomized fuzzing would be a separate owner-approved task. Keep and simplify: `scripts/serve-browser-tests.ts` (drop its Bun branch; the Rust branch already stages `RTWiki.exe` + `web/`), `scripts/verify-compiled-e2e.ts` (drop its sidecar launch branch **and update its local defaults and comments from `build/server` to the Rust executable/package** - `src-tauri/target/release/RTWiki.exe` and `build/web`; CI already overrides the path through `RTWiki_E2E_*`), `scripts/measure-bundle.ts` (informational, kept by owner decision) and the asset scripts (`copy-themes`, `copy-viewer-assets`, `validate-ico`).
- **CI:** `.github/workflows/build.yml` (`build:server` in `verify`, the Bun-backend `browser-tests` job, Bun setup in `rust-tests`/`rust-release-tests` while the Rust-to-Bun interop direction shells out to Bun), `.github/workflows/windows-desktop.yml` (sidecar build step, `-ServerExe` packaging, the sidecar smoke pass, the compiled OpenAPI gate against `build/server`, compiled image detection) and `.github/workflows/windows-smoke.yml` (manual-only: `bun run build:server`, `-ServerExe` packaging and both the embedded and the sidecar smoke passes). Also `scripts/ci/package-desktop.ps1` (`-ServerExe`, `RTWikiServer.exe` staging and accounting) and `scripts/ci/windows-smoke-desktop.ps1` (`-BackendMode sidecar`, sidecar identity/subsystem/process-tree assertions).
- **Config that still names the Bun server:** `playwright.config.ts` (defaults `RTWIKI_BROWSER_TEST_SERVER=bun`), `tsconfig.json` (`@rtwiki/server/*` path mapping), `biome.json` (`src/server/**` ignore).
- **Baseline:** on the current tree, before any deletion, record in the Phase 0 report (machine, date, commit): `bun test` pass count; `cargo test --locked` and `cargo test --release --locked` pass counts; `bun --bun x playwright test` with `RTWIKI_BROWSER_TEST_SERVER=rust` pass count and duration; the portable smoke's PWS figure (`windows-smoke-desktop.ps1`) and the bundle size (`scripts/measure-bundle.ts`). These are the before/after baseline; do not delete a suite without them.
- **API contract inventory first (early Phase 0 prerequisite):** build the checked-in §7 route inventory before any DTO or response-handling change. P2.2, P2.8 and Phase 4 item 1 all consume it, so it is scheduled here, in Phase 0, not only as a Phase 4 activity.

**0b - Execute the retirement (approved 2026-12-19):**

- **Delete `src/server/` completely** together with the 89 Bun-only test files (after the 0a category-level gap check), the `@rtwiki/server/*` tsconfig path mapping and the `src/server/**` Biome ignore.
- **Remove sidecar mode** in `src-tauri/src/`: delete `job.rs`, remove `RTWIKI_SHELL_BACKEND`/`BackendMode::Sidecar`, `start_sidecar_server`, `spawn_sidecar`, `SIDECAR_FILENAME` and the sidecar branches in `lib.rs`/`desktop/backend.rs`/`desktop/lifecycle.rs`/`desktop/state.rs`; relocate the still-needed desktop helpers (`base_url`, `open_in_browser`, `DEFAULT_PORT`, `CloseBehavior`, `health_ok`) into `desktop/` or `shell/`; drop `RTWikiServer.exe`/`RTWikiServer` from `COMPILED_EXE_BASENAMES`.
- **Remove the Bun-backend-only tests and interop shell-outs** listed in 0a, keeping all frontend, shared and Playwright tests. For `backup_interop`, retire only the Rust-to-Bun direction (delete `rust_backup_is_validated_and_restored_by_bun` and the `run_bun` helper) and keep the Bun-to-Rust direction as a checked-in legacy fixture: generate one backup with the current Bun service, check it in (for example `src-tauri/tests/fixtures/legacy-backup/`) with its provenance (Bun version, migration/schema version, generation command), and keep `bun_backup_is_validated_and_restored_by_rust` restoring it through the Rust path and comparing the full per-table fingerprint (`helpers.rs::fingerprint`). Backups created by the retired Bun backend must remain restorable without Bun installed.
- **Update `package.json`**: delete Bun-server-only scripts, point local dev/Playwright at embedded Rust (define explicit replacements for `dev` and `start`, which today run `src/server/index.ts`), and prune Bun-server-only dependencies after the per-package check, including `officeparser` once `random-document-runner.ts` is deleted. Pruning changes `bun.lock`: commit that deliberate lockfile update (the one commit where the lockfile is regenerated rather than frozen).
- **Update `scripts/` and CI:** remove `build:server` and the Bun-backend `browser-tests` job, default `playwright.config.ts` to the Rust server and delete its Bun branch, promote embedded-Rust Playwright (`RTWiki.exe --browser --no-open`) as the single canonical browser-test job, drop Bun setup/install from `rust-tests`/`rust-release-tests` once the Rust-to-Bun direction is retired, and simplify `windows-desktop.yml` and the manual `windows-smoke.yml` (no sidecar build/package/smoke/compiled-OpenAPI/image steps, no `-ServerExe`; the portable ZIP contains `RTWiki.exe` + `web/`).
- **Repair documentation and links in the same change:** `docs/PLAN_RUST_BACKEND_MIGRATION.md` links to files under `src/server/`, and `bun scripts/verify-docs.ts` checks local links, so deleting the tree without repairing links fails the gate. Update the authoritative runtime documents (AGENTS.md, README.md, ARCHITECTURE.md, SECURITY.md, CI_CD.md, DEPENDENCY_STATUS.md, and superseded notes in ADR-011/025/060) and mark historical plans as historical rather than rewriting them (Phase 5 C8 does the full reconciliation). AGENTS.md itself must be updated by an authorized agent; the retirement must not leave it claiming a retained rollback path.
- **Make the known red lifecycle test scheduler-tolerant (required by the gate below):** `shutdown::a_backup_in_flight_is_awaited_and_a_stuck_one_is_reported` gives only 50 ms total (about 30 ms for the DB close after the 40% pre-close reservation). Use deterministic barriers and a generous, scheduler-tolerant test deadline without weakening the production guarantee or removing the assertion, and record a debug **and** release run of that suite.
- **Gate (on the retired tree):** `bun run format:check`, `bun run lint`, `bun run typecheck`, `bun run check:diagram-runtime`, `bun run build:web`, `bun test`, then from `src-tauri`: `cargo fmt --all -- --check`, `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`, `cargo test --release --locked`; plus embedded-Rust Playwright (`bun --bun x playwright test` with `RTWIKI_BROWSER_TEST_SERVER=rust`), `bun scripts/verify-docs.ts` and the portable Windows smoke (embedded pass). `rg RTWIKI_SHELL_BACKEND` and `rg -F "src/server" src scripts tests` return no matches.

### Phase 1 - Rust restore, shutdown and shell ownership

**Owner:** one Rust lifecycle/restore owner; no parallel edits to these files.

1. **P1.1** Acquire the backup gate before candidate validation and hold it; interrupt/drain any VACUUM first within a bounded gate wait; copy the candidate to a private staging name, validate and restore that exact artifact (size/digest recorded); re-run path containment at the filesystem boundary; never consume the only backup.
   - Deliverables: the lease-then-validate reorder in `perform_restore_with` (validation still outside the close/swap deadline); a staging constant distinct from `rtwiki.restore-partial` with `assess_restore_leftovers` coverage; a typed refusal mapped to the existing 409 JSON contract.
   - Tests: `src-tauri/tests/backup_restore/swap.rs` (deterministic slot replacement between validation and copy), `route.rs` (refusal body), `backup_service::gate` unit tests, `restore_service/tests.rs` (candidate/staging resolution).
   - Failure modes: a stuck VACUUM must refuse with the live DB untouched; a replaced or vanished slot must restore the validated staged bytes or refuse; a failed rollback must leave the DB closed with the pre-restore file preserved.
2. **P1.2** Replace the idle-check restore gate with an admission barrier (`Running`/`Quiescing`/`Stopped`): shutdown atomically closes admission, keeps the barrier through the sequence, and defines the deferred-timeout policy. Apply it to `/api/shutdown`, restore-triggered shutdown, Tauri quit and restart paths. *(Round 5 supersedes the `Quiescing` state: admission is `Running`/`Stopped` plus the published `GatePhase`, and the barrier closes admission and commits in one critical section - see [RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md](RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md) §9.2, `F9`.)*
   - Deliverables: the state check and permit under one mutex in `RestoreGate`; fallible `acquire`; the barrier held by `Lifecycle::request_shutdown`; on `Deferred`, barrier dropped and admission reopened (matching `desktop::lifecycle`'s latch reset); after the sequence starts, `Stopped` is terminal. *(Superseded by [RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md](RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md) §9.2: accepted shutdown keeps admission closed and survives caller timeouts.)* Round 7: registration is slot-first and cancel-safe (the handle-slot guard is taken before the task is spawned), and restore admission is a synchronous non-blocking claim (`try_acquire`) - a restore is refused, never queued.
   - Tests: `src-tauri/tests/lifecycle/shutdown.rs` (barrier pause + rejected restore, extending `a_restore_in_progress_defers_shutdown_until_it_finishes`), `restore_service/tests.rs` gate tests, `desktop/lifecycle.rs` deferral unit tests.
   - Failure modes: shutdown holds the barrier while a restore waits for it (deadlock); admission reopened after a completed shutdown; a permit leaked by a panicking restore (RAII must cover the inner permit; the supervisor's settlement permit in P1.4 is what keeps shutdown from closing the DB early).
3. **P1.3** Route shell preference reads/writes through `DbWorker` (startup preferences before the window shows, close behaviour in a small in-memory cache updated after the API write succeeds, throttled/coalesced geometry with an awaited flush barrier before DB close); keep only the pre-worker port probe as a documented bootstrap exception.
   - Deliverables: a `window.geometry` backend settings path (or dedicated worker closure); the close-behaviour cache; a bounded `LifecycleOptions` flush hook awaited right after the restore barrier (before the listener drain); no raw `Connection` in `geom.rs`/`desktop/window.rs`/`lib.rs` after startup.
   - Tests: `src-tauri/tests/settings_api/`, `src-tauri/tests/backup_restore/` (geometry vs restore), `geom.rs`/`desktop/window.rs` unit tests.
   - Failure modes: a busy database must fall back to the cached value and stay non-fatal; the shutdown flush must be bounded and reported, never a silent race with the close.
4. **P1.4 + P2.1** Supervise the restore task: keep its `JoinHandle`, classify a panic by stage, write a versioned journal outside the SQLite file (temp + flush + atomic replace), fail closed when file state may have changed, and expose operation IDs (`202 Accepted` + read-only status endpoint, never `ai-safe`) with frontend states `starting/running/succeeded/failed/outcome-unknown` and duplicate rejection.
   - Deliverables: the supervised operation record (awaited once, shared through a watch channel or journal); the supervisor-owned settlement permit that every shutdown path (HTTP shutdown, Tauri exit, restore-triggered) awaits before `DbWorker::close`, plus a bounded supervisor join in the quit path; `data/restore-journal.json` documented in ADR-005 and combined with `assess_restore_leftovers` at startup; the status endpoint; and a shell-level recovery status shown before the server starts (the HTTP status endpoint cannot serve when startup refuses). *(Superseded by [RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md](RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md) §8, §9.1 and §9.2: the bounded supervisor join is replaced by gate-owned settlement in `RestoreGate` (state in `GateState`, the restore task's single handle in a `tokio::sync::Mutex` slot; the `DbWorker` is never in that slot), with settlement completed by the restore task or, on its panic or cancellation, by the shutdown owner (no watchdog; a `TimedOut` handle is never completion, and the process panic hook requests `Quit` so the owner still runs). The pipeline entry `perform_native_restore` is test-only; the restore journal is replaced by `data/restore-control.sqlite`.)* Round 7: `Settled` is published only on `Completed`, by the restore task itself; on `Panicked`/`Cancelled` the shutdown owner publishes `Idle { last: Some(NeedsRecovery) }` only (never `Settled`), and it stores the settlement before notifying waiters.
   - Tests: panic/failure injection at every stage through `RestoreFileOps` in `src-tauri/tests/backup_restore/{rollback,swap,reopen,cancel}.rs`; startup journal decisions; `route.rs` for 202/status/duplicate and caller disconnect.
   - Failure modes: a panic after the DB was closed or moved must end in `needs_recovery` with no empty-DB start; a panic that releases the inner permit must not let shutdown close the DB before the restore task's recovery settles; a lost HTTP response must not read as failure; a duplicate operation ID must not start a second restore.

5. **Test hygiene:** unique temp roots per test (no PID-keyed paths or reused Windows temp names), no cross-test dependence on process-global gates where avoidable, and cleanup on every exit path.

**Architecture update (2026-12-21; status reconciled 2026-12-24): [ADR-061](adr/ADR-061-sqlite-native-restore-and-control-ledger.md).** The normal restore path is rebuilt around SQLite's Online Backup API with generation identity and one minimal SQLite control ledger (`data/restore-control.sqlite`), backed by two independently audited Windows feasibility spikes. This **extends** P1.4/P2.1: the filesystem swap, the manual WAL/SHM moves and the two restore JSON files are superseded for the normal path, while the narrowly scoped exceptional recovery path remains. Package 1 is independently **APPROVED** at `86c1d09` and `POST /api/backup/restore` invokes the native restore path; the release gate remains blocked until Package 2 (admission, ownership and shutdown) and Package 3 (status and frontend reconciliation) complete and pass audit. Activation Cleanup now concludes Package 2: legacy `perform.rs` and `RestoreOperation::new` are deleted there, after the remaining meaningful legacy tests are ported to `native.rs`, rather than after Package 3. The authoritative plan is [RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md](RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md). **Superseded by this update:** retaining the Bun-created legacy backup fixture and its restore test (the Phase 0 item, the coverage mapping, the §12 matrix row and the §17 summary), the pre-011 attachment compatibility paths, the visual-page v1/`mindmap` compatibility and the `mindMap` block alias, and the two restore JSON records. The historical text is kept for the record; it no longer governs.

**Gate:** `cd src-tauri && cargo fmt --all -- --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked && cargo test --release --locked`; all restore/backup/lifecycle tests pass in debug and release; on-disk recovery assertions pass on Windows; no request can enter a swap after shutdown closes admission.

### Phase 2 - Desktop and frontend correctness and durability

Reconciled against `74163cb` (2026-12-21). Each item states its source evidence, the smallest complete change, its tests and its failure modes. Browser-mode Playwright cannot exercise the real Tauri ACL (`RTWiki.exe --browser --no-open` runs without the shell), but `tests/browser/close-dialog.pwspec.ts` proves the app's Tauri-facing React can be driven with an injected fake bridge - reuse that pattern instead of adding sleeps.

**Entry gate:** Phase 2 starts only after the Phase 1 results have been independently accepted on the actual implementation baseline - the commit this phase branches from - not on the strength of a historical completion report. Record the accepted Phase 1 report, its baseline commit and the independent reviewer in the Phase 2 kickoff, and re-run any Phase 1 acceptance evidence that does not name that baseline.

1. **A1 - Loopback capability and honest native errors.**
   - *Evidence (re-verified at `74163cb`):* `src-tauri/capabilities/remote-loopback.json` grants `core:event:default`, **six** window permissions (`allow-start-dragging`, `allow-minimize`, `allow-toggle-maximize`, `allow-is-maximized`, `allow-hide`, `allow-close`) and the app permission `close-dialog` (which allows `close_dialog_ready`, `resolve_close_request`, `get_close_behavior`, `app_ready`, `restart_server` - `src-tauri/permissions/close-dialog.toml`); `autostart:*` and `notification:*` exist only in `default.json`. Tauri 2 applies a capability without a `remote` block to bundled code only ("By default the API is only accessible to bundled code shipped with the Tauri App" - Tauri 2 capabilities docs), and this webview loads `http://127.0.0.1:<port>`, which Tauri classifies as remote (already documented in `tests/desktop-chrome-capabilities.test.ts`). `src/web/services/native-bridge.ts:27-74` catches every plugin error and returns `false`/`{available:false}`; `sendNativeNotification` calls `notify.sendNotification(...)` at `:69` without awaiting an observable result - the Tauri JS API returns `void` (`node_modules/@tauri-apps/plugin-notification/dist-js/index.d.ts:648`), so delivery is not observable and must not be promised.
   - *Change:* (a) add `autostart:allow-enable`, `autostart:allow-disable`, `autostart:allow-is-enabled`, `notification:allow-notify`, `notification:allow-request-permission`, `notification:allow-is-permission-granted` to `remote-loopback.json` (identifiers verified in `src-tauri/gen/schemas/desktop-schema.json`); do not add `core:default` - keep the grant least-privilege. (b) Replace the swallowed catches with a typed outcome (`{ok:true;...} | {ok:false; reason:'unsupported'|'denied'|'failed'; message:string}`) and keep `isNativeMode()` unchanged. For notifications define success honestly: `ok:true` means only "permission is granted and `sendNotification` was invoked and returned without an observable synchronous error" - the `void` API cannot establish that the OS accepted or delivered it, so the UI says "Notification requested", never "sent" or "delivered", and no confirmation is required. (c) `settings-workspace.tsx::handleAutostartToggle` shows the reason beside the switch instead of silently returning; `os-notify.ts` falls back to the browser notification only for `unsupported` and reports `denied`/`failed` once (not once per 30 s scheduler tick).
   - *Tests:* extend `tests/desktop-chrome-capabilities.test.ts` with a `REQUIRED_PLUGIN_PERMISSIONS` list asserted against **remote-loopback.json** (keep the six window permissions explicit); add `tests/native-bridge.test.ts` (`mock.module` for the two plugins: success, denial, throw; assert a synchronous throw from `sendNotification` becomes `failed` and never escapes); extend `tests/settings-workspace-load-errors.test.ts`. The real ACL grant is a desktop smoke item: toggle autostart and send a test notification in the packaged app.
   - *Failure modes:* permission in `default.json` but not remote (still silently denied); a plugin missing at runtime must read `unsupported`, not `denied`; a notification failure must never break the scheduler tick; treating a `void` call as confirmed delivery.
   - *Gate:* `bun test tests/desktop-chrome-capabilities.test.ts tests/native-bridge.test.ts tests/settings-workspace-load-errors.test.ts && bun run typecheck && bun run lint`.
2. **A2 - One owner for the port restart.**
   - *Evidence (re-verified at `74163cb`):* `restart_server` (`desktop/backend.rs:444-494`) validates the port, rebinds through `restart_on_port` (`shell/backend/embedded.rs:120-171` - the replacement listener is bound before the old one is touched, and the old one is drained after install), updates `ShellState.port` (`:465-469`) and then navigates the window (`:474-485`). `server-settings-api.ts:147-160` then polls `http://127.0.0.1:<newPort>/health` from the **old** origin; the response carries `Cross-Origin-Resource-Policy: same-origin` (`http/middleware/headers.rs:75`) and no CORS headers, so the old origin cannot read it and `healthOk` can never succeed for a changed port. `settings-workspace.tsx:368-386` then assigns `window.location.href` itself.
   - *Change:* (a) `restartServerOnPort(port)` becomes `await invoke('restart_server', { port })` returning `void`; delete `healthUrl`, `healthOk`, `serverBaseUrl` and the extra navigation. The caller sets `restarting` before invoking and clears it only on a thrown error - a successful restart navigates the webview, so the invoke reply may never arrive. Show the Rust error text, which already names where RTWiki is still reachable.
   - (b) Current Rust behaviour (verified at `74163cb`): `restart_server` calls `restart_on_port` (`desktop/backend.rs:462`), stores the returned `bound` port in `ShellState.port` (`:465-469`) and navigates the window (`:474-485`). It does **not** probe the new listener before navigating - `health_ok` is used only on other paths (`:1,266,275,369`). `install` already starts serving the replacement (`shell/backend/listener.rs:130`) before it cancels the old listener (`:136-140`), so the readiness check belongs **inside that window**: after the replacement serve task starts (`:130`) and before it is published as current (`:134-135`) or the old listener is cancelled (`:136-140`), run the bounded `health_ok(port)` probe on `spawn_blocking` (it is a real `GET /health` requiring 200, `desktop/health.rs:61-67`). On failure, cancel and settle the replacement, do not publish the replacement port, keep the existing published port and listener current, and return a typed `ReplacementNotReady`; `restart_on_port` maps it to a refusal naming the still-live old port and `restart_server` does not navigate. The healthy listener is therefore never retired for an unready replacement, and no second rebind is needed. `ShellState.port` remains the single authoritative live port, written only after a successful install; readiness is Rust's, never a cross-origin frontend poll. `on_navigation` is pinned to that live port through `is_allowed_navigation` (`lib.rs:130-147`), so the new origin is allowed and the old one is not.
   - (c) Rebind succeeded but navigation failed: the old listener has been drained and accepts no new connections, so the old WebView is **terminal** - its page can no longer reach any server, and reloading its URL cannot recover it. Rust retries `window.navigate(newUrl)` a bounded number of times; if it still fails it must surface a native main-thread dialog with the live URL and two honest actions, "Open in browser" (`open_in_browser(bound)`) or "Quit RTWiki". It must never return `Ok` and leave the window silently dead. The command's `Err` is only useful while the old page is still alive (navigation failed), so its text must state that RTWiki now listens on the new port and that the window could not be moved.
   - (d) Once the new origin has been navigated to, never serve the old origin again, and do not offer a retry from the old page: the recovery paths are the pre-navigation rebind in (b), the native dialog in (c), reopening RTWiki, or opening the new URL in a browser.
   - *Tests:* update `tests/restart-design.test.ts` and `tests/settings-workspace-load-errors.test.ts` (both read or stub these names); add a jsdom test asserting `invoke` is called once with the port and no `/health` fetch happens. The rebind/refusal half is unit-tested in `shell/backend` (`restart_on_port`); the navigation-failure recovery and the terminal old WebView are desktop smoke items with a recorded checklist result.
   - *Failure modes:* navigation suppressed by `on_navigation` (pinned to the live port - the existing `navigation_is_limited_to_the_bundled_origin_and_the_live_loopback_port` test covers `is_allowed_navigation`); invoke rejects after a refusal because the port is in use (the old server is still healthy and the message must say so); a double click must not start two rebinds (the backend serialises on the `restart` mutex, the UI must also disable); treating a successful rebind as a successful navigation.
   - *Gate:* `bun test tests/restart-design.test.ts tests/settings-workspace-load-errors.test.ts && bun run typecheck && cd src-tauri && cargo test --locked --lib shell::backend`.
3. **A3 - CloseDialog busy state.**
   - *Evidence:* `close-dialog.tsx:90-104`: `choose()` sets `busy = true`; the success path awaits the settings write and `resolve_close_request`, then `close()`, and never resets `busy`. After "Minimize" hides the window, the next close request opens a dialog whose buttons are all disabled/loading. The readiness handshake is deliberately two-stage (`:39-41` before `listen`, `:64-66` after it resolves) - awaiting `listen` first would reintroduce the boot gap the comment describes, so that part is **not** a defect.
   - *Change:* reset `busy` in a `finally` (and on modal close), keep the two-stage handshake, make `cancel()` await its invoke for testability, keep the error text.
   - *Tests:* extend `tests/browser/close-dialog.pwspec.ts` (fake bridge): minimize, emit a second close request, assert the buttons are enabled again; add a failure case asserting the error is shown and `busy` is reset.
   - *Failure modes:* a lost `resolve_close_request` reply wedging the prompt (Rust releases the prompt flag before acting); state updates after unmount (keep the `disposed` guard).
   - *Gate:* `bun --bun x playwright test tests/browser/close-dialog.pwspec.ts && bun run typecheck`.
4. **A4 - Backend lifecycle is authoritative in Rust and has a frontend.**
   - *Evidence (re-verified at `74163cb`):* Rust defines `backend:error` (`desktop/lifecycle.rs:20`, emitted by `report_error` at `:29-32`; the only production caller is the startup-failure path `desktop/backend.rs:111`) and `backend:stopped` (`lifecycle.rs:22`, emitted once in the shutdown watcher `desktop/backend.rs:237-239`). **`backend:crashed` does not exist at HEAD** - the earlier audit named it at `lifecycle.rs:24-28`, but that reference is stale; a crash must be represented as a state/cause, not a separate event. `src/web` has no listener for any of them and there is no queryable lifecycle state.
   - *Change:* make Rust authoritative for lifecycle state, transition ordering and shutdown cause; the frontend renders, never infers.
     - A `BackendLifecycle` record in the shell state: `{ transitionId: u64, state: 'starting' | 'running' | 'stopping' | 'stopped' | 'failed', cause: 'startup' | 'user-stop' | 'restore' | 'crash' | 'error' | 'exit', message?: string, at }`. `transitionId` increments under one mutex on every change, so snapshots and events share one monotonic order.
     - One event `backend:lifecycle` carrying the record. `backend:error` and `backend:stopped` are superseded (nothing listens today, so there is no compatibility cost); a crash is `state: 'failed'` with `cause: 'crash'`. The cause is recorded where the action starts - `/api/shutdown` is `user-stop`, the restore supervisor is `restore`, a panic/abort is `crash` - not guessed from an HTTP status in the frontend. `CancellationToken` carries no cause (`core/state.rs:82`), so cause assignment and cancellation happen in one critical section: `begin_shutdown(cause)` locks the cause slot, `get_or_insert`s the cause and cancels the token before releasing the lock. The first initiator therefore owns the cause; restore, HTTP shutdown and failure paths that arrive later append to `sources` and can never overwrite it. `stopping` is entered once, a deferral is recorded as a stage of that same transition (not a new cause), and the shutdown watcher is the only writer of the terminal `stopped`/`failed` transition, from the settled `ShutdownOutcome`.
     - A queryable snapshot command `get_backend_lifecycle` returning the record. The listener module mounts at the App root, registers the event listeners, then requests the snapshot and applies it only when its `transitionId` is greater than the last applied one - an older snapshot must never overwrite a newer event, and a late event must never overwrite a newer snapshot.
     - Expected vs unexpected is read from the record's `cause`, never from a React ref: a ref dies on WebView reload, so after a reload an intentional stop would look like a crash (or the reverse). Across reloads the state is recovered from Rust, and `restore`-triggered stops are distinguished from `user-stop` and from unexpected failure by cause alone.
     - Show a recovery overlay for `failed`, and for `stopped` only when `cause` is neither `user-stop` nor `restore`. Do not offer "Reload": the page's own origin is served by the backend that just stopped, so a reload shows a connection error. Honest actions: "Quit RTWiki" through a dedicated shell command (expose the existing internal `quit_app` as a Tauri command; do not reuse the dialog-only `resolve_close_request`), and "Dismiss" for `error` while the backend is still serving. Never double-show it for a user-requested Stop Server (App renders its terminal screen) or a successful restore (the backup panel renders its outcome).
     - Capability accounting: `get_backend_lifecycle` and `quit_app` are new app commands and must be granted from the loopback origin. Either extend the existing `close-dialog` permission in `src-tauri/permissions/close-dialog.toml` (the capability already lists it) or add `src-tauri/permissions/backend-lifecycle.toml` and list that new identifier in `remote-loopback.json`; `core:event:default` already permits the event listener.
   - *Tests:* extend the fake-bridge pattern of `tests/browser/close-dialog.pwspec.ts` in a new `tests/browser/backend-lifecycle.pwspec.ts`: each state, expected vs unexpected stop, a snapshot-only case (state returned with no event emitted) and a stale snapshot arriving after a newer event (asserted not to overwrite). Rust unit tests cover transition-id monotonicity and cause assignment.
   - *Failure modes:* overlay over the Stop Server screen; listening when the bridge is absent (guard `isNativeMode`); payload type mismatch; relying on events alone so a crash that happened before the listener is invisible; a snapshot overwriting a newer event; a React ref standing in for Rust state across a reload.
   - *Gate:* `bun --bun x playwright test tests/browser/backend-lifecycle.pwspec.ts && bun run typecheck && bun run lint && cd src-tauri && cargo test --locked --lib desktop::`.
5. **A5 + P2.7 - One transport, with the restore-specific acceptance preserved above it.**
   - *Evidence (re-verified at `74163cb`):* `pages-api.ts` has 22 `res.json()` sites, several on error paths that parse JSON unconditionally (`:300`, `:305`, `:319`, `:333`; `readErrorMessage` at `:71-78` does fall back on non-JSON); `schedule-api.ts:18-25` and `server-settings-api.ts:66-73` each re-implement error parsing; `trash-view.tsx` has six raw fetches. **The restore path is no longer the generic-mapping defect the earlier audit described:** `backup-api.ts` preserves the server's `{error, reason}` (`:155-181`), treats any 202 as acceptance even with a malformed body and keeps the submitted operation id (`:162-179`), returns `null` (outcome unknown) on a network failure (`:182-184`), and validates status records (`:202-248`); `tests/restore-operation.test.ts` covers all of it.
   - *Change:* (a) one `src/web/services/http.ts` with `requestJson<T>()`, `requestForm<T>()`, a typed `ApiError {status?: number; code: string; message: string; retryable: boolean}`, safe body parsing (JSON → text → empty), `AbortSignal` plus named timeouts (`READ_TIMEOUT_MS`, `MUTATION_TIMEOUT_MS`, no timeout for backup/restore), and retry only for idempotent reads (never create/move/delete/import/backup/run/restore). The primitive exposes the status and the raw text before parsing, so a caller with acceptance semantics decides for itself - a parse failure must never turn a 2xx into a hard failure.
   - (b) Convert every service and feature API client (`pages-api`, `backup-api`, `schedule-api`, `import-api`, `server-settings-api`, `file-note-api`, `page-history-api`, `attachment-upload`, `shutdown-client`) and the raw fetches in `trash-view.tsx`; keep diagnostics' fire-and-forget posts and `use-build-update`'s `cache:'no-store'` probe on explicit no-throw variants.
   - (c) Keep `PageVersionConflictError` mapping in `pages-api.ts` (409 today, `code` once item 12 lands).
   - (d) `backup-api.ts` keeps its own acceptance/status layer on top of the transport: a submitted restore id survives malformed responses, disconnects and uncertain acceptance; a 202 is never turned into a hard failure; `fetchRestoreStatus` keeps its `operation | none | unknown | invalid | unreachable` kinds. The transport must not collapse these into `ApiError`.
   - (e) Validate a small critical set with the installed zod 4.6.7 (page list/document, backup overview, desktop settings, restore status); a mismatch is never a silent cast. Separate the two cases: for a read-only response it is `ApiError` code `invalid_response`; for a mutation that may already have applied it is an ambiguous outcome, never a hard failure or an automatic retry. In particular `startRestore` keeps its 202 acceptance (`outcome-unknown` with the submitted id), `fetchRestoreStatus` keeps its `invalid` result rather than throwing, and the restore hook stays unresolved until a trustworthy status arrives - restore status validation stays in `backup-api.ts` above the shared layer (d). Page summary/document schemas land with P2.2 (Phase 3 item 1).
   - *Tests:* new `tests/http-transport.test.ts` (mock fetch: non-JSON 500 body, empty 204, malformed JSON, abort, timeout, network error, read retried, POST not retried, a 202 with a malformed body passed through to the caller); update `tests/pages-api-concurrency.test.ts` and `tests/settings-workspace-load-errors.test.ts`; **`tests/restore-operation.test.ts` stays green and is mandatory in the gate** - it is the proof that the generic layer did not swallow the restore contract. The server-side settings/backup/import tests (`tests/server-settings.test.ts`, `tests/backup-restore-settings.test.ts`, `tests/import-api.test.ts`) import `src/server` and are retired in Phase 0, so their transport cases move into the new test.
   - *Failure modes:* retrying a non-idempotent request; parsing a 204 as JSON; a timeout aborting a caller-owned signal; losing the 409 latch through the generic mapping; turning a 202 or a disconnect into a restore failure.
   - *Gate:* `bun test tests/http-transport.test.ts tests/restore-operation.test.ts tests/pages-api-concurrency.test.ts tests/settings-workspace-load-errors.test.ts && bun run typecheck && bun run lint`.
6. **A6 - BackupOverview and version-based selection.**
   - *Evidence:* the Rust overview includes `prePreset` (`features/backup/routes.rs:216`, shape `{filename, byteSize, modifiedAt, path}` asserted by `src-tauri/tests/backup_api/routes.rs:51-77`); the TS interface omits it (`backup-api.ts:33-38`). `use-pages-controller.ts:277-287` compares only `updatedAt` with `!==` and then replaces `selectedPage` wholesale - an older list response with a different timestamp can overwrite newer content.
   - *Change:* add `prePreset` and render the snapshots as recovery points in `BackupPanel` (the inspect/restore routes already accept their filenames; label them as pre-preset timetable snapshots - they have no `slot`). Replace the inequality comparison with monotonic version reconciliation: replace the selected document only when `updated.version > selectedPage.version`; equal is a no-op; older is ignored. Never copy a summary over the selected document - compare the summary version with the cached document version and refetch instead (Phase 3 item 1 replaces this mechanism; do not keep two). Dirty-editor protection: if the selected page's editor has unsaved changes, do not replace its content on a newer version - surface "changed elsewhere" and let the conflict protocol (item 9) own it.
   - *Tests:* a new `tests/backup-panel.test.ts` for the field (the existing backup tests import `src/server` and are retired in Phase 0); extend `tests/search-phase3-controller.test.ts` for version-based selection sync, including an older response arriving after a newer one and a dirty editor.
   - *Failure modes:* treating `prePreset` as a regular slot; a stale summary overwriting newer document content; clobbering unsaved editor content.
   - *Gate:* `bun test tests/backup-panel.test.ts tests/search-phase3-controller.test.ts && bun run typecheck`.
7. **P2.4 - Load sequencing and one cancellation owner.**
   - *Evidence:* `loadPages` checks the sequence token in `.then()` (`:219`) but its `.catch()` (`:224-229`) checks only abort/name; `refreshPages` (`:315-318`) creates an `AbortController` and never stores it in `searchAbortRef`; the selected-page sync uses `updatedAt`.
   - *Change:* one `beginLoad()` owner `{seq, controller}` shared by the initial load, search and refresh: it aborts the previous controller and increments the token; every path (success, error, finalisation) checks `seq === owner.seq && !signal.aborted`; the search debounce timer and abort share the same cleanup; `refreshPages` stores its controller in the same ref as search, so a later search aborts an earlier refresh and vice versa. Finalisation (clearing `loading`) is owned by the newest request only. All state setters are guarded after unmount. With P2.2, the selected document fetch gets its own owner keyed by page id.
   - *Tests:* extend `tests/search-phase3-controller.test.ts` (it already covers sequence tokens protecting a new page) with: a stale success and a stale error resolved after a newer request (neither mutates pages/loading/error); **refresh-vs-search** (a refresh in flight, then a search - the refresh response must not overwrite the search); **stale finalisation** (an older request finishing must not clear a newer request's loading state); and **unmount** (no state update after unmount).
   - *Failure modes:* an older cleanup aborting the newer request; a debounce timer surviving a page change; an older request's finalisation clearing a newer load's spinner.
   - *Gate:* `bun test tests/search-phase3-controller.test.ts && bun run typecheck`.
8. **Autosave flush handshake (P2.5 part 1) - one native close-request state machine.**
   - *Evidence (re-verified at `74163cb`):* App holds the one flush gate in `flushRef` (`App.tsx:156`) exposed as `flushQuietly` (`:170`), but the close paths do not await it: `close-dialog.tsx:79-104` resolves quit/minimize directly, `window-chrome.tsx:120-129` hides/closes directly, the tray Quit menu calls `quit_app` (`desktop/tray.rs:62`), and the Stop Server confirmation (`App.tsx:519-536`) calls `requestShutdown` without a flush. The existing protocol is only a fragment: `rtwiki:close-request` carries no payload, `resolve_close_request { action }` has no request id (`desktop/window.rs:159-176`), the only state is `close_prompt_open: Mutex<Option<Instant>>` with a 10 s grace (`desktop/state.rs:172`, `lib.rs:102-128`), and tray quit bypasses the prompt entirely.
   - *Change:* implement ONE Rust-owned state machine shared by window close, tray quit and Stop Server. Do not add a second ad-hoc path for Stop Server.
     - **States and ownership.** `idle → pending { requestId, attemptId, revision, sources, effectiveAction, acked, deadline, stopAttempted, retryAllowed } → resolving { requestId, attemptId, revision, action, outcomeUnknown, retryAllowed } → idle`, or the process exits. `retryAllowed` is false except after a reconciliation back to pending (an `unknown` observation, or a `failed` observation once the backend is proven running), and `outcomeUnknown` is meaningful only in `resolving`. `stopAttempted` becomes true when a Stop Server authorization is accepted and stays true after it reconciles back to pending. `retryAllowed` gates only a Stop Server retry once `stopAttempted` is true: an initial-pending flush retry before any authorization or POST needs no flag, and neither does any quit/minimize retry. Rust owns the single pending slot and allocates `requestId` from a process-wide monotonic counter that is never reused, so "newer" is well-defined even across a WebView reload; `attemptId` is a second monotonic counter that increments on every retry of that request, and `revision` increments on every change to the record (join, intent change, ack, authorize, complete, keep-waiting, expiry), so snapshots and events have one total order `(requestId, attemptId, revision)`. The frontend owns only the flush attempt and its UI; it never invents an id. The diagram's names are internal: the authoritative wire contract is the `get_close_request_state` shape below, and internal fields such as `acked`/`deadline` may differ from the serialized `ackedAt`/`expiresAt` only through explicit serialization.
     - **Entry points.** Window `CloseRequested` for every saved behaviour (minimize, quit and ask - Rust always asks the frontend first), tray Quit, and in-app Stop Server. Stop Server obtains a request through `begin_close_request { source: 'stop-server' }`, which returns the allocated `{ requestId, attemptId, revision }` (or the pending key it joined) and emits the same event, so it uses the same id sequence and pending slot. The **frontend** still issues the actual shutdown request - it owns the token from `fetchShutdownToken()` and today calls `requestShutdown()` directly at `App.tsx:519-536` - but never before Rust has authorized it: after the flush it calls `authorize_stop_request { requestId, attemptId }`, which is accepted only from `pending` with matching ids **and `effectiveAction == 'stop-server'`**. If tray Quit superseded Stop Server, it refuses with `{ accepted: false, reason: 'intent-changed', effectiveAction }`, and the frontend updates to the new intent instead of posting. On acceptance it moves the request to `resolving` and answers `{ accepted: true }`; only then does the frontend POST `/api/shutdown`, and it then calls `complete_stop_request { requestId, attemptId, observed }` with `observed: 'accepted' | 'failed' | 'unknown'`, where `failed` is a definite non-2xx HTTP answer and `unknown` is any transport error, timeout or lost response. A duplicate authorization is refused by the `resolving` state, so it can never initiate a second POST. Authorization starts the same bounded reconciliation as acceptance: if no `complete_stop_request` arrives by the deadline, Rust re-reads its lifecycle - shutdown evidence settles the request as started and clears it, while a provably running backend with no shutdown begun returns it to pending with `retryAllowed: true`. If the authorization reply is lost (or the WebView disappears before the POST), the frontend must not POST: it calls `get_close_request_state`, then either waits for that reconciliation or retries only once the record is pending with `retryAllowed`. A stale dialog's ids no longer match, so it can never initiate the shutdown. Cancel resolves `cancel`. Rust's shutdown watcher then stops the backend and writes the terminal lifecycle transition using the already-owned cause (`user-stop` here, recorded by `begin_shutdown`; item 4) - it never assigns or overwrites a cause. A shutdown started by another HTTP client has no frontend to flush and deliberately stays outside this machine. OS-initiated exit (`ExitRequested`) deliberately stays outside the machine: best-effort flush within the OS window, never blocking OS shutdown, recording what was pending for the next start.
     - **Ambiguous shutdown acceptance.** The POST can succeed while its response is lost, so `complete_stop_request` reconciles against Rust's authoritative lifecycle instead of trusting the caller. It is accepted only in `resolving` for the authorized attempt, and every `(observed, evidence)` pair has a defined result. Evidence is `shutdown-started` (the `shutdown_signal` is cancelled - the route cancels it before answering 202 (`features/system/shutdown.rs:110`) - or the lifecycle is `stopping`/`stopped`, including a restore-deferred sequence), `backend-running` (`shutdown_signal` not cancelled and lifecycle `running`), or `unproven` (neither). With `shutdown-started`, `accepted`, `failed` and `unknown` all settle as started and clear: the shutdown is authoritative whatever the caller saw. With `backend-running`: `failed` returns to pending with the error and a retry; `unknown` stays `resolving` to the end of a bounded reconciliation window and then returns to pending with `retryAllowed: true` (nothing re-POSTs automatically); `accepted` stays `resolving` because a 202 without a cancelled signal is a contradiction still being reconciled, and at the deadline it is marked `outcomeUnknown` with no retry. With `unproven`, every observation stays `resolving` and re-reads the authoritative state until the deadline. `outcome-unknown` is not a new state: at the deadline the record stays `resolving` with a named `outcomeUnknown: true` flag and `retryAllowed: false`. It keeps reconciling on lifecycle transitions - it clears as started when shutdown evidence appears, and returns to pending (with retry allowed) if the observation was `failed` or `unknown` and the backend is later proven running; an `accepted` observation stays marked even when the backend is later proven running, because a 202 without a cancelled signal is a contradiction that must not invite a re-POST. `get_close_request_state` reports the record with `outcomeUnknown` and `retryAllowed`; while it is set, only `complete_stop_request` (matching ids), the read-only `get_close_request_state` and `force_quit` are accepted - cancel, retry, keep-waiting and authorize are refused exactly as the preconditions say, and new close triggers are ignored rather than starting a second request. The frontend never re-POSTs; `get_backend_lifecycle` and `get_close_request_state` are the read paths. *(Superseded in part by [RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md](RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md) §9.2, `F7`: `ShutdownIntent` replaces `AppState::shutdown_signal`, so shutdown evidence is a recorded intent or `ShutdownState`, not a cancelled token.)*
     - **Emission and acknowledgement.** Rust emits `rtwiki:close-request { requestId, attemptId, revision, sources, effectiveAction }`; the frontend calls `ack_close_request { requestId, attemptId }` immediately, then starts the bounded flush and shows progress. The ack is what distinguishes "never received" from "still flushing".
     - **Resolution (quit, minimize, cancel).** Only after a successful flush the frontend answers `resolve_close_request { requestId, attemptId, action: 'quit' | 'minimize' | 'cancel' }`; Stop Server uses the authorize/complete sequence above instead.
     - **Command preconditions (identifier match plus state).** Every command returns `{ accepted: boolean, reason? }`: `ack_close_request` - `pending`, matching request + attempt (a duplicate ack is idempotently accepted); `authorize_stop_request` - `pending`, matching request + attempt, `effectiveAction == 'stop-server'`; `complete_stop_request` - `resolving`, matching request + attempt, authorized stop (a duplicate while resolving is a no-op; once settled it is refused as out-of-state and the frontend reconciles with `get_close_request_state`; it never starts a POST); `keep_waiting_close_request` - `pending`, matching request + attempt; `resolve_close_request` - `pending`, matching request + attempt, action == `effectiveAction` or `cancel`; `retry_close_request` - `pending`, matching request only, and refused while `resolving` so it can never invalidate an authorized shutdown; when `effectiveAction == 'stop-server'` and `stopAttempted` is true it also requires `retryAllowed` (the UI disables that retry until reconciliation proves no shutdown began), while an initial-pending retry before any authorization, and every quit/minimize retry, needs no flag; `get_close_request_state` - read-only, any state; `force_quit` - any state, but it runs the ordinary quit path (the escape hatch, not a resolution). Late or out-of-state answers are ignored and logged - they can never act on a newer request.
     - **Duplicates, concurrency and intent changes.** Sources rank `quit` > `stop-server` > `minimize` (`cancel` is always available). While a request is pending, a second trigger joins it (`sources` gains the source) instead of allocating a new id, and Rust recomputes `effectiveAction` and **re-emits** `rtwiki:close-request` with the same ids and the new sources/action. The frontend must update its dialog from that event and must not keep the first intent: a window-minimize request joined by tray Quit can never resolve as minimize, because Rust rejects a resolution whose action is not the current `effectiveAction`. After Rust begins quitting, new triggers are ignored by the `quitting` latch.
     - **Cancellation.** Cancel resolves the pending request with no window action; Rust returns to idle and stays open. A cancel arriving after a quit resolution is a late answer and is ignored.
     - **Timeout and "Keep waiting".** A flush failure or timeout keeps the app open with the unsaved-work error. Rust's deadline never turns into a silent hide or quit: it marks the request unanswered and the UI offers "Keep waiting", "Retry flush", "Cancel" and "Force Quit" (a native fallback dialog does the same when the WebView never acks). "Keep waiting" calls `keep_waiting_close_request { requestId, attemptId }`, which extends the deadline by one TTL, up to a total `CLOSE_REQUEST_MAX_WAIT` (the UI shows the remaining time); after the cap only Retry, Cancel and Force Quit remain. The existing `CLOSE_PROMPT_GRACE` remains only the dialog-claim duplicate guard, not an exit fallback.
     - **Expiry.** An unanswered request expires after a bounded TTL (grace plus the flush bound, one named constant). Rust clears the slot and emits `rtwiki:close-request-expired { requestId, attemptId, revision }`; a late ack/resolve for it is rejected by id. On that event (or on `accepted: false`) the frontend closes the close dialog - the unsaved-work banner stays - and returns to idle, with no hidden quit; the user can press close again.
     - **Missing ack / disconnected WebView.** A reload or crash is detected by the ack timeout and by the `close_dialog_ready` re-arm, which keeps today's semantics of clearing a stale prompt. Rust never hides or quits because the frontend vanished: the request stays pending, then expires; the tray Force Quit is the escape hatch. `close_dialog_ready` is the readiness proof before any request is emitted.
     - **Reconciliation after a reload: `get_close_request_state`.** Returns `{ pending: null, lastRequestId, lastAttemptId, lastRevision }` or `{ pending: { requestId, attemptId, revision, state: 'pending' | 'resolving', sources, effectiveAction, action: 'stop-server' | null, ackedAt: string | null, expiresAt: string, outcomeUnknown, stopAttempted, retryAllowed } }`. This shape is the single source of truth for the frontend; Rust's internal record may use different names only through explicit serialization. It is called on module mount, after each `close_dialog_ready`, and after every `accepted: false`. Every snapshot or event applies only when its key `(requestId, attemptId, revision)` is greater than the last applied key - this orders older attempts and intent changes within one attempt, not only older request ids. An empty snapshot means no request is pending: it clears the dialog only when `lastRequestId` is at least the held request's id (and, when equal, `lastAttemptId` is at least the held attempt, and then `lastRevision` is at least the held revision), and is otherwise stale and ignored. If a pending request exists and the frontend holds none (a reload), adopt it - reopen the dialog and ack again; if the frontend holds one that is no longer pending, close the dialog and return to idle.
     - **Retry and attempt identity.** Retrying calls `retry_close_request { requestId }` (no attempt id: the current request id is enough, and the increment invalidates every earlier attempt); it is refused while the request is `resolving`, so it can never invalidate an authorized shutdown. For Stop Server it is also refused once `stopAttempted` is true unless `retryAllowed`; the initial-pending flush retry is not gated. Rust increments `attemptId`, re-emits the request and rejects any answer carrying an older attempt. The frontend tags each flush promise with its attempt and applies a result only for the current one, so a delayed result from the first attempt can never resolve the retried request. A second failure keeps the dialog open; only Force Quit or Cancel leaves it.
     - **Hidden window.** A tray-triggered request first shows/unminimizes the window (`show_main`) so a save failure is visible - the error UI cannot appear in a hidden window. The window stays visible after a failed flush and may hide only on a successful minimize resolution.
     - **Force Quit scope.** Force Quit bypasses only the autosave flush handshake and the in-app dialog. It reuses the ordinary quit path (`quit_app` → `graceful_shutdown`), so it never bypasses the Rust database/restore safety barriers: a restore in progress still defers the shutdown and RTWiki stays open with the reason. No Force Quit path may call `app.exit`/`process::exit` directly, and no UI copy may promise unsaved work is saved.
     - **Wiring.** `CloseDialog` takes `flushQuietly` as a prop from `App.tsx` (`<CloseDialog flush={flushQuietly} />`; the gate lives at `App.tsx:156`/`:170`) and awaits it before resolving - no duplicated ref or module-level bridge. `window-chrome.tsx` stops reading the close behaviour itself and calls `appWindow.close()` (also removing one raw settings call P1.3 retires).
     - **Capability accounting.** `ack_close_request`, `begin_close_request`, `authorize_stop_request`, `complete_stop_request`, `retry_close_request`, `keep_waiting_close_request`, `get_close_request_state`, `force_quit` and the changed `resolve_close_request` signature are app commands that must be granted from the loopback origin: extend the `close-dialog` permission in `src-tauri/permissions/close-dialog.toml` (its description already covers the close dialog and the capability lists it), or introduce a dedicated permission file and list its identifier in `remote-loopback.json`. `core:event:default` already covers the event listeners. The A4 commands are accounted for in item 4.
   - *Tests:* `tests/pages-controller-flush.test.ts` for the bounded flush (a never-settling flush resolves at the timeout), `tests/autosave-controller.test.ts` for a flush during an in-flight save, and `tests/browser/close-dialog.pwspec.ts` with the fake bridge for: resolve-after-flush order; a stale `requestId` answer ignored; window-close and tray-quit joining one request with the dialog switching to quit (a minimize resolution is rejected); a failing flush keeping the dialog open with the error until Force Quit or Cancel; a retry with a new attempt id where the old attempt's delayed result is ignored; a stale dialog failing `authorize_stop_request` never POSTing `/api/shutdown`; an authorization refused because tray Quit changed `effectiveAction`; a duplicate authorization not causing a second POST; a lost POST response reconciling to started from the lifecycle instead of returning to pending; retry refused while an authorized stop is resolving; a lost authorization reply reconciled from the lifecycle; a Stop Server retry refused until `retryAllowed` after an attempted stop, while an initial-pending flush retry is allowed; "Keep waiting" extending to the cap and then expiry closing the dialog; `get_close_request_state` adopting a pending request after a reload and dropping a stale snapshot (older attempt, older revision, and an empty snapshot older than the held request). Rust tests cover id/attempt/revision ordering, join precedence, cause ownership, stop authorization and reconciliation, and a Force Quit during a deferred restore staying open.
   - *Failure modes:* a timeout or save failure hides/quits with unsaved work; a real save failure silently quits (keep the pending-flush banner and cancel or ask); a slow DB job holding the flush indefinitely; an OS-initiated exit hanging on the flush; a late answer acting on a newer request; Force Quit killing the process during a restore swap.
   - *Gate:* `bun test tests/pages-controller-flush.test.ts tests/autosave-controller.test.ts && bun --bun x playwright test tests/browser/close-dialog.pwspec.ts && cd src-tauri && cargo test --locked --test lifecycle && cargo test --locked --lib desktop::`.
9. **409 conflict resolution.**
   - *Evidence:* `pages-api.ts:23-24` keeps `observedVersions` and latches `conflictedPages`; `observePage` (`:55-58`) refuses to re-baseline a latched page; `updatePage` (`:242-245`) refuses every later write for that page with `PageVersionConflictError`; no UI clears the latch, and the existing comment explains why a list refresh must not clear it.
   - *Change:* one atomic, per-page serialized resolution operation in the API module - `resolveConflict(id, choice)` with a per-page in-flight lock, so two clicks cannot interleave:
     1. **Suspend ordinary autosave and freeze editing for the page.** The latch already makes `updatePage` throw; the autosave controller must also pause (not discard) its pending snapshot for the duration, and the page's editor is read-only until the operation settles (released in a `finally`).
     2. **Preserve the local unsaved snapshot and its edit generation.** Capture `{ pageId, offeredVersion, content, pageType, generation }` before touching the editor, where `generation` increments on every editor change for that page. The editor content is never cleared before the operation succeeds.
     3. **Fetch the current server version** with `GET /api/pages/{id}`.
     4. **Guard every apply on the generation.** If the generation changed while the operation was in flight (a second surface or a programmatic edit bypassed the freeze), do not apply the result: Reload must not replace the newer content, and Overwrite updates the conflict record with the returned server version but keeps the latch and the newer local content, reopening the bar as "newer edits not yet saved". Newer edits are never silently discarded.
     5. **Perform the explicitly authorized choice** - never an automatic retry:
        - **Overwrite server with mine:** `PATCH` with the freshly fetched `version` and the local content. On a second 409, refetch, keep the latch **and** the local content, update the bar with the newest server version, and stop - no loop.
        - **Reload server:** no write; replace the editor with the server document and adopt its version.
        - **Save mine as a duplicate page:** `POST` a new page with the local content. The original page, editor, unsaved state and observed version are untouched: `observePage` records the duplicate's own id only, the original stays latched, and the bar offers Reload next. Selecting the duplicate is a separate user action.
        - **Dismiss:** hide the bar, keep the latch and the snapshot.
     6. **Latch clearing is exact:** clear it only after Overwrite's write is confirmed *and* no newer edit generation exists, or after Reload's content is adopted. Set `observedVersions` from the server page **before** clearing it, so the next save cannot offer a stale version. A dismissal hides the bar but keeps the latch and the snapshot; duplication does not clear it; a second 409 does not clear it.
     7. Expose the conflict record `{ pageId, offeredVersion, serverVersion?, localContent, generation }` to the UI so the bar can show all three actions and the preserved content. A server-side 404 keeps the latch and the local content and offers duplicate.
   - *Tests:* `tests/pages-api-concurrency.test.ts` for the latch semantics and the resolution operation (overwrite clears only after success; a second 409 keeps both latch and content; reload adopts the server version; duplicate leaves the original latched and untouched; a newer edit generation during resolution is preserved - reload refuses to replace it and overwrite keeps the latch); a jsdom bar test for the three actions and dismiss.
   - *Failure modes:* clearing without a fresh version (the next save overwrites the other tab); an orphan duplicate when the create fails; re-baselining the original from a duplicate; an automatic retry loop on repeated 409.
   - *Gate:* `bun test tests/pages-api-concurrency.test.ts && bun run typecheck`.
10. **Post-restore exit and build-update gating.**
    - *Evidence:* `backup-panel.tsx:179-205` shows a terminal "reopen" message; the backend has stopped and `restart_server` cannot start it again (`BackendEntry::Stopped` → error, `desktop/backend.rs:492`; the owned backend also refuses at `shell/backend/embedded.rs:126-130`); `App.tsx:826` runs `useBuildUpdate()` unconditionally.
    - *Change:* (a) after a restore outcome, offer only "Quit RTWiki" through the shell quit path (the same dedicated command as item 4; clean exit, user relaunches). Do **not** attempt an in-place backend restart: that conditional option is removed from this plan until a separate authorized task specifies a fresh-backend shell command, its lifecycle tests and how a half-recovered database is refused. This supersedes the restart half of the §17.2 durability bullet. (b) `useBuildUpdate` returns false when `isNativeMode()` (assets are static beside the executable), with a comment.
    - *Tests:* a `use-build-update` unit test with a mocked native bridge; the restore exit path stays a desktop smoke item.
    - *Failure modes:* a Reload button that hits a dead origin; restarting the backend over a half-recovered database.
    - *Gate:* `bun test tests/build-update.test.ts && bun run typecheck`.
11. **Wall clock and DST robustness.**
    - *Evidence:* schedule data is local wall-clock text (`startTime HH:mm`, `date YYYY-MM-DD`, `dueDatetime YYYY-MM-DDTHH:mm`); `schedule-notifier.ts` builds `Date`s with `setHours` (`atTime`, `:63-68`) and sweeps only `MISSED_WINDOW_MS` (2 h, `:31`). A forward clock jump larger than 2 h silently skips every moment in the jump; a backward jump can make a moment due again (the fired ledger prevents the double fire, which is correct), and an ambiguous fall-back time is resolved by the JS engine, not by us. `Date#setHours` always interprets in the host zone, and `Intl.DateTimeFormat` with a `timeZone` only observes that zone for formatting - it does not change how `Date` arithmetic works. The fired ledger is `rtwiki.scheduler.fired.v1` in localStorage (`{key, at}`, 8-day cutoff, key `<sourceId>:<localDate>:<offsetMinutes>`).
    - *Change:* define the policy once in a pure module and inject the clock and a wall-time resolver that takes an explicit IANA zone.
      - **Offset search:** for the requested local date, derive the zone's UTC offset from `Intl.DateTimeFormat` formatting of probe instants spanning the date ±48 h (from `formatToParts`, or `timeZoneName: 'longOffset'` where supported), and collect the distinct offsets (normally two near a transition).
      - **Candidate instants:** for each offset `o`, compute `utc = Date.UTC(y, m-1, d, h, min) - o` and keep it only if formatting `utc` in the zone reproduces the requested fields exactly. Sort ascending.
      - **Local-date enumeration:** enumerate occurrences by local calendar date (increment the date fields, never add 24 h to an instant), then resolve each wall time. Never compute with `setHours`.
      - **Zero candidates = gap (spring forward):** fire at the transition instant - binary-search it to the minute between the candidate that formats before the requested wall time and the one that formats after it - while the dedupe key stays the requested local date/time. **Two candidates = overlap (fall back):** fire once, at the first (earlier) occurrence - the ledger guarantees the second occurrence is suppressed.
      - **Fired ledger semantics (persistent):** `at` is written once on first fire and never refreshed; entries older than 8 days are pruned on load and on persist; corrupt JSON clears the ledger; the key uses the local date, so an overlap's two instants share one key. **Restart behaviour:** load before the first sweep; a key already fired is skipped - including the second occurrence of an overlap and any re-fire after the clock moved backwards. **Clock-jump detection (monotonic):** track `lastWall = Date.now()` and `lastMono = performance.now()` each tick and on each resume event (`visibilitychange`, `focus`, `pageshow`), then compute `wallDelta` and `monoDelta`. A wall-clock change is `|wallDelta - monoDelta| > 3 × TICK_MS`; a suspend/sleep is `wallDelta > 3 × TICK_MS` (monotonic time may or may not advance while suspended, so elapsed wall time is the safe bound for missed moments). In either case widen the missed sweep by `wallDelta`, capped at 24 h, and report keys beyond the cap. `Date.now()` is UTC epoch, so a DST transition is invisible to this detector - zone changes stay in the resolver. On restart, persist `lastWall` with the ledger: a forward gap since it widens the first sweep the same way (capped), and a wall clock set backwards never re-fires keys already in the ledger. Use the same explicit zone for quiet hours, so the policy is not split between host and IANA zones.
    - *Tests:* `tests/schedule-notifier.test.ts` passing explicit zones to the resolver (the host zone is not changed): New York spring-forward 02:30 (nonexistent) and fall-back 01:30 (two instants; first chosen, second suppressed by the ledger); Berlin spring-forward 02:30 and fall-back 02:30 - Berlin's overlap is 02:00-03:00 and New York's is 01:00-02:00, so one shared test time cannot exercise both; +6 h and -6 h manual jumps; and a restart across a DST boundary with the persisted ledger.
    - *Failure modes:* double fire on fall-back; silent skip after a big jump; `new Date('YYYY-MM-DD')` parsing as UTC (always append a time or parse fields explicitly); a gap time mapped to an arbitrary engine guess.
    - *Gate:* `bun test tests/schedule-notifier.test.ts && bun run typecheck`.
12. **Error-envelope catalog.**
    - *Evidence:* `{error}` is the default (`core/error.rs:112-114`); `code` exists only where `json_error_with_code` is used (`:118-120`) and is scattered by domain: `forbidden` (`:124`), `recovery_data_expired` (`http/mod.rs:75`), `confirmation_required` (`pages/routes/handlers_recovery.rs:82`, `attachments/routes/trash.rs:138`, `schedule/routes/handlers_presets.rs:105`), import/multipart codes (`invalid_field`, `no_file`, ...), attachment failure reasons (`attachments/routes/upload.rs:113`). HTTP status alone is not a classifier: 409 is page version conflict (`http/mod.rs:68`) **and** restore refusal (`backup/routes.rs:441-469`: `restore-in-progress`, `duplicate-operation`, `admission-closed`, `restore-history-unavailable`) **and** manual backup failure (`:363-377`); 410 is page-history recovery expiry **and** the batch-restore expired snapshot (`pages/routes/handlers_batch.rs:146,166`), both currently mapping to `recovery_data_expired`, so a client must read `code` and never infer from the status. `pages-api.ts` assumes JSON on every error.
    - *Change:* one catalog `src/shared/contracts/errors.ts` (TS union plus metadata: retryable, fallback text) mirrored by a Rust enum in `core/error.rs` with `as_str()`. Assign codes by domain failure, not by HTTP status. Every JSON error response carries `{error: <human text>, code: <stable id>}`; keep the existing `error` text and add codes additively. Preserve every existing restore `reason` object and its fields, the import codes and the `{error}` / `{ok:false, reason}` response shapes - do not rename or renumber a reason a client already reads. The initial catalog is derived from an explicit inventory of error-producing paths (every `json_error*` call site plus every error `into_response` branch), not from a status table; `internal_error` covers only generic 500s and never carries internals.
    - *Conformance (named artifacts):* the Rust enum in `core/error.rs` serializes every variant in `src-tauri/tests/contract_sweep/error_catalog.rs`, which asserts the checked-in `src-tauri/tests/fixtures/error-catalog.json` (regenerate deliberately with the `UPDATE_ERROR_CATALOG=1` environment variable when running `cargo test --locked --test contract_sweep error_catalog`). `tests/error-catalog.test.ts` imports that fixture and `src/shared/contracts/errors.ts` and asserts set equality in both directions (no duplicates, no missing entry). Route-level tests assert the exact status + code + required fields for each entry of `src-tauri/tests/fixtures/error-inventory.json`; `src-tauri/tests/contract_sweep/error_inventory.rs` fails when a `json_error*` call site's code is missing from the inventory, or an inventory entry is not exercised by a route test.
    - *Tests:* the golden fixture comparison above, `tests/error-catalog.test.ts`, updated route tests for exact bodies, `tests/http-transport.test.ts` for an unknown code (falls back to the message, never throws), and a 409-from-restore plus a 410-from-batch-restore test proving the UI branches on `code`, not on the status.
    - *Failure modes:* a route emitting a code absent from the catalog; changing human text while claiming an additive change; collapsing two different 409s into one code; a client that branches on 410 alone.
    - *Gate:* `cd src-tauri && cargo test --locked --lib core::error && cargo test --locked --test contract_sweep && cargo test --locked --test backup_restore && cargo test --locked --test pages_api && cd .. && bun test tests/error-catalog.test.ts tests/http-transport.test.ts && bun run typecheck`.

**Phase 2 gate (after all items):** `bun run format:check && bun run lint && bun run typecheck && bun run build:web && bun test`; from `src-tauri`: `cargo fmt --all -- --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked && cargo test --release --locked`; embedded-Rust Playwright `bun --bun x playwright test`; a **recorded real-shell acceptance checklist** (item, pass/fail, machine, date, commit) covering A1 autostart and a test notification in the packaged app, A2 rebind plus navigation-failure recovery, the window-close/tray-quit/Stop Server flush state machine (including a failed flush and Force Quit during a restore), the backend-lifecycle overlay after a real WebView reload, and the post-restore exit; `bun scripts/verify-docs.ts` if docs change.

### Phase 3 - Performance, RAM and startup overhaul

Every item is benchmark-gated: record machine, commit and the exact command in the phase report, and adopt a change only on a repeatable win. There is no hard CI bundle budget (owner decision) - `scripts/measure-bundle.ts` stays informational, extended to report CSS as well as JS so item 6 is measured by the same tool.

1. **P2.2 - Split page summaries from page documents.**
   - *Evidence:* `Page.content` is required (`src/shared/contracts/pages.ts:18`); the Rust record carries content (`models/records.rs:18`); both list branches select it (`repo/search.rs:49,76`); the frontend keeps the whole collection in state (`use-pages-controller.ts:178`) and passes bodies to editors (`page-workspace.tsx:497-676`), link previews (`App.tsx:371-384`) and quick edit.
   - *Change:* (a) Rust: add `PageSummary` (all metadata, no content, optional `backlinkCount`) and keep `Page` as the document DTO; the list/search/trash queries select summary columns only; `GET /api/pages/{id}` stays the document path; create/update/duplicate/restore keep returning documents because their callers need the content. (b) TS: `PageSummary` and `PageDocument` in `src/shared/contracts/pages.ts`; no optional `content` on one ambiguous type; one shared field list. (c) Controller: `pages: PageSummary[]`, `selectedPageId`, and a bounded LRU `documentCache` keyed by id with the server version - implement the LRU locally (a `Map` with delete/re-insert is enough); `quick-lru` is **not installed** and adding it needs owner approval. `selectPage(id)` loads the document (cancellable, per P2.4) and caches it; a summary version change invalidates. (d) Consumers: `PageWorkspace` receives the loaded document (skeleton while loading, error with retry); `LinkablePage.preview` comes from the summary/snippet and Include blocks fetch content by id on demand; markdown workspace, quick edit and tabs audited. Let `bun run typecheck` enumerate every site - no casts.
   - *Tests:* `src-tauri/tests/contract_sweep/pages.rs` (the list has no content key, the document has it, exact null/omitted fields), `src-tauri/tests/pages_service/queries.rs`, plus a new frontend hook test (extend `tests/search-phase3-controller.test.ts` or add `tests/page-documents-cache.test.ts`) for the document cache by id+version; the payload measurement in item 12. The existing `tests/pages*.test.ts` files import `src/server` and are retired in Phase 0.
   - *Failure modes:* an editor opening with a summary (blank content); a cached document older than the summary version; a write endpoint accidentally switched to the summary DTO.
   - *Gate:* `bun test tests/search-phase3-controller.test.ts && bun run typecheck && cd src-tauri && cargo test --locked --test contract_sweep && cargo test --locked --test pages_service`.
2. **P2.3 - Replace mutable offset pagination with a consistent tree snapshot.**
   - *Evidence:* offset pagination over `updated_at DESC, rowid DESC` (`repo/search.rs:52,76`); the client deduplicates ids (`pages-api.ts:104-136`), which cannot recover an omitted page; `listAllPages` fetches 50-row windows.
   - *Change:* a metadata-only tree endpoint that reads the whole living tree in one DB-worker job (one read transaction if it issues more than one statement - no other job can interleave inside one closure, but a transaction makes it explicit). Order the tree by `parent_id, position, id` and any flat list by `updated_at DESC, id DESC` (UUID is VACUUM-stable; `rowid` is not - `repo/search.rs:19-23` already records that caveat). Search stays separately paginated with the same stable tie-break. If the tree ever exceeds a size bound, add an explicit snapshot id/high-water cursor - never `updated_at` alone.
   - *Tests:* add a frontend `listAllPages` test with a mocked fetch (`tests/pages-snapshot.test.ts`; the current `tests/pages-pagination.test.ts` imports `src/server` and is retired in Phase 0) and a Rust snapshot-isolation test for the single-response design (mutate rows while the snapshot job is held open; the response is the pre-mutation snapshot). The between-windows test - an unseen row's sort key changed between windows, no missing id - applies only if cursor pagination is implemented. Also equal timestamps, `position` ties and a `VACUUM INTO` round trip for ordering.
   - *Failure modes:* `rowid` reordering after a restore; a page moved between windows; a "snapshot" that still returns bodies.
   - *Gate:* `bun test tests/pages-snapshot.test.ts && cd src-tauri && cargo test --locked --test pages_service && cargo test --locked --lib features::pages`.
3. **P2.6 - No revisions for effective no-op writes.**
   - *Evidence:* `service/pages_crud.rs:157-159` returns early only for `input.is_noop()` (no field supplied); a supplied field equal to the stored value still computes search text, captures a full revision, bumps the version and logs an operation (`:160-224`). The CAS lives in `repo/pages_crud.rs:219-237`.
   - *Change:* inside the same `BEGIN IMMEDIATE` closure, after reading `existing`: (a) validate `input.version == existing.version` before any equality shortcut, so a stale no-op still 409s; (b) compare every supplied value with the stored one (title, content, icon/color as `Option<Option<_>>`, flags) and return `existing` unchanged when all are equal; (c) capture the revision only when something actually changes. Decide explicitly what to do with the existing `is_noop()` early return, which today bypasses version validation entirely - validate first (recommended) or document the parity decision, and test both stale/no-op combinations.
   - *Tests:* `src-tauri/tests/pages_service/crud.rs` and repo tests: an identical content/title/identity write keeps the version, adds no revision/operation and leaves `updated_at`; a stale version with an identical value is 409; null clearing still captures a revision; a real change captures exactly one complete before snapshot.
   - *Failure modes:* a stale no-op accepted; a revision skipped for a real change; search text not updated when content changed.
   - *Gate:* `cd src-tauri && cargo test --locked --test pages_service && cargo test --locked --lib features::pages`.
4. **Lazy workspaces and modals.**
   - *Evidence:* `App.tsx:22-61` statically imports Calendar, Dashboard, QuickFinder, PageWorkspace, SettingsWorkspace, TrashView, ShortcutHelpModal, ImportPreviewModal, NewPageDialog, StopConfirmModal and QuickEditDialog; `dom-completion-data.ts` (346,749 B) reaches the Code/HTML/Render chunk through `use-codemirror.ts:34`.
   - *Change:* `React.lazy` plus `<Suspense fallback>` for each secondary workspace/modal, declared at module top level (React requires `lazy` outside components - react.dev/reference/react/lazy), rendered only under their existing flags, each inside the existing error boundary. Each surface is a named export today, so each factory maps it (`import(...).then((m) => ({ default: m.Calendar }))`) or the module gains a default export. Keep `dom-completion-data.ts` behind a dynamic import registered only for JS/TS/JSX/TSX (item 13).
   - *Tests:* `bun run build:web` plus `bun scripts/measure-bundle.ts` chunk report before/after; the existing Playwright specs for each surface (calendar, settings, trash, quick finder, import preview, new page dialog); extend `tests/code-highlighting-bundle.test.ts` for the entry graph.
   - *Failure modes:* a `lazy` declared inside a component (state resets on every render); Suspense falling back to the whole app (put the boundary per surface); a modal losing focus management while suspended.
   - *Gate:* `bun run build:web && bun scripts/measure-bundle.ts && bun --bun x playwright test` (targeted specs).
5. **ThemeShowcase is loaded only on its own path.**
   - *Evidence:* `main.tsx:53` imports `{THEME_SHOWCASE_PATH, ThemeShowcase}` eagerly; the component imports CodeEditor (CodeMirror), the Markdown renderer and its CSS, Mermaid glue and about two dozen Mantine components (`theme-showcase.tsx:21-60`).
   - *Change:* keep the tiny `THEME_SHOWCASE_PATH` constant in the entry (move it to a constants module if importing it from the component would pull the component), and `const ThemeShowcase = lazy(() => import('./features/theme-showcase/theme-showcase.js').then((m) => ({ default: m.ThemeShowcase })))` rendered only when `isThemeShowcase`, inside `<Suspense>` (React's `lazy` requires a default export - react.dev/reference/react/lazy).
   - *Tests:* chunk report; `tests/browser/theme-c4-components.pwspec.ts` and `theme-s2-conformance.pwspec.ts` visit the showcase and must still pass.
   - *Failure modes:* the constant import pulling the component back into the entry; a lazy failure on a route the user never sees (keep the error boundary).
   - *Gate:* `bun run build:web && bun scripts/measure-bundle.ts && bun --bun x playwright test tests/browser/theme-c4-components.pwspec.ts`.
6. **Mantine dates/schedule stylesheets move with their first lazy consumer.**
   - *Evidence:* `main.tsx:5-6` imports both eagerly. At the pinned 9.8.2 the raw layer sources are dates 36,464 B and schedule 110,307 B; the built entry stylesheet is 451,159 B (440.6 KiB) in total - the earlier 440.6 KB figure was the whole entry CSS, not the two files, so measure the actual delta. `@mantine/dates` is also used by Settings (`settings-workspace.tsx:20`, `TimeInput`), so it cannot move into the Calendar chunk alone.
   - *Change:* drop both imports from `main.tsx`; import the dates stylesheet from a module shared by Calendar and Settings (both lazy), and the schedule stylesheet only from the Calendar module. Audit any other `@mantine/dates` consumer before moving.
   - *Tests:* extend `measure-bundle.ts` output to CSS; Playwright calendar and settings specs; assert the entry CSS no longer contains the date/schedule layer markers.
   - *Failure modes:* a date control outside Calendar/Settings rendering unstyled; CSS layer order changing when the sheet loads later.
   - *Gate:* `bun run build:web && bun scripts/measure-bundle.ts && bun --bun x playwright test` (calendar and settings specs).
7. **Isolate high-frequency editor status from `App.tsx`.**
   - *Evidence:* App holds `editorStatus`, `fileNoteStatus` and `pageSaveState` (`App.tsx:819-824`) and passes setters to PageWorkspace (`:1350-1355`); every CodeMirror document/selection change calls `emitStats` → `setEditorStatus` → the whole shell and sidebar re-render.
   - *Change:* a small external store (`useSyncExternalStore`) or context consumed only by `StatusBar`; PageWorkspace publishes into it; App drops the state. Coalesce emissions in `requestAnimationFrame` (item 13).
   - *Tests:* a render-count test proving a status update re-renders StatusBar and not the App shell; the existing status-bar tests.
   - *Failure modes:* stale status after a page switch (clear on selection); a subscription leak.
   - *Gate:* `bun test tests/workspace.test.ts && bun run typecheck`.
8. **Vite 8 Rolldown configuration.**
   - *Evidence:* `vite.config.ts:32` uses `rollupOptions`; Vite 8.4.1's own types mark it deprecated in favour of `rolldownOptions` (`node_modules/vite/dist/node/index.d.ts:922,2912,3633,3777`). In Rolldown, `codeSplitting` is an **output** option (`{groups:[{name,test,...}]}`) and `manualChunks` is deprecated and function-only (`node_modules/rolldown/dist/shared/define-config-*.d.mts:774-818`).
   - *Change:* rename `rollupOptions` to `build.rolldownOptions`, but prefer Vite's top-level `input` over the nested build-only option: move `input` to the root config and keep only the scoped `onwarn` filter under `build.rolldownOptions`, and add `output.codeSplitting.groups` only where a measurement shows a win. Do not port an object-form `manualChunks` - it is unsupported.
   - *Tests:* `bun run build:web` with the chunk report compared to the previous build, then the full Playwright suite (a bundling change is a runtime-behaviour risk).
   - *Failure modes:* the `onwarn` filter no longer matching (the Mantine/rrule warning returns and fails the build); a chunk-graph cycle.
   - *Gate:* `bun run build:web && bun scripts/measure-bundle.ts && bun --bun x playwright test`.
9. **Graphviz engines: both are live.**
   - *Evidence:* `@viz-js/viz` is used by the host worker (`graphviz-worker.ts:1`, loaded lazily from `diagram-render.ts:847`); `@p10node/graphviz` is used by the sandboxed iframe runtime (`src/web/features/html/diagram-frame-runtime.ts:1`). The built chunks are `graphviz-worker-BiHrqDyi.js` 1,365,092 B and `viz-DliqpWAb.js` 1,364,545 B.
   - *Change:* there is no dead leftover to drop. Measure whether one engine can serve both contexts with equal rendering; the sandbox has an opaque origin and cannot share the host worker, so unification is only possible if the same package runs in both. If it cannot, keep both and record why - this is a documentation outcome, not a deletion.
   - *Tests:* the diagram Playwright specs for each surface; the chunk report.
   - *Failure modes:* deleting the wrong engine - one surface breaks only at runtime.
   - *Gate:* `bun --bun x playwright test` (diagram specs) and a recorded size note.
10. **Cache-Control scoped to content-hashed assets.**
    - *Evidence:* `serving.rs:302-315` sends `public, max-age=31536000, immutable` for every non-HTML file; `build/web` contains unhashed `diagram-runtime.js`, `render-compiler-worker.js`, `dict/en.*`, `themes/*`, `pdf-assets/*` beside the hashed `assets/*`.
    - *Change:* `immutable` only for content-hashed files under `assets/`; everything else `no-cache` (must revalidate); the HTML document stays `no-store`. Any other hashed directory must be named explicitly and tested.
    - *Tests:* `src-tauri/src/http/static_assets/tests.rs` header assertions for `/assets/<hashed>.js`, `/themes/x.json`, `/dict/en.dic`, `/diagram-runtime.js` and the HTML document.
    - *Failure modes:* a stale worker script (diagram runtime, render compiler) after an update on the same port; killing HTTP caching for hashed assets and slowing startup.
    - *Gate:* `cd src-tauri && cargo test --locked --lib http::static_assets`.
11. **PRAGMA temp_store and cache_size are benchmark-gated.**
    - *Evidence:* `core/db/pragmas.rs` sets page_size 8192, auto_vacuum, WAL, foreign_keys, busy_timeout and synchronous - neither temp_store nor cache_size. SQLite documents that `cache_size` defaults to -2000 (2 MB) per connection, that a negative N is KiB and a positive N is pages, and that `temp_store` 0 is the compile-time default, 1 file, 2 memory (sqlite.org/pragma.html).
    - *Change:* benchmark the worker connection with `temp_store = MEMORY` and `cache_size` -8000/-16000 (8/16 MB at the 8192-byte page size) against the PWS figure from `windows-smoke-desktop.ps1` (`Write-RamMetrics`) and query latency, using the item 12 harness. Adopt only a repeatable win; if adopted, define the values once in `pragmas.rs` and include them in the readback report. `cache_size` is per connection (worker, backup VACUUM, validation) - report the total.
    - *Tests:* a pragma test asserting the chosen values read back; the benchmark report.
    - *Failure modes:* trading disk I/O for RAM without measuring; assuming the setting persists (it is per connection).
    - *Gate:* `cd src-tauri && cargo test --locked --lib core::db::pragmas` plus the recorded benchmark.
12. **One measurement harness, before and after.**
    - *Change:* a reproducible harness and report template: list payload bytes (Playwright response sizes for `/api/pages`), startup load (performance marks from navigation to first tree render), browser JS heap (`performance.memory` in WebView2 - label it approximate), search P50/P95/P99 (Rust benchmark, item 14/P3.2), worker queue P95 (P3.1). Record machine, commit, corpus size and command. No CI budget is enforced; the numbers are reported and compared. The search and worker-queue inputs are implemented in Phase 4 items 2-3: record them as pending here, and do not treat Phase 3 performance acceptance as complete until they are filled into the same table (re-run the harness after they land).
    - *Files:* `tests/browser/perf.pwspec.ts`, `src-tauri/tests/search_bench/main.rs` (`#[ignore]`), a results table in the phase report.
    - *Gate:* the commands recorded in the report, run on the same machine before and after.
13. **Editor and viewer polish (§18).**
    - *Evidence:* `rich-editor.tsx:482-484` stringifies and extracts on every change; `:113`/`:252` parse/contain per render; `spell/use-spellcheck.ts:77` resets on any non-empty `wordsKey` and `:68` disables without refreshing decorations; `html-editor/use-codemirror.ts:34` statically imports dom-completion, registered at `:82-85`, while `:272-277` copies the document and emits stats on every change, and the mount effects at `:333-341`/`:344-352` dispatch reconfigures even for the seeded values; `render-note/compiler.ts:3` imports oxbox eagerly but only `ensureInit()` (the non-browser `compileDirect` path) uses it.
    - *Change:*
      - BlockNote: `useMemo` parse/contain on `[storedContent]`; autosave takes `() => JSON.stringify(editor.document)` and resolves it once per snapshot (not per keystroke), preserving the revision/draft contract; debounce `extractOutline` ~250 ms and set state only when the heading signature changes.
      - Spellcheck: remember the last applied `wordsKey` and reset only when it changes; on disable, empty the checker and refresh decorations once.
      - Wiki links: replace the DOM styling with a ProseMirror `DecorationSet` plugin (the spellcheck extension is the pattern).
      - CodeMirror: dynamic-import `dom-completion` only for JS/TS/JSX/TSX; coalesce `emitStats` in `requestAnimationFrame` into the isolated store (item 7); seed the wrap/font compartments with the initial options and skip the first effect run.
      - Shiki/BlockNote: the `createHighlighter` callback returns RTWiki's **empty** highlighter (`shiki-service.ts:165-176`), and `@blocknote/core`'s prosemirror-highlight integration then calls `highlighter.loadLanguage(<name string>)` itself (verified in `@blocknote/core/dist/extensions-*.js`: `i.loadLanguage(n).catch(() => o.add(n))`) - which cannot load RTWiki's registry grammars through `HighlighterCore.loadLanguage(LanguageInput)` and silently marks the language unloadable. Hand BlockNote a thin adapter over the same core highlighter whose `loadLanguage(name)` resolves through `findCodeLanguage(name).loader()` (and whose `getLoadedLanguages`/theme methods delegate), pre-load the light and dark themes so its theme picker finds both, and add a Rich Editor code-block test per language family.
      - Render Note: `const { init } = await import('oxbox')` inside `ensureInit()`.
    - *Tests:* `tests/rich-editor-document.test.ts`, `tests/rich-blocks-compat.test.ts`, `tests/autosave-controller.test.ts`, `tests/shiki-service.test.ts`, `tests/workspace.test.ts`; a browser spec for the spellcheck toggle and a Rich code block; `tests/browser/dom-completion.pwspec.ts` for the completion import.
    - *Failure modes:* the outline updating on every keystroke (the bug returns); a lazy serializer resolving after the page changed (capture `pageId` with the thunk); spellcheck decorations left on screen.
    - *Gate:* `bun test tests/rich-editor-document.test.ts tests/rich-blocks-compat.test.ts tests/autosave-controller.test.ts tests/shiki-service.test.ts tests/workspace.test.ts && bun --bun x playwright test tests/browser/dom-completion.pwspec.ts && bun run typecheck`.
14. **Measured index review.**
    - *Evidence:* the page table has only `idx_pages_parent_position`; the list orders by `updated_at DESC, rowid DESC`; `LIKE '%term%'` cannot use a normal index.
    - *Change:* capture `EXPLAIN QUERY PLAN` for the hot queries (list plain/search, get, update CAS, search_index upsert, backlink aggregate, trash list, revision list) and read it with SQLite's documented vocabulary (SCAN/SEARCH, COVERING INDEX, `USE TEMP B-TREE FOR ORDER BY` - sqlite.org/eqp.html). Add only an index a timing justifies (for example a partial living-rows index on `pages(updated_at)` if the list sort is the bottleneck), and record plan plus before/after timings in the report.
    - *Tests:* the timing benchmark (item 12). Plans are recorded in the report, not asserted as tests - they change with SQLite versions.
    - *Failure modes:* an index that slows writes or grows the database without a read win; trusting a plan without a timing.
    - *Gate:* the recorded benchmark plus `cd src-tauri && cargo test --locked`.

**Phase 3 gate (after all items):** `bun run build:web && bun scripts/measure-bundle.ts && bun run typecheck && bun test`; from `src-tauri`: `cargo fmt --all -- --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked && cargo test --release --locked`; the full embedded-Rust Playwright suite; the recorded before/after measurement table - complete only once the Phase 4 worker-queue and search numbers are filled in; `bun scripts/verify-docs.ts` if docs change.

### Phase 4 - Generated contracts, metrics and release hardening

Each item states its evidence, the smallest complete change, its tests, its failure modes and its gate. Items 2-3 supply the worker-queue and search numbers that the Phase 3 item 12 harness records (the harness lists them as pending inputs), so re-run the harness after they land.

1. **P2.8 - Generated contracts and production conformance (Rust -> TypeScript).**
   - *Evidence:* `ApiDoc` (`src-tauri/src/http/openapi/spec.rs:25-66`) documents exactly 26 paths / 31 operations (asserted at `src-tauri/src/http/openapi/tests.rs:97-105`), and every `responses(...)` entry carries a description only - no response body schema. Generating TS from `/openapi.json` alone would therefore produce the path/parameter surface but almost no DTO types, and would miss every internal/destructive DTO (`BackupOverview`, `RestoreStatus`, `ServerSettings`, ...) that `ApiDoc` deliberately omits. `openapi-typescript` is not installed (its official docs: 7.x, OpenAPI 3.0/3.1, Node >= 20, now in maintenance mode). `ts-rs` is not installed either (latest 12.0.1; MSRV 1.88.0 <= the pinned 1.100.0). Both are new dependencies, and the owner's rule is no new dependency without approval.
   - *Change:*
     a. Decide the direction once and record it in the PR. (i) `ts-rs` approved: derive `TS` on the shared production DTOs, set `TS_RS_EXPORT_DIR` to a checked-in directory (`src/shared/contracts/generated/`) and `TS_RS_LARGE_INT=number` - ts-rs's default for `i64`/`u64` is `bigint`, which does not match the existing TS `number` contract or the JSON wire. Export through the `export_bindings` test ts-rs generates, commit the output, and make CI re-export and `git diff --exit-code` that directory. (ii) No new dependency: keep the hand-written contracts and add a Rust golden-fixture exporter (test-only, `#[ignore]`d if slow) writing one JSON sample per shared DTO under `src-tauri/tests/fixtures/contracts/`; a Bun test parses each sample with its shared Zod schema and fails on unknown, missing or renamed fields. Either way the generated/hand-written types and the Zod schemas must agree: add `satisfies` assertions in TS **plus an explicit equality assertion** - `satisfies` only proves one-directional assignability, so it does not guarantee exact bidirectional type equality.
     b. Export the representable Zod contracts with `z.toJSONSchema()` (zod 4.6.7): requests with `{ io: 'input' }`, responses in the default output mode, target `draft-2020-12` (default) or `openapi-3.0` deliberately. Handle unrepresentable schemas explicitly - the default `unrepresentable` policy is `throw`, and transforms/custom checks are unrepresentable. Note that `z.object()` **strips** unknown keys on parse even though its JSON Schema output sets `additionalProperties: false`; where a Rust DTO with an extra field must be a real failure, use `z.strictObject()` or validate the Rust output against the generated JSON Schema directly.
     c. Build the production route inventory from §7 and keep it checked in. Mark destructive/internal routes intentionally untagged and absent from AI tool discovery.
     d. Run one input corpus through the Rust routes and compare status, relevant headers, JSON structure, null/omitted/default, ordering and error codes. Normalise only timestamps/UUIDs; never normalise a real difference away.
     e. The Bun backend is retired, but `/openapi.json` is a public contract: do **not** remove `generate_spec`'s Bun-shape normalisation (`spec.rs:74-154`: synthetic empty `components`, dropped empty `tags`/`parameters`, dropped `int64` formats). Review it and preserve the current output unless a deliberate contract change is approved; keep only what the AI-tool derivation, a current test or the published contract still needs. Update `openapi/tests.rs` in the same commit and state why each surviving normalisation stays, or what contract change justifies a removal.
   - *Tests:* `src-tauri/tests/contract_sweep/` extended per route family; the generated-type drift job; the ported Rust AI-tools assertions (`http/openapi/tests.rs`, `settings_api/ai_tools.rs`); a Bun contract-fixture test (e.g. `tests/contract-fixtures.test.ts`); `src-tauri/src/http/openapi/tests.rs`.
   - *Failure modes:* generating from OpenAPI alone and silently losing internal DTOs; ts-rs emitting `bigint` for `i64`; `#[serde(skip_serializing_if)]` becoming a required TS field (ts-rs maps it to optional only with `#[serde(default)]`); a lossy JSON Schema export treated as authoritative; hand-editing the generated directory; a fixture that normalises away a real difference; adding a dependency without approval.
   - *Gate:* `cd src-tauri && cargo test --locked --test contract_sweep && cargo test --locked --lib http::openapi && cargo test --locked --test settings_api` plus the export command chosen in (a), `&& cd .. && bun test tests/contract-fixtures.test.ts && bun run typecheck`.

2. **P3.1 - DB queue and stage metrics (privacy-safe).**
   - *Evidence:* the worker is `src-tauri/src/core/db/worker/{mod,handle,thread}.rs`; admission and the queue send are in `handle.rs::submit` (`:345-368`), the job loop is `thread.rs:102-130`, and `WorkerCore` (`mod.rs:121`) holds no counters. Nothing today records queue wait, job duration, depth or slow jobs.
   - *Change:* add a `WorkerMetrics` struct of atomics to `WorkerCore` (submitted, completed, panicked, busy failures, queue-wait total/max, admission-wait total/max, depth high-water, job-duration total/max, slow-job count). Each job carries an `enqueued_at: Instant` stamped at submission; the worker loop records queue wait at dequeue (`dequeue_at - enqueued_at`) and keeps a separate admission-wait metric for time spent in `sender.send().await` (that measures backpressure, not queue wait). Queue depth is an atomic counter incremented on enqueue and decremented at dequeue, with a high-water mark - not only `Sender::capacity()`/`max_capacity()`. In the job loop, time `job(&mut conn)` and classify over one named `SLOW_DB_JOB_MS` constant. Record busy/checkpoint outcomes from `FullSaveResult` (`core/db/checkpoint.rs` judges busy/log/checkpointed). Expose a snapshot for tests and benchmarks (no new HTTP surface), log one structured line per slow job and a summary at worker close. Time backup/restore stages at their existing boundaries and log byte counts from file metadata. Never log page content, attachment bytes or user text.
   - *Tests:* a unit test that holds a job and asserts queue wait, duration and high-water are recorded; a slow-job classification test with a lowered threshold; a log-capture test asserting no content field appears.
   - *Failure modes:* instrumentation taking the lifecycle lock twice or blocking admission; logging document text or a user path; counting a panicked job as completed; measuring wall time across an idle `blocking_recv`.
   - *Gate:* `cd src-tauri && cargo test --locked --lib core::db::worker`.

3. **P3.2 - LIKE search benchmark before any FTS5 decision.**
   - *Evidence:* search runs `LIKE '%term%'` over `search_index` (`src-tauri/src/features/pages/repo/search.rs`); the FTS5 table exists in the schema but is never queried (ADR-020 records the semantics risk); no product target exists.
   - *Change:* add the `#[ignore]`d `src-tauri/tests/search_bench/main.rs`. A deterministic seeded generator (no new dependency) builds 1k/10k/100k-page temp databases (short notes, long documents, Unicode, punctuation, mixed page types); the benchmark runs the real `list_pages_core` search branch through `DbWorker` and interleaves writes as ordinary queued jobs. Query set: exact words, partial words, Turkish dotted/dotless i, combining marks, CJK, punctuation, escaped `%`/`_`, empty/whitespace. Warm up, then record P50/P95/P99 per query and the queue impact from item 2. This decides nothing by itself: only if the numbers miss an owner-approved product target should a separate ADR compare FTS5 trigram/token search against a semantic-conformance corpus.
   - *Tests:* the benchmark (ignored by default) plus a non-ignored 1k-corpus smoke test asserting deterministic row sets for every query.
   - *Failure modes:* a corpus generator that varies between runs; measuring a cold page cache; LIKE escaping differing between benchmark and route; background writes without attributing their queue delay.
   - *Gate:* the recorded benchmark report plus `cd src-tauri && cargo test --locked --test search_bench -- --ignored`.

4. **P2.5 part 2 - Portable crash-recovery drafts (conditional).**
   - *Decision first:* implement only if crash/power-loss draft recovery is accepted for this product. The mandatory close/tray/Stop flush handshake is Phase 2 item 8 and is not replaced by this; if drafts are declined, record the decision and keep the in-memory snapshot.
   - *Change if accepted:* `PUT`/`GET`/`DELETE /api/drafts/{pageId}` owned by the Rust backend; one JSON file per page under `data/drafts/`, written temp + flush + atomic replace; document `drafts/` in ADR-005; decide explicitly whether drafts are in backups (and say why). The record is `{schemaVersion, pageId, baseServerVersion, localRevision, pageType, capturedAt, document}`. Clear a draft only when the server acknowledges that exact local revision (a late acknowledgement must not clear a newer draft); on reopen compare the base version with the server version and offer recovery/compare/discard - a stale draft never overwrites a newer server document; keep the 409 latch and its draft; handle schema migration and quota/storage-full as non-fatal and visible while retaining the in-memory snapshot; support every editor surface (Rich, HTML, Markdown, Code, Diagram, Render, and file-note metadata where applicable).
   - *Tests:* Rust draft-store tests (atomic replace, corrupt file, quota, path containment); controller tests (late ack cannot clear a newer draft; stale base vs newer server; 409 keeps the draft); a browser recovery spec; the draft endpoints in `contract_sweep`.
   - *Failure modes:* an older ack clearing a newer draft; a stale draft overwriting the server; a draft write blocking the editor; drafts leaking discarded content through backups (or being silently excluded when they should be kept); no schema-migration path.
   - *Gate:* `cd src-tauri && cargo test --locked --test contract_sweep` and the draft module tests; `bun test tests/autosave-controller.test.ts tests/pages-controller-flush.test.ts`; the browser recovery spec.

5. **Portable-folder relocation smoke.**
   - *Evidence:* the layout is ADR-005 (`RTWiki.exe` beside `data/` and `logs/`); runtime paths derive from the executable location (`src-tauri/src/core/config/paths.rs`); `window.geometry` is a row in the SQLite `settings` table (`geom.rs`). No current test copies a populated `data/` to another path or drive. Run this after P1.3 changes settings ownership.
   - *Change:* add `scripts/ci/portable-relocation-smoke.ps1` in the style of the existing smoke scripts. Package or reuse `RTWiki.exe` + `web/`; seed through the API (pages of every type, one attachment per signature class, one backup run, non-default desktop settings); close cleanly; copy the tree to (a) a path with spaces and non-ASCII characters and (b) a different drive (or a `subst` drive when the machine has one); boot each with `--browser --no-open` on a fixed port and assert `/health`, page count and titles, attachment bytes by SHA-256, settings, the three backup slots validating, and clean-exit marker behaviour. Start a second copy from the original path and assert the running-copy guard still refuses it. Query the `settings` table and fail on any value holding an absolute path except documented non-path fields.
   - *Tests:* the script itself, run in Phase 4's gate against the release candidate; existing Rust path tests stay unit-level.
   - *Failure modes:* a stored absolute path or path-bound marker; copying while the app runs and mistaking the stale marker for a clean exit; a busy port masking a path failure; a destination whose ACL or case sensitivity differs.
   - *Gate:* the recorded script output for both destinations on the release-candidate commit.

6. **Version single-sourcing.**
   - *Evidence:* packaging reads `tauri.conf.json` (0.1.0); `package.json`, `src-tauri/Cargo.toml`, `src/shared/constants/index.ts` (`APP_VERSION`) and `src-tauri/src/core/config/constants.rs` (`APP_VERSION`) must agree, checked by `bun scripts/ci/app-version.ts` (five declarations across three manifests plus two runtime constants - not a three-manifest check). No file under `src/web` reads the TS `APP_VERSION`; its only consumer is `scripts/build.ts` (retired in Phase 0), and the Rust constant feeds `/health` and the OpenAPI info.
   - *Change:* make the chain one-way: `tauri.conf.json` stays authoritative for packaging, `Cargo.toml` must agree (checked), and Rust reads `env!("CARGO_PKG_VERSION")` instead of a literal so it cannot drift. Delete the unused TS constant and its regex from `scripts/ci/app-version.ts` in the same commit (the script hard-fails on a missing declaration by design). If the frontend ever displays the version, inject it from `tauri.conf.json` with Vite `define` and give `bun test` the same value (Vite defines do not exist under Bun) instead of reintroducing a hand-maintained literal.
   - *Tests:* `bun scripts/ci/app-version.ts`; `cd src-tauri && cargo test --locked --lib core::config` (the `cfg.version == APP_VERSION` assertion) and the OpenAPI info test; a grep asserting no second version literal remains in `src/web`/`src/shared`.
   - *Failure modes:* deleting the TS constant without updating the regex script (CI fails hard); `env!` reading a stale crate version because `Cargo.toml` was not bumped; a Vite define missing in Bun tests.
   - *Gate:* `bun scripts/ci/app-version.ts && bun run typecheck && cd src-tauri && cargo test --locked --lib core::config && cargo test --locked --lib http::openapi`.

7. **P3.3 - Documentation, dependency inventory and CI descriptions.**
   - *Evidence (verified at `7edaa6a`):* `docs/CI_CD.md` still presents the original design ("No workflow YAML is created in this phase", stages that no longer exist) and its §8 implemented-gates table omits the Rust fmt/clippy steps, the `rust-release-tests` job and the `browser-tests-rust` job. `docs/DEPENDENCY_STATUS.md` still lists `utoipa-axum 0.3.0` and `tower-http 0.7.1` as backend pins although neither is a direct dependency, and still says the Bun/Hono backend and `RTWikiServer.exe` sidecar remain as the rollback path. `docs/MODULARIZATION_PLAN.md` was measured at `4c5226c` and still inventories the deleted `src/spike.rs`, `tests/spike_server.rs`, `tests/openapi_parity.rs`, `tests/db_spike.rs` and `tests/backup_interop.rs`.
   - *Change:* reconcile each document with the workflows and manifests that exist, marking obsolete stages historical rather than rewriting accepted decisions; refresh the dependency inventory after the Phase 0 retirement; refresh `MODULARIZATION_PLAN.md`'s baseline or mark it historical; update `docs/POST_MIGRATION_AUDIT_AND_OPTIMIZATION.md` statuses after each workstream. No package upgrades in this item.
   - *Tests:* `bun scripts/verify-docs.ts` plus a manual read of every changed table against `.github/workflows/*.yml` and `src-tauri/Cargo.toml`.
   - *Failure modes:* a document still claiming a rollback path after retirement; a deleted pin listed as current; rewriting an accepted ADR as if it never existed.
   - *Gate:* `bun scripts/verify-docs.ts` and the Phase 4 gate below.

**Phase 4 gate (release candidate):** on the exact release-candidate commit, with machine and date recorded: `bun run format:check && bun run lint && bun run typecheck && bun run build:web && bun test`; `bun scripts/ci/app-version.ts`; `bun scripts/verify-docs.ts`; from `src-tauri`: `cargo fmt --all -- --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked && cargo test --release --locked`; embedded-Rust Playwright (`bun --bun x playwright test` with `RTWIKI_BROWSER_TEST_SERVER=rust`); the portable Windows desktop smoke (`scripts/ci/windows-smoke-desktop.ps1`) plus the relocation smoke (item 5). Every §12 definition-of-done item passes on that commit; any exception is classified with evidence, never silently skipped.

### Phase 5 - Dead-Code, Unused Dependencies & Legacy Cleanup

**Starts only after Phases 1-4 are verified and the Rust cutover is proven.** This is a distinct, independently auditable phase; it is not a bullet under Phase 0. No automated tool's output is ever deleted blindly.

**Owner decision (2026-12-21) - the baseline schema and the remaining compatibility removals run before Phase 2.** RTWiki is still pre-release with no user data or old backups to protect, so the earlier "keep" classification of these items is reversed:

- **Package A (baseline schema & unified non-mutating admission):** collapse the 17 historical migrations (`001_create_pages`..`017_template_snippet_flags`) into one `001_initial` baseline that reproduces the final logical schema identically (`PRAGMA table_xinfo` column order/types/defaults/PKs, `PRAGMA foreign_key_list`, CHECK/UNIQUE constraints, indexes and partial-index predicates, FTS5 `search_index_fts`, triggers, and the 4 seeded `settings` rows). Keep the name-keyed runner, `_migrations`, `ReferenceSchema` (`migrations/schema.rs`), and integrity check; `required_migration_names()` becomes `["001_initial"]`, and zero new dependencies are introduced.
  - *Code & architecture changes:*
    - `src-tauri/src/core/db/migrations/001_initial.sql`: **DDL only** (loaded via `include_str!("001_initial.sql")` so `runner.rs` stays small), reproducing the complete final schema including the `006`..`014` `attachments` shape (no `stored_name`, nullable `data BLOB`, `kind TEXT NOT NULL DEFAULT 'image'`, `extracted_text TEXT`, `bytes_stored INTEGER NOT NULL DEFAULT 1`, `deleted_at TEXT`, plus `idx_attachments_created_at` and `idx_attachments_deleted_at`).
    - `src-tauri/src/core/db/migrations/{mod.rs, runner.rs, registry.rs, schema.rs}`: set `MIGRATION_NAMES = &["001_initial"]`; replace the 17-step chain and obsolete `007`/`008` stand-down/retry machinery with a single atomic `BEGIN IMMEDIATE ... COMMIT` transaction that executes `001_initial.sql`, runs the 4 parameterized Rust `INSERT OR IGNORE INTO settings` statements sourced from `core::config` constants (keeping Rust config authoritative, never duplicating defaults in SQL), and records `'001_initial'` in `_migrations` (rollback on any failure; never record on error). Keep `apply_pragmas()` (`page_size = 8192`, `auto_vacuum = INCREMENTAL`, `journal_mode = WAL`, `synchronous = FULL`, `foreign_keys = ON`, `busy_timeout = 5000`) running before `run_migrations()` so fresh baselines preserve identical storage configuration (`F13`). Delete `attachments.rs` (including dead `ensure_auto_vacuum`) and `attachment_bytes.rs`; simplify `registry.rs::record_required()` (remove `008` dedup while keeping strict order checks); drop `Path::new("")` in `schema.rs` while keeping `ReferenceSchema` built directly on an isolated `Connection::open_in_memory()` via `run_migrations()` (never recursively through `inspect.rs` or `admission.rs` — `F14`); extend `ReferenceSchema` (`describe()` + `compare()`) to include **views** alongside tables, indexes, and triggers, reject unexpected extra non-`sqlite_*` objects across all four categories, and preserve whitespace inside **all** SQL quoted tokens (`'...'`, `"..."`, `` `...` ``, `[...]`) in `normalize_sql()`; remove the dead `attachments_dir` field/parameter across `run_migrations`, `WorkerSpec` (`worker/mod.rs`), `DbWorker::start` / `start_blocking` (`worker/handle/mod.rs`), `worker/thread.rs`, and all call sites (active attachment storage in `AppState` / `features/attachments` is unaffected). Also remove the obsolete pre-011 `column_exists(conn, "attachments", "bytes_stored")` fallback and dead `column_exists()` helper from `features/backup/validation.rs::count_attachments_awaiting_bytes()` while preserving its active `data IS NULL AND bytes_stored = 1` integrity check (removing the pre-011 branch in `validation.rs` unit tests and updating the obsolete pre-008 `stored_name` fixture in `tests/backup_api/slots.rs` to `data IS NULL AND bytes_stored = 1`).
    - `src-tauri/src/core/db/inspect.rs` (**offline** non-mutating SQLite opener — never imposes baseline admission automatically so `quick_check_file()` continues to accept ordinary SQLite databases without `_migrations` (`F06`), and distinct from **runtime** SQLite-managed WAL connections in `restore_service/ledger/connection.rs` and `inspect_control_ledger()`, which remain untouched for concurrent status polling, restore writes, and bounded status readers): used exclusively for offline inspection across `shell/startup.rs::probe_port`, dedicated `inspect_control_ledger_offline()` (called by `reconcile_startup()`, `recorded_recovery()`, and `recorded_recovery_for()` — `F09`), `restore_service/{generation, verify}.rs`, `restore_service/native/pipeline.rs:285` (`verify_page_size_compatibility` reading `staged.path()` — `F04`), `features/backup/validation.rs::{validate_backup_file_with_required, quick_check_file}` (`F05`), and `core/db/admission.rs`:
      - **Platform ownership contract:** on Windows (`#[cfg(windows)]`, RTWiki's supported desktop target), acquire and retain mandatory OS write-exclusion handles (`OpenOptions::new().read(true).share_mode(FILE_SHARE_READ)`) on `<db>` and any `-wal`/`-journal` for the duration of inspection or copying — existing writers fail immediately with `ERROR_SHARING_VIOLATION` (`IoOrLockError`) and new writers (and renames/deletes) are blocked while our own read-only SQLite connection can still read. On non-Windows (`#[cfg(not(windows))]`), RTWiki is a Windows-only desktop target, so inspection fails closed with `IoOrLockError` (no Unix locking or inspection implementation is maintained). Do **not** introduce a custom locking framework and do **not** claim continuous OS protection after handles are released before `DbWorker` opens `READ_WRITE` (missing-DB creation races are governed by single-instance + `DbWorker` + `BEGIN IMMEDIATE`).
      - **Header & filesystem classification before SQLite open:** `Missing`, `EmptyFile` (0 bytes), `IoOrLockError` (permissions, sharing violations, lock conflicts, inspection I/O failures — fail closed, never fall through to writable startup), or `CorruptHeader` (invalid/truncated 100-byte SQLite header — routes to existing recovery).
      - **Quiescent fast path (Windows zero-copy):** on `#[cfg(windows)]`, when no `-journal` exists and `-wal` is absent or 0 bytes while the `FILE_SHARE_READ` handle is held, construct a percent-encoded SQLite `file:` URI (`\` -> `/`, drive letters `file:///C:/...`, percent-encoding `%`, `?`, `#`, spaces, and non-ASCII bytes; verify UNC authority support against bundled `libsqlite3-sys` and fall back/refuse cleanly if unsupported) and open with `mode=ro&immutable=1` (`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_URI | SQLITE_OPEN_NO_MUTEX`) — zero `-shm`/`-wal` creation, zero disk writes, and zero full-DB copying on normal startups.
      - **Active-journal path (hot `-wal` or `-journal`):** only when a non-empty `-wal` or any `-journal` exists, copy `<db>` together with its matching sidecar (`-wal` or `-journal` — do **not** copy transient `-shm`; let SQLite rebuild `-shm` cleanly on the private copy; never discard or separate a hot journal) into a PID+UUID-scoped OS temp directory (`rtwiki-inspect-<pid>-<uuid>`) owned by an RAII `Drop` guard (startup stale-temp sweep removes only directories whose owning PID is no longer alive, never another active inspection; disk-full/IO errors fail closed without touching originals) while holding the write-exclusion handles. Open **the private copy only** with `SQLITE_OPEN_READ_WRITE | SQLITE_OPEN_NO_MUTEX` (never `CREATE`), run a probe query so SQLite executes rollback-journal or WAL recovery on the copy, then set `PRAGMA query_only = ON` before running inspection queries. Original files are never opened read-write, recovered, or checkpointed during admission.
    - `src-tauri/src/core/db/admission.rs` (shared non-mutating classifier + mode-aware policy gate):
      - Classifies targets into `Missing`, `Empty` (0-byte file or 0-object empty SQLite DB), `BaselineValid`, `LegacyOrInvalidHistory`, `PopulatedWithoutHistory`, `SchemaMismatch`, `CorruptHeader`, `IoOrLockError`.
      - `BaselineValid` requires **both** `_migrations == ["001_initial"]` **and** `check_against_reference(conn) == Ok(None)` (exact schema identity across tables, views, indexes, and triggers).
      - Enforces separate caller policies: `AdmissionPolicy::CreateOrOpen` (startup) admits `Missing`, `Empty`, or `BaselineValid`; `AdmissionPolicy::ExistingBaselineOnly` (`OpenMode::OpenExisting` in `worker/handle/reopen.rs`, `validate_backup_file_with_required`, and `prove_database`) admits `BaselineValid` only (rejecting `Missing`/`Empty`).
    - End-to-end desktop startup, recovery precedence & scoped session (`lib.rs`, `desktop/backend.rs`, `shell/startup.rs`, `shell/backend/start.rs`, `restore_service/recovery/`, `core/db/worker/thread.rs`):
      - **Keep Tauri `.setup()` UI thread instant (`F02`):** do **not** open or copy `rtwiki.sqlite` synchronously inside `.setup()`. Initialize `ShellState.port` to `port_override.unwrap_or(DEFAULT_PORT)` and spawn `start_server()` on its background thread.
      - **Recovery lifecycle runs first with zero held handles (`F07`, `F09`, `F10`, `F11`):** `desktop/backend.rs:50` runs `resolve_restore_recovery()` before backend initialization. Offline recovery (`recorded_recovery()`, `recorded_recovery_for()`, `recover_recorded_database()`) uses `inspect_control_ledger_offline()` and drops all `inspect.rs` handles before any filesystem quarantine/replace/rename step; each recovery-loop iteration starts fresh rather than reusing stale inspection copies after files change.
      - **Port resolution & short-lived `StartupInspectionSession` scoped inside `start_backend()` (`F01`, `F08`, `H02`, `H03`):** preserve the distinction between an explicit CLI `--port` override and an unresolved configured port in `BackendOptions` (`Clone`-safe, zero Tauri dependency in `shell/backend/`), and never add the inspection session to `BackendOptions` or a global cache. After recovery settles, `start_backend()` opens one scoped session: resolves the final port **before** `probe_existing_instance()` and listener bind (explicit override wins; otherwise reads `server.port` via the session, treating `has_unresolved_restore_evidence()` `Err(_)` as fail-closed — `F12`), and returns the bound/detected port via `BackendStart` so `desktop/backend.rs` publishes it into `ShellState.port` through the existing desktop integration. Within that same scoped session (after `assess_restore_leftovers()` and `inspect_control_ledger_offline()`), run `reconcile_startup()`'s generation read **and** `prove_database()` (`F08`), preserve any `StartupDecision::RecoveryRequired` / `FailClosed` as `BackendError::InterruptedRestore` (never masked by admission), run pre-ledger `admit_database(..., CreateOrOpen)` **before** `apply_startup_decision()` creates/updates `restore-control.sqlite`, then drop the session before `DbWorker::start_after_startup_admission()` opens `READ_WRITE` and re-validates `admit_connection(&conn, AdmissionPolicy::CreateOrOpen)` before `apply_pragmas()` and migrations (no extra DB copy; the brief handoff window is bounded by `tauri-plugin-single-instance` desktop ownership). Normal quiescent desktop startup performs **0** main-DB copies end-to-end; on an unclean hot-journal shutdown, `start_backend()`'s session performs at most **1** main-DB copy total (explicitly accepting the separate pre-backend inspection in `resolve_restore_recovery()` rather than introducing a global cache — `H03`). `OpenMode::OpenExisting` (`handle/reopen.rs` after restore) always runs independent `ExistingBaselineOnly` admission.
      - **Precise non-mutation guarantee:** on a refused legacy DB, zero bytes are written to `rtwiki.sqlite`, its `-wal`/`-shm`/`-journal` sidecars, or any existing `restore-control.sqlite` (and its sidecars), and no new `restore-control.sqlite` is created (logs in `logs/` and OS temp copies remain outside `data/`).
  - *Execution order (proof before delete):*
    1. Capture independent old-chain evidence and prove 100% equivalence **before** deleting the old chain (`H01`): verify logical schema + 4 seeded `settings` rows (`PRAGMA table_xinfo`, `PRAGMA foreign_key_list`, CHECK/UNIQUE constraints, indexes + partial predicates, FTS5 `search_index_fts`, triggers) on **in-memory** databases, and verify storage-PRAGMA equivalence (`page_size == 8192`, `auto_vacuum == 2`, `journal_mode == "wal"`) on **temporary on-disk** databases via `apply_pragmas()` + `run_migrations()` (SQLite does not support WAL on in-memory DBs).
    2. Swap to `001_initial`, remove stand-down/retry runner code, delete `attachments.rs` and `attachment_bytes.rs`, drop `attachments_dir` from `run_migrations`, `WorkerSpec`, `DbWorker::start*`, and all call sites, remove the pre-011 `column_exists` fallback in `validation.rs`, simplify `registry.rs::record_required()`, and update `ReferenceSchema` (`schema.rs`) to cover views, reject extra objects, and preserve whitespace in all SQL quoted tokens (`'...'`, `"..."`, `` `...` ``, `[...]`).
    3. Implement `core/db/inspect.rs`, `core/db/admission.rs`, `inspect_control_ledger_offline()`, and the post-recovery `StartupInspectionSession`; route all offline inspection sites (`probe_port`, `reconcile_startup`, `recorded_recovery`/`recorded_recovery_for`, `restore_service/{generation, verify}.rs`, `native/pipeline.rs:285`, `validation.rs::{validate_backup_file_with_required, quick_check_file}`, `shell/backend/start.rs`, `worker/thread.rs`) through them while keeping runtime `inspect_control_ledger()` and WAL connections in `ledger/connection.rs` unchanged.
    4. Update tests without hand-editing `tests/fixtures/bun_schema_snapshot.json` (Bun-parity golden retirement stays in Phase 5 Batch 3): update `shell/startup.rs:595-616` (close setup connection before calling `probe_port()` — `F03`), `tests/backup_api/validation.rs` (`'003_page_hierarchy'` -> `'001_initial'`), `tests/backup_api/slots.rs` (replace pre-008 `stored_name` fixture with `data IS NULL AND bytes_stored = 1`), `tests/db_phase2/main.rs` (`EXPECTED_MIGRATIONS` -> `["001_initial"]`), `tests/migration_registry.rs`, and `tests/db_phase2/migrations.rs` (`fresh_db_matches_bun_golden_snapshot` keeps the unchanged fixture as independent ground truth, asserting full logical schema equivalence + exact 4 seeded `settings` rows + `pages`/`attachments`/`settings` counts matching the fixture and `_migrations` count == `1` / `["001_initial"]`); delete `tests/db_phase2/attachment_migration.rs`; add mandatory acceptance tests covering all 10 gates below.
  - *Implementation gates (`G1–G10`):*
    - `G1` (Schema): independent old-chain vs. baseline logical equivalence (in-memory) + storage-PRAGMA equivalence (`page_size = 8192`, `auto_vacuum = 2`, `WAL`, on temporary on-disk DBs), atomic baseline transaction rollback (no `_migrations` row or partial tables left on error), fresh and repeated startup preserving existing data, and `ReferenceSchema` rejecting `["001_initial"]` DBs with missing/altered/extra tables, views, indexes, triggers, or quoted-token whitespace diffs (`H01`, `H05`).
    - `G2` (Admission): legacy/mixed/unknown/populated-without-`_migrations` rejection with unchanged hashes and zero new `-wal`/`-shm`/`restore-control.sqlite`, existing `restore-control.sqlite` unchanged on refusal, and empty-DB initialization (`CreateOrOpen`) vs. existing-only admission (`OpenExisting` rejecting empty/missing DB; `H05`).
    - `G3` (Ownership): real Windows `FILE_SHARE_READ` concurrent-writer fail-closed (`IoOrLockError`), committed WAL + hot rollback-journal recovery on private copies (originals untouched, transient `-shm` rebuilt), PID-safe RAII temp cleanup + disk-full safety, pure URI encoding (`?`, `#`, `%`, spaces, Unicode, drive letters, UNC) + real Windows filesystem opens (spaces, Unicode, `#`, `%`, drive letters), and `IoOrLockError` fail-closed vs. `CorruptHeader` recovery.
    - `G4` (Desktop): responsive `.setup()` UI thread (no DB copy in setup), explicit `--port` override vs. configured non-default port recovered after unclean shutdown before `probe_existing_instance()` and listener bind (published to `ShellState.port` via desktop integration without Tauri coupling in backend), `RecoveryRequired`/`FailClosed` precedence preserving recovery dialogs, and `has_unresolved_restore_evidence` `Err(_)` fail-closed.
    - `G5` (Backup): creation, `validate_backup_file_with_required`, `quick_check_file` (still accepting ordinary non-RTWiki SQLite DBs), and scheduled backup regressions.
    - `G6` (Restore): complete backup-to-restore round trip (`H05`), native restore (`native/pipeline.rs:285` staged page-size check), `OpenMode::OpenExisting` fenced reopening rejecting empty/missing DBs, and exceptional recovery releasing all inspection handles before file replacement.
    - `G7` (Lifecycle): Package 1–3 cancellation, shutdown, and runtime control-ledger concurrent status polling + writes regressions.
    - `G8` (Performance): 0 main-DB copies on normal quiescent Windows startup end-to-end; <=1 main-DB copy inside `start_backend()`'s unchanged hot-journal inspection session (covering port discovery, generation read, `prove_database`, and admission; separate pre-backend recovery inspection explicitly accepted without a global cache).
    - `G9` (Cleanup): obsolete migrations, `attachments.rs`, `attachment_bytes.rs`, `attachments_dir` plumbing, `column_exists` fallback, and obsolete migration tests removed.
    - `G10` (Quality): `cd src-tauri && cargo fmt --all -- --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`, plus `bun scripts/ci/check-file-sizes.ts` and `bun scripts/verify-docs.ts`.
- **Package B (compatibility removals — Done at `a761bce`):** remove the remaining `mindMap` block alias, dead `mindmap` UI/CSS remnants, pre-011 attachment writer flexibility, and stale `AGENTS.md` claims. Visual-page v1/`mindmap` schema parsing (`src/shared/schemas/visual-page-content.ts`, `src-tauri/src/features/pages/diagrams/visual_page.rs`) and the Bun-era `legacy_backup.rs` fixture are already removed.
  - *Code & dead-code changes:*
    - Dead `mindmap` UI/CSS remnants: delete `.card[data-page-type="mindmap"]` in `src/web/features/dashboard/page-card.module.css` and the 9 unused `mindMap*` UI text keys in `src/web/config/index.ts` (`newAfterMindMapPage`, `mindMapLabel`, `mindMapFitLabel`, `mindMapActualSizeLabel`, `mindMapPage`, `newMindMapPage`, `createMindMapPage`, `mindMapWorkspaceEditLabel`, `mindMapWorkspacePreviewLabel`).
    - `mindMap` rich-editor block alias (TS): remove `createReactMindMapSpec` and `mindMap` registration from `src/web/features/rich-editor/schema.ts` and `blocks/diagram.tsx`; narrow `blockType` from `'diagram' | 'mindMap'` to `'diagram'` and drop `UI_TEXT.mindMapLabel` branches in `blocks/{mermaid-block-view.tsx, diagram-render.ts, mermaid-render.ts}`; remove `'mindMap'` from `SOURCE_ONLY_BLOCK_TYPES` in `src/web/features/pages/page-plain-text.ts`.
    - `mindMap` block alias (Rust): narrow `DIAGRAM_BLOCK_TYPES` to `["diagram"]` in `src-tauri/src/features/pages/diagrams/extraction.rs` and clean the stale comment in `features/pages/search/rich.rs`.
    - Pre-011 attachment writer cleanup: tighten `NewAttachment.data` from `Option<Bytes>` to `Bytes` in `src-tauri/src/features/attachments/repo.rs` (always writes `bytes_stored = 1`; all live callers in `features/import/pipeline/{commit.rs, file_notes.rs}` already supply bytes). Retain the defensive `blob_len.is_none() => 404` / `422` guards in `attachments/routes/{read.rs, markdown.rs}` against corrupt rows.
    - Reconcile `AGENTS.md`: remove the stale Bun-era legacy backup fixture claim (line 85), remove `mind-map` from the first-party block list (line 88), refresh the `runner.rs` FTS5 line reference after Package A (line 91), and remove the stale `dropStoredName()` mid-migration exception and pre-011 NULL-data note (lines 130–131).
  - *Protected boundaries (do NOT remove):*
    - Mermaid's `mindmap` **diagram template** inside a normal `diagram` block (`insert-blocks.ts`, `diagram-template-catalog.ts`, `mermaid-render.ts` `cose-bilkent` layout pin) and PlantUML `@startmindmap`.
    - `LEGACY_OFFICE_MIME_TYPES` (`.doc`/`.ppt`/`.xls`) and `src-tauri/tests/fixtures/parser-corpus/legacy.{doc,ppt,xls}` (active view-only Office format support).
  - *Test updates:* remove/update retired `mindMap` block-alias cases in `tests/rich-blocks-compat.test.ts`, `tests/browser/{diagram-view-controls.pwspec.ts, visual-blocks.pwspec.ts}`, `src-tauri/tests/pages_service/{diagrams.rs, diagram_update.rs}`, and `src-tauri/src/features/pages/search/tests.rs`; reframe `src-tauri/tests/attachments_api/bytes.rs` to a concise defensive NULL-blob check.
  - *Gate:* `bun run typecheck && bun test && bun scripts/ci/check-file-sizes.ts && bun scripts/verify-docs.ts` and `cd src-tauri && cargo fmt --all -- --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`.
- **Sequencing:** Package A -> independent audit -> commit; Package B -> independent audit -> commit; both before Phase 2 starts.
- Batches 3 (Bun-parity fixtures -> Rust-owned goldens) and 6 (documentation rewrites and historical banners) stay in Phase 5 so no snapshot or document is regenerated twice.

**5.1 Audit tools and reproducible commands (record versions and raw output in the cleanup PR)**

- TypeScript dead code:
  - `bun run typecheck` does **not** enable `noUnusedLocals`/`noUnusedParameters` today (`tsconfig.json` sets neither). Run them ad hoc - `bunx tsc --noEmit --noUnusedLocals --noUnusedParameters` - and treat the output as a report; permanently enabling them is a separate decision, not part of this cleanup.
  - `bun run lint`: Biome has `noUnusedVariables` set to **error** (`biome.json`), but `noUnusedImports` is only Biome's recommended rule at its default **warning** severity (verified in Biome's rule docs), and `biome lint` exits 0 on warnings. Either add `noUnusedImports: "error"` (a config change) or run `bunx biome lint --error-on-warnings` ad hoc before treating unused imports as a gate.
  - `bunx knip --reporter compact` and `bunx depcheck`: neither is installed, and `bunx` fetches them over the network. Report-only, record the resolved versions, and add knip as a dev dependency only with owner approval.
- Rust dead code: `cargo check --locked --all-targets` must be warning-free (the Phase 5 PR records the raw output); `cargo clippy --locked --all-targets -- -D warnings`; `cargo machete src-tauri/Cargo.toml` and `cargo +nightly udeps --all-targets` are not installed (ad hoc; udeps needs nightly); `rg "allow\(dead_code\)" src-tauri/src` finds four justified sites at the code baseline (`23b1124`) - `sidecar/settings.rs:17,110`, `sidecar/health.rs:82` and `core/db/migrations/attachments.rs:16`. The three sidecar ones disappear with the Phase 0 retirement, so re-baseline after it; any new occurrence must be justified in review.
- Assets/CSS: `rg` each asset and CSS class against `src/web`, plus the Vite build output for unreferenced chunks. Authored theme JSON lives in `src/web/themes/` (copied to `build/web/themes` by `copy-themes.ts`); `public/` holds the static dictionary, diagram runtime and render-compiler worker; pdf.js viewer assets are copied from `node_modules/pdfjs-dist` at build time (`copy-viewer-assets.ts`). None of those source-of-truth files is deleted as an "orphan" because a build output does not contain it.
- Tests/fixtures: `rg` each fixture name; a parser-corpus file is never touched without updating `src-tauri/tests/fixtures/parser-corpus/manifest.json` (the sha256 manifest).
- Scripts/CI: `git grep` each script and workflow reference in `.github`, `scripts`, `package.json`.

**5.2 Protected files and dynamic-entry allowlists**

- Protected: the `stored_json.rs` parser logic (behaviour unchanged), parser-corpus files and manifest, `bun.lock`/`package.json` pins without approval, `Cargo.lock` without a deliberate change, `src/web/theme/theme-files-bun.ts` (test-runner-only), the `src/web/theme/` bootstrap, Playwright specs, `src/web/themes/`, `public/`, `rust-toolchain.toml`, accepted ADRs and historical docs.
- Dynamic entry points (never removed just because `rg` misses them): `THEME_SHOWCASE_PATH`, lazy routes/chunks, `import.meta.glob` assets, lazy Mermaid/Shiki grammars, worker entries (graphviz, render compiler), `include_str!`/`include_bytes!` fixtures, and files referenced only by tests or build scripts.

**5.3 Evidence required before each deletion**

1. The automated tool flags it **and** a manual reference search finds no use.
2. Dependency: no import in any source, script, workflow or config, and it is not a peer/optional/tooling requirement.
3. File: no import, dynamic import, glob, build reference, test reference, docs link or fixture-manifest entry.
4. Rust: `cargo check`/`clippy` stay warning-free and the full suite passes.
5. The deletion is its own small commit with that proof attached, and the gates pass before and after.

**5.4 Cleanup tasks (dependency order; each task is its own PR and commit series)**

Each task's tests are the gates named under it (the full suite for its area): a task is done only when those gates pass both before and after its deletions, and its failure mode is checked first.

- **C1 - Bun backend and sidecar retirement:** scheduled in Phase 0 (approved 2026-12-19); confirm it here only after the Phase 0 retirement commit and its gates pass - nothing remains to execute in this phase.
- **C2 - TypeScript dead code** (after C1, when the server imports are gone).
  - *Proof:* the 5.1 report, a manual `rg` per removed export, and a diff that only deletes.
  - *Gate:* `bun run typecheck && bun run lint && bun test`.
  - *Failure mode:* deleting a module reached only through a dynamic import or glob - check the 5.2 allowlist first.
- **C3 - Rust dead code and unused dependencies** (after the Phase 1 worker/restore work stabilises; independent of C2).
  - *Gate:* `cd src-tauri && cargo check --locked --all-targets && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked && cargo test --release --locked`.
  - *Failure mode:* deleting a helper that `tests/common/mod.rs` compiles for every suite.
- **C4 - Frontend assets/CSS orphan sweep.**
  - *Gate:* `bun run build:web && bun scripts/measure-bundle.ts && bun --bun x playwright test` plus a visual check of each affected surface.
  - *Failure mode:* a CSS class referenced only from a template string or by a third-party component.
- **C5 - Tests and fixtures cleanup** (after C2/C3).
  - *Gate:* the full Bun and Rust suites; the parser-corpus manifest check.
  - *Rule:* no test is deleted to hide a failure; a deleted test must name the invariant it no longer covers and where that coverage moved.
- **C6 - Scripts and CI cleanup** (after C1; can run in parallel with C2-C5).
  - *Gate:* `bun scripts/verify-docs.ts`, every remaining script executes in its dry-run mode where it has one, and the workflows are read line by line against the scripts they call.
  - *Failure mode:* a workflow step naming a deleted script - CI only fails on the next push.
- **C7 - Dependency pruning**, one dependency per commit with its lockfile diff (after C1-C6).
  - *Gate:* `bun install --frozen-lockfile` on the pruned lockfile, `bun test`, `bun run build:web`, and the Rust gate if a Cargo dependency moves.
  - *Rule:* regenerate `bun.lock` deliberately in that commit (the one place a lockfile change is expected); never delete a package that is only a peer/optional requirement.
- **C8 - Legacy documentation reconciliation** (last; never rewrite the history of accepted ADRs).
  - *Gate:* `bun scripts/verify-docs.ts`.
  - *Scope:* the documents in Phase 4 item 7, plus any doc that links to a deleted path (`verify-docs` catches relative links).

**5.5 Acceptance criteria and gates**

- Every removal has recorded proof and an audited commit; nothing is removed on a tool's say-so alone.
- No test is deleted to hide a failure and no gate is weakened.
- The Phase 0 retirement is confirmed before this phase starts: there is no backend rollback path left to preserve, and Bun remains only the frontend/workspace build and unit-test toolchain.
- Full gates: `bun run format:check`, `bun run lint`, `bun run typecheck`, `bun run build:web`, `bun test`, `cargo check/fmt/clippy/test --locked` (debug + release), embedded-Rust Playwright and `bun scripts/verify-docs.ts`.

### Phase 6 - Frontend Modularity & Architecture Cleanup (final; requested as "Phase 5")

**Starts only after Phases 1-5 are green.** Every task is a behavior-preserving structural move mirroring Rust's `core/` / `desktop/` / `features/` layout; each move is its own audited commit that changes import paths only (plus the extraction named below). Numbered 6 because the dead-code cleanup phase already occupies 5 - it remains the final phase. Depends on Phase 2 (transport and desktop boundary), Phase 3 (autosave laziness and stores) and Phase 5 (dead code removed first).

**Move mechanics (apply to every task):**

- One move per commit: `git mv`, every import updated in the same commit, no reformatting of moved code, no behaviour change.
- `src/web/core/` does not exist yet; create each subdirectory with its first move, not upfront.
- Relative imports are the default: the `@rtwiki/web/*` tsconfig alias exists and `vite.config.ts:76` already defines the matching `resolve.alias`, so either keep relative imports or use the alias - never add a duplicate alias.
- Each move runs `bun run typecheck && bun run lint && bun test` plus the targeted Playwright spec; a move that changes runtime module identity (lazy chunks, CSS modules) runs the full embedded-Rust suite.

- **F1 - `src/web/core/http/`:** one canonical `apiFetch` + typed `ApiError` + Zod response validation. Phase 2 item 5 creates `src/web/services/http.ts` **and converts every caller**; this task only relocates the established module to `core/http/` and updates imports - no transport consolidation is left for Phase 6. *Evidence (historical, measured at `7edaa6a`; re-measure in the Phase 2 gate):* 15 files contained a `fetch(` call at `7edaa6a` (63 matching lines, comments included): `services/pages-api.ts` (12), `services/schedule-api.ts` (13), `services/server-settings-api.ts` (10), `services/backup-api.ts` (5), `services/import-api.ts` (4), `features/trash/trash-view.tsx` (6), `features/file-note/file-note-api.ts` (3), `features/shutdown/shutdown-client.ts` (2), `features/page-history/page-history-api.ts` (2), `features/workspace/use-build-update.ts` (1), `features/rich-editor/spell/spell-checker.ts` (1), `features/rich-editor/blocks/document-block.tsx` (1), `features/rich-editor/blocks/attachment-upload.ts` (1), `diagnostics/error-reporter.ts` (1), `diagnostics/debug-log.ts` (1). *Change:* every `/api/*` call goes through `core/http` (already true after Phase 2); keep documented exceptions: the spell-checker dictionary fetch (an asset, not the API), `use-build-update`'s `cache: 'no-store'` probe, and the diagnostics posts (best-effort, never throwing). *Tests:* `tests/http-transport.test.ts`, a grep gate (`rg -F "fetch(" src/web` returns only the documented exceptions; comments count as matches, so review the list), and the pages API concurrency test. *Failure modes:* two HTTP modules existing at once; a move that changes behaviour instead of import paths only; a diagnostics post that starts throwing.
- **F2 - `src/web/core/desktop/`:** one typed Tauri IPC and event boundary (`window`, `close-flush`, `restart_server`, `autostart`, `notification`, `backend:*` lifecycle events) mirroring `src-tauri/src/desktop/` (`backend.rs`, `lifecycle.rs`, `logging.rs`, `panic_hook.rs`, `state.rs`, `tray.rs`, `window.rs`). *Evidence:* eight raw `invoke()`/`listen()` calls at `7edaa6a` (seven `invoke`, one `listen`) across four files - `App.tsx:146`, `window-chrome.tsx` (`invoke('get_close_behavior')`), `close-dialog.tsx:39,43,64,80,96`, `server-settings-api.ts:153` - plus `getCurrentWindow()` and three dynamic plugin imports in `native-bridge.ts`. *Tests:* extend `tests/desktop-chrome-capabilities.test.ts` into a table mapping each wrapper command to its capability permission in `remote-loopback.json` (the loopback origin is remote to Tauri, so a command without a grant is silently denied), and unit-test the wrappers with a mocked bridge. *Failure modes:* a wrapper command with no capability grant; a plugin import pulled eagerly into the entry chunk; swallowing a plugin error into `false`.
- **F3 - `src/web/core/autosave/`:** move `autosave-controller.ts` and `use-autosave.ts` out of `features/rich-editor/` and extract one shared `useDocumentAutosaveBridge()` (controller creation, status publishing, flush registration); each workspace keeps its own serializer and dirty source, and a workspace whose semantics differ keeps its own hook with a recorded reason. *Evidence:* six workspaces import autosave today - `rich-editor`, `render-note`, `markdown`, `code`, `html-editor` and `visual-pages/mermaid-workspace` - and `features/workspace/save-state.ts:1` imports the `AutosaveStatus` type sideways from `rich-editor`. *Tests:* `tests/autosave-controller.test.ts`, `tests/pages-api-concurrency.test.ts`, `tests/save-state-dirty.test.ts` (all import the moved modules), plus the browser save-indicator/close-dialog specs. *Failure modes:* two owners of the same save state; a flush-ordering regression that breaks Phase 2 item 8's close handshake.
- **F4 - `src/web/core/editors/`:** move the shared CodeMirror 6 plumbing (`use-codemirror.ts`, `code-editor.tsx`, `format-source.ts`, `source-capabilities.ts`) from `features/html-editor/` and `shiki-service.ts` from `features/code/`, so features stop importing sideways. *Evidence:* `use-codemirror` is imported by `App.tsx`, `code-note-workspace`, `editor-language-loader`, `markdown-workspace`, `page-workspace`, `render-note-workspace`, `theme-showcase`, `quick-edit-dialog` and the html-editor modules; `shiki-service` is imported sideways by `file-note-workspace.tsx:43` and `markdown-code-highlight.ts:51`. *Tests:* `tests/code-editor-*.test.ts`, `tests/shiki-service.test.ts`, `tests/workspace.test.ts`, the code IDE Playwright specs. *Failure modes:* a CSS module or lazy-chunk path changing (editor theme), a cycle between `core/editors` and a feature.
- **F5 - `src/web/core/stores/` and `App.tsx` breakup:** finalize the isolated lightweight stores (`editorStatus`, `saveState`, `backendLifecycle` - Phase 3 item 7 starts `editorStatus`), split `App.tsx` (1,461 physical lines at `7edaa6a` by `wc -l`; 1,378 non-blank - PowerShell's `Measure-Object -Line` skips blank lines) into focused shell hooks/regions, and extract the office icon map out of `file-note/document-viewer.tsx`. Suggested regions from the current structure: `useCloseFlushHandshake` (`App.tsx:156,170`), `useWorkspaceViews` (calendar/settings/trash/dashboard flags, `:402-439`, rendered at `:1308-1375`), `usePageActions` (create/upload/import, `:799-896`), and the status consumer (`:819-824`). Move `OFFICE_TABLER_ICONS` (`document-viewer.tsx:311`), `officeIcons` (`:446`) and `officeComponents` (`:626`) into their own module. Do **not** unify `@viz-js/viz` and `@p10node/graphviz` here: Phase 3 item 9 measures whether one package can serve both contexts, and both are live today (the two chunks are 1,365,092 B and 1,364,545 B in the current build output). *Tests:* the render-count test for the status store, existing workspace tests, and the browser specs for each moved surface. *Failure modes:* a hook extraction changing effect order (the close-flush and page-load effects are order-sensitive); an icon module that pulls the office engine into the entry chunk.
- **Gate:** zero behavior regressions - the full TypeScript, Rust and embedded-Rust Playwright suites pass cleanly, and `bun scripts/verify-docs.ts` passes after every move.

## 7. API contract inventory required before implementation

The current production API is broader than page CRUD. Build a checked-in inventory before changing shared DTOs or response handling.

| Area | Existing route family to inventory | Contract details that must be captured |
|---|---|---|
| Health/runtime | `/health`, runtime info/diagnostics | status, app identity, browser/desktop mode, health semantics |
| Pages | `/api/pages`, `/api/pages/{id}`, batch operations, move, duplicate, restore, convert | query semantics, PageSummary/PageDocument shape, version/CAS, hierarchy rules, pagination and errors |
| Page history/recovery | page revisions, undo/redo, operation log, trash/recovery | retention, actor, revision snapshots, conflicts and 410/404 semantics |
| Diagrams | page diagram list/get/update endpoints | source/language limits, expected version, canonical serialisation |
| Attachments | upload/list/page attachments/download/text/markdown | multipart field names, size ceilings, stream behaviour, content types and path safety |
| Import | `/api/import` and preview/commit pipeline | supported formats, limits, response variants, rollback and error mapping |
| Schedule | entries, individual entry, reminders and presets | query filters, date/time serialization, recurrence defaults and ordering |
| Settings | server, desktop, appearance and AI-tool settings | omitted vs null, merge semantics, cache updates, validation and restart side effects |
| Backup | overview, inspect, settings, run | backup slot schema, schedule consistency, file metadata, validation result |
| Restore/shutdown | restore start/status, shutdown | operation ID, 202, idempotency, token header, status lifecycle, cancellation and non-AI exposure |
| OpenAPI/AI tools | `/openapi.json`, `/api/ai/tools` | exact documented subset, tag-derived visibility, stable ordering and request/response schemas |

For each route record:

- method and path;
- query parameter order/first-value behaviour and decoding;
- required and optional headers;
- JSON/multipart/empty body and exact body-size limit;
- success status and response shape;
- error status, code/message shape and whether response can be non-JSON;
- omitted, null and default-value behaviour;
- ordering and pagination guarantee;
- streaming/backpressure behaviour;
- whether route is public OpenAPI, AI-safe, intentionally undocumented or destructive/internal;
- conformance test that exercises the corpus against the Rust routes and validates the generated TypeScript types against the Rust DTOs (ts-rs) or the checked-in golden fixtures.

Do not derive the API contract from OpenAPI alone: some internal/destructive routes are intentionally absent. The route inventory must include them with that reason recorded.

**Sequencing:** this inventory is an early Phase 0 prerequisite (§6, Phase 0a), not only a Phase 4 task - P2.2, P2.8 and the Phase 4 contract work all change DTOs and response handling, so the inventory must exist first.

---

## 8. Package and upstream API review

### 8.1 Current pinned toolchain/package baseline

The audited manifests show exact npm dependency versions and committed lockfile use; Rust uses a committed Cargo lockfile with `--locked` gates and `rust-toolchain.toml` channel `1.100.0` including `clippy` and `rustfmt`.

Notable direct versions present in the audited manifests:

| Layer | Current declared package versions | Plan |
|---|---|---|
| Bun | `1.4.5` in every workflow (`bun-version`) and `@types/bun 1.4.5` | Keep pinned; use frozen lockfile in CI. |
| TypeScript / React | TypeScript `7.0.2`, React/React DOM `19.3.1` | No upgrade required for this task. |
| Vite / Biome / Playwright | Vite `8.4.1`, Biome `2.6.8`, Playwright `1.65.1` | Keep exact pins. After the Phase 0 retirement the embedded-Rust browser run is canonical; Bun still runs frontend/shared unit tests. Vite 8 exposes `build.rolldownOptions`; `build.rollupOptions` is a deprecated alias. |
| Zod | `4.6.7` | Use Zod 4 JSON Schema export for representable contracts; document custom/unrepresentable checks. |
| Tauri JS | `@tauri-apps/api 2.12.5`, CLI `2.12.6` | Keep current exact pins unless a specific API incompatibility is proven. |
| Tauri Rust | `tauri 2.12.7`; plugins pinned in Cargo.toml | Keep the existing Rust/JS major and tested minor compatibility. |
| HTTP server | Axum `0.8.9`, Tokio `1` with explicit features | Keep the existing Axum architecture and enabled feature set; do not blindly enable broad features. `tower-http` is not a direct dependency (removed with the spike); the lockfile still resolves `tower-http 0.6.11` transitively. |
| SQLite | rusqlite `0.43.0`, `bundled` and `cache` | Preserve bundled SQLite for portable Windows builds and worker ownership. |
| OpenAPI | utoipa `6.0.0` | Keep generated Rust OpenAPI for `/openapi.json` and `/api/ai/tools`, but remember it documents 26 paths / 31 operations and no response schemas: test it against the real production routes and the shared contract corpus. `utoipa-axum` was removed with the spike. |
| Document parsers | anydoc `0.2.5`, pdf_oxide `0.3.78`, encoding_rs `0.8.44`, flate2 `1.1.10` | No parser changes in this integration task; preserve the evaluated frozen dependency set. |
| Frontend sanitization/content | DOMPurify `3.4.18`, BlockNote `0.57.0`, Mantine `9.8.2` | No broad upgrades or editor rewrites. |

Versions above are the repository's declared manifest versions at the audited commit, not claims that they are the latest upstream releases. The lockfiles are the actual resolution source.

### 8.2 Package API constraints to respect

- **Tokio:** `spawn_blocking` is appropriate for bounded blocking work, but once a blocking closure has started it cannot be cancelled by aborting the task. Long-running/blocking tasks consume blocking-pool capacity. Keep genuinely persistent ownership on the dedicated DB worker thread; bound the use of `spawn_blocking` and supervise long-running restore work. See the official [Tokio `spawn_blocking` documentation](https://docs.rs/tokio/latest/tokio/task/fn.spawn_blocking.html), [task cancellation notes](https://docs.rs/tokio/latest/tokio/task/) and [runtime shutdown behaviour](https://docs.rs/tokio/latest/tokio/runtime/struct.Runtime.html).
- **Axum:** retain the explicit graceful-shutdown future and bounded body handling. Axum's serving future completes after the graceful shutdown signal; body-limit middleware has extractor-specific semantics, so direct body streaming still needs an explicit limit. See [Axum graceful shutdown](https://docs.rs/axum/0.8.9/axum/serve/struct.Serve.html) and [DefaultBodyLimit](https://docs.rs/axum/0.8.9/axum/extract/struct.DefaultBodyLimit.html).
- **rusqlite:** `prepare_cached` is only valid with the `cache` feature, which this crate enables. Do not share one `Connection` across tasks; submit DB closures to the owning worker. See [rusqlite 0.43.0 Connection](https://docs.rs/rusqlite/0.43.0/rusqlite/struct.Connection.html).
- **SQLite backups/WAL:** `VACUUM INTO` creates a separate compacted database and leaves the source unchanged; rowids without an explicit integer primary key can change. WAL checkpoints and connection lifetimes affect file replacement/close behaviour. See [SQLite VACUUM](https://www.sqlite.org/lang_vacuum.html) and [SQLite WAL](https://sqlite.org/wal.html).
- **Tauri:** the exit/close path must prevent the app from terminating before asynchronous lifecycle work completes. Tauri's `ExitRequestApi::prevent_exit` is the event-level mechanism and must be used at the event boundary, not assumed to work from an arbitrary `AppHandle`. See [Tauri ExitRequestApi](https://docs.rs/tauri/2.12.7/tauri/struct.ExitRequestApi.html) and [Tauri window event behaviour](https://v2.tauri.app/reference/javascript/api/namespacewindow/).
- **utoipa:** keep the code-first derivation for `/openapi.json` and `/api/ai/tools`. The 6.0.0 derive supports `paths(...)`, `components(schemas(...))`, `nest(...)` and `version = "3.1.0"` (the default), but the document currently carries 26 paths / 31 operations with response descriptions only - no response body schemas - so it is not a source for DTO generation; validate it against the shared Zod contracts and the checked-in route inventory instead. See [utoipa 6.0.0 OpenApi](https://docs.rs/utoipa/6.0.0/utoipa/trait.OpenApi.html).
- **Zod 4:** `z.toJSONSchema()` is a supported conversion (4.6.7): the default target is `draft-2020-12` (`openapi-3.0` is also available), `io: 'input'` gives the request-side shape, and the default `unrepresentable` policy is `throw`. `z.object()` **strips** unknown keys on parse even though its JSON Schema output sets `additionalProperties: false` - use `z.strictObject()` (or validate against the generated JSON Schema) where unknown fields must be rejected. Transforms, custom schemas and several non-JSON concepts cannot be soundly represented. Export only representable request/response shapes; keep semantic validation in application services and mark unsupported constructs explicitly. See [Zod JSON Schema](https://zod.dev/json-schema) and [Zod 4 release notes](https://zod.dev/v4).
- **Playwright:** `webServer` accepts an array of server configurations (and `testProject.webServer` scopes one to a project), so auxiliary processes can be launched from the same config. After the Phase 0 retirement the embedded Rust runtime is the only application server; keep running the same browser suite against the real application rather than creating a separate, weaker Rust-only suite. See [Playwright webServer](https://playwright.dev/docs/test-webserver) and [TestConfig](https://playwright.dev/docs/api/class-testconfig).

### 8.3 Dependency change policy

No dependency upgrade is required by the findings in this plan. Any proposed upgrade must include: a specific bug/security/advisory/API need, exact upstream release notes, a lockfile diff review, Rust/npm compatibility evidence, Windows build/test results, bundle/installer size impact and a rollback path. Do not upgrade a package just because a newer version exists. The same approval rule covers new dependencies: `ts-rs`, `openapi-typescript`, `knip` and `depcheck` are not installed today, and fetching one ad hoc with `bunx` or `cargo install` is not owner approval.

---

## 9. Current CI status at audit time

At audit time the current workflow run is [`Build and Package #50505390118`](https://github.com/Rajendertyagi/RTWiki/actions/runs/50505390118). It is **not fully green yet**: several jobs were still in progress when checked, so do not describe the run as green until GitHub reports final conclusions for them.

| Job | Status observed during audit |
|---|---|
| Verify: format, lint, typecheck, Bun test, web build, Bun server compile | **Success** |
| Rust backend debug tests | **Success** |
| Documentation quality | **Success** |
| Rust release tests | **In progress when checked** |
| Playwright against the real application | **In progress when checked** |
| Playwright against embedded Rust | **In progress when checked** |

**Known failure history:** in an earlier run, `shutdown::a_backup_in_flight_is_awaited_and_a_stuck_one_is_reported` in `src-tauri/tests/lifecycle/shutdown.rs` failed. Its stuck-backup branch calls shutdown with `Duration::from_millis(50)`; the production budget reserves 40% for pre-close stages, leaving only 30 ms for worker close, and CI reported `database worker did not close within the deadline`. The current run's Rust debug job is green, but one green run does not prove the deadline is scheduler-tolerant (§0 still tracks it as a Phase 0 baseline item). Phase 0 must use deterministic barriers and a scheduler-tolerant test deadline, and record a debug **and** release run. Do not simply weaken production guarantees or remove the assertion.

---

## 10. Agent ownership and parallel execution rules

This work has cross-file state machines. Parallelism is useful only when agents do not edit the same ownership boundary.

### Recommended roles

| Role | Responsibility | Editing rights |
|---|---|---|
| Coordinator / architecture owner | Own this plan, resolve design decisions, sequence phases, review diffs and enforce scope | May edit plan/docs; does not concurrently implement restore internals |
| Independent audit/test agent | Read-only source audit, reproduce bugs, add separately assigned deterministic regression tests | Read-only until explicitly assigned one test-only change |
| Restore/lifecycle owner | Own RestoreGate, BackupGate interaction, restore supervisor/journal, shutdown integration and related Rust tests | Exclusive ownership of restore/lifecycle files during Phase 1 |
| Shell settings owner | Own Tauri shell settings boundary, geometry persistence, cache and flush lifecycle | Starts after Phase 1 gate/API design; no independent gate edits |
| Page API/data owner | Own PageSummary/PageDocument contract and Rust routes/repositories | Exclusive ownership of page contract and list endpoint files during Phase 3 |
| Frontend resilience owner | Own request sequencing, durable draft recovery and shared transport | Starts after Phase 1 and precedes the page DTO split (Phase 3); avoid editing pages-api concurrently with the Page API owner |
| Desktop lifecycle owner | Owns the close-request state machine, the backend lifecycle record, tray/close wiring, the Tauri capability/permission files and the real-shell acceptance checklist | Exclusive ownership of `src-tauri/src/desktop/**`, `src-tauri/src/lib.rs`, `src-tauri/permissions/**`, `src-tauri/capabilities/**`, `src/web/components/close-dialog.tsx`, `window-chrome.tsx` and `src/web/services/native-bridge.ts` during Phase 2 |
| Contract/verification owner | Own route inventory, conformance fixtures, OpenAPI and CI conformance gates | Can prepare fixtures read-only first; integrates after API shape is agreed |

### Mandatory coordination rules

1. One coordinator owns the plan and merges work. Do not have two agents independently editing the same plan file.
2. The restore/lifecycle state machine has one implementation owner. Do not parallelise `restore_service/gate.rs`, `perform.rs`, `shutdown.rs` and their tests across independent coding agents.
3. Agents must state the exact branch/HEAD they used and the files they changed. Rebase/re-check before implementation if the branch moved.
4. Keep changes in separate commits by workstream. No unrelated formatting, dependency bumps or broad refactors in a correctness commit.
5. A test agent must not change the expected behaviour merely to make a test green. Every changed test must state which invariant it proves.
6. The Rust backend is the only implementation; the shared TypeScript contract and the Rust DTOs change together, checked by generated types.
7. After each phase, run its narrow tests and full required gates before starting the next phase.
8. Phase 2 has one desktop lifecycle owner (above). `App.tsx` and `remote-loopback.json` are shared with the frontend resilience owner, so they are edited by one owner at a time: the desktop owner lands the Rust protocol and capability first, then hands over; the frontend owner rebases on that commit and re-runs the desktop owner's focused tests before editing.
9. Handovers are sequential and recorded - branch/HEAD, files and the tests re-run on both sides. No two agents edit the same shared file concurrently.

---

## 11. Required verification commands and test matrix

Use the repository's actual scripts and pinned versions. The exact commands below reflect the checked-in workflow and project setup; confirm script names on the implementation branch before running.

### TypeScript / frontend

```powershell
bun install --frozen-lockfile
bun run format:check
bun run lint
bun run typecheck
bun run build:web
bun test
```

### Rust debug

```powershell
cd src-tauri
cargo check --locked
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

### Rust release

```powershell
cd src-tauri
cargo check --release --locked
cargo test --release --locked
```

### Browser and packaged desktop

```powershell
bun --bun x playwright test
```

Run the same Playwright suite against:

- embedded Rust/Axum backend, staged as the actual application executable;
- packaged Windows portable desktop artifact through the canonical desktop workflow/smoke scripts.

### Focused tests to add/extend

| Concern | Existing test area | New mandatory coverage |
|---|---|---|
| Restore candidate identity/race | `src-tauri/tests/backup_restore/swap.rs`, `route.rs` (the Bun `tests/backup-validation.test.ts` is retired in Phase 0) | Replace slot between validation and copy; ensure exact validated artifact or refusal |
| Restore rollback/crash | `src-tauri/tests/backup_restore/rollback.rs`, `swap.rs`, `reopen.rs`, `cancel.rs` (the Bun `tests/backup-restore-rollback.test.ts` is retired in Phase 0) | Fault-inject each swap stage, restore-task panic and startup recovery with journal states |
| Restore caller cancellation/status | `src-tauri/tests/backup_restore/cancel.rs`, route tests | Abort caller after accept; poll operation ID; reject duplicate/replayed request |
| Shutdown admission | `src-tauri/tests/lifecycle/shutdown.rs` | Deterministic restore-vs-shutdown admission race and Tauri exit test |
| Settings vs swap | shell settings and restore integration tests | Concurrent geometry/close-setting operation must complete before swap or use cached state |
| Page contracts | `src-tauri/tests/contract_sweep/pages.rs` | Summary/document DTO conformance and exact null/omitted/default behaviour |
| Pagination | `tests/pages-snapshot.test.ts` (frontend) + Rust `pages_service` tests | Mutable sort-key update between windows; no omissions under snapshot semantics |
| Frontend stale loads | `tests/search-phase3-controller.test.ts` | Old success and old error after newer request cannot mutate UI |
| Autosave | `tests/autosave-controller.test.ts`, `tests/pages-controller-flush.test.ts`, browser save-indicator/close-dialog tests | Close/tray/Stop flush handshake; portable draft recovery (Rust `data/`) with base-version check, quota and version handling |
| No-op writes | Rust page service/repository tests | Identical title/content/identity values do not create revision/log/version bump |
| API transport | service tests | Invalid JSON, empty response, network/offline, abort, timeout, server 4xx/5xx, retry policy |
| Production API conformance | `src-tauri/tests/contract_sweep/`, existing route tests, the ported Rust AI-tools assertions (`http/openapi/tests.rs`, `settings_api/ai_tools.rs`) | One fixture corpus through the Rust routes, with the generated TypeScript types checked against the Rust DTOs (ts-rs) or the checked-in golden fixtures |
| OpenAPI | `src-tauri/src/http/openapi/tests.rs` | Real production paths; the document carries response descriptions only (no response schemas); untagged destructive endpoints excluded |
| Bun/sidecar retirement (Phase 0) | `src-tauri/tests/shell_backend.rs`; `src-tauri/tests/backup_interop/` reduced to the checked-in legacy Bun-created backup fixture (Rust-to-Bun direction retired); workflow jobs | `RTWIKI_SHELL_BACKEND` has no effect; `cargo test` passes with no Bun on PATH; the browser suite runs only against the shell |
| Native capabilities | `tests/desktop-chrome-capabilities.test.ts`; new `tests/native-bridge.test.ts` | Six window permissions plus the plugin permission list asserted against `remote-loopback.json`; `unsupported`/`denied`/`failed` outcomes; a `void` notification call is never reported as delivered |
| Backend lifecycle reconciliation | new `tests/browser/backend-lifecycle.pwspec.ts`; Rust `desktop::` tests | Monotonic `transitionId`; stale snapshot/event rejected; one cause owner; expected vs unexpected stop after a WebView reload |
| Close-request state machine | `tests/browser/close-dialog.pwspec.ts`; `tests/pages-controller-flush.test.ts`; Rust lifecycle tests | Joined requests and action precedence; attempt identity; stop authorization before `/api/shutdown`; revision-ordered snapshots and events (including the expired payload); reconciliation of ambiguous acceptance to a total outcome; expiry, "Keep waiting" and `get_close_request_state`; Force Quit never bypasses the restore barriers |
| Conflict resolution | `tests/pages-api-concurrency.test.ts`; jsdom conflict-bar test | Atomic latch clearing, second 409 retention, duplicate leaves the original latched, newer edit generation preserved |
| DST / wall clock | `tests/schedule-notifier.test.ts` | Gap/overlap per zone (New York 01:30, Berlin 02:30), monotonic jump detection, persisted ledger across restart |
| Error-envelope conformance | new `tests/error-catalog.test.ts`; `src-tauri/tests/contract_sweep/error_catalog.rs`, `error_inventory.rs` | Bidirectional Rust/TS catalogue equality, route-level code assertions, inventory coverage of every error-producing path |
| Version reconciliation | `tests/search-phase3-controller.test.ts` | An older response never replaces a newer selection; a dirty editor is not clobbered |
| Performance | `src-tauri/tests/search_bench/main.rs` (`#[ignore]`), `tests/browser/perf.pwspec.ts`, DB worker metrics (P3.1) | list bytes, startup load, worker queue P95, search P50/P95/P99, large-document saves |

---

## 12. Definition of done

This task is complete only when all of the following are true.

### Restore and shutdown

- [ ] Backup slot cannot change between candidate validation and use.
- [ ] Restore admission and shutdown admission have an explicit atomic barrier.
- [ ] A restore admitted before shutdown is awaited; no restore can start after admission is closed.
- [ ] A caller disconnect does not cancel an accepted restore.
- [ ] Restore task panic is supervised and cannot leave the app serving with a closed/unknown database.
- [ ] Shutdown on every path (HTTP shutdown and Tauri exit, not only desktop Quit) waits for the restore task to record the outcome and finish rollback or fail-closed recovery before the database closes.
- [ ] Every interrupted/ambiguous file state is journalled or inferable and fails closed at startup, with a shell-level recovery status when startup refuses to launch.
- [ ] Existing `rtwiki.restore-partial`, pre-restore copies and rollback guarantees are preserved.
- [ ] Restore status can be recovered by operation ID after network failure or app relaunch.
- [ ] Duplicate restore start requests are idempotently rejected/returned, not executed twice.

### Shell and database ownership

- [ ] Runtime geometry/close settings do not open independent SQLite connections.
- [ ] Shell preference writes are ordered with DB close through an explicit flush barrier.
- [ ] The single `DbWorker` write-owner design remains intact.

### Frontend and API

- [ ] List/tree state contains summaries, not every page body.
- [ ] Selected page content loads lazily and is cached by version.
- [ ] Tree pagination/snapshot has a defined consistency contract and cannot omit pages due to a mutable sort key.
- [ ] Stale request success/error cannot mutate current state.
- [ ] Closing, tray quit and Stop Server flush pending autosave before exiting or hiding, and on flush failure or timeout they keep the app open with a visible unsaved-work error until the user retries or explicitly force-quits; OS logoff/shutdown is a best-effort flush that never blocks the OS; any crash-recovery drafts live in the portable data directory and never overwrite a newer server version.
- [ ] Identical effective writes do not create unnecessary revisions/operations/version increments.
- [ ] Frontend transport errors, aborts, timeouts and response parsing are consistent.
- [ ] Rust is the single backend (the Bun backend and sidecar mode are retired; Bun remains only the frontend/workspace toolchain) and the TypeScript API types are generated from the Rust DTOs (ts-rs) or checked against golden fixtures.
- [ ] Restore/shutdown remain absent from AI-safe tool exposure.

### Performance and maintainability

- [ ] Before/after measurements exist for list payload, list load, browser heap, worker queue and search.
- [ ] No read pool or FTS rewrite is introduced without benchmark evidence and a semantic-conformance ADR.
- [ ] Dependency lockfiles remain frozen and deliberate.
- [ ] Docs accurately distinguish current implementation, accepted design and deferred work.

### Release gates

- [ ] Frontend format, lint, typecheck, tests and build pass.
- [ ] Rust check, fmt, clippy, debug tests and release tests pass with `--locked`.
- [ ] The Playwright suite passes against the embedded Rust shell (canonical), and the Bun frontend/shared tests pass.
- [ ] Windows portable packaging and smoke tests pass.
- [ ] All failures are resolved or explicitly classified as unrelated, with evidence; no required job is silently skipped.

---

## 13. Explicit non-goals and deferred decisions

Do not do the following as part of this task:

- Do not remove Bun as the frontend/workspace build, package and unit-test toolchain.
- Do not change the frontend to use Tauri IPC for core page/database operations.
- Do not replace the dedicated `DbWorker` with unrestricted concurrent SQLite connections.
- Do not rewrite the complete React app or feature-module architecture.
- Do not convert stored documents to a new format or bulk-migrate pages.
- Do not change search from `LIKE` to FTS5 without benchmark results and a semantic parity ADR.
- Do not add database read pools or raise queue capacity without measured contention.
- Do not replace snapshot history with diff history until revision size/retention measurements justify it.
- Do not bulk-upgrade dependencies or change compiler/toolchain pins incidentally.
- Do not weaken path validation, request-body limits, origin/host controls or AI-tool filtering as part of a performance fix.
- Do not remove or relax a failing regression test to obtain a green CI run.
- Do not rewrite accepted ADRs or historical documentation to make the repository look more complete than it is.
- Not in this plan (owner decision 2026-12-19): fuzzing harnesses, a Tauri capability/command input-validation audit, a global router-level request-body ceiling (per-route limits stay), hard CI bundle-size budgets (`measure-bundle.ts` stays informational) and a broad a11y lint sweep - real keyboard navigation and focus traps must keep working.

### Separate decision required later

A possible `FTS5`/trigram search upgrade should be a separate research and decision task. It changes observable search semantics and is not a mechanical backend-porting issue.

---

## 14. Main risks and mitigations

| Risk | Why it matters | Mitigation |
|---|---|---|
| Restore gate redesign accidentally changes timeout/defer semantics | Could permit close during restore or leave app permanently quiesced | Write state diagram and race tests before implementation; one owner only |
| Candidate validation gate held for a long integrity check | Can delay backup scheduling and user operations | Separate gate-wait deadline from candidate integrity-check duration; expose progress/status |
| Restore journal disagrees with filesystem after crash | Could direct recovery to wrong file | Journal stage transition only after durable file operation; startup verifies actual files and DB integrity before action; preserve copies |
| Shell preferences queue is not flushed at exit | Last geometry/setting change lost | Explicit close barrier with awaited revision completion |
| Summary/document DTO migration misses one editor path | Content appears blank or stale for a page type | Audit every `Page.content` usage and keep compile-time types distinct; run full all-page-type browser tests |
| Snapshot API over-fetches too much metadata | Tree response may still be large | Measure; add snapshot cursor only if required; never return document bodies |
| Portable draft storage failure | Crash-recovery persistence may fail | Non-fatal fallback, report state, retain in-memory snapshot and server autosave |
| JSON Schema export omits custom semantic rules | Rust might accept an invalid business operation | Shared schema for shape only; explicit Rust semantic validation and differential fixture tests |
| API helper hides meaningful errors | UI may treat conflict/offline as same failure | Typed errors with domain mapping; do not auto-retry unsafe mutations |
| CI timing flake masks product issue | False confidence or chronic red pipeline | Deterministic barriers; report exact budgets; keep production deadline tests |
| Old audit docs are stale | Agents may reimplement solved issues | Treat current source and current workflows as authority; mark historical findings revalidated |
| Loss of Bun test coverage | The 89 Bun-only files retire with `src/server/`; a behaviour only they asserted could silently lose its test | Category-level gap check in Phase 0a maps each area to a surviving Rust suite or Playwright spec; every unmapped assertion is an explicit gap recorded before deletion, and all frontend, shared and Playwright tests are kept |
| Recovery-mode UX when startup refuses | A `needs_recovery` journal state stops the app before the HTTP server exists, so the status endpoint cannot explain it | The shell reads the journal before starting the server and shows recovery status with explicit choices (P2.1, Phase 1 item 4); tests cover the refusal path |

---

## 15. Source and reference links

### Repository source at the audited branch

- [Branch `feature/rust-backend-migration`](https://github.com/Rajendertyagi/RTWiki/tree/feature/rust-backend-migration)
- [Audit provenance: audited commit `929e9b1`](https://github.com/Rajendertyagi/RTWiki/commit/929e9b1f131b93100b5fd57d7b34f387d8a02ab0), [reconciled at `7edaa6a`](https://github.com/Rajendertyagi/RTWiki/commit/7edaa6a22cdc050f5fa28701e61996178464546f)
- [Current plan revision `11be4fc`](https://github.com/Rajendertyagi/RTWiki/commit/11be4fc55ba3f75d2d0881271272ce14b0d37c4a) and [code baseline `23b1124`](https://github.com/Rajendertyagi/RTWiki/commit/23b1124760269ff3f2e08d02bb0478589e481d13)
- [Rust migration plan](https://github.com/Rajendertyagi/RTWiki/blob/feature/rust-backend-migration/docs/PLAN_RUST_BACKEND_MIGRATION.md)
- [Post-migration audit/optimization document](https://github.com/Rajendertyagi/RTWiki/blob/feature/rust-backend-migration/docs/POST_MIGRATION_AUDIT_AND_OPTIMIZATION.md)
- [Development standards](https://github.com/Rajendertyagi/RTWiki/blob/feature/rust-backend-migration/docs/DEVELOPMENT_STANDARDS.md)
- [Dependency status](https://github.com/Rajendertyagi/RTWiki/blob/feature/rust-backend-migration/docs/DEPENDENCY_STATUS.md)
- [Architecture](https://github.com/Rajendertyagi/RTWiki/blob/feature/rust-backend-migration/docs/ARCHITECTURE.md)
- [Data model](https://github.com/Rajendertyagi/RTWiki/blob/feature/rust-backend-migration/docs/DATA_MODEL.md)
- [Security](https://github.com/Rajendertyagi/RTWiki/blob/feature/rust-backend-migration/docs/SECURITY.md)
- [CI workflow](https://github.com/Rajendertyagi/RTWiki/blob/feature/rust-backend-migration/.github/workflows/build.yml)
- [Current workflow run](https://github.com/Rajendertyagi/RTWiki/actions/runs/50505390118)

### Upstream documentation consulted

- [Tokio `spawn_blocking`](https://docs.rs/tokio/latest/tokio/task/fn.spawn_blocking.html)
- [Tokio task cancellation](https://docs.rs/tokio/latest/tokio/task/)
- [Tokio runtime shutdown](https://docs.rs/tokio/latest/tokio/runtime/struct.Runtime.html)
- [Axum 0.8.9 graceful shutdown](https://docs.rs/axum/0.8.9/axum/serve/struct.Serve.html)
- [Axum 0.8.9 default body limit](https://docs.rs/axum/0.8.9/axum/extract/struct.DefaultBodyLimit.html)
- [rusqlite 0.43.0 `Connection`](https://docs.rs/rusqlite/0.43.0/rusqlite/struct.Connection.html)
- [SQLite `VACUUM INTO`](https://www.sqlite.org/lang_vacuum.html)
- [SQLite WAL](https://sqlite.org/wal.html)
- [Tauri 2.12.7 `ExitRequestApi`](https://docs.rs/tauri/2.12.7/tauri/struct.ExitRequestApi.html)
- [utoipa 6.0.0 `OpenApi`](https://docs.rs/utoipa/6.0.0/utoipa/trait.OpenApi.html)
- [Zod JSON Schema conversion](https://zod.dev/json-schema)
- [Playwright web server configuration](https://playwright.dev/docs/test-webserver)

---

## 16. Final recommendation

Implement **Phase 0 first**: build the §7 API contract inventory, record the baseline, run the category-level coverage gap check, then retire the Bun backend and sidecar under owner decision (a) - accepting that there is no runtime sidecar rollback during Phase 1 implementation, with Git history and prior release builds as rollback - and keep the legacy Bun-created backup fixture. Then complete **Phase 1 restore/shutdown correctness** with one owner, including the supervisor settlement permit that every shutdown path waits on before closing the database. Do not start the page-summary refactor or shell-settings rewrite while the destructive restore lifecycle is still ambiguous. Once restore admission, backup candidate identity, settlement and panic recovery are proven, move to shell settings ownership, then frontend autosave/transport and desktop durability (Phase 2 - where a failed flush keeps the app open and only an explicit Force Quit exits), then page-summary/snapshot APIs (Phase 3), then production contract conformance (Phase 4).

The most valuable result is not a more complicated Rust backend. It is a backend whose destructive operations have a provable lifecycle, whose SQLite file has one clear owner, whose frontend transfers only the data it needs, and whose single Rust runtime is backed by the retained frontend toolchain and a portable, verifiable data directory.

---

## 17. Frontend / Tauri integration findings (2026-12-19)

Source: the owner's line-by-line audit of the TypeScript frontend and Rust/Tauri integration, folded into this plan. Spot-checks at the 2026-12-19 audit confirmed: `remote-loopback.json` granted only `core:event`, window controls and `close-dialog` (autostart/notification permissions exist only in `default.json`, which Tauri 2 limits to local origins); `native-bridge.ts` swallowed errors in its catch blocks; `restoreBackup` answered `restore-failed-<status>` and dropped the server reason; `use-pages-controller.ts` synced on `updatedAt`; `listAllPages` paged through full pages; `vite.config.ts` still used `rollupOptions`; and the eager entry bundle was 837.2 KB. Re-checked at `74163cb` (2026-12-21): the restore client has since been remediated - `backup-api.ts` preserves `{error, reason}`, treats a 202 as acceptance, keeps the submitted id and validates status records (`tests/restore-operation.test.ts`) - while `remote-loopback.json` still lacks the plugin permissions (it grants six window permissions), `native-bridge.ts` still swallows errors, `use-pages-controller.ts` still syncs on `updatedAt`, `listAllPages` still pages through full pages and `vite.config.ts` still uses `rollupOptions`. The eager-bundle figure is historical. Every other item is reported and must be re-verified when its phase starts.

### 17.1 Correctness (fix first)

| # | Item | Status at reconciliation |
|---|---|---|
| A1 | Tauri 2 ACL silently blocks Autostart and native Notifications for the loopback origin; `native-bridge.ts` hides the failure | Confirmed at `74163cb`: six window permissions plus `close-dialog` in `remote-loopback.json`, plugin permissions only in `default.json`, errors swallowed. Native notification delivery is unobservable (the Tauri API returns `void`), so success can only mean "granted and accepted". |
| A2 | Port restart races Rust navigation with cross-origin `/health` polling from the old origin (CORP/ same-origin) | Confirmed at `74163cb`: `restart_server` (`desktop/backend.rs:444-494`) already owns rebind and navigation, but `server-settings-api.ts:147-160` still polls from the old origin and `settings-workspace.tsx:368-386` still navigates. The recovery contract when rebind succeeds but navigation fails is undefined. |
| A3 | `CloseDialog`: busy never reset after "Minimize" | Confirmed at `close-dialog.tsx:90-104` (the success path never resets `busy`); the pre-listen `close_dialog_ready` is a deliberate two-stage arming (`:39-41`, re-armed at `:64-66`) and must not be naively reordered |
| A4 | Rust `backend:error` / `backend:crashed` / `backend:stopped` have no frontend listeners | Confirmed with correction at `74163cb`: `backend:error` (`lifecycle.rs:20`) and `backend:stopped` (`:22`) exist; **`backend:crashed` does not exist at HEAD** (the earlier reference was stale). No frontend listener and no lifecycle snapshot exist. |
| A5 | Non-JSON error bodies throw `SyntaxError` in most page API calls; backup restore discards `{error, reason}` | Partly remediated at `74163cb`: restore now preserves `{error, reason}` and its 202/status validation (`backup-api.ts`, `tests/restore-operation.test.ts`). Remaining current defect: 22 `res.json()` sites in `pages-api.ts` and re-implemented error parsing across services. |
| A6 | `BackupOverview` omits `prePreset`; selected-page sync compares timestamps instead of `version` | Confirmed at `74163cb` (`backup-api.ts:33-38`; `use-pages-controller.ts:277-287` compares `updatedAt` with `!==` and replaces the selection wholesale) |

### 17.2 Durability

- Flush pending autosave before window close, tray quit and Stop Server (one request-id handshake: a bounded flush, then the resolve; on failure or timeout the app stays open with the unsaved-work error and exits only through an explicit Force Quit, while OS logoff/shutdown gets a best-effort flush that never blocks the OS). Today those paths do not await the flush.
- Replace the permanent 409 conflict latch with in-app resolution (keep mine / discard mine / save as duplicate) that clears the latch.
- Wire the backend lifecycle events into a recovery overlay. After a successful restore, exit and relaunch cleanly (Phase 2 item 10). The in-place backend restart-and-reload half of this bullet is **superseded**: it is not attempted unless a separately authorized task adds a fresh-backend command and its lifecycle tests.
- Consolidate raw fetches into one hardened `apiFetch` with safe JSON error parsing, `AbortSignal`/timeouts and structured `{status, code, message}` errors (this is §5 P2.7).

### 17.3 Optimization (RAM, cold boot, responsiveness)

- Load `PageSummary` records at startup instead of every page body, fetch content lazily by id with a bounded LRU, and load the tree in one request (this is §5 P2.2/P2.3; it is the largest RAM/startup win).
- Lazy-load secondary workspaces and modals (`Calendar`, `Dashboard`, `QuickFinder`, `PageWorkspace`, `SettingsWorkspace`, `TrashView`, `ShortcutHelpModal`, `ImportPreviewModal`, `NewPageDialog`, `StopConfirmModal`); keep `dom-completion-data.ts` strictly in a lazy Code/HTML/Render chunk.
- Move fast-changing editor status (cursor/selection/save state) out of `App.tsx` into a lightweight store/context so keystrokes do not re-render the shell and sidebar.
- Migrate `vite.config.ts` to Vite 8 Rolldown config (`rolldownOptions` / `codeSplitting`).

### 17.4 Architecture

- End hand-maintained Rust/TS contract drift by generating the TS API types from Rust's OpenAPI output (or `ts-rs`) (§5 P2.8).
- Disable `useBuildUpdate` polling in native desktop mode (assets are static beside the exe).
- Prune Bun-server-only packages once `src/server/` is retired.
- Keep note CRUD/search/attachments/streaming on loopback HTTP and OS lifecycle (`window`, `tray`, close-flush, `restart_server`, `autostart`, `notification`, dialogs) on typed Tauri IPC wrappers with matching `remote-loopback.json` permissions.

The phasing for these findings is the single plan in §6 (Phase 0 inventory/baseline and Bun/sidecar retirement, then Phases 1-6).

---

## 18. Editor stack findings (BlockNote, CodeMirror 6, Shiki, diagrams) (2026-12-19)

Source: the owner's end-to-end audit of the editor stack on disk. Verified in the tree: `rich-editor.tsx:482,484` stringify the whole document and recompute the outline on every change; `:113`/`:252` parse stored content and contain unknown blocks unmemoized on every render; `spell/use-spellcheck.ts:77` resets the spell-check cache whenever a non-empty personal dictionary exists (re-parsing the 552 KB Hunspell dictionary on every editor switch) and `:68` disables without refreshing decorations; `html-editor/use-codemirror.ts:34` statically imports the DOM completion source (346,749 B of data) although it is registered only for JS/TS/JSX/TSX (`:82-85`), and `:272-277` copy the full document and emit stats per keystroke. The `@viz-js/viz` (host worker) vs `@p10node/graphviz` (sandboxed iframe) split is confirmed in `diagram-render.ts`/`graphviz-worker.ts`/`diagram-frame-runtime.ts`.

Core choices kept: direct CodeMirror 6 with compartments, and fine-grained Shiki with lazy per-language loading. One verified caveat for implementation: BlockNote 0.57's `SyntaxHighlightingExtension` calls `highlighter.loadLanguage(<name string>)` on the instance returned by its `createHighlighter` callback (`@blocknote/core/dist/extensions-*.js`), so RTWiki's fine-grained `HighlighterCore` must be handed over through a small adapter that resolves the name through `code-registry`'s loader and pre-loads the light/dark themes - an empty core alone silently renders code blocks unhighlighted.

Mapped into Phase 3, without new dependencies:

- Autosave takes a lazy document getter so JSON serialisation runs only on debounce/flush; outline extraction is debounced (~250 ms) and re-renders only when headings change.
- Memoise `parseStoredDocument`/`containUnknownBlocks` on `[storedContent]`.
- Spellcheck: reset the cache only when `wordsKey` actually changed, and refresh decorations when disabling.
- Replace the wiki-link DOM hack with a ProseMirror `DecorationSet` plugin (the pattern the spellcheck extension already uses).
- Dynamically import the DOM completion only for JS/TS/JSX/TSX.
- Coalesce `emitStats` in `requestAnimationFrame` into the isolated status store; do not copy the whole document into React state per keystroke.
- Seed the initial CodeMirror compartments with the options instead of dispatching reconfigure transactions on mount.
- Both Graphviz packages are live today: `@viz-js/viz` in the host worker and `@p10node/graphviz` in the sandboxed iframe. They are not duplicates by accident; only unify if one package can serve both contexts with equal rendering (the sandbox's opaque origin cannot share the host worker), and otherwise record why both stay.
- Render Note: dynamic-import `oxbox` inside `ensureInit()` (verified `compiler.ts:3`) so its JS glue leaves the main-thread workspace chunk.
