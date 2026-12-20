//! Restore execution (Phase 8 Round B) — port of
//! `src/server/backup/restore-service.ts` (`docs/BACKUP_PLAN.md` §7).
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
//! - The current database is **moved aside**, never deleted, so a bad
//!   restore is recoverable by hand (SECURITY.md §8).
//! - The WAL sidecars move with it. RTWiki runs in WAL mode, so a working
//!   database is three files: the main file plus `-wal` and `-shm`.
//!   Replacing only the main file would leave the previous database's
//!   `-wal` beside the new one, and SQLite treats a WAL whose contents do
//!   not match its database as a hot journal -- it replays it, writing the
//!   old wiki's pages straight back over the one just restored. The
//!   failure is silent and the restore appears to have worked.
//! - The backup file is copied, not consumed, so restoring a slot leaves
//!   that slot intact and a second restore of the same file is possible. The
//!   final copy goes through `rtwiki.restore-partial`, is fsynced and only
//!   then renamed onto the live path: a crash leaves either the old database
//!   or the complete new one, and startup refuses to migrate an empty
//!   database when a preserved copy exists. The staging copy
//!   (`rtwiki.restore-candidate`) is a separate name, so the two crash stages
//!   stay distinguishable.
//! - The database connection is closed **before** anything moves (on
//!   Windows SQLite does not open its files with `FILE_SHARE_DELETE`, so a
//!   rename of an open database fails with `EBUSY`/`EPERM`), and reopened
//!   after a failed restore that rolled back, so the running server stays
//!   usable. On success it stays closed for the shutdown the route requests.
//!
//! There is no relaunch. Nothing respawns this process, so the user is
//! told plainly to close and reopen RTWiki.
//!
//! Nothing is recorded in the database -- Bun cannot record history here,
//! because the database is closed for the swap; the record is the log
//! (`restore_written`, `restore_rollback`, `restore_rollback_failed`,
//! `restore_reopen_failed`), the preserved pre-restore file and -- since P1.4
//! -- the small restore journal in `data/` ([`operation`]), which lives
//! outside the SQLite file so it survives its replacement. The journal is a
//! recovery record, not user content: it is excluded from backups and removed
//! once the operation is settled.

/// The live database's own sidecars, moved aside alongside it
/// (`PRE_RESTORE_SIDECARS`, `restore-service.ts:47`).
const PRE_RESTORE_SIDECARS: [&str; 3] = ["", "-wal", "-shm"];

mod candidate;
mod file_ops;
mod gate;
mod leftovers;
mod operation;
mod perform;
mod recovery;
mod staging;
mod types;

pub use candidate::{inspect_backup, resolve_backup_candidate};
pub use file_ops::{durable_copy, RealRestoreFileOps, RestoreFileOps, RESTORE_PARTIAL_FILENAME};
pub use gate::{
  restore_gate, RestoreAdmission, RestoreGate, RestoreGuard, RestoreRefused, RestoreStillRunning,
  ShutdownBarrier, SwapGuard,
};
pub use leftovers::{
  ambiguous_restore_message, assess_restore_leftovers, interrupted_restore_message, RestoreLeftover,
};
pub use operation::{
  begin_restore_operation, finish_restore_operation, join_restore_supervisor,
  journal_restore_status, live_restore_status, read_restore_journal, register_restore_supervisor,
  remove_restore_journal, restore_journal_path, restore_operations_path, write_restore_journal,
  BeginRestoreError, JournalWorkerState, RestoreJournal, RestoreJournalRead, RestoreOperation,
  RestoreOperationStatus, RestoreSettlement, RestoreStage, RESTORE_JOURNAL_FILENAME,
  RESTORE_JOURNAL_SCHEMA_VERSION,
};
pub use perform::{
  inspect_restore_disk, perform_restore, perform_restore_with, spawn_restore,
  spawn_restore_for_operation, spawn_restore_with, RestoreDiskState,
};
pub use recovery::{restore_previous_database, retry_restore_recovery, RecoveryRetryOutcome};
pub use staging::{stage_backup, StageFailure, StagedCandidate, RESTORE_STAGING_FILENAME};
pub use types::{
  default_restore_deadline, pre_restore_path, pre_restore_stamp, RestoreFailure, RestoreOutcome,
  BACKUP_GATE_TIMEOUT_DETAIL, VACUUM_WAIT_TIMEOUT_DETAIL,
};

#[cfg(test)]
mod tests;
