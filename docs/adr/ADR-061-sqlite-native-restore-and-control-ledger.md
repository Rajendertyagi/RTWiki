# ADR-061: SQLite-Native Restore and a Restore Control Ledger

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decision 2026-12-22; backed by two independently audited feasibility spikes) |
| **Date** | 2026-12-21 |
| **Deciders** | Project Owner, Lead Developer |
| **Refines** | [ADR-005](ADR-005-portable-data-layout.md) (adds the restore control ledger to the portable data layout), [ADR-014](ADR-014-blob-stored-image-bytes.md)/[ADR-015](ADR-015-document-attachments.md) (SQLite storage), and the restore contract in [RTWiki_Frontend_Rust_Integration_Durability_Plan](../RTWiki_Frontend_Rust_Integration_Durability_Plan.md) (P1.1/P1.4/P2.1) |
| **Does not change** | [ADR-060](ADR-060-rust-backend-embedded-server.md) (embedded Rust backend), [ADR-003](ADR-003-react-blocknote-mantine.md) (frontend), or the single-file `VACUUM INTO` backup format |

## Context

The restore mechanism replaced the live SQLite database by moving files aside and copying a candidate into place with a hand-written rollback. That sequence is not one database transaction: an independent end-to-end audit found it can separate the database from its committed WAL, leave partial moves, and reopen a structurally valid but uncertain database after an incomplete rollback (C1), and startup recovery selected the lexicographically newest preserved file instead of the one recorded by the operation journal (C2).

Two isolated Windows feasibility spikes were run against the pinned toolchain (`rusqlite 0.43.0`, bundled SQLite 3.54.1, Tokio 1.53.1), then independently audited:

1. **Restore spike** (`D:\Coding\OpenCode\user\tmp\opencode\rtwiki-restore-spike`): the SQLite Online Backup API into the live database, generation identity, crash/kill experiments E1-E13 in both path-based and worker-job modes, and comparative measurements. Verdict: all experiments pass; the only unproven case is a true disk-full (`SQLITE_FULL` was simulated with `PRAGMA max_page_count`).
2. **Ledger spike** (`D:\Coding\OpenCode\user\tmp\opencode\rtwiki-ledger-spike`): a hardened unified JSON ledger versus a minimal SQLite control database under identical durability requirements, with process crashes and simulated power loss tested separately, the main-commit/ledger-commit crash reconciled by generation, and a total-complexity rubric. Verdict: the SQLite control database is preferred; the best honest JSON design is a dual-slot protocol.

Neither spike proved true power-loss durability or Windows directory-entry durability. Those limits are recorded below and are the reason SQLite's vendor-owned crash protocol is preferred over a custom one.

## Decision

1. **Restore the live database transactionally.** Keep the live database filename and replace its contents through the SQLite Online Backup API (`rusqlite` `backup` feature) from the validated staged candidate into an exclusive maintenance connection. SQLite owns the destination write transaction: an unfinished copy rolls back on abandon or crash, a committed copy is the restored database. Enable the `backup` feature on the pinned `rusqlite` dependency; it adds no new crate. The restore runs on that exclusive maintenance connection while the `DbWorker` is closed and drained (the existing close/reopen architecture, not an ordinary worker job); the worker is reopened only after a verified failure settlement; a successful restore keeps it closed and proceeds to controlled shutdown.
2. **Preserve the previous database with the same primitive.** Take a standalone pre-restore snapshot through the Backup API and record its exact identity durably before restoring.
3. **Identify the live database by generation.** Store a restore generation ID in the main database. The expected restored generation is written into the private staged candidate *before* the copy, so it commits with the restore. Startup reconciliation decides: restored generation -> record success; original generation -> unsuccessful restore; neither -> fail closed and require recovery. A valid-looking SQLite file alone never establishes recovery success. **Generation-based reconciliation between the main database and the control ledger is required**: the generation found in the live database is compared with the ledger's recorded expected original/restored generations, and a ledger entry with no matching generation - or a generation with no ledger entry - stays unresolved, never success.
4. **Use one minimal SQLite control ledger** at `data/restore-control.sqlite` for restore operation state and history (one operation table, short-lived connections, no additional long-running database worker). It replaces `restore-journal.json` and `restore-operations.json`. It stores operational metadata only - no notes, attachments or user content - and is excluded from SQLite backups. Its durability configuration is **`WAL` with `synchronous = FULL`**: in the pinned SQLite 3.54.1 Windows VFS the directory-sync request is ignored by `winSync` (`os_win.c`), so `DELETE + synchronous = EXTRA` cannot deliver its extra directory guarantee on Windows, while WAL + FULL is SQLite's documented stronger transaction durability. Initialization and crash recovery of that configuration must be verified. **Every control-ledger connection applies the setting through a single connection factory**, never per-call defaults. **A missing, unreadable or corrupt control ledger must never silently reset unresolved restore history**: it refuses new restores and preserves recovery state until resolved, like the existing fail-closed history latch. **Duplicate-operation rejection is bounded by retention**: an operation ID is refused while its record exists - every unresolved operation and the newest `RESTORE_CONTROL_RETAINED_OPERATIONS` (64) terminal operations are kept. An older, pruned ID can therefore be accepted again; that is the documented guarantee, one constant sets the window, and raising it widens the window. No additional table is kept for it.
5. **Retain** the existing `DbWorker`, the `VACUUM INTO` backup format for scheduled and manual backups, the shutdown-token protection, candidate staging, SHA-256, containment and validation, the restore admission barrier, and the geometry/settings ownership through `DbWorker`.
6. **Keep one narrowly scoped exceptional recovery path** for an unopenable live database: preserve the existing files in a recorded quarantine, verify preservation, restore the exact recorded snapshot into a fresh destination, and keep a durable record so an interrupted recovery is detectable. It never automatically selects another preserved file.

