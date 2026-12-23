# Restore Remediation - Consolidated Audit and Implementation Plan

| Field | Value |
|-------|-------|
| **Status** | **Package 1 APPROVED at `86c1d09`. Package 2 execution plan revised (§9.2) for PLAN GO audit.** Release gate remains blocked until Packages 2 and 3 complete and pass audit. |
| **Date** | 2026-12-23 |
| **Branch** | `feature/rust-backend-migration` |
| **Related ADR** | [ADR-061](adr/ADR-061-sqlite-native-restore-and-control-ledger.md) (Accepted) |
| **Supersedes (normal restore path)** | The filesystem swap, manual WAL/SHM moves, rollback/reopen inference and the two restore JSON records described in the Phase 1 section of the [durability plan](RTWiki_Frontend_Rust_Integration_Durability_Plan.md) |
| **Retains** | Staging, SHA-256, containment, validation, backup lease, `VACUUM INTO` backups, admission barrier, `DbWorker`, shutdown token, geometry ownership, and one narrow exceptional recovery path |

This document is the one authoritative record for the restore remediation. It consolidates ADR-061, the Package 1-3 plan and both feasibility spikes, and resolves the findings of the independent audits. It prioritizes functionality, data integrity, long-term durability and minimal custom complexity, and adds no security layer, backward-compatibility layer, duplicate mechanism or speculative abstraction.

## 1. Provenance and evidence

| Evidence | Location |
|---|---|
| Restore feasibility spike report | [`docs/evidence/restore-spike-report.md`](evidence/restore-spike-report.md) (originally `D:\Coding\OpenCode\user\tmp\opencode\rtwiki-restore-spike\spike-report.md`) |
| Restore spike measurements | [`docs/evidence/restore-spike-measurements.log`](evidence/restore-spike-measurements.log) |
| Ledger feasibility spike report | [`docs/evidence/ledger-spike-report.md`](evidence/ledger-spike-report.md) (originally `D:\Coding\OpenCode\user\tmp\opencode\rtwiki-ledger-spike\ledger-report.md`) |
| ADR | [ADR-061](adr/ADR-061-sqlite-native-restore-and-control-ledger.md) |
| Phase 1 end-to-end audit | Session report: NO GO (2 critical / 8 high / 5 medium) |
| Restore spike audit | Session report: APPROVED after one fix round (E1-E13 in both spike modes) |
| Ledger spike audit | Session report: APPROVED (SQLite control ledger preferred) |
| Consolidated-plan audit | Session report: GO WITH CHANGES (architecture) / NO GO (implementation plan) - resolved in revision 3 |
| Package 1 implementation audit (`7d964f9`) | Session report: **NO GO — Corrections required** (4 Critical, 8 High, 6 Medium + `rustfmt` gate); remediation plan in §17 |
| Package 1 final re-audit (`86c1d09`) | Session report: **APPROVED** (all critical/high/medium corrections, ledger v2, schema validation, and rollback-journal preservation verified) |
| Package 2 independent plan audit (`86c1d09`) | Session report: Architecture **APPROVED** / Execution plan **NO GO** (3 Critical, 5 High, 2 Medium) — resolved in §9.2 |
| Package 2 independent plan re-audit (`11884ef`) | Session report: Architecture **APPROVED** / Execution contract **NO GO** (3 Critical, 3 High, 1 Medium) — resolved in revised §9.2 and cross-references |

The spikes ran on Windows against the pinned toolchain - `rusqlite 0.43.0`, bundled SQLite 3.54.1, Tokio 1.53.1, Tokio-util 0.7.19, Tauri 2.12.7. The reports are now in the repository. The full spike harness source remains on the owner's machine at the paths above; checking it in is an open owner decision (§13), because the repository cleanup deliberately removed spike crates.

## 2. Problem statement

The current restore replaces the live SQLite database with filesystem moves and a hand-written rollback. That sequence is not one database transaction, and independent source audits found:

- **C1** - after an incomplete rollback, the supervisor could reopen a structurally valid but uncertain database (possibly the wrong database, or a main file separated from its committed WAL).
- **C2** - startup recovery selected the lexicographically newest preserved file instead of the artifact recorded by the operation journal.
- Lifecycle and persistence defects **H1-H8** and **M1-M5** (§6).

SQLite treats the WAL as part of the database's persistent state; separating them can lose committed transactions. RTWiki should not own that protocol.

## 3. Final architecture

### 3.1 Execution model

The restore runs on an **exclusive maintenance connection while the `DbWorker` is closed and drained** - the existing close/reopen architecture (`restore_service/perform.rs`, `core/db/worker`) - and the worker is reopened only after a verified failure settlement. A successful restore never reopens it: the process proceeds to controlled shutdown.

This is deliberate, not incidental:
- The worker admits and queues ordinary database operations (`core/db/worker/handle.rs`), and a panicking job does not stop the worker from serving later jobs (`core/db/worker/thread.rs`). An ordinary worker job would therefore need extra guarantees against queued writes and continued service after an uncertain settlement.
- SQLite requires exclusive control of the destination connection for the duration of an active backup operation.

The spike's worker-job mode (E1b, E10b) is recorded as feasibility evidence only; **it is not the production model**.

### 3.2 Native transactional restore and preservation

Keep the live database filename and replace its contents through the SQLite Online Backup API (`rusqlite` `backup` feature, no new crate) from the validated staged candidate into the exclusive maintenance connection. SQLite owns the destination write transaction: an unfinished copy rolls back on abandon or crash; a committed copy is the restored database.

The previous database is preserved first as a standalone snapshot through the same API, and its exact identity is recorded durably before the restore begins. The backup source is the immutable staged candidate, so SQLite's mid-copy restart-on-source-write behaviour cannot occur. The destination maintenance connection sets and verifies `synchronous = FULL` with a busy timeout: the destination connection's setting decides how durably the copy lands.

### 3.3 Generation identity

A restore generation ID lives in the main database. The expected restored generation `R` is written into the private staged candidate **before** the copy, so it commits with the restore. The operation record stores the expected original `O` and restored `R` generations. The complete startup matrix is §7.2.

### 3.4 Control ledger

One minimal SQLite database, `data/restore-control.sqlite`, holds restore operation state and history: one operation table, short-lived connections, no additional long-running worker. It replaces `restore-journal.json` and `restore-operations.json`, stores operational metadata only (no notes, attachments or user content), and is excluded from backups.

- **Durability: `WAL` with `synchronous = FULL`.** In the pinned SQLite 3.54.1 Windows VFS, `winSync` ignores the directory-sync request (`os_win.c`), so `DELETE + synchronous = EXTRA` cannot provide its extra directory guarantee on Windows; WAL + FULL is SQLite's documented stronger transaction durability. Initialization and crash recovery of this configuration are verified before acceptance.
- **One connection factory** applies the setting on every connection.
- A missing, unreadable or corrupt ledger refuses new restores and preserves unresolved history; it never silently resets.

### 3.5 Retained

`DbWorker` (one writer), `VACUUM INTO` for scheduled/manual backups, shutdown-token protection, candidate staging with SHA-256, containment and validation, the restore admission barrier, geometry/settings through `DbWorker`, and the existing confirmation UX.

### 3.6 Exceptional recovery (interruption-safe)

When the live database cannot be opened, recovery uses only the exact artifact recorded by the ledger, with a durable marker before every move:

1. The ledger already records `needs_recovery` with the exact preserved artifact, the quarantine location and the file manifest.
2. Before the first move, the planned quarantine location and file list are durable.
3. Move the current files into the quarantine (never overwrite), **file by file against the manifest**: a file already present with the recorded size and hash is kept, a missing one is moved, and an unexpected extra file (not in the manifest) is a refusal.
4. Verify the quarantine (all recorded files present, sizes and hashes) - so an interrupted quarantine **resumes** instead of failing its own manifest comparison.
5. Create a fresh destination and restore the recorded snapshot into it through the Backup API. If an interrupted attempt already created one, validate it first: a complete destination carrying the recorded generation finishes the recovery; otherwise restore the recorded snapshot into it again (never delete it and never re-point to another artifact).
6. Validate it with `integrity_check`, `foreign_key_check`, the schema check and the generation check - `quick_check` alone is not proof of recovery.
7. Clear the recovery marker atomically.

