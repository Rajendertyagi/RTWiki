mod io;
#[cfg(test)]
mod stage_hooks;
#[cfg(test)]
mod tests;

pub(super) use io::rename_with_retry;

use super::super::models::{BackupFailure, BackupOutcome, BackupSlot};
use super::super::validation::quick_check_file;
use super::gate::{backup_gate, BackupGate, BackupGuard};
use super::paths::{backups_dir_for, ensure_backups_dir, partial_path_for, slot_path};
use super::space::{
  error_code, error_detail, has_room_for, is_disk_full, remove_if_present, BackupDbFigures,
};
use crate::core::db::DbWorker;
use crate::core::error::{CoreError, Result};
use crate::core::logging::SharedLogger;
use io::{
  blocking_task_error, cleanup_partial_file, log_backup_failure, log_unavailable_refusal,
  quick_check_failure, rename_failure, vacuum_into_slot, QUICK_CHECK_FAILED_DETAIL,
  SLOT_RENAME_ATTEMPTS, SLOT_RENAME_RETRY_DELAY,
};
use serde_json::json;
#[cfg(test)]
use stage_hooks::{maybe_pause_at_stage, BackupStageHook};
use std::convert::Infallible;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Shared admitted-owner entry point for manual backups and tests (`R10-C1`,
/// `R8-5`): admits an independent spawned backup owner on [`backup_gate`] and
/// returns its outcome over a `oneshot` channel. Caller cancellation drops only
/// the receiver; the spawned owner still finishes and releases its lease and
/// admitted-owner guard cleanly.
pub async fn run_backup(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  slot: BackupSlot,
  logger: SharedLogger,
) -> Result<BackupOutcome> {
  run_backup_on(backup_gate().clone(), worker, data_dir, slot, logger).await
}

/// Isolated-gate variant of [`run_backup`] for tests using [`BackupGate::new`].
pub async fn run_backup_on(
  gate: BackupGate,
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  slot: BackupSlot,
  logger: SharedLogger,
) -> Result<BackupOutcome> {
  match run_backup_with_bookkeeping::<Infallible, _, _>(
    gate,
    worker,
    data_dir,
    slot,
    logger,
    None,
    |_, _| async { Ok(()) },
  )
  .await
  {
    Ok(Ok(outcome)) => Ok(outcome),
    Ok(Err(infallible)) => match infallible {},
    Err(err) => Err(err),
  }
}

/// Shared admitted-owner entry point with optional cooperative cancellation
/// (for queued scheduled runs) and typed post-lease bookkeeping
/// (`record_backup_run` for scheduled backups). The `AdmittedBackupGuard` is
/// created **before** `tokio::spawn` and moved into the independent task, so
/// even an unpolled or panicked task decrements the owner count, and scheduled
/// bookkeeping runs under that guard **after** the blocking body drops the file
/// lease (`F15`, `R8-5`, `R8-7`, `R10-C1`).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_backup_with_bookkeeping<E, F, Fut>(
  gate: BackupGate,
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  slot: BackupSlot,
  logger: SharedLogger,
  cancel: Option<CancellationToken>,
  on_success: F,
) -> Result<std::result::Result<BackupOutcome, E>>
where
  E: Send + 'static,
  F: FnOnce(Arc<DbWorker>, BackupSlot) -> Fut + Send + 'static,
  Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
{
  if data_dir.as_os_str().is_empty() {
    return Ok(Ok(BackupOutcome::Err {
      reason: BackupFailure::Unavailable,
      detail: None,
    }));
  }
  if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
    return Ok(Ok(log_unavailable_refusal(logger.as_ref(), slot, true)));
  }
  let Some(admitted) = gate.try_admit_owner() else {
    return Ok(Ok(log_unavailable_refusal(
      logger.as_ref(),
      slot,
      gate.is_closed(),
    )));
  };
  let (tx, rx) = tokio::sync::oneshot::channel();
  tokio::spawn(async move {
    // Acquire the exclusive backup lease ONCE inside the independent owner,
    // waking immediately if shutdown closes admission, a restore starts, or
    // the schedule stops while queued.
    let Some(lease) = gate.acquire_if_open(cancel.as_ref()).await else {
      let outcome = log_unavailable_refusal(
        logger.as_ref(),
        slot,
        gate.is_closed() || cancel.as_ref().is_some_and(CancellationToken::is_cancelled),
      );
      // Release owner count BEFORE publishing completion so a caller receiving
      // the result immediately observes `admitted_owners() == 0` (`F3`).
      drop(admitted);
      let _ = tx.send(Ok(Ok(outcome)));
      return;
    };
    let outcome = create_backup(
      Arc::clone(&worker),
      data_dir,
      slot,
      Arc::clone(&logger),
      gate,
      lease,
    )
    .await;
    // Run post-lease bookkeeping (e.g. `record_backup_run`) after the blocking
    // body has dropped the file lease, still covered by `admitted` so
    // shutdown's `wait_owners_idle` drains it before closing `DbWorker`.
    let result = match outcome {
      Ok(ok @ BackupOutcome::Ok { .. }) => match on_success(worker, slot).await {
        Ok(()) => Ok(Ok(ok)),
        Err(bookkeeping_err) => Ok(Err(bookkeeping_err)),
      },
      Ok(other) => Ok(Ok(other)),
      Err(err) => Err(err),
    };
    // Release owner count AFTER all work/bookkeeping finishes and BEFORE
    // publishing completion (`F3`).
    drop(admitted);
    let _ = tx.send(result);
  });
  rx.await.unwrap_or_else(|_| {
    Err(CoreError::Io(std::io::Error::other(
      "backup owner task ended unexpectedly",
    )))
  })
}