**Rollout.** The native restore path is wired to `POST /api/backup/restore` since Package 1's approval, but the release gate stays blocked until Package 2's admission, ownership and shutdown corrections and Package 3's frontend reconciliation are complete. Activation Cleanup now concludes Package 2: the existing filesystem swap (`perform.rs`) and `RestoreOperation::new` are removed at the end of Package 2, after the remaining meaningful legacy tests are ported to `native.rs`, rather than after Package 3, and no legacy compatibility layer is added.

**Implementation status (2026-12-24):** Package 1 is independently **APPROVED** at `86c1d09` and `POST /api/backup/restore` is wired to the native restore path. The release gate stays blocked until Packages 2 and 3 complete and pass audit, as governed by [RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md](../RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md) §9.2–§9.3. Legacy `perform.rs` remains only for legacy integration tests until Activation Cleanup at the end of Package 2 (the remaining meaningful tests are ported to `native.rs` first); Package 3 then completes the frontend reconciliation.

## Consequences

Easier: SQLite handles transactional replacement, WAL consistency and rollback; no custom rename choreography, partial-copy cleanup or structural rollback inference in the normal path; recovery selects a recorded artifact rather than guessing; the control ledger removes two hand-maintained JSON persistence mechanisms.

Harder: transient disk usage can approach the database size again during restore (rollback journal plus new pages); a restore is slower than a file move; candidates with a different page size are refused rather than converted; the control ledger adds one file (and its journal) to `data/` that must be excluded from backups and documented in ADR-005.

## Alternatives considered

- **Keep the filesystem swap** - rejected on the audit evidence (C1/C2 and the partial-move class).
- **Verified standalone snapshot plus `ReplaceFileW`** - viable, but RTWiki would still own replacement durability, sharing violations and artifact identification on Windows.
- **Hardened unified JSON ledger** - passed adversarial crash replay, but it is a custom durability protocol maintained by this project; the audited comparison preferred SQLite's vendor-owned crash protocol at comparable persist cost and lower total complexity.

## Limits of the evidence

- No true power cut was performed (no admin-controlled volume or VM). Power loss is modelled by crash replay that honours flush boundaries; process kills are separate evidence and do not prove power-loss durability.
- Windows directory-entry durability is not proven for either storage option.
- A true `ENOSPC` was not exercised; `SQLITE_FULL` was simulated with `PRAGMA max_page_count`, proving the abandonment/rollback path only.
- SQLite internals were not routed through the replay harness; real hot-journal/WAL recovery was exercised on actual files instead.
- Measurements are debug-profile, single-machine and noisy; no performance conclusion is drawn beyond direction.

These limitations are retained in this record and must accompany any later acceptance of this ADR; the spike verdicts do not waive them.

## Revisit Conditions

A restore that must support a different page size, a requirement to keep old backups restorable across a schema baseline, evidence that the control ledger is corrupted or its exclusion from backups is not honoured, or a Windows filesystem behaviour that contradicts the documented durability assumptions.