Interruption at any step leaves the marker plus a recorded state, so the next launch refuses to serve and resumes only from the exact recorded artifacts. It never automatically selects another preserved file.

### 3.7 Removed after activation

The live-database swap, manual WAL/SHM moves, rollback/reopen sequence, partial-copy cleanup, structural rollback inference, newest-file selection, leftover guessing for the normal path, and the two JSON records. No permanent parallel implementation remains.

## 4. Production callers

| Path | Callers |
|---|---|
| Restore start | `POST /api/backup/restore` -> `post_restore` (`features/backup/routes.rs`) -> single consolidated native restore supervisor (`restore_service/native.rs` + `restore_service/operation.rs`) |
| Status | `GET /api/backup/restore/status?operationId=...` -> control ledger and live operation state |
| Shutdown | `Lifecycle::request_shutdown` (restore admission barrier + bounded full save), `EmbeddedBackend::shutdown` (bounded supervisor join), the HTTP shutdown-signal watcher, Tauri quit/`ExitRequested` |
| Startup | `shell/backend/start.rs` (leftover assessment before the database opens), `desktop/recovery.rs` (native recovery dialogs), generation reconciliation |
| Database | `core/db/worker` (single writer), `core/state.rs` (`AppState`) |
| Frontend | `src/web/services/backup-api.ts`, `src/web/hooks/use-restore-operation.ts`, `src/web/features/settings/backup-panel.tsx`, startup check in `src/web/App.tsx` |

## 5. Official API references

| API | Reference | Relied on for |
|---|---|---|
| SQLite Online Backup API | <https://www.sqlite.org/backup.html> | Transactional copy into the destination; rollback of an unfinished destination |
| SQLite WAL | <https://www.sqlite.org/wal.html> | WAL as part of persistent database state |
| SQLite atomic commit | <https://www.sqlite.org/atomiccommit.html> | Journal, synchronization and crash assumptions |
| SQLite VACUUM INTO | <https://www.sqlite.org/lang_vacuum.html> | The retained single-file backup format |
| rusqlite `backup` | <https://docs.rs/rusqlite/0.43.0/rusqlite/backup/index.html> | `Backup::new`, `step`, `StepResult` |
| Tokio `JoinHandle` | <https://docs.rs/tokio/1.53.1/tokio/task/struct.JoinHandle.html> | Task ownership; dropping a handle detaches |
| Tokio-util `CancellationToken` | <https://docs.rs/tokio-util/0.7.19/tokio_util/sync/struct.CancellationToken.html> | Shutdown signalling |
| Tauri `ExitRequestApi` | <https://docs.rs/tauri/2.12.7/tauri/struct.ExitRequestApi.html> | Preventing premature exit |
| MoveFileExW / FlushFileBuffers | <https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-movefileexw>, <https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-flushfilebuffers> | Why post-rename flushing is not assumed durable |
| React `useSyncExternalStore` | <https://react.dev/reference/react/useSyncExternalStore> | Shared frontend restore state |

## 6. Findings resolved

| ID | Finding | Resolution |
|---|---|---|
| C1 | Unsafe reopen after incomplete rollback | Typed settlement (§7.1); uncertain state stays closed with its record. No structural check overrides it. |
| C2 | Wrong preserved database selected | Recovery uses the exact recorded artifact (§3.6). |
| H1 | Migration list unavailable at cold start | One authoritative list in `core/db/migrations/`, readable before `run_migrations`; Package A collapses it to `001_initial`. |
| H2 | Recovery collides with the startup timeout | Recovery is an explicit startup state; readiness timeout suspended until it settles. |
| H3 | 202 without durable acceptance | Acceptance persisted before 202, otherwise refused (§9.2). |
| H4 | Split admission and registration | One authoritative transition (§9.2). |
| H5 | Premature operation release | Ownership through ledger completion and terminal shutdown admission (§9.2). |
| H6 | Shutdown watcher exits after deferral | Coordinator lives until a requested shutdown is terminal (§9.2). |
| H7 | Terminal results lost across restart | Terminal results in the control ledger, reconciled before cleanup (§9.3). |
| H8 | Backup activity registration gap | Registered before blocking work, released after the connection is confirmed closed (§9.2). |
| M1 | Admission left `Quiescing` on cancel | Guard constructed before the first suspension point (§9.2). |
| M2 | No reconciliation after a lost POST | Bounded read-only status reconciliation with the submitted ID; no automatic POST retry (§9.3). |
| M3 | Insufficient response validation | Definitive rejection separated from ambiguous outcome; strict status identity (§9.3). |
| M4 | Duplicate unknown-outcome banners | One owner; ambiguous is never shown as a refusal (§9.3). |
| M5 | Skipped DB settlement / misclassified exit | Settlement preserved; clean/recoverable/forced exit distinguished (§9.2). |

## 7. Failure-handling contracts

### 7.1 Restore settlement (typed)
1. **Failure before destructive work** - ordinary failure after confirming worker state.
2. **Fully verified rollback** - recorded artifact back and validated; ordinary failure.
3. **Successful replacement** - restored generation committed and verified.
4. **Incomplete rollback / uncertain state** - stays closed, keeps the ledger record, triggers controlled shutdown. A `quick_check` pass never upgrades this state: proving recovery requires `integrity_check`, `foreign_key_check`, the schema check and generation identity.

### 7.2 Startup reconciliation matrix

`O` = expected original generation, `R` = expected restored generation of the newest unresolved operation. Generations are unique per operation.

| # | Main database | Ledger | Decision |
|---|---|---|---|
| 1 | absent | absent | Fresh install: create and migrate; no restore decision |
| 2 | absent | unreadable/corrupt | **Fail closed**; never create an empty database |
| 3 | absent | active operation | **Fail closed**; exceptional recovery may restore the recorded snapshot only |
| 4 | absent | readable, no active operation | **Fail closed**: a database cannot vanish while history exists; recover only from recorded artifacts |
| 5 | present, readable | absent | First initialization **only** when no restore evidence exists (no generation marker beyond the baseline, no preserved or staged restore files): record the baseline and create the ledger. With any restore evidence, treat the history as lost: **fail closed**, never recreate an empty history |
| 6 | present, readable | present but unreadable | Serve only after the database validates; **restore disabled** with an explicit recovery notice; never reset the ledger |
| 7 | present, readable | readable, terminal history only | Normal start; history retained for duplicate rejection |
| 8 | present, generation `R` | active operation expecting `O -> R` | Record success; keep history; clear the marker |
| 9 | present, generation `O` | active operation expecting `O -> R` | Record unsuccessful restore; keep history |
| 10 | present, generation neither | active operation | **Fail closed**; require recovery |
| 11 | unreadable | active operation | **Fail closed**; exceptional recovery (§3.6) |
| 12 | present, generation != its `R` | terminal success for that operation | **Fail closed**: the ledger never overrides the database |
| 13 | present, generation `R1` (older restore) | newest active operation expecting `O2 = R1 -> R2` | Only the newest unresolved record decides: `R1` matches `O2`, so this is an **unsuccessful restore 2**, never success by matching restore 1's history |
| 14 | present, generation `R2` | newest active operation expecting `O2 -> R2` | Success for the newest; older history is pruned only after the record is terminal |
| 15 | present | partially initialized ledger (empty or unknown version) | **Fail closed**; never treated as an empty history |

Consecutive restores therefore form a generation chain: each operation's original generation is the previous operation's restored generation, and only the newest unresolved record is ever matched.

**Precedence:** the generation found in the main database is authoritative. Terminal history never authorizes startup when the current generation contradicts the latest committed generation (rows 12-13).

### 7.3 Busy, full, read-only, lost response
- BUSY/LOCKED: bounded retry, typed outcome; the live database is unchanged.
- `SQLITE_FULL`: the destination transaction is abandoned and rolled back; no unverified database is opened.
- Read-only destination: typed refusal, nothing written.
- Lost HTTP response: outcome unknown, restore disabled, read-only status reconciliation only.