/// Takes one slot's backup (`createBackup`, `backup-service.ts:211-306`) using
/// an already-acquired exclusive [`BackupGuard`].
///
/// **The lease is taken once, by the caller** (the spawned backup owner in
/// production): `create_backup` never acquires `BackupGate` itself, and moves
/// `lease` into **one** `spawn_blocking` body so all filesystem/SQLite work
/// and synchronous `.partial` cleanup finish before the lease drops (`R10-C1`).
async fn create_backup(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  slot: BackupSlot,
  logger: SharedLogger,
  gate: BackupGate,
  lease: BackupGuard,
) -> Result<BackupOutcome> {
  if data_dir.as_os_str().is_empty() {
    return Ok(BackupOutcome::Err {
      reason: BackupFailure::Unavailable,
      detail: None,
    });
  }
  if gate.is_closed_or_restore_in_progress() {
    return Ok(log_unavailable_refusal(
      logger.as_ref(),
      slot,
      gate.is_closed(),
    ));
  }

  // Only `BackupDbFigures::read` runs async before the single blocking body.
  let figures = worker
    .submit(|conn| Ok(BackupDbFigures::read(conn)))
    .await?;

  if figures.awaiting_attachment_bytes > 0 {
    logger.warn(
      "Backup refused: attachment migration incomplete",
      &[
        ("event", json!("backup_refused")),
        ("slot", json!(slot.as_str())),
        ("reason", json!("mid-migration-attachments")),
      ],
    );
    return Ok(BackupOutcome::Err {
      reason: BackupFailure::MidMigrationAttachments,
      detail: None,
    });
  }
  if gate.is_closed_or_restore_in_progress() {
    return Ok(log_unavailable_refusal(
      logger.as_ref(),
      slot,
      gate.is_closed(),
    ));
  }

  let db_path = worker.database_path().ok_or(CoreError::WorkerShutdown)?;
  let expected = figures.expected_output_bytes();

  // Single blocking body owns `lease` end-to-end and drops it LAST, after all
  // file work, validation, rename, and synchronous partial cleanup finish
  // (`R10-C1`): cancelling the async caller cannot release the lease early.
  tokio::task::spawn_blocking(move || {
    let _lease = lease;
    if let Err(err) = ensure_backups_dir(&data_dir) {
      return Ok(BackupOutcome::Err {
        reason: BackupFailure::Unavailable,
        detail: Some(err.to_string()),
      });
    }
    let dir = backups_dir_for(&data_dir);
    if !has_room_for(expected, &dir) {
      logger.error(
        "Backup refused: not enough free space",
        &[
          ("event", json!("backup_refused")),
          ("slot", json!(slot.as_str())),
          ("reason", json!("insufficient-disk-space")),
        ],
      );
      return Ok(BackupOutcome::Err {
        reason: BackupFailure::InsufficientDiskSpace,
        detail: None,
      });
    }

    let partial = partial_path_for(&data_dir, slot);
    let target = slot_path(&data_dir, slot);
    remove_if_present(&partial).map_err(CoreError::Io)?;

    if gate.is_closed_or_restore_in_progress() {
      return Ok(log_unavailable_refusal(
        logger.as_ref(),
        slot,
        gate.is_closed(),
      ));
    }

    if let Err(err) = vacuum_into_slot(&gate, &db_path, &partial).map_err(CoreError::Database) {
      cleanup_partial_file(&partial);
      let detail = error_detail(&err);
      log_backup_failure(logger.as_ref(), slot, &detail, error_code(&err));
      let reason = if is_disk_full(&err) {
        BackupFailure::InsufficientDiskSpace
      } else {
        BackupFailure::WriteFailed
      };
      return Ok(BackupOutcome::Err {
        reason,
        detail: Some(detail),
      });
    }

    #[cfg(test)]
    maybe_pause_at_stage(BackupStageHook::QuickCheck, &partial);
    let checked = quick_check_file(&partial);
    if let Some((log_detail, code)) = quick_check_failure(checked) {
      cleanup_partial_file(&partial);
      log_backup_failure(logger.as_ref(), slot, &log_detail, code);
      return Ok(BackupOutcome::Err {
        reason: BackupFailure::WriteFailed,
        detail: Some(QUICK_CHECK_FAILED_DETAIL.to_string()),
      });
    }

    #[cfg(test)]
    maybe_pause_at_stage(BackupStageHook::Rename, &partial);
    if let Err(err) = rename_with_retry(
      &partial,
      &target,
      SLOT_RENAME_ATTEMPTS,
      SLOT_RENAME_RETRY_DELAY,
    ) {
      cleanup_partial_file(&partial);
      return Ok(rename_failure(logger.as_ref(), slot, err));
    }

    let byte_size = std::fs::metadata(&target)
      .map(|metadata| metadata.len())
      .unwrap_or(0);
    logger.info(
      "Backup written",
      &[
        ("event", json!("backup_written")),
        ("slot", json!(slot.as_str())),
        ("byteSize", json!(byte_size)),
      ],
    );
    Ok(BackupOutcome::Ok {
      slot,
      path: target,
      byte_size,
    })
  })
  .await
  .map_err(|join| blocking_task_error("execution", join))?
}
