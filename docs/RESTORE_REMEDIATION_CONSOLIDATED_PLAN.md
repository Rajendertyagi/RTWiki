# Restore Remediation - Consolidated Audit and Implementation Plan

| Field | Value |
|-------|-------|
| **Status** | **Awaiting independent review.** No implementation starts until this plan is reviewed and accepted. |
| **Date** | 2026-12-22 |
| **Branch** | `feature/rust-backend-migration` |
| **Related ADR** | [ADR-061](adr/ADR-061-sqlite-native-restore-and-control-ledger.md) (Proposed) |
| **Supersedes (normal restore path)** | The filesystem swap, manual WAL/SHM moves, rollback/reopen inference and the two restore JSON records described in the Phase 1 section of the [durability plan](RTWiki_Frontend_Rust_Integration_Durability_Plan.md) |
| **Retains** | Staging, SHA-256, containment, validation, backup lease, `VACUUM INTO` backups, admission barrier, `DbWorker`, shutdown token, geometry ownership, and one narrow exceptional recovery path |

This document consolidates ADR-061, the revised Package 1-3 plan and both feasibility spikes into one authoritative record. It prioritizes functionality, data integrity, long-term durability and minimal custom complexity. It adds no security layers, backward-compatibility layer, duplicate mechanism or speculative abstraction.

## 1. Provenance and evidence

| Evidence | Location |
|---|---|
| Restore feasibility spike report | `D:\Coding\OpenCode\user\tmp\opencode\rtwiki-restore-spike\spike-report.md` |
| - raw restore measurements | `D:\Coding\OpenCode\user\tmp\opencode\rtwiki-restore-spike\target\measurements.log` |
| Ledger feasibility spike report | `D:\Coding\OpenCode\user\tmp\opencode\rtwiki-ledger-spike\ledger-report.md` |
| ADR | [ADR-061](adr/ADR-061-sqlite-native-restore-and-control-ledger.md) |
| Phase 1 audits | Session reports (no files): end-to-end NO GO (2 critical / 8 high / 5 medium); restore spike APPROVED after one fix round; ledger spike APPROVED |

Both spikes ran on Windows against the pinned toolchain - `rusqlite 0.43.0`, bundled SQLite 3.54.1, Tokio 1.53.1, Tokio-util 0.7.19, Tauri 2.12.7 - and both were independently audited read-only. Their documented limits (§13) are part of this record.

## 2. Problem statement

The current restore replaces the live SQLite database with filesystem moves and a hand-written rollback. That sequence is not one database transaction, and independent source audits found:

- **C1** - after an incomplete rollback, the supervisor could reopen a structurally valid but uncertain database (possibly the wrong database, or a main file separated from its committed WAL).
- **C2** - startup recovery selected the lexicographically newest preserved file instead of the artifact recorded by the operation journal.
- Further lifecycle and persistence defects: H1-H8 and M1-M5 (§6).

SQLite treats the WAL as part of the database's persistent state; separating them can lose committed transactions. A custom protocol around this is exactly the kind of complexity the project should not own.

## 3. Final architecture

### 3.1 Native transactional restore
Keep the live database filename and replace its contents through the SQLite Online Backup API (`rusqlite` `backup` feature, no new crate) from the validated staged candidate into an exclusive maintenance connection. SQLite owns the destination write transaction: an unfinished copy rolls back on abandon or crash; a committed copy is the restored database. The same primitive preserves the previous database as a standalone snapshot whose exact identity is recorded before the copy.

### 3.2 Generation identity
A restore generation ID lives in the main database. The expected restored generation is written into the private staged candidate **before** the copy, so it commits with the restore. Startup reconciles the main database against the control ledger:

| Main database | Control ledger | Decision |
|---|---|---|
| Restored generation | expects restored | Record success |
| Original generation | expects restored | Unsuccessful restore |
| Neither / unreadable | anything | **Fail closed**, require recovery |
| Any | missing or corrupt ledger | **Fail closed**, preserve history |

A valid-looking SQLite file alone never establishes success.

### 3.3 Control ledger
One minimal SQLite database, `data/restore-control.sqlite`, holds restore operation state and history: one operation table, short-lived connections, no additional long-running worker. It replaces `restore-journal.json` and `restore-operations.json`, stores operational metadata only (no notes, attachments or user content), and is excluded from backups.

- Journal mode and synchronization are selected by an explicit comparison of `DELETE + synchronous = EXTRA` against `WAL + synchronous = FULL` on the pinned Windows VFS - the simplest configuration with the strongest supported guarantee. The spike measured `DELETE + FULL` as sufficient; `EXTRA` is to be evaluated, not assumed.
- **One connection factory** applies that setting on every connection.
- A missing, unreadable or corrupt ledger refuses new restores and preserves unresolved history; it never silently resets.

### 3.4 Retained
`DbWorker` (one writer), `VACUUM INTO` for scheduled/manual backups, shutdown-token protection, candidate staging with SHA-256, containment and validation, the restore admission barrier, geometry/settings through `DbWorker`, and the existing confirmation UX.

