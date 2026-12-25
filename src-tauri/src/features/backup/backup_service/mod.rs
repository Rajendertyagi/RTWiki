//! Backup creation (Phase 8 Round A) — port of
//! `src/server/backup/backup-service.ts`.
//!
//! One SQL statement -- `VACUUM INTO` -- on a short-lived **read-only**
//! connection to the live database, never on the DB worker's own connection:
//! the worker stays free for requests while a multi-GB backup runs, and the
//! connection is dropped before the finished file is renamed onto its slot.
//! Chosen over a file copy because a copy of a WAL database passes
//! `integrity_check` while having lost committed data still living in the
//! `-wal` sidecar (see `docs/BACKUP_PLAN.md` §3.1).
//!
//! Three fixed slots, each owning one file and overwriting only itself.
//! There is deliberately no retention code: storage is bounded at three
//! files with nothing to configure, and each period can never overwrite
//! another.
//!
//! The write goes to a `.partial` file and is renamed onto the slot only
//! after `VACUUM INTO` completes. A backup that fails partway through
//! while overwriting a slot would destroy the previous good copy -- the
//! one needed precisely when backups are failing. Leftover `.partial`
//! files from a crash are swept at startup ([`sweep_partial_backups`]).
//!
//! `VACUUM INTO` runs as one DB-worker job, so it is never inside another
//! job's transaction (the worker serialises jobs) and never overlaps a
//! request's statements. It must still never be called from inside a
//! write transaction, exactly as the Bun comment requires.

/// Bytes of headroom over the expected compacted output before a backup is
/// allowed. The compacted output is what has to fit -- not twice the
/// database: `VACUUM` documents "as much as twice the size of the original
/// database file", but that figure covers copying the vacuumed database back
/// over the original, a step `VACUUM INTO` omits. A 2x threshold would
/// refuse backups that would fit, and a user told their disk is full when it
/// is not stops backing up.
const FREE_SPACE_SLACK_BYTES: u64 = 16 * 1024 * 1024;

mod create;
mod gate;
mod paths;
mod space;

pub(crate) use create::run_backup_with_bookkeeping;
pub use create::{run_backup, run_backup_on};
pub use gate::{
  backup_gate, AdmittedBackupGuard, BackupGate, BackupGuard, BackupShutdownBarrier, InterruptGuard,
  VacuumActivity, INTERRUPT_RETRY,
};
pub use paths::{
  backups_dir_for, list_backups, list_pre_preset_snapshots, partial_path_for, slot_filename,
  slot_path, sweep_partial_backups,
};

#[cfg(test)]
mod tests;
