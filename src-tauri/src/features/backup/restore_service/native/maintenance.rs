use super::super::file_ops::{file_size_and_sha256, RestoreFileOps};
use super::super::gate::restore_gate;
use super::super::ledger::{ControlLedger, LedgerStage};
use super::super::operation::JournalWorkerState;
use super::super::staging::StagedCandidate;
use super::super::verify::{prove_database, prove_database_connection};
use super::backup_io::{
  backup_to_exclusive_new_file, is_full, is_readonly, prove_original, prove_original_connection,
  run_backup, BackupStepOutcome,
};
use super::leased_step;
use super::NativeRestoreOutcome;
use crate::core::db::inspect::{open_for_inspection, InspectOpen};
use crate::core::db::DbWorker;
use crate::core::logging::SharedLogger;
use crate::features::backup::BackupGuard;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

// ---------------------------------------------------------------------------
// The maintenance phase (blocking)
// ---------------------------------------------------------------------------

pub(super) struct MaintenanceInputs {
  pub(super) live: PathBuf,
  pub(super) pre_restore: PathBuf,
  pub(super) staged: PathBuf,
  /// Cleanup owner for the staged file: dropped on the blocking thread after
  /// the maintenance connection closes and the last reader exits (`R10-C1`).
  pub(super) staged_owner: Arc<StagedCandidate>,
  pub(super) operation_id: String,
  pub(super) original: String,
  pub(super) restored: String,
  pub(super) ledger: ControlLedger,
  pub(super) logger: SharedLogger,
  pub(super) ops: Arc<dyn RestoreFileOps>,
  pub(super) retry_budget: Duration,
  pub(super) now: String,
}

#[derive(Debug)]
pub(super) enum MaintenanceOutcome {
  /// The copy committed and the live database verified as `R`.
  Committed { checkpoint_warning: Option<String> },
  /// The maintenance connection could not be opened: nothing changed.
  Refused { detail: String },
  /// The preserved snapshot failed: the original is untouched.
  SnapshotFailed { detail: String },
  /// The snapshot exists but its identity could not be recorded: the original
  /// is untouched and the copy must not begin.
  PreservationUnrecorded { detail: String },
  /// The copy did not commit and the original generation was proven (or not).
  CopyRefused {
    detail: String,
    original_proven: bool,
  },
  /// The copy committed but the live database could not be proven as `R`.
  VerifyFailed { detail: String },
  /// The copy committed but the maintenance connection did not close.
  CloseFailed { detail: String },
}

/// Records a non-terminal stage. A failure is returned: before destructive
/// work the caller stops, after it the caller settles as recovery.
fn note_stage(
  ledger: &ControlLedger,
  operation_id: &str,
  stage: LedgerStage,
  now: &str,
) -> Result<(), String> {
  ledger
    .update_stage(operation_id, stage, None, now)
    .map(|_| ())
    .map_err(|err| err.0)
}