### 7.4 Shutdown
| Situation | Required behaviour |
|---|---|
| Normal quit | Stop admission, drain, flush, close |
| Quit during backup | Interrupt where supported, wait for actual completion |
| Quit during restore | Record pending shutdown, wait for settlement |
| Stop Server / HTTP shutdown during restore | Same coordinator; intent retained until terminal |
| Deadline expires | Report pending or failed; never claim the worker closed |
| Listener drain fails | Continue safe database settlement |
| Tauri restart requested | Complete database settlement first; the direct `restart()` API can bypass lifecycle events when called from the main thread |

### 7.5 Ledger corruption
Unreadable history refuses new restores and preserves state; it never resets to empty. A failed history write latches the refusal for the process. Recovery requires an explicit operator action on the recorded file.

## 8. Restore pipeline (ordered)

| # | Step | Durability point | Failure outcome |
|---|---|---|---|
| 1 | Validate request (filename, UUID operation ID) | - | 400, nothing started |
| 2 | Open the control ledger through the factory (`WAL`, `synchronous = FULL`); refuse if unusable | - | 409/503, restore disabled |
| 3 | Acquire exclusive restore admission and register settlement ownership + supervisor `JoinHandle` in `REGISTRY` (outside the panicking task) | - | 409 refusal (admission closed / active restore); nothing recorded |
| 4 | Acquire the exclusive backup lease and interrupt/drain any in-flight backup owner (never waiting on tasks blocked on this lease) | - | 409 refusal (backup busy); release admission/ownership; no 202 |
| 5 | Open the control ledger through the factory (`WAL`, `synchronous = FULL`); re-check duplicate/unresolved operation ID and read original generation `O` from the live `DbWorker` | - | 409/500/503; release backup lease & ownership; no 202 |
| 6 | Persist durable `accepted` row (`O`, `R`, candidate, preservation target) | **Ledger durable before 202** | 409/500; release backup lease & ownership; no 202 |
| 7 | Return `202 {operationId, stage, state}` | - | Client disconnect after step 6 drops only `rx`; supervisor continues |
| 8 | Stage the candidate privately; validate (SHA-256, containment, schema, `integrity_check`, `foreign_key_check`, page size) | - | Verified failure settlement (live untouched) |
| 9 | Write `R` into the staged candidate; checkpoint and close it | Staged file | Verified failure settlement (live untouched) |
| 10 | Record candidate filename and `staged` stage | Ledger | Verified failure settlement (live untouched) |
| 11 | Close and drain the `DbWorker`; confirm closed | - | Verified failure settlement |
| 12 | Open the exclusive maintenance connection (read-write without create; `synchronous = FULL` and busy timeout set and verified) | - | Verified failure settlement |
| 13 | Snapshot the live database to the preserved name via Backup; verify it fully; record its exact identity | Ledger | Verified failure settlement (original untouched) |
| 14 | Restore the staged candidate (immutable source) into the live database with `Backup::step()` in bounded steps and bounded BUSY/LOCKED retries; success only on `StepResult::Done` | SQLite transaction | Destination rolls back; close maintenance connection, verify original (`O`, integrity, FK, schema); if unverified -> `NeedsRecovery` |
| 15 | Verify the live database: generation `R`, `integrity_check`, `foreign_key_check`, schema, `pages` | - | `NeedsRecovery` (uncertain) |
| 16 | Checkpoint (non-fatal warning) and **close the maintenance connection** before recording terminal state. **On success do not reopen `DbWorker`** | - | If close fails, classify `NeedsRecovery` (do not record `Succeeded`) |
| 17 | Record terminal ledger state **once** (`record_terminal` is write-once; never overwrite a settled row): `Succeeded` on verified closed success, `Failed` on verified original failure **before** any `DbWorker` reopen, or `NeedsRecovery` on uncertain/panic/close failure | **Ledger terminal** | If ledger write fails, downgrade to `NeedsRecovery`, latch `history_unavailable`, keep `DbWorker` closed |
| 18 | On verified `Failed` (only after durable `Failed` write and if shutdown is not pending), reopen `DbWorker` (`OpenExisting`). On `Succeeded` or `NeedsRecovery`, close admission (`Stopped`) and trigger persistent post-restore shutdown | - | Reopen failure -> `NeedsRecovery` (latch refusal, keep DB unavailable) |
| 19 | Release backup lease and settlement ownership, then publish final `RestoreSettlement` to `operation.complete(...)` and wake waiters **last** | - | - |

## 9. Implementation plan

Each task names its production caller, owned files and regression test. Each package is coded, audited and committed separately.

### 9.1 Package 1 - Native restore, control ledger and recovery integrity
- **P1-T1** Enable `rusqlite/backup` and implement the §8 pipeline in `restore_service/perform.rs` (+ `file_ops.rs` maintenance-connection seam). Use `Backup::step()` with bounded BUSY/LOCKED retries (not the unbounded `run_to_completion`), treat only `StepResult::Done` as success, and configure/verify the maintenance connection (`synchronous = FULL`, busy timeout, read-write without create). Tests: §10 E-matrix.
- **P1-T2** Pre-restore snapshot + exact identity in `restore_service/perform.rs`, `operation.rs`. Test: preserved identity recorded before any move.
- **P1-T3** Generation identity read/write (`operation.rs`, `perform.rs`, `features/settings` for the `settings` row) and the §7.2 reconciliation in `shell/backend/start.rs`. Tests: the full matrix.
- **P1-T4** Control ledger `operation.rs`: one table, factory with WAL + `synchronous = FULL`, fail-closed history, bounded retention. Tests: corrupt/missing ledger, failed write latch, restart duplicates.
- **P1-T5** C1 typed settlement (`perform.rs::settle_finished`, `recover_task_failure`) and C2 exact-artifact recovery (`recovery.rs`). Tests: valid-but-incompletely-rolled-back DB; newer preserved file ignored.
- **P1-T6** H1 single migration list (`core/db/migrations/`) and H2 recovery startup state (`desktop/recovery.rs`, `desktop/backend.rs`). Tests: cold start with no worker; recovery past the readiness timeout.

### 9.2 Package 2 - Admission, task ownership and shutdown

Package 2 targets the **active native restore production path** (`features/backup/routes.rs`, `restore_service/{gate.rs, operation.rs, native.rs}`, `backup_service/{gate.rs, create.rs}`, `backup/schedule/runner.rs`, `core/db/worker/handle.rs`, `shell/lifecycle/shutdown.rs`, `shell/backend/embedded.rs`, `desktop/{backend.rs, lifecycle.rs}`, and `features/system/shutdown.rs`). No development effort is spent on the obsolete `perform.rs` filesystem swap; `perform.rs` and `RestoreOperation::new` are deleted at Activation Cleanup once Packages 2 and 3 complete. The release gate remains blocked until Packages 2 and 3 both pass audit. Pinned dependencies (`rusqlite 0.43.0`, `tokio 1.53.1`, `tokio-util 0.7.19`, `tauri 2.12.7`, `axum 0.8.9`) are retained with **zero new production dependencies** (enabling only the `"rt"` feature on the already-pinned `tokio-util 0.7` crate if `TaskTracker` is used for completion tracking), no second worker/pool, and no extra coordinator layer.

**Production entry points covered:** manual backups, scheduled backups (including `record_backup_run` DB bookkeeping), window close, tray Quit, HTTP Stop Server (`POST /api/shutdown`), system exit (`ExitRequested`), successful restore shutdown, recovery-required shutdown, listener port restart, and geometry persistence.

Implemented sequentially in **3 coherent groups** because they share ownership boundaries:

#### Group A - Restore admission, panic-safe settlement ownership and single authoritative finalization (`P2-T1`, `P2-T2`, `P2-T3`, `P2-T6`; audit `C1`, `C2`, `H1`, re-audit `C1`, `H2`)
- **Panic-safe settlement ownership outside the panicking task (`C1`, `H1`, re-audit `C1` — `routes.rs`, `restore_service/{gate.rs, operation.rs, native.rs}`):** Consolidate `start_native_restore_operation` and `spawn_native_restore_for_operation` into **one** restore supervisor model owned by the existing operation `REGISTRY` (`operation.rs`), replying to `POST /api/backup/restore` over `tokio::sync::oneshot`. Do **not** place the sole settlement guard inside a spawned task that can panic (Tokio does not guarantee spawned tasks run to completion): if the restore worker task panics or is cancelled, dropping an inner guard must never make the gate look idle to shutdown before recovery settlement finishes.
  1. Validate request (`routes.rs::restore_preflight`: token, bare candidate name, optional UUID).
  2. Acquire exclusive restore admission and claim **settlement ownership** in `REGISTRY` (one short `std::sync::Mutex`, never held across `.await`, paired with `tokio::sync::watch::Sender<GatePhase>`) **outside** the task that executes destructive work.
  3. Register the restore worker's `Option<JoinHandle<()>>` synchronously **before** allowing any destructive work (eliminate `try_lock()` in `operation.rs`). Poll `&mut handle` inside `tokio::time::timeout` so timeouts retain the live handle, and classify `JoinError::is_panic()` / `is_cancelled()` into `SupervisorJoin::{Completed, Panicked, Cancelled, TimedOut}`. A non-panicking settlement boundary awaits the worker `JoinHandle` and converts any panic or cancellation into `NeedsRecovery` settlement **before** releasing settlement ownership.
  4. Acquire `OwnedBackupGuard` (`backup_gate().lock_owned_after_interrupt(deadline)`) and drain any already-in-flight backup owner (never waiting on tasks that are themselves blocked waiting to acquire the backup lease).
  5. Open `ControlLedger` via the factory (`WAL`, `synchronous = FULL`), re-check duplicate/unresolved operation ID, and re-read original generation `O` from live `DbWorker`.
  6. Persist durable `accepted` row (`O`, `R`, candidate, preservation target) in `ControlLedger`. Any refusal before this step releases `OwnedBackupGuard` and `REGISTRY` settlement ownership without leaving an accepted row or emitting `202`.
  7. Reply `Ok(operation_id)` over `oneshot` -> HTTP returns `202 Accepted`. Disconnecting the HTTP client after durable acceptance drops only `rx`; the registered supervisor continues to verified settlement.
  8. Execute the native restore pipeline (§8 steps 8-15).
- **One authoritative finalization path matching §8 and immutable `record_terminal()` (`C2`, re-audit `H2` — `operation.rs`, `native.rs`):** Eliminate duplicate terminal ledger writes between `native.rs` and `finish_restore_operation`, and preserve Package 1's write-once `ledger.rs::record_terminal()` invariant (never attempting to overwrite an already-settled terminal record). Execute one exact sequence:
  1. **Maintenance-connection and DB settlement before terminal write:**
     - **Success path:** Verify live DB (`R`, `integrity_check`, `foreign_key_check`, schema, `pages`) -> non-fatal checkpoint -> **close the maintenance connection first** (if close fails, classify `NeedsRecovery` and do not record `Succeeded`). Keep `DbWorker` closed.
     - **Failure path:** Close the maintenance connection -> verify original DB (`O`, `integrity_check`, `foreign_key_check`, schema). If unverified, classify `NeedsRecovery`.
     - **Uncertain / panic / cancellation:** Keep `DbWorker` closed and classify `NeedsRecovery`.
  2. **Persist terminal ledger state once:** Call `record_terminal()` **once** (`Succeeded`, `Failed`, or `NeedsRecovery`). On the failure path, `Failed` **must** be durably recorded **before** reopening `DbWorker`. If any terminal ledger write fails, downgrade to `NeedsRecovery`, latch `history_unavailable`, and keep `DbWorker` closed (never publish an ordinary `Succeeded` or `Failed`, and never reopen `DbWorker` without durable failure settlement).
  3. **Post-ledger DB/shutdown action:** On verified `Failed` (only after durable `Failed` write and only if shutdown is not pending), reopen `DbWorker` (`OpenExisting`); if reopen fails, record/latch `NeedsRecovery` and keep DB unavailable. On `Succeeded` or `NeedsRecovery`, close `RestoreGate` + `BackupGate` admission (`Stopped`) and trigger persistent post-restore shutdown **before** releasing ownership.
  4. **Release ownership & publish last:** Release `OwnedBackupGuard`, clear `REGISTRY` settlement ownership (retaining `history_unavailable` latch on write failure), publish `GatePhase` settled on the `watch` channel (which shutdown waits on — never merely an idle inner gate), and publish the final `RestoreSettlement` to `operation.complete(...)` and wake `wait()` **last**.
- **Cancellation-safe admission guard (`P2-T6` — `restore_service/gate.rs`):** Construct `ShutdownBarrier` **before** the first `.await` in `begin_shutdown`. Dropping an uncommitted barrier reopens `Quiescing -> Running` and publishes on `watch`; once shutdown is accepted (Group C), admission stays closed against new restores and backups until terminal settlement.

#### Group B - Whole-operation backup ownership, interruption and scheduled bookkeeping (`P2-T5`; audit `H2`, re-audit `C2`, `H1`)
- **One independent backup owner holding the exclusive lease end-to-end (`re-audit C2` — `backup_service/{gate.rs, create.rs}`, `backup/schedule/runner.rs`):** Tracking individual blocking tasks with `TaskTracker` does not prevent an async caller from dropping its backup lease on cancellation, and waiting on tracked tasks that still need the backup lease deadlocks when restore holds that lease. Instead:
  - Give every admitted backup (manual or scheduled) **one independent spawned owner** (`tokio::spawn`, returning its result to the caller via `oneshot`).
  - Register admitted work **before** spawning, while checking `BackupGate`'s explicit shutdown-closed flag so once shutdown is accepted, new manual and scheduled backups are refused immediately (`BackupFailure::Unavailable`) rather than queued.
  - That single backup owner acquires and holds the **exclusive `OwnedBackupGuard` lease** (`tokio::sync::Mutex::lock_owned`) across the **entire** backup operation: preparation, `VACUUM INTO`, `quick_check` validation, atomic slot rename publication, partial cleanup, and (for scheduled backups) `settings_service::record_backup_run` DB bookkeeping. Caller disconnect/cancellation drops only `rx` and never releases the lease early.
  - If `TaskTracker` is used alongside `BackupGate`, use it strictly for completion tracking of **already-lease-holding** work — never wait for tasks that require a lease already held by the waiter (deadlock-free by construction).
  - `backup/schedule/runner.rs` stops starting additional due slots once shutdown is accepted and executes each due backup + `record_backup_run` inside that single owned backup operation so shutdown drains in-flight bookkeeping before closing `DbWorker`.
- **SQLite pre-statement interruption coverage (`re-audit H1` — `backup_service/{gate.rs, create.rs}`):** Because SQLite clears `sqlite3_interrupt()` when no SQL statement is currently running, a single mutex check before `VACUUM INTO` cannot by itself eliminate the pre-statement race. Retain **both** the pre-execution cancellation/shutdown check before starting `VACUUM INTO` **and** the existing bounded interrupt-retry loop while waiting for an active backup to observe `InterruptHandle::interrupt()`.

