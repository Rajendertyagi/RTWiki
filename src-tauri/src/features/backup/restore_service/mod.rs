//! Restore execution (Phase 8 Round B) - `docs/BACKUP_PLAN.md` §7, ADR-061.
//!
//! The production path is the native restore ([`native`]): the `DbWorker` is
//! closed and drained, the current database is preserved as a standalone
//! pre-restore snapshot through the SQLite Online Backup API with its exact
//! identity recorded in the control ledger, and the validated candidate is
//! copied into the live database through the same API. [`perform`] is the
//! legacy filesystem swap, kept only for its integration tests until
//! Activation Cleanup; the bullets below that speak of moving files aside
//! describe it, not the native path.
//!
//! A restore replaces a live wiki, so this module is deliberately the most
//! conservative code in the feature:
//!
//! - The candidate is copied once, under the backup lease, to a private
//!   staging name in `data/` and **that exact artifact** is validated by
//!   [`validate_backup_file`] before anything is moved, through its own
//!   read-only connection. The slot can then be replaced without changing
//!   what the restore consumes, and the size and SHA-256 of the validated
//!   bytes are recorded.
//! - The current database is **preserved, never deleted**, so a bad restore
//!   is recoverable by hand (SECURITY.md §8). The native path keeps it as an
//!   `rtwiki.pre-restore-*` snapshot taken through the Backup API; the legacy
//!   swap renames it aside under the same name.
//! - RTWiki runs in WAL mode, so a working database is three files: the main
//!   file plus `-wal` and `-shm`. The native path lets SQLite own them through
//!   the Backup API. The legacy swap moves them with the database: replacing
//!   only the main file would leave the previous database's `-wal` beside the
//!   new one, and SQLite treats a WAL whose contents do not match its
//!   database as a hot journal -- it replays it, writing the old wiki's pages
//!   straight back over the one just restored. The failure is silent and the
//!   restore appears to have worked.
//! - The backup file is copied, not consumed, so restoring a slot leaves
//!   that slot intact and a second restore of the same file is possible. The
//!   legacy swap's final copy goes through `rtwiki.restore-partial`, is
//!   fsynced and only then renamed onto the live path: a crash leaves either
//!   the old database or the complete new one, and startup refuses to migrate
//!   an empty database when a preserved copy exists. The staging copy
//!   (`rtwiki.restore-candidate`) is a separate name, so the two crash stages
//!   stay distinguishable.
//! - The database connection is closed **before** the live files change (on
//!   Windows SQLite does not open its files with `FILE_SHARE_DELETE`, so a
//!   rename of an open database fails with `EBUSY`/`EPERM`), and reopened
//!   after a failed restore that rolled back, so the running server stays
//!   usable. On success it stays closed for the shutdown the route requests.
//!
//! There is no relaunch. Nothing respawns this process, so the user is
//! told plainly to close and reopen RTWiki.
//!
//! Nothing is recorded in the main database: it is closed while the restore
//! runs. The durable record is the restore control ledger in
//! `data/restore-control.sqlite` ([`ledger`], ADR-061), which lives outside
//! the main SQLite file so it survives its replacement, together with the
//! preserved pre-restore file and the log (`restore_written`,
//! `restore_rollback`, `restore_rollback_failed`, `restore_reopen_failed`).
//! The ledger stores operational metadata only - ids, filenames, generations,
//! sizes, hashes - never user content, and it is excluded from backups.

/// The live database's own sidecars, moved aside alongside it
/// (`PRE_RESTORE_SIDECARS`, `restore-service.ts:47`).
const PRE_RESTORE_SIDECARS: [&str; 3] = ["", "-wal", "-shm"];

mod candidate;
mod file_ops;
mod gate;
mod generation;
mod ledger;
mod leftovers;
mod native;
mod operation;
mod perform;
mod reconciliation;
mod recovery;
mod staging;
mod types;
mod verify;

pub use candidate::{inspect_backup, resolve_backup_candidate};
pub use file_ops::{
  durable_copy, file_size_and_sha256, hex_digest, MaintenanceConnection, MaintenanceError,
  RealRestoreFileOps, RestoreFileOps, RESTORE_PARTIAL_FILENAME,
};
pub use gate::{
  restore_gate, GatePhase, RestoreAdmission, RestoreBlockingGuard, RestoreGate, RestoreGuard,
  RestoreObserveResult, RestoreRefused, RestoreStillRunning, ShutdownBarrier, SwapGuard,
};
pub use generation::{read_generation_file, write_generation_into_candidate, GenerationState};
pub use ledger::{
  control_ledger_path, inspect_control_ledger, open_control_connection, ControlLedger,
  ControlLedgerRead, ControlLedgerSnapshot, ExecutionPhase, LedgerStage, LedgerWriteError,
  ManifestEntry, RestoreOperationRecord,
};
pub use leftovers::{
  ambiguous_restore_message, assess_restore_leftovers, interrupted_restore_message, RestoreLeftover,
};
pub(crate) use native::native_restore_task;
pub use native::{live_generation, NativeRestoreOutcome};
#[cfg(test)]
pub use native::{spawn_native_restore_for_operation, start_native_restore_operation};
pub use operation::{
  begin_restore_operation, begin_restore_operation_with_candidate, disable_restores,
  finish_restore_operation, ledger_restore_status, live_restore_status,
  reconcile_interrupted_restore, BeginRestoreError, JournalWorkerState, RestoreOperation,
  RestoreOperationStatus, RestoreSettlement, RestoreStage,
};
pub use perform::{
  inspect_restore_disk, perform_restore, perform_restore_with, spawn_restore,
  spawn_restore_for_operation, spawn_restore_with, RestoreDiskState,
};
pub use reconciliation::{
  apply_startup_decision, decide_startup, reconcile_startup, StartupDecision,
};
pub use recovery::{
  recorded_recovery, recorded_recovery_for, recover_recorded_database, RecordedRecovery,
};
pub use staging::{stage_backup, StageFailure, StagedCandidate, RESTORE_STAGING_FILENAME};
pub use types::{
  default_restore_deadline, pre_restore_path, pre_restore_stamp, unique_pre_restore_path,
  RestoreFailure, RestoreOutcome, BACKUP_GATE_TIMEOUT_DETAIL, VACUUM_WAIT_TIMEOUT_DETAIL,
};
pub use verify::prove_database;

#[cfg(test)]
mod tests;