### 3.5 Exceptional recovery
If the live database cannot be opened: preserve the existing files in a recorded quarantine, verify preservation, restore the exact recorded snapshot into a fresh destination, and keep a durable record so an interrupted recovery is detectable. It never automatically selects another preserved file. This is a bounded recovery path, not a second restore implementation.

### 3.6 Removed after activation
The live-database swap, manual WAL/SHM moves, rollback/reopen sequence, partial-copy cleanup, structural rollback inference, newest-file selection, leftover guessing for the normal path, and the two JSON records. No permanent parallel implementation remains.

## 4. Production callers

| Path | Callers |
|---|---|
| Restore start | `POST /api/backup/restore` -> `post_restore` (`features/backup/routes.rs`) -> `begin_restore_operation` -> `spawn_restore_for_operation` (supervisor) -> `perform_restore_with` with `RealRestoreFileOps` |
| Status | `GET /api/backup/restore/status?operationId=...` -> control ledger and live operation state |
| Shutdown | `Lifecycle::request_shutdown` (restore admission barrier + bounded full save), `EmbeddedBackend::shutdown` (bounded supervisor join), the HTTP shutdown signal watcher, Tauri quit/`ExitRequested` |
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
| C1 | Unsafe reopen after incomplete rollback | Typed settlement (§7.1); uncertain state stays closed with the journal. No structural check overrides it. |
| C2 | Wrong preserved database selected | Recovery uses the exact artifact recorded by the ledger (§3.5). |
| H1 | Migration list unavailable at cold start | One authoritative list in `core/db/migrations/`, readable before `run_migrations`; Package A collapses it to `001_initial`. |
| H2 | Recovery collides with the startup timeout | Recovery is an explicit startup state; the readiness timeout is suspended until it settles. |
| H3 | 202 without durable acceptance | Acceptance is persisted before 202; otherwise refused. |
| H4 | Split admission and registration | One authoritative transition for admission, registration and supervisor ownership. |
| H5 | Premature operation release | Ownership held through ledger completion and terminal shutdown admission. |
| H6 | Shutdown watcher exits after deferral | Coordinator stays alive until a requested shutdown is terminal. |
| H7 | Terminal results lost across restart | Terminal results persisted in the control ledger; reconciled before any cleanup. |
| H8 | Backup activity registration gap | Activity registered before scheduling blocking work, released after the connection is confirmed closed. |
| M1 | Admission left `Quiescing` on cancel | Admission guard constructed before the first suspension point. |
| M2 | No reconciliation after a lost POST | Bounded read-only status reconciliation with the submitted ID; never an automatic POST retry. |
| M3 | Insufficient response validation | Definitive rejection separated from ambiguous outcome; status identity and stage/state validated. |
| M4 | Duplicate unknown-outcome banners | One owner of the message; ambiguous is never shown as a refusal. |
| M5 | Skipped DB settlement / misclassified exit | Settlement always preserved; clean completion, recoverable failure and forced exit distinguished. |

## 7. Failure-handling contracts

### 7.1 Restore settlement (typed)
1. **Failure before destructive work** - may return an ordinary failure after confirming the worker state.
2. **Fully verified rollback** - the recorded artifact is back and validated; ordinary failure.
3. **Successful replacement** - restored generation committed and verified.
4. **Incomplete rollback / uncertain state** - remains closed, keeps the ledger record, triggers controlled shutdown. A `quick_check` pass never upgrades this state.

### 7.2 Busy, full, read-only, lost response
- BUSY/LOCKED: bounded retry, then a typed outcome; the live database is unchanged.
- `SQLITE_FULL`: the destination transaction is abandoned and rolled back; no unverified database is opened.
- Read-only destination: typed refusal, nothing written.
- Lost HTTP response: outcome unknown, restore disabled, read-only status reconciliation only.

### 7.3 Shutdown
| Situation | Required behaviour |
|---|---|
| Normal quit | Stop admission, drain, flush, close |
| Quit during backup | Interrupt where supported, wait for actual completion |
| Quit during restore | Record pending shutdown, wait for settlement |
| Stop Server / HTTP shutdown during restore | Same coordinator; intent retained until terminal |
| Deadline expires | Report pending or failed; never claim the worker closed |
| Listener drain fails | Continue safe database settlement |

## 8. Implementation plan

### Package 1 - Native restore, control ledger and recovery integrity
1. Enable `rusqlite/backup`.
2. Implement the single restore pipeline (worker-job mode; the audited spike proved it in both modes) with live verification, durable ledger acceptance, bounded retry, Backup step, commit, non-fatal checkpoint, terminal record.
3. Implement pre-restore snapshot + exact identity recording.
4. Implement generation identity (staged candidate write) and startup reconciliation across main DB + ledger.
5. Implement the control ledger with the single connection factory; select journal/sync by the documented comparison; fail closed on corrupt/missing history.
6. Fix C1 (`settle_finished`, `recover_task_failure`), C2, H1, H2.
7. Convert the spike E-matrix into production regression tests.

