//! Restore execution (Phase 8 Round B) - `docs/BACKUP_PLAN.md` §7, ADR-061.
//!
//! The sole restore path is the native transactional restore ([`native`]): the
//! `DbWorker` is closed and drained, the current database is preserved as a
//! standalone pre-restore snapshot through the SQLite Online Backup API with
//! its exact identity recorded in the control ledger, and the validated
//! candidate is copied into the live database through the same API.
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
//!   `rtwiki.pre-restore-*` snapshot taken through the SQLite Online Backup API
//!   with its exact size and SHA-256 recorded in the control ledger.
//! - RTWiki runs in WAL mode, and SQLite owns the live database and its
//!   `-wal`/`-shm` sidecars atomically through the Online Backup API.
//! - The backup file is copied to a private staging file
//!   (`rtwiki.restore-candidate`), never consumed, so restoring a slot leaves
//!   that slot intact and a second restore of the same file is possible.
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

mod candidate;
mod file_ops;
mod gate;
mod generation;
mod ledger;
mod leftovers;
mod native;
mod operation;
mod reconciliation;
mod recovery;
mod staging;
mod types;
mod verify;

pub use candidate::{inspect_backup, resolve_backup_candidate};
pub use file_ops::{
  file_size_and_sha256, hex_digest, MaintenanceConnection, MaintenanceError, RealRestoreFileOps,
  RestoreFileOps, RESTORE_PARTIAL_FILENAME,
};
pub use gate::{
  restore_gate, GatePhase, RestoreAdmission, RestoreBlockingGuard, RestoreGate, RestoreGuard,
  RestoreObserveResult, RestoreRefused, RestoreStillRunning, ShutdownBarrier, SwapGuard,
};
pub use generation::{
  prepare_staged_candidate, prepare_staged_candidate_with_migrations, read_generation_file,
  read_generation_from_connection, write_generation_into_candidate, GenerationState,
};
pub use ledger::{
  control_ledger_path, inspect_control_ledger, inspect_control_ledger_offline,
  open_control_connection, ControlLedger, ControlLedgerRead, ControlLedgerSnapshot, ExecutionPhase,
  LedgerStage, LedgerWriteError, ManifestEntry, RestoreOperationRecord,
};
pub use leftovers::{
  ambiguous_restore_message, assess_restore_leftovers, has_unresolved_restore_evidence,
  interrupted_restore_message, RestoreLeftover,
};
pub(crate) use native::native_restore_task;
pub use native::{
  live_generation, run_native_restore, run_native_restore_with, spawn_native_restore,
  spawn_native_restore_with, NativeRestoreOutcome,
};
#[cfg(test)]
pub use native::{spawn_native_restore_for_operation, start_native_restore_operation};
pub use operation::{
  accept_restore_operation, admission_restore_ready, completed_restore_status, disable_restores,
  finish_restore_operation, ledger_restore_status, live_restore_status,
  read_restore_status_bounded, reconcile_interrupted_restore, BeginRestoreError,
  JournalWorkerState, RestoreOperation, RestoreOperationStatus, RestoreOperationWireStatus,
  RestoreSettlement, RestoreStage, RestoreStatusRead,
};
pub use reconciliation::{
  apply_startup_decision, decide_startup, reconcile_startup, reconcile_startup_with_session,
  StartupDecision, StartupLiveProbe,
};
pub use recovery::{
  recorded_recovery, recorded_recovery_for, recover_recorded_database, RecordedRecovery,
};
pub use staging::{stage_backup, StageFailure, StagedCandidate, RESTORE_STAGING_FILENAME};
pub use types::{
  default_restore_deadline, pre_restore_path, pre_restore_stamp, unique_pre_restore_path,
  RestoreFailure, RestoreOutcome, BACKUP_GATE_TIMEOUT_DETAIL, VACUUM_WAIT_TIMEOUT_DETAIL,
};
pub use verify::{
  prove_database, prove_database_connection, prove_database_connection_with_migrations,
  prove_database_connection_with_policy, prove_database_with_migrations,
  prove_database_with_policy,
};

#[cfg(test)]
mod tests;