pub(super) fn run_maintenance(inputs: MaintenanceInputs) -> MaintenanceOutcome {
  let MaintenanceInputs {
    live,
    pre_restore,
    staged,
    staged_owner,
    operation_id,
    original,
    restored,
    ledger,
    logger,
    ops,
    retry_budget,
    now,
  } = inputs;
  let _staged_owner = staged_owner;

  let mut maintenance = match ops.open_maintenance(&live) {
    Ok(connection) => connection,
    Err(err) => {
      return MaintenanceOutcome::Refused {
        detail: format!("the restore maintenance connection could not be opened: {err}"),
      };
    }
  };

  let outcome: MaintenanceOutcome = 'phase: {
    // 13. Snapshot the live database to the preserved name through the same
    //     Backup API with verified `synchronous = FULL` and checked `.close()`.
    //     The snapshot only READS the live database and writes a NEW file; it
    //     changes nothing at the live path. The durable phase therefore stays
    //     pre-destructive until the snapshot's exact identity is recorded, so
    //     a failure here leaves an untouched original that startup can settle
    //     instead of demanding a recovery artifact that was never created.
    if let Err(detail) = backup_to_exclusive_new_file(
      maintenance.connection(),
      &pre_restore,
      retry_budget,
      "the preserved snapshot",
    ) {
      break 'phase MaintenanceOutcome::SnapshotFailed { detail };
    }
    // Verify it fully before it is trusted as the preserved identity.
    if let Err(detail) = prove_database(&pre_restore, &[original.as_str()], logger.as_ref()) {
      break 'phase MaintenanceOutcome::SnapshotFailed {
        detail: format!("the preserved snapshot did not verify: {detail}"),
      };
    }
    let (size, sha256) = match file_size_and_sha256(&pre_restore) {
      Ok(identity) => identity,
      Err(err) => {
        break 'phase MaintenanceOutcome::SnapshotFailed {
          detail: format!("the preserved snapshot identity cannot be read: {err}"),
        }
      }
    };
    let preserved_filename = pre_restore
      .file_name()
      .map(|name| name.to_string_lossy().into_owned())
      .unwrap_or_default();
    // This write is the durable point that turns the snapshot into the
    // preserved identity (and the phase into `preserving`): from here a
    // replacement attempt may start, and a later failure requires recovery.
    if let Err(err) =
      ledger.record_preservation(&operation_id, &preserved_filename, &sha256, size, &now)
    {
      break 'phase MaintenanceOutcome::PreservationUnrecorded { detail: err.0 };
    }

    // 14. Restore the immutable staged candidate into the live database.
    if let Err(detail) = note_stage(&ledger, &operation_id, LedgerStage::Restoring, &now) {
      break 'phase MaintenanceOutcome::VerifyFailed { detail };
    }
    let staged_source = match open_for_inspection(&staged) {
      InspectOpen::Ready(insp) => insp,
      InspectOpen::Missing => {
        break 'phase MaintenanceOutcome::CopyRefused {
          detail: "the staged candidate is missing".to_string(),
          original_proven: prove_original_connection(
            maintenance.connection(),
            &original,
            logger.as_ref(),
          ),
        }
      }
      InspectOpen::EmptyFile | InspectOpen::CorruptHeader(_) => {
        break 'phase MaintenanceOutcome::CopyRefused {
          detail: "the staged candidate is not a valid SQLite database".to_string(),
          original_proven: prove_original_connection(
            maintenance.connection(),
            &original,
            logger.as_ref(),
          ),
        }
      }
      InspectOpen::IoOrLockError(err) => {
        break 'phase MaintenanceOutcome::CopyRefused {
          detail: format!("the staged candidate cannot be opened: {err}"),
          original_proven: prove_original_connection(
            maintenance.connection(),
            &original,
            logger.as_ref(),
          ),
        }
      }
    };
    let copy = run_backup(
      staged_source.conn(),
      maintenance.connection_mut(),
      retry_budget,
    );
    match copy {
      Ok(BackupStepOutcome::Done) => {}
      Ok(BackupStepOutcome::BusyExhausted) => {
        break 'phase MaintenanceOutcome::CopyRefused {
          detail: "the restore copy stayed busy within the retry budget; it was rolled back"
            .to_string(),
          original_proven: prove_original_connection(
            maintenance.connection(),
            &original,
            logger.as_ref(),
          ),
        }
      }
      Err(err) if is_full(&err) => {
        break 'phase MaintenanceOutcome::CopyRefused {
          detail: "the disk is full; the restore copy was abandoned and rolled back".to_string(),
          original_proven: prove_original_connection(
            maintenance.connection(),
            &original,
            logger.as_ref(),
          ),
        }
      }
      Err(err) if is_readonly(&err) => {
        break 'phase MaintenanceOutcome::CopyRefused {
          detail: "the database destination is read-only; nothing was written".to_string(),
          original_proven: prove_original_connection(
            maintenance.connection(),
            &original,
            logger.as_ref(),
          ),
        }
      }
      Err(err) => {
        break 'phase MaintenanceOutcome::CopyRefused {
          detail: format!("the restore copy failed: {err}"),
          original_proven: prove_original_connection(
            maintenance.connection(),
            &original,
            logger.as_ref(),
          ),
        }
      }
    }

    // 15. Verify the live database: the restored generation and every other
    //     proof. A quick_check is not enough.
    if let Err(detail) = note_stage(&ledger, &operation_id, LedgerStage::Verifying, &now) {
      break 'phase MaintenanceOutcome::VerifyFailed { detail };
    }
    if let Err(detail) = prove_database_connection(
      maintenance.connection(),
      &[restored.as_str()],
      logger.as_ref(),
    ) {
      break 'phase MaintenanceOutcome::VerifyFailed {
        detail: format!("the restored database did not verify: {detail}"),
      };
    }

    // 17. Checkpoint (non-fatal).
    let checkpoint_warning = match maintenance.checkpoint_truncate() {
      Ok((0, _, _)) => None,
      Ok((busy, log, checkpointed)) => Some(format!(
        "the post-restore checkpoint stayed busy ({busy}; {log} of {checkpointed} pages)"
      )),
      Err(err) => Some(format!("the post-restore checkpoint failed: {err}")),
    };
    MaintenanceOutcome::Committed { checkpoint_warning }
  };

  let final_outcome = match outcome {
    // 18. Close the maintenance connection on EVERY path before `_staged_owner`
    //     drops at function exit.
    MaintenanceOutcome::Committed { checkpoint_warning } => match maintenance.close() {
      Ok(()) => MaintenanceOutcome::Committed { checkpoint_warning },
      Err(err) => MaintenanceOutcome::CloseFailed {
        detail: format!(
          "the restore committed but the maintenance connection did not close: {err}"
        ),
      },
    },
    other => match maintenance.close() {
      Ok(()) => other,
      Err(err) => MaintenanceOutcome::CloseFailed {
        detail: format!(
          "the restore did not commit and the maintenance connection did not close: {err}"
        ),
      },
    },
  };
  final_outcome
}

