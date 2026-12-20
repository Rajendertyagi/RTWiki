//! Backup slice (Phase 8, plan §2.2 `features/backup/`): the Rust
//! counterpart of `src/server/backup/` plus `src/server/routes/backup.ts`.
//!
//! | Module | Port of |
//! |---|---|
//! | [`models`] | shared backup types (`BackupSlot`, `BackupFailure`, `BackupOutcome`, `BackupValidationReason`, `ValidationOutcome`) |
//! | [`backup_service`] | `backup-service.ts` — three fixed slots, `VACUUM INTO` to `.partial` then rename, startup sweep, mid-migration refusal, listing |
//! | [`validation`] | `validation.ts` — read-only candidate validation, integrity/FK/schema checks, the attachment-bytes count |
//! | [`schedule`] | `schedule.ts` — due-slot arithmetic and the timer-driven schedule with the overlap guard |
//! | [`restore_service`] | `restore-service.ts` — candidate resolution/inspection and the restore swap with rollback |
//! | [`routes`] | `routes/backup.ts` — all five routes, including `POST /restore` |
//!
//! # Startup and lifecycle wiring
//!
//! The order is implemented once in
//! [`shell::lifecycle::Lifecycle::start`](crate::shell::lifecycle::Lifecycle::start)
//! (Phase 8 Round B), reproducing `bootstrap.ts`:
//!
//! 1. After migrations and the integrity check, sweep leftover `.partial`
//!    backups ([`backup_service::sweep_partial_backups`],
//!    `bootstrap.ts:470-475`): a crashed `VACUUM INTO` leaves a corrupt
//!    `.partial` where a backup belongs.
//! 2. Run the recovery prune and the trashed-attachment purge in one
//!    guarded step, prune first (`bootstrap.ts:477-504`):
//!    `pages::service::prune_recovery_data` then
//!    `attachments::service::purge_expired_trashed_attachments`. The purge's
//!    condition (c) sees only retained revisions.
//! 3. Run the unreferenced-attachment reclaim (`bootstrap.ts:506-540`) with
//!    `DEFAULT_UNREFERENCED_MIN_AGE_MS`. Steps 2 and 3 report rather than
//!    abort startup.
//! 4. Start the backup schedule ([`schedule::start_backup_schedule`],
//!    `bootstrap.ts:545-554`); the lifecycle stops it first thing at
//!    shutdown (`bootstrap.ts:556-560`).
//!
//! The Tauri startup call that runs this in the real app is Phase 9; the
//! service itself is headless and tested in `tests/lifecycle.rs`.
//!
//! # Restore
//!
//! [`restore_service`] ports `restore-service.ts` in full: the candidate is
//! validated in its own read-only connection before anything moves, the
//! worker is closed before the swap, the database and its `-wal`/`-shm`
//! sidecars are moved aside under `rtwiki.pre-restore-<stamp>` names, the
//! backup is copied (never consumed), and a failed copy rolls the previous
//! files back and reopens the database. On success the database stays
//! closed and `POST /api/backup/restore` cancels the shutdown signal, as
//! Bun's route asks its coordinator to shut down.

pub mod backup_service;
pub mod models;
pub mod restore_service;
pub mod routes;
pub mod schedule;
pub mod validation;

pub use backup_service::{
  backup_gate, backups_dir_for, create_backup, list_backups, list_pre_preset_snapshots,
  partial_path_for, slot_filename, slot_path, sweep_partial_backups, BackupGate, BackupGuard,
  VacuumActivity,
};
pub use models::{
  BackupCandidate, BackupFailure, BackupOutcome, BackupSlot, BackupSlotFile, BackupSnapshotFile,
  BackupValidationReason, InspectOutcome, ValidationOutcome, BACKUP_FILENAME_PREFIX,
  BACKUP_PARTIAL_SUFFIX,
};
pub use restore_service::{
  ambiguous_restore_message, assess_restore_leftovers, begin_restore_operation, durable_copy,
  finish_restore_operation, inspect_backup, interrupted_restore_message, join_restore_supervisor,
  journal_restore_status, live_restore_status, perform_restore, perform_restore_with,
  pre_restore_path, pre_restore_stamp, read_restore_journal, register_restore_supervisor,
  remove_restore_journal, resolve_backup_candidate, restore_gate, restore_journal_path,
  restore_operations_path, restore_previous_database, retry_restore_recovery, spawn_restore,
  spawn_restore_for_operation, spawn_restore_with, write_restore_journal, BeginRestoreError,
  JournalWorkerState, RealRestoreFileOps, RecoveryRetryOutcome, RestoreAdmission, RestoreFailure,
  RestoreFileOps, RestoreGate, RestoreJournal, RestoreJournalRead, RestoreLeftover,
  RestoreOperation, RestoreOperationStatus, RestoreOutcome, RestoreRefused, RestoreSettlement,
  RestoreStage, RestoreStillRunning, ShutdownBarrier, RESTORE_JOURNAL_FILENAME,
  RESTORE_JOURNAL_SCHEMA_VERSION, RESTORE_PARTIAL_FILENAME, RESTORE_STAGING_FILENAME,
};
pub use routes::{backup_router, restore_preflight};
pub use schedule::{
  due_slots, due_slots_from_settings, start_backup_schedule, BackupSchedule, BackupScheduleOptions,
};
pub use validation::{
  count_attachments_awaiting_bytes, quick_check_file, validate_backup_file,
  validate_backup_file_with_required,
};