#### Group C - Persistent shutdown coordination, non-premature exit and distinct action semantics (`P2-T4`, `P2-T7`; audit `C3`, `H3`, `H4`, `H5`, `M2`, re-audit `C3`, `H3`)
- **Truthful repeated database close (`H5` — `core/db/worker/handle.rs`):** Retain `last_close: Option<CloseResult>` in `DbWorkerCore` (cleared on `reopen()`). Repeated `close()` calls on an already-closed worker return the actual recorded `CloseResult` instead of synthesizing `FullSaveResult::success()`, preserving real checkpoint failures and recovery markers.
- **Persistent shutdown owner with separate waiting timeouts vs. terminal outcomes (`C3`, `H3`, re-audit `C3`, `H3` — `shell/lifecycle/shutdown.rs`, `shell/backend/embedded.rs`, `desktop/{backend.rs, lifecycle.rs}`):** Extend `Lifecycle` to own **one persistent shutdown task** publishing `ShutdownState::{Running, Pending(PendingReason), Finished(ShutdownOutcome)}` over `tokio::sync::watch`:
  - **Distinct, non-downgrading actions (`re-audit H3`):** One coordinator tracks the requested `ShutdownAction` (`StopServer` < `Quit` / `Restart`, upgrading if Quit/Restart arrives while Stop Server is in progress and never downgrading):
    - **Stop Server (`POST /api/shutdown`):** stops the embedded backend and emits `backend:stopped`; does not exit the desktop shell unless Quit was also requested.
    - **Quit (window close / tray Quit / `ExitRequested`):** stops the backend and calls `app.exit(exit_code)` only after `Finished`.
    - **Restart:** calls `app.request_restart()` only after verified DB settlement (`Finished`), never direct `restart()`.
    - Pending shutdown intent is preserved across startup and recovery (never reset or forgotten on timeout).
  - **Strict separation of waiting timeouts from terminal completion (`re-audit C3`):**
    | Situation | Coordinator state | Required behaviour |
    |---|---|---|
    | Restore still settling | `Pending` | Remain alive; await verified restore settlement (`watch`), not merely an idle gate |
    | Backup still accessing DB | `Pending` | Retain ownership; await backup owner completion before `DbWorker::close()` |
    | Worker close timed out | `Pending` | Continue waiting; keep logger and runtime alive; never authorize exit |
    | All resources closed, checkpoint warning | `Finished(Recoverable)` | Preserve clean-exit marker; flush/close logger; execute requested action |
    | All resources closed cleanly | `Finished(Clean)` | Write clean-exit marker; flush/close logger; execute requested action |
    | External forced termination (OS kill / unpreventable exit) | Best-effort recovery evidence | An internal timeout **never** triggers Force Quit |
  - Caller timeouts bound only how long *that caller* awaits `rx.wait_for(|s| matches!(s, ShutdownState::Finished(_)))` (cancel-safe). Timing out returns `Pending`/`Deferred` to the caller without cancelling the owned shutdown task, without reopening `RestoreGate`/`BackupGate` admission, and without authorizing process exit. Concurrent shutdown callers join the same operation.
  - `watch_embedded_shutdown` (`desktop/backend.rs`) awaits `Finished` (never exiting on `Pending`/`Deferred`) and emits `backend:stopped` only after actual terminal settlement. In `desktop/lifecycle.rs`, `RunEvent::ExitRequested` calls `api.prevent_exit()` while `ShutdownState` is not `Finished`, attaches to the single persistent owner (never resetting quit flags to demand a second click), and exits only when `Finished` is published.
  - `restart_on_port` (`embedded.rs`) refuses rebinds once shutdown is accepted/terminal.