/// Proves the original database (if not already proven) and reopens `DbWorker`
/// privately/fenced (`OpenExisting`, zero application submits). Both blocking
/// operations run inside `leased_step` so the backup lease and blocking guard
/// cannot drop early on async abort (`H-A1`). Returns an outcome only: the
/// worker stays `FencedOpen` until `settle_native_outcome` persists the
/// terminal `Failed` row and then calls `enable_serving()`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn prepare_failed_reopen(
  detail: String,
  already_proven: bool,
  worker: &Arc<DbWorker>,
  mut lease: Option<BackupGuard>,
  live: &Path,
  original: &str,
  logger: &SharedLogger,
  deadline: Duration,
) -> NativeRestoreOutcome {
  let proven = if already_proven {
    true
  } else {
    let live = live.to_path_buf();
    let original = original.to_string();
    let logger = Arc::clone(logger);
    if lease.is_some() {
      leased_step(&mut lease, move || {
        prove_original(&live, &original, logger.as_ref())
      })
      .await
      .unwrap_or(false)
    } else {
      let _blocking = restore_gate().begin_blocking();
      tokio::task::spawn_blocking(move || {
        let _blocking = _blocking;
        prove_original(&live, &original, logger.as_ref())
      })
      .await
      .unwrap_or(false)
    }
  };
  if !proven {
    return NativeRestoreOutcome::NeedsRecovery {
      detail: format!(
        "{detail} The original database could not be proven intact; the recovery copies were preserved. Restart RTWiki to recover."
      ),
      lease,
    };
  }
  // Move both blocking guard and backup lease directly into `DbWorker`'s
  // single blocking reopen closure (`M1`, no nested `Handle::block_on`).
  let blocking = restore_gate().begin_blocking();
  let held = lease.take();
  let (reopen_result, returned) = worker
    .reopen_fenced_holding(deadline, (blocking, held))
    .await;
  if let Some((_blocking, held)) = returned {
    lease = held;
  }
  if let Err(reopen_err) = reopen_result {
    return NativeRestoreOutcome::NeedsRecovery {
      detail: format!(
        "{detail} Reopening the database worker failed ({reopen_err}); RTWiki keeps the database closed; restart it to recover."
      ),
      lease,
    };
  }
  NativeRestoreOutcome::Failed {
    detail,
    reopen_error: None,
    worker_state: JournalWorkerState::Reopened,
    lease,
  }
}

/// Maps the maintenance phase to an outcome only. No terminal ledger write
/// and no worker promotion happen here; `settle_native_outcome` is the single
/// place that writes the terminal record before enabling serving (`G4`).
#[allow(clippy::too_many_arguments)]
pub(super) async fn resolve_maintenance_outcome(
  phase: MaintenanceOutcome,
  worker: &Arc<DbWorker>,
  lease: Option<BackupGuard>,
  live: &Path,
  preserved: &Path,
  original: &str,
  restored: &str,
  logger: &SharedLogger,
  deadline: Duration,
) -> NativeRestoreOutcome {
  match phase {
    MaintenanceOutcome::Committed { checkpoint_warning } => NativeRestoreOutcome::Restored {
      preserved: preserved.to_path_buf(),
      generation: restored.to_string(),
      checkpoint_warning,
      lease,
    },
    MaintenanceOutcome::Refused { detail }
    | MaintenanceOutcome::SnapshotFailed { detail }
    | MaintenanceOutcome::PreservationUnrecorded { detail } => {
      prepare_failed_reopen(
        detail, false, worker, lease, live, original, logger, deadline,
      )
      .await
    }
    MaintenanceOutcome::CopyRefused {
      detail,
      original_proven,
    } => {
      if original_proven {
        prepare_failed_reopen(
          detail, true, worker, lease, live, original, logger, deadline,
        )
        .await
      } else {
        NativeRestoreOutcome::NeedsRecovery {
          detail: format!(
            "{detail} The original database could not be proven intact; the recovery copies were preserved. Restart RTWiki to recover."
          ),
          lease,
        }
      }
    }
    MaintenanceOutcome::VerifyFailed { detail } | MaintenanceOutcome::CloseFailed { detail } => {
      NativeRestoreOutcome::NeedsRecovery {
        detail: format!("{detail} RTWiki keeps the database closed; restart it to recover."),
        lease,
      }
    }
  }
}