### Package 2 - Admission, task ownership and shutdown
H3, H4, H5, H6, H8, M1, M5. **Activation gate:** the native path goes live only when this package is complete; the old swap is then deleted.

### Package 3 - Operation status and frontend reconciliation
H7, M2, M3, M4. The status endpoint reads the control ledger, never the main database worker.

### Later consolidation
Migration baseline `001_initial` and compatibility removals (Packages A/B), then Phase 2. Deferred to Phase 5: Bun-parity golden re-baselining and the documentation pass.

## 9. Test coverage

### 9.1 Spike matrix (becomes regression coverage)
| ID | Result |
|---|---|
| E1 normal path restore | PASS |
| E1b normal restore as one worker job | PASS |
| E2 mid-copy kill -> rollback, all rows/BLOBs intact | PASS (path and worker-job) |
| E3 post-commit kill -> generation identifies restored DB | PASS (both) |
| E4 uncommitted generation discarded, original kept | PASS (both; WAL discarded) |
| E5 committed WAL data captured in the snapshot | PASS |
| E6 recorded artifact selected over a newer snapshot | PASS |
| E7 `SQLITE_FULL` (simulated via `max_page_count`) | PASS (both; true ENOSPC not exercised) |
| E8 BUSY/LOCKED bounded retry | PASS (both; ~300 ms) |
| E9 read-only destination typed refusal | PASS (both) |
| E10 `DbWorker` close -> restore -> reopen -> serve | PASS |
| E10b bare `Connection::restore` in a worker job | PASS, deliberately narrow (not the basis for retaining/removing close/reopen) |
| E11 missing/corrupt identity fails closed, no empty DB | PASS (E11b path, E11f worker) |
| E12 `VACUUM INTO` backups remain valid | PASS |
| E13 busy checkpoint after commit | PASS (both; journal committed, startup Restored with warning) |

### 9.2 Audit gaps that must gain tests
Cold-start recovery without a pre-initialised worker; shutdown deadline expiring mid-recovery; a structurally valid database with an incomplete rollback; durable terminal history after a fresh launch; the real failed-POST frontend path; deterministic geometry admission (no sleeps).

### 9.3 Gates
`cargo fmt --all -- --check`; `cargo clippy --locked --all-targets -j 4 -- -D warnings`; `cargo test --locked -j 4`; scoped `cargo test --profile release-test --locked -j 4`; `bun run format:check`, `bun run lint`, `bun run typecheck`, `bun test`, `bun run build:web`, `bun scripts/verify-docs.ts`; full release + Playwright on GitHub.

## 10. Raw measurement summary

Debug profile, one Windows machine, n=5, noisy - directional only, no performance assertion.

| Metric | Backup API | Current implementation |
|---|---|---|
| Full restore (median) | 327.3 ms | 1,124.5 ms |
| Peak data-dir usage | 159,227,866 B | 209,928,505 B |
| Private working set | 12,079,104 B | 12,247,040 B |

A second run gave 224.4 ms vs 813.7 ms. The current implementation, killed mid-copy, leaves no live database and refuses startup (preserved copy intact) - the designed safe-but-manual behaviour the Backup API replaces.

## 11. Reproducible spike evidence

- Restore: `cd D:\Coding\OpenCode\user\tmp\opencode\rtwiki-restore-spike && cargo test --locked -j 4` (97 repo unit tests + crash + experiment + measurement tests).
- Ledger: `cd D:\Coding\OpenCode\user\tmp\opencode\rtwiki-ledger-spike && cargo test --locked -j 4`.
- Both projects are outside the repository; both reports contain their full command lists and per-experiment output.

## 12. Open decisions

1. The control-ledger journal/synchronization configuration (`DELETE + EXTRA` vs `WAL + FULL`) - evaluate on the pinned Windows VFS before acceptance.
2. Owner acceptance of ADR-061 (currently Proposed).

## 13. Limits of the evidence

- No true power cut was performed. Power loss is modelled by crash replay honouring flush boundaries; process kills are separate evidence and do not prove power-loss durability.
- Windows directory-entry durability is not proven for either storage option.
- A true `ENOSPC` was not exercised (simulated `SQLITE_FULL` only).
- SQLite internals were not routed through the replay harness; real hot-journal/WAL recovery was exercised on actual files.
- Measurements are debug-profile and noisy.

## 14. Rollout

1. Independent review of this document.
2. Package 1 (native restore + ledger + recovery integrity) -> independent audit -> commit.
3. Package 2 (admission/ownership/shutdown) -> audit -> commit; only then is the native path activated and the old swap deleted.
4. Package 3 -> audit -> commit.
5. Packages A/B (baseline schema + compatibility removals) -> audits -> commits.
6. Phase 2.

No implementation begins until this plan passes independent review.