- **Database settlement on listener error (`H4`, `P2-T7` — `shell/lifecycle/shutdown.rs`):** Because Axum `0.8` `with_graceful_shutdown` waits for open/keep-alive connections to drain, `stop_accepting()` stays time-bounded; if it times out or returns `Ok(Err(error))`, record `server_error` and **continue** through backup/schedule drain, `worker.close(...)`, clean-exit marker handling (kept unless `close.closed && close.full_save.ok`), and logger flush/close (only after dependent DB/backup/restore work has settled).
- **Backend-to-frontend shutdown contract (`M2` — `features/system/shutdown.rs`, `desktop/backend.rs`):** `POST /api/shutdown` returning `202` means `StopServer` intent was accepted by the persistent lifecycle coordinator (with Axum's graceful shutdown flushing the `202` response on the active connection), **not** that shutdown has completed. Authoritative completion is published by the coordinator (`backend:stopped` and terminal `ShutdownOutcome`); Package 3 (`src/web/features/shutdown/shutdown-client.ts`, `src/web/App.tsx`) reconciles frontend state against this contract.

#### Mandatory Package 2 acceptance tests (deterministic barriers, no timing sleeps)
- **Admission and restore ownership (Group A):** concurrent restore requests; shutdown immediately before and immediately after durable acceptance; HTTP disconnect before and after acceptance; ledger acceptance write failure (`409`, no `202`, no slot); terminal ledger write failure on success path (no ordinary `Succeeded`, latched refusal) and on failure path (no `DbWorker` reopen, latched `NeedsRecovery`); maintenance connection close failure before terminal write (`NeedsRecovery`, not `Succeeded`); supervisor panic keeps settlement ownership closed to shutdown until `NeedsRecovery` settlement completes; second restore refused during finalization; cancelled uncommitted `begin_shutdown` does not strand `Quiescing`.
- **Backup ownership (Group B):** caller cancellation before blocking execution begins (queued) retains whole-operation lease until cleanup; cancellation during `VACUUM` with pre-statement interrupt-retry loop; cancellation during `quick_check` validation or slot rename publication; restore competing with manual backup (no lease deadlock); restore competing with scheduled backup (no deadlock when scheduled backup is queued behind restore); shutdown during scheduled backup `record_backup_run` bookkeeping.
- **Shutdown and restart (Group C):** deferred shutdown completes automatically after verified restore settlement; concurrent shutdown requests join the same operation; listener stop failure still settles the database; worker-close timeout stays `Pending` (keeps logger/runtime alive, does **not** authorize premature exit) and transitions to `Finished` only after actual settlement + truthful repeated `close()`; checkpoint failure preserves clean-exit marker (`Recoverable`); `Stop Server` vs `Quit` vs `Restart` distinct actions (including `Stop Server` upgraded to `Quit`); geometry flush overlapping shutdown; startup recovery overlapping Quit (pending intent preserved); port restart refused during terminal shutdown; Tauri exit/restart only after verified settlement.

### 9.3 Package 3 - Operation status and frontend reconciliation
- **P3-T1 (H7)** Terminal results durable in the ledger; reconcile before cleanup; status reads the ledger: `operation.rs`, `features/backup/routes.rs`, `shell/backend/start.rs`. Test: terminal result after a fresh launch.
- **P3-T2 (M2)** Lost POST => bounded read-only reconciliation; no automatic POST retry: `use-restore-operation.ts`, `backup-api.ts`.
- **P3-T3 (M3)** Response validation contract: start `202` requires `ok: true`, `operationId` equal to the submitted one, a known stage and an acceptance state; status requires matching ID, known stage/state, consistent terminal fields; unknown ID is `unknown`; unparseable is `invalid`. A 202 ambiguity is never a hard failure. Tests: table-driven start/status validation.
- **P3-T4 (M4)** One notification owner: `App.tsx`, `backup-panel.tsx`. Rendering test: at most one banner per state.
- **P3-T5** Reload recovery: startup check in `App.tsx` reads status from the ledger, disables restores while unresolved, polls only while unresolved with bounded backoff, and stops on terminal, unknown or invalid.

Frontend contract:

| State | Meaning | UI | Restore action | Polling |
|---|---|---|---|---|
| `starting` | POST sent, not accepted | Starting | Disabled | Until accepted/refused |
| `running` | Accepted, stage progressing | Running | Disabled | Yes |
| `succeeded` | Terminal success (backend shutting down; restart/reload required) | Success | **Disabled** | Stop |
| `failed` | Terminal failure | Failure with the server's reason | Enabled | Stop |
| `needs_recovery` | Terminal: the database requires recovery | Recovery-required message with the next action | **Disabled** | Stop |
| `outcome-unknown` | No trustworthy answer | Explicit unknown warning | **Disabled** | Read-only, bounded |

### 9.4 Later consolidation
Migration baseline `001_initial` and compatibility removals (Packages A/B), then Phase 2. Deferred to Phase 5: Bun-parity golden re-baselining and the documentation pass.

## 10. Test coverage

### 10.1 Spike matrix (becomes regression coverage)
| ID | Result |
|---|---|
| E1 normal path restore | PASS |
| E1b normal restore as one worker job | PASS - spike evidence only, not the production model |
| E2 mid-copy kill -> rollback, all rows/BLOBs intact | PASS (path and worker-job) |
| E3 post-commit kill -> generation identifies restored DB | PASS (both) |
| E4 uncommitted generation discarded, original kept | PASS (both; WAL discarded) |
| E5 committed WAL data captured in the snapshot | PASS |
| E6 recorded artifact selected over a newer snapshot | PASS |
| E7 `SQLITE_FULL` (simulated via `max_page_count`) | PASS (both; true ENOSPC not exercised) |
| E8 BUSY/LOCKED bounded retry | PASS (both; ~300 ms) |
| E9 read-only destination typed refusal | PASS (both) |
| E10 `DbWorker` close -> restore -> reopen -> serve | PASS |
| E10b bare `Connection::restore` in a worker job | PASS, deliberately narrow |
| E11 missing/corrupt identity fails closed, no empty DB | PASS (E11b path, E11f worker) |
| E12 `VACUUM INTO` backups remain valid | PASS |
| E13 busy checkpoint after commit | PASS (both; journal committed, startup restored-with-warning) |

### 10.2 Audit gaps that must gain tests
Cold-start recovery without a pre-initialised worker; shutdown deadline expiring mid-recovery; a structurally valid database with an incomplete rollback; durable terminal history after a fresh launch; the real failed-POST frontend path; deterministic geometry admission (no sleeps).

### 10.3 Gates
`cargo fmt --all -- --check`; `cargo clippy --locked --all-targets -j 4 -- -D warnings`; `cargo test --locked -j 4`; scoped `cargo test --profile release-test --locked -j 4`; `bun run format:check`, `bun run lint`, `bun run typecheck`, `bun test`, `bun run build:web`, `bun scripts/verify-docs.ts`; full release + Playwright on GitHub.

## 11. Raw measurement summary

Debug profile, one Windows machine, n=5, noisy - directional only, no performance assertion.

| Metric | Backup API | Current implementation |
|---|---|---|
| Full restore (median) | 327.3 ms | 1,124.5 ms |
| Peak data-dir usage | 159,227,866 B | 209,928,505 B |
| Private working set | 12,079,104 B | 12,247,040 B |

A second run gave 224.4 ms vs 813.7 ms. The current implementation, killed mid-copy, leaves no live database and refuses startup (preserved copy intact) - the safe-but-manual behaviour the Backup API replaces.

## 12. Reproducible evidence

- The two spike reports and the restore measurement log are committed under `docs/evidence/` (§1).
- The spike harness source is deliberately **not** checked in: the important experiments become production regression tests in Package 1, and the committed reports remain the evidence (§13).
- Repo-side gates: §10.3.

## 13. Open decisions

1. **Resolved (2026-12-22):** Owner accepted ADR-061; `ADR-005` and `AGENTS.md` are reconciled with `data/restore-control.sqlite`.
2. Baseline-schema and compatibility-removal packages (Packages A/B, later, separately audited).

The spike harnesses are **not** checked in by decision: the important experiments become production regression tests (Package 1), and the committed reports stay as evidence.

## 14. Limits of the evidence

- No true power cut was performed. Power loss is modelled by crash replay honouring flush boundaries; process kills are separate evidence and do not prove power-loss durability.
- Windows directory-entry durability is not proven for either storage option.
- A true `ENOSPC` was not exercised (simulated `SQLITE_FULL` only).
- SQLite internals were not routed through the replay harness; real hot-journal/WAL recovery was exercised on actual files.
- Measurements are debug-profile and noisy.

## 15. Rollout

1. ~~Independent review of this revision.~~ (Done)
2. ~~Package 1 (`7d964f9` audited NO GO -> §17 remediation -> final re-audit **APPROVED** at `86c1d09`).~~ (Done)
3. Package 2 (§9.2 revised for PLAN GO audit -> Groups A -> B -> C -> implementation audit -> commit).
4. Package 3 -> audit -> commit (release gate stays blocked until Packages 1–3 operate together cleanly).
5. Activation cleanup: port remaining legacy `backup_restore` integration tests to `native.rs` and delete `perform.rs` + `RestoreOperation::new`.
6. Packages A/B (baseline schema + compatibility removals) -> audits -> commits.
7. Phase 2.

## 16. Reconciliation with the durability plan

The Phase 1 section of [RTWiki_Frontend_Rust_Integration_Durability_Plan.md](RTWiki_Frontend_Rust_Integration_Durability_Plan.md) is annotated with an architecture update linking this document. The following requirements are **explicitly superseded** by ADR-061 and the owner's no-legacy-compatibility decision:

- Retaining the Bun-created legacy backup fixture and its restore test (Phase 0 item, the coverage mapping, the §12 matrix row and the §17 summary). The owner has decided there is no legacy compatibility; Package B removes the fixture and `legacy_backup.rs`.
- Pre-011 attachment compatibility in backup validation and the legacy attachment read path; visual-page v1/`mindmap` compatibility; the `mindMap` block alias.
- The two restore JSON records and the filesystem swap in the normal restore path.

Historical ADR text is not rewritten; the supersession is recorded here and in the plan annotation.

## 17. Package 1 Audit Remediation Plan (Commit `7d964f9` -> Re-Audit Gate)

An independent source audit of commit `7d964f9` confirmed the ADR-061 architecture and SQLite Online Backup API choice, but returned **NO GO** on the Package 1 implementation due to 4 Critical (`C1–C4`), 8 High (`H1–H8`), and 6 Medium (`M1–M6`) defects plus a `cargo fmt` CI failure. Every finding below was verified directly against source files and mapped to the official SQLite (`3.54.1`), `rusqlite` (`0.43.0`), Tokio (`1.53.1`), and Tauri (`2.12.7`) APIs — with zero new dependencies, no second worker/pool, and no legacy compatibility baggage.

### 17.1 Official-API Remediation Matrix

| ID | Severity | Verified Source | Root Defect | Durable Official-API Fix |
|---|---|---|---|---|
| **C1** | Critical | `native.rs:799-803, 941-958`; `reconciliation.rs:217-250`; `shell/backend/start.rs:143-188` | Startup reconciliation can promote an unresolved or `NeedsRecovery` operation to `RecordSuccess` on generation match alone without re-running full verification or honoring `quarantine_filename`. | SQLite docs (`pragma.html`) state `PRAGMA integrity_check` does **not** detect foreign-key violations. Never promote `NeedsRecovery` or any record with `quarantine_filename` to success; complete/resume exceptional recovery first. For other unresolved operations, run full `prove_database` (`PRAGMA integrity_check` + `PRAGMA foreign_key_check` + required schema + generation) before deciding `RecordSuccess` (`R`) or `RecordFailed` (`O`), and persist success only after proof passes. |
| **C2** | Critical | `native.rs:732-748`; `recovery.rs:43-99` | `preserved_sha256` and `preserved_size` are stored in the ledger but ignored by `RecordedRecovery` and `recover_recorded_database`. | Carry `preserved_sha256` and `preserved_size` on `RecordedRecovery`. Before moving or restoring any file, verify exact filename, `metadata.len() == preserved_size`, streaming SHA-256 == `preserved_sha256`, generation `O`, and full `prove_database`. Fail closed on any mismatch. |
| **C3** | Critical | `native.rs:702-709, 866-910, 1064-1103`; `core/db/worker/thread.rs:43` | `DbWorker` uses `Connection::open` (`SQLITE_OPEN_CREATE`), so restore settlement can silently create an empty DB if missing; failed `worker.reopen()` can still settle as ordinary `Failed`. | SQLite `sqlite3_open_v2` / `rusqlite::Connection::open_with_flags` (`c3ref/open.html`): add `OpenMode::{CreateOrOpen, OpenExisting}` to `core/db/worker`. Fresh startup uses `CreateOrOpen`; `DbWorker::reopen()` strictly uses `OpenExisting` (`SQLITE_OPEN_READ_WRITE` without `SQLITE_OPEN_CREATE`). In `settle_maintenance`, prove the original DB (`prove_database` with generation `O`) before reopening, and require confirmed reopen readiness before returning ordinary `Failed`; any proof or reopen failure settles as `NeedsRecovery`. |
| **C4** | Critical | `reconciliation.rs:69-93, 127-140`; `leftovers.rs:79-126`; `ledger.rs:472-514` | `has_restore_evidence` ignores preserved/staged files when `rtwiki.sqlite` exists and ignores quarantine dirs; `ControlLedger::open` silently creates a missing ledger at runtime. | Separate `ControlLedger::init_new` (`SQLITE_OPEN_READ_WRITE | SQLITE_OPEN_CREATE`) from `ControlLedger::open_existing` (`SQLITE_OPEN_READ_WRITE` only). Runtime restore/status paths call `open_existing` and fail closed if missing. Startup allows `init_new` only when zero restore evidence exists across all preserved snapshots, staged candidates, quarantine dirs, and non-baseline generation markers (regardless of whether `rtwiki.sqlite` is present). |
| **H1** | High | `routes.rs:402-442`; `ADR-061:31-33` | `POST /api/backup/restore` switched to native restore before Packages 2–3 finished. | Do **not** revert to the broken filesystem swap. Keep the release gate explicitly blocked until Package 1 re-audit + Packages 2–3 complete, then remove `perform.rs` + `RestoreOperation::new` at Activation Cleanup. |
| **H2** | High | `recovery.rs:102-137, 190-268`; `ledger.rs:342-345`; `reconciliation.rs:217-250` | `parse_manifest` swallows malformed JSON as `None`; `verify_manifest` skips unexpected-file checks when `manifest_complete` is true; startup can bypass unfinished quarantine; recovery skips restore if an existing live file passes `prove_database`. | Make `parse_manifest` return `Result<Option<QuarantineManifest>, LedgerError>` (fail closed on corrupt JSON). Always scan quarantine dir for unexpected files even when `manifest_complete == true`. Block normal startup while any quarantine is unfinished. Always run Backup API restore + full `prove_database` during recorded recovery rather than short-circuiting on an existing file. |
| **H3** | High | `ledger.rs:690-723`; `native.rs:849-860`; `operation.rs:635-638` | 0-row `UPDATE`s (`Ok(false)`) in `update_stage`, `record_terminal`, and `resolve_terminal` are silently ignored. | `rusqlite::Connection::execute` returns exact `sqlite3_changes` row count (`docs.rs/rusqlite`). Return an explicit `LedgerError` on `0` affected rows and latch failure / `NeedsRecovery` in callers. |
| **H4** | High | `ledger.rs:711-721`; `reconciliation.rs:158-182` | Retention pruning (`LIMIT RESTORE_CONTROL_RETAINED_OPERATIONS`) can delete the newest `Succeeded` row after many `Failed` rows, breaking startup generation checks. | Exempt the newest `Succeeded` row (in addition to unresolved rows) in the retention `DELETE` predicate so the latest committed generation `R` is never pruned. |
| **H5** | High | `operation.rs:497-504`; `native.rs:269-289` | `read_original_generation` coerces `Absent`/`Unreadable` to `GENERATION_BASELINE`. | Fail closed whenever the live database generation is absent or unreadable instead of silently substituting `GENERATION_BASELINE`. (An open, readable database whose `settings` table has no generation row is legitimately `GENERATION_BASELINE` - the first-restore case; only `Absent`/`Unreadable` fail closed.) |
| **H6** | High | `native.rs:325-362`; `validation.rs:179-251` | Candidate `PRAGMA page_size` is not checked against the live DB before closing `DbWorker`. | SQLite docs (`c3ref/backup_finish.html`) specify `sqlite3_backup_step()` fails with `SQLITE_READONLY` if destination is in WAL mode and source/destination page sizes differ. Read `PRAGMA page_size` on both live DB (via `DbWorker`) and staged candidate during pre-close validation; refuse with a typed validation error on mismatch before closing `DbWorker`. |
| **H7** | High | `desktop/backend.rs:50-53`; `desktop/lifecycle.rs:62-103` | `graceful_shutdown` ignores active `state.startup_recovery` dialogs. | Using Tauri 2 `RunEvent::ExitRequested` + `api.prevent_exit()` (`docs.rs/tauri/2.12.7`), check `state.startup_recovery` in `desktop/lifecycle.rs` so quit/exit cannot collide with an active startup recovery dialog. |
| **H8** | High | `operation.rs:530-606`; `native.rs:1015-1048` | `begin_restore_operation_with_candidate` (`spawn_blocking`) + `spawn_native_restore_for_operation` is not cancellation-safe if the HTTP handler future drops mid-await. | Tokio docs (`JoinHandle::abort`) confirm started `spawn_blocking` tasks cannot be aborted and dropping a `JoinHandle` detaches. Run acceptance + supervisor handoff inside one `tokio::spawn`-owned coordinator that replies to the HTTP handler via `tokio::sync::oneshot`: if the HTTP client disconnects mid-request, the spawned owner still cleanly either releases the slot on error or runs the supervisor to terminal settlement. |
| **M1** | Medium | `native.rs:827-830` | `let _ = maintenance.close();` discards close errors on non-success paths before reopening `DbWorker`. | Check `rusqlite::Connection::close()` (`Result<(), (Connection, Error)>`) on all paths before reopening `DbWorker`; if close fails, settle as `NeedsRecovery` rather than reopening alongside an unclosed handle. |
| **M2** | Medium | `native.rs:329-340` | Staged validation checks `byte_size` but not recorded SHA-256. | Verify the staged candidate's SHA-256 against `candidate_sha256` before closing `DbWorker`. |
| **M3** | Medium | `native.rs:569-582` | `run_backup` retry budget ignores SQLite's internal `busy_timeout`. | `sqlite3_backup_step()` returns transient `SQLITE_BUSY`/`SQLITE_LOCKED` (`c3ref/backup_finish.html`). Govern retries with a single monotonic `Instant` wall-clock deadline and bounded `busy_timeout`, sleeping briefly only on transient lock errors while time remains. |
| **M4** | Medium | `native.rs:168, 360, 849` | Synchronous `ControlLedger` I/O runs directly on Tokio async worker threads. | Offload all `ControlLedger` calls from async functions in `native.rs` to `tokio::task::spawn_blocking`. |
| **M5** | Medium | `perform.rs`; legacy `backup_restore` tests | Legacy swap implementation and tests still present in tree. | Scheduled for Activation Cleanup right after Packages 2–3 (port remaining meaningful tests to `native.rs`, then delete `perform.rs` + `RestoreOperation::new`). |
| **M6** | Medium | `file_ops.rs:58-74` | `MaintenanceConnection::open` verifies `synchronous = FULL` and `busy_timeout`, but not `journal_mode = WAL` or `foreign_keys = ON`. | SQLite docs (`pragma.html`) confirm `foreign_keys` defaults to OFF per connection. Explicitly set and read back `journal_mode = WAL`, `synchronous = FULL`, `foreign_keys = ON` (`1`), and `busy_timeout` in `MaintenanceConnection::open`. |
| **CI** | Gate | Workspace formatting | GitHub Actions Rust debug gate failed on `cargo fmt --all -- --check`. | Run `cargo fmt --all` and verify `cargo fmt --all -- --check` before commit. |

### 17.2 Grouped Execution Plan

Each group was implemented, line-by-line audited, and verified with Cargo before advancing:

1. **[DONE] Group 1 — Database Settlement, Verification & Reopen Safety (`C1`, `C3`, `H6`, `M1`, `M2`, `M3`, `M4`, `M6`)**
   - `src-tauri/src/core/db/worker/{thread.rs, handle.rs, mod.rs}`: Added `OpenMode::{CreateOrOpen, OpenExisting}` using `Connection::open_with_flags`; enforced `OpenExisting` on `reopen()`.
   - `src-tauri/src/features/backup/restore_service/file_ops.rs`: Verified `journal_mode = WAL`, `foreign_keys = ON`, `synchronous = FULL`, and `busy_timeout` in `MaintenanceConnection::open`.
   - `src-tauri/src/features/backup/restore_service/{generation.rs, verify.rs}` & `validation.rs`: Added `open_readonly_wal_safe` (`SQLITE_OPEN_READ_WRITE` without `CREATE` + `PRAGMA query_only = ON`, fallback `SQLITE_OPEN_READ_ONLY`) so crashed WAL files recover cleanly without `SQLITE_READONLY_RECOVERY`, while untrusted backup validation stays strictly `SQLITE_OPEN_READ_ONLY`. Consolidated full `prove_database` (`integrity_check`, `foreign_key_check`, required `_migrations`, generation, `pages`) onto one WAL-safe read-only connection.
   - `src-tauri/src/features/backup/restore_service/native.rs`: Added pre-close `PRAGMA page_size` + staged SHA-256 verification; checked `maintenance.close()` on all paths; proved original DB before `worker.reopen()` and mapped proof/reopen/ledger failures to `NeedsRecovery`; enforced wall-clock `Instant` `retry_budget` with capped/restored `busy_timeout` in `run_backup`; offloaded async `ControlLedger` calls to `spawn_blocking`.

2. **[DONE] Group 2 — Ledger Discipline, Exact Recovery & Lifecycle Ownership (`C2`, `C4`, `H1`, `H2`, `H3`, `H4`, `H5`, `H7`, `H8`)**
   - `src-tauri/src/features/backup/restore_service/ledger.rs`: Split `init_new` vs `open_existing`; made `parse_manifest` fail closed on corrupt JSON; verified all 4 PRAGMAs (`WAL`, `synchronous = FULL`, `foreign_keys = 1`, `busy_timeout`); failed closed on 0-row `update_stage`/`record_preservation`/`record_quarantine`; ran terminal `UPDATE` + retention `DELETE` (exempting newest `succeeded` row) atomically inside one `BEGIN IMMEDIATE ... COMMIT` transaction while allowing idempotent repeats.
   - `src-tauri/src/features/backup/restore_service/{reconciliation.rs, leftovers.rs}`: Expanded `has_any_restore_artifacts` to preserved snapshots, partial files, staged candidates, and quarantine dirs; enforced fail-closed startup when ledger is missing with artifacts; blocked promotion of `NeedsRecovery`, `quarantine_filename`, or `manifest`; required full `prove_database` before `RecordSuccess`/`RecordUnsuccessful`.
   - `src-tauri/src/features/backup/restore_service/recovery.rs`: Enforced `preserved_sha256`, `preserved_size`, and full `prove_database` before moving files; failed closed on half-recorded quarantine plans; always scanned for unexpected quarantine files even on resume; cleared unquarantined Step 5 leftovers and always executed Backup API restore + `prove_database`.
   - `src-tauri/src/features/backup/restore_service/{operation.rs, native.rs, routes.rs}`: Enforced strict `read_original_generation` (fail closed on `Absent`/`Unreadable`) and verified `preaccepted.original_generation == original_now`; implemented cancellation-safe `start_native_restore_operation` detached coordinator + `oneshot`.
   - `src-tauri/src/desktop/lifecycle.rs`: Deferred `graceful_shutdown` while `state.startup_recovery.is_active()`.

3. **[DONE] Group 3 — Regression Tests, Formatting & Re-Audit Gate**
   - Added 16 targeted unit tests across `reconciliation.rs`, `recovery.rs`, `ledger.rs`, and `native.rs` covering `C1`, `C2`, `C3`, `C4`, `H2`, `H3`, `H4`, `H5`, `H6`, and `H8`.
   - Added real subprocess hard-kill (`Child::kill` / Windows `TerminateProcess`) integration tests in `src-tauri/tests/native_restore_crash.rs` covering `E2` (mid-copy kill rollback) and `E3` (post-commit uncheckpointed WAL kill reconciliation).
   - Updated `src-tauri/tests/restore_history_failure.rs`, `src-tauri/tests/backup_restore/{main.rs, swap.rs}`, and `src-tauri/tests/shell_backend.rs` to match C4 control-ledger semantics.
   - Serialized every native test that touches the process-wide restore/backup gates or the restore registry under one test lock (a restore interrupts the backup gate, which silently skipped a parallel test's fixture backup), and `fixture()` now asserts a written backup; the full lib suite is green on three consecutive runs.

### 17.3 Package 1 Re-Audit Readiness Gate

All verification gates passed green on Windows against the pinned toolchain (`rusqlite 0.43.0`, bundled SQLite `3.54.1`, Tokio `1.53.1`, Tauri `2.12.7`):
- `cargo fmt --all -- --check` — pass
- `cargo clippy --locked --all-targets -j 4 -- -D warnings` — pass
- `cargo test --locked -j 4` — pass (all `--lib` and integration suites including `native_restore_crash`, `restore_history_failure`, `backup_restore`, and `shell_backend`)
- `bun scripts/verify-docs.ts` — pass

Next step: commit and push Package 1 remediation for independent re-audit; keep the release gate blocked until Package 1 re-audit passes and Packages 2–3 complete (`M5` Activation Cleanup removes `perform.rs` + `RestoreOperation::new` after Packages 2–3).

## 18. Package 1 Re-Audit Correction Plan (Owner-Approved)

An independent re-audit of `c677315` returned **NO GO** (R1-R6 plus medium/low findings), and a second independent source audit added F1-F7. The owner approved a three-group correction strategy with four mandatory refinements (2026-12-22). The SQLite architecture is unchanged: no additional databases, workers, dependencies, legacy compatibility or redesign.

### 18.1 Merged findings

| ID | Severity | Finding | Group |
|---|---|---|---|
| R1 | Critical | Startup reads the live database generation before checking for an unfinished quarantine; the RW + `query_only` reader can still checkpoint and the last WAL close checkpoints and deletes sidecars, mutating files the quarantine manifest pinned | 1 |
| R2 | High | A pre-destructive failure (close/reopen) settles `NeedsRecovery` with no preserved snapshot, and recovery then demands one - a valid original database becomes unrecoverable | 1 |
| R4 | High | With no unresolved and no successful operation, startup proceeds without comparing the live generation against an authoritative recorded identity | 1 |
| R6 | High | Exceptional recovery deletes every live-path file after verifying the quarantine, assuming provenance it never proved | 1 |
| R3 | High | Corrupt-ledger refusal is not consistently enforced: startup reports it, but admission validates only two rows and `restore_disabled` is never enforced at runtime | 2 |
| R5 | High | Schema verification compares `_migrations` names only; actual tables, columns, constraints, indexes and triggers are not verified | 2 |
| F7 | Low | Supervisor status detail reports `Reopened` when the worker was never closed (pre-close failure) | 2 |
| F1 | Medium | The startup-recovery control loop has no tests at all (the 10-test module was deleted), while its documentation claims otherwise | 3 |
| F2 | Low | H7 deferral and the "shutdown deadline mid-recovery" case have no behavioural test | 3 |
| F5 | Low | `run_backup`/`backup_to_fresh_file` can exit before restoring the previous `busy_timeout` | 3 |
| - | Medium | Recovery confirmation: Retry Recovery performs the same replacement as Restore Previous without asking for confirmation | 3 |
| - | Medium | Duplicate-operation rejection is bounded by retention; pruned IDs can be accepted again (guarantee to be defined, §18.3) | 3 |
| F6 | Low | Stale documentation: `restore_service/mod.rs`, `ledger.rs:19-20`, `markers.rs:28`, the plan header, and the ADR-061 route name | 3 |
| F3/F4 | Low | Legacy-only settlement/creation weaknesses in `perform.rs`/`RestoreOperation::new` | Activation Cleanup (M5) |

### 18.2 Mandatory owner refinements

1. **R1 + R2 - durable phase.** Keep the last durable execution phase in its own ledger field: `record_terminal_where` currently overwrites `stage` with the terminal value (`ledger.rs:791-794`), destroying the evidence R2 needs. Every stage update refreshes the phase field; terminal writes never overwrite it.
2. **R3 - validate contents and transitions.** Ledger validation must check row contents and state transitions, not merely that every row can be read.
3. **R5 - real reference schema.** Generate it from the existing migrations in an isolated in-memory database; use `table_xinfo` rather than only `table_info` (SQLite documents that `table_info` omits hidden and generated columns) and verify required constraints, indexes and triggers.
4. **R6 - distinct recovery phase.** Exceptional recovery gets its own phase; `Restoring` (the normal restore copy) is never reused. A phase marker alone must never authorize deletion of unexpected files - unexpected files are preserved and recorded.

### 18.3 Duplicate-operation retention guarantee

An operation ID is refused as a duplicate while its record exists: every unresolved operation and the newest `RESTORE_CONTROL_RETAINED_OPERATIONS` (64) terminal operations. An older, pruned ID may be accepted again; this bound is documented in ADR-061 and the ledger comment, and raising the single constant widens the window. No additional table is added for it.

### 18.4 Execution order

1. **Group 1** - recovery ordering and durable state: R1, R2 (+ phase field), R4, R6 (+ distinct recovery phase, preserve never delete).
2. **Group 2** - ledger and schema validation: R3, R5, F7.
3. **Group 3** - regression tests (F1 recovery-loop module, F2 behavioural tests, R matrix rows), busy-timeout correction (F5), recovery-confirmation consistency, documentation pass (F6).
4. **Independent complete re-audit** of Package 1 at the final commit.

Each group runs the full debug gates and is returned for independent verification before the next starts. Package 1 remains NO GO until the final re-audit approves it.
