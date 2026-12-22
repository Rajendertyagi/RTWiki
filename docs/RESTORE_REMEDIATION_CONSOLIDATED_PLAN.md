# Restore Remediation - Consolidated Audit and Implementation Plan

| Field | Value |
|-------|-------|
| **Status** | **Awaiting independent review (revision 3, after the second consolidated-plan audit).** No implementation starts until this revision is reviewed and accepted. |
| **Date** | 2026-12-22 |
| **Branch** | `feature/rust-backend-migration` |
| **Related ADR** | [ADR-061](adr/ADR-061-sqlite-native-restore-and-control-ledger.md) (Proposed) |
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
| Consolidated-plan audit | Session report: GO WITH CHANGES (architecture) / NO GO (implementation plan) - the corrections in this revision |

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
| Restore start | `POST /api/backup/restore` -> `post_restore` (`features/backup/routes.rs`) -> `begin_restore_operation` -> `spawn_restore_for_operation` (supervisor) -> `perform_restore_with` with `RealRestoreFileOps` |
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
| 3 | Duplicate-ID and active-operation check (memory + durable) | - | 409 with the existing operation |
| 4 | Read original generation `O` from the live database | - | 500; nothing started |
| 5 | Acquire the restore admission permit, register the supervisor (ownership guaranteed) and take the backup lease (held through validation and publication); interrupt/drain any VACUUM | - | 409 refusal (admission closed / backup busy); nothing recorded, nothing touched |
| 6 | Re-read `O` and re-check the duplicate ID while holding the permit; abort if either changed. Record `accepted` with `O`, `R`, candidate and preservation target | **Ledger durable before 202** | 500/409; release admission; no 202 |
| 7 | Return `202 {operationId, stage, state}` | - | - |
| 8 | Stage the candidate privately; validate (SHA-256, containment, schema, `integrity_check`, `foreign_key_check`, page size) | - | Ordinary failure; live untouched |
| 9 | Write `R` into the staged candidate; checkpoint and close it | Staged file | Ordinary failure; live untouched |
| 10 | Record candidate filename and `staged` stage | Ledger | Ordinary failure; live untouched |
| 11 | Close and drain the `DbWorker`; confirm closed | - | Reopen; ordinary failure |
| 12 | Open the exclusive maintenance connection (read-write without create; `synchronous = FULL` and busy timeout set and verified) | - | Reopen; ordinary failure |
| 13 | Snapshot the live database to the preserved name via Backup; verify it fully; record its exact identity | Ledger | Reopen after verifying the original; ordinary failure; original untouched |
| 14 | Restore the staged candidate (immutable source) into the live database with `Backup::step()` in bounded steps and bounded BUSY/LOCKED retries; success only on `StepResult::Done` | SQLite transaction | Destination rolls back; verify the original generation and full integrity; reopen only then, otherwise needs recovery |
| 15 | Verify the live database: generation `R`, `integrity_check`, `foreign_key_check`, schema, `pages` | - | Needs recovery (uncertain) |
| 16 | Record terminal success (`R`) | Ledger | Needs recovery if unwritable |
| 17 | Checkpoint (non-fatal) | - | Warning; startup treats as restored-with-warning |
| 18 | Close the maintenance connection. **On success do not reopen**: the worker stays closed and the process proceeds to controlled shutdown, so no stale frontend write can reach the restored database. Reopening happens only on the failure settlement of step 14, after the original is verified. | - | If the close itself fails, record needs recovery and stop |
| 19 | Close shutdown admission (the restore gate reaches its terminal state), then release operation ownership, the backup lease and the permit; apply the post-restore shutdown policy | - | - |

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
- **P2-T1 (H3)** Durable acceptance before 202: `restore_service/operation.rs::begin_restore_operation`, `features/backup/routes.rs::post_restore`. Test: forced ledger write failure => no 202, no slot.
- **P2-T2 (H4)** One transition for admission + registration + supervisor ownership: `restore_service/gate.rs`, `operation.rs`, `perform.rs`. Test: concurrent POSTs => one wins, no orphan registration.
- **P2-T3 (H5)** Ownership held through terminal ledger completion and shutdown admission: `operation.rs`, `perform.rs`. Test: second restore refused between settlement and ledger completion.
- **P2-T4 (H6)** Shutdown coordinator lifetime across deferral: `shell/backend/embedded.rs`, `desktop/backend.rs`, `shell/lifecycle/shutdown.rs`. Test: deferred shutdown, restore completes, shutdown then completes.
- **P2-T5 (H8)** Backup activity registered before the blocking VACUUM and released after the connection closes; ordinary backup activity ownership is held through validation and publication (`backup_service/create.rs:329-357`), and the restore's backup lease is held through validation and publication and released only after settlement: `backup_service/create.rs`, `backup_service/gate.rs`. Test: cancel while queued; a held lease blocks a new backup until settlement.
- **P2-T6 (M1)** Admission guard constructed before the first suspension point: `restore_service/gate.rs`. Test: cancel during `begin_shutdown` does not strand `Quiescing`.
- **P2-T7 (M5)** Keep database settlement when the listener hook errors, classify exit, and complete database settlement before requesting a Tauri restart (the direct `restart()` can bypass lifecycle events from the main thread): `shell/lifecycle/shutdown.rs`, `desktop/lifecycle.rs`. Tests: server-stage failure still closes the DB; clean/recoverable/forced exit; no restart before settlement.
- **Activation gate:** the native path goes live only when this package **and Package 3's frontend reconciliation** are complete; the old swap is then deleted.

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
| `succeeded` | Terminal success | Success | Enabled | Stop |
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
2. ~~Package 1 -> audit -> commit.~~ (Done 2026-12-22: SQLite control ledger, native Online Backup API restore pipeline, startup reconciliation matrix, recorded-artifact recovery, and `POST /api/backup/restore` switched to `spawn_native_restore_for_operation`; all `restore_service::` and `backup_restore` tests green.)
3. Package 2 -> audit -> commit.
4. Package 3 -> audit -> commit.
5. Activation cleanup: port remaining legacy `backup_restore` integration tests to `native.rs` and delete `perform.rs` + `RestoreOperation::new`.
6. Packages A/B (baseline schema + compatibility removals) -> audits -> commits.
7. Phase 2.

## 16. Reconciliation with the durability plan

The Phase 1 section of [RTWiki_Frontend_Rust_Integration_Durability_Plan.md](RTWiki_Frontend_Rust_Integration_Durability_Plan.md) is annotated with an architecture update linking this document. The following requirements are **explicitly superseded** by ADR-061 and the owner's no-legacy-compatibility decision:

- Retaining the Bun-created legacy backup fixture and its restore test (Phase 0 item, the coverage mapping, the §12 matrix row and the §17 summary). The owner has decided there is no legacy compatibility; Package B removes the fixture and `legacy_backup.rs`.
- Pre-011 attachment compatibility in backup validation and the legacy attachment read path; visual-page v1/`mindmap` compatibility; the `mindMap` block alias.
- The two restore JSON records and the filesystem swap in the normal restore path.

Historical ADR text is not rewritten; the supersession is recorded here and in the plan annotation.
