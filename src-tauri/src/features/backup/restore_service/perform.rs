use super::super::backup_gate;
use super::super::models::{BackupCandidate, InspectOutcome, ValidationOutcome};
use super::candidate::inspect_backup;
use super::file_ops::{RealRestoreFileOps, RestoreFileOps};
use super::gate::restore_gate;
use super::types::{
  default_restore_deadline, pre_restore_path, with_suffix, RestoreFailure, RestoreOutcome,
};
use super::PRE_RESTORE_SIDECARS;
use crate::core::config::DATABASE_FILENAME;
use crate::core::db::DbWorker;
use crate::core::logging::SharedLogger;
use crate::core::remaining_until;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

// ---------------------------------------------------------------------------
// The swap
// ---------------------------------------------------------------------------
/// Performs the swap with the real filesystem ([`perform_restore_with`]
/// plus [`RealRestoreFileOps`]).
///
/// Internal application API: `rtwiki_lib` exists so in-process integration
/// tests can drive the backend; this is not a stable library contract and its
/// signature may change with the application.
pub async fn perform_restore(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  now: chrono::DateTime<chrono::Utc>,
) -> RestoreOutcome {
  perform_restore_with(
    worker,
    data_dir,
    filename,
    logger,
    now,
    Arc::new(RealRestoreFileOps),
    default_restore_deadline(),
  )
  .await
}

/// Runs the whole restore on an independent task and hands its outcome back
/// through a oneshot ([`spawn_restore_with`] with the real filesystem and the
/// default deadline).
///
/// Dropping the returned receiver -- the HTTP caller disconnecting, or its
/// future being aborted -- does **not** cancel the restore: the task owns
/// everything it needs. When the restore succeeds the task cancels
/// `shutdown_signal` itself, even if nobody is left to receive the outcome.
pub fn spawn_restore(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  shutdown_signal: CancellationToken,
  now: chrono::DateTime<chrono::Utc>,
) -> oneshot::Receiver<RestoreOutcome> {
  spawn_restore_with(
    worker,
    data_dir,
    filename,
    logger,
    shutdown_signal,
    now,
    Arc::new(RealRestoreFileOps),
    default_restore_deadline(),
  )
}

/// [`perform_restore_with`] detached onto its own task, returning the
/// receiver for its outcome.
///
/// The task is the restore's owner: a caller that goes away mid-restore
/// leaves it running to completion. On success it sends the outcome first
/// (ignoring the send error when the receiver is gone) and then cancels
/// `shutdown_signal` unconditionally, so a disconnected or aborted caller
/// never leaves the process running on a database that was replaced
/// underneath it. The cancellation is not conditional on the send: a
/// connected client still gets the 202, and a gone one still gets the
/// shutdown.
#[allow(clippy::too_many_arguments)]
pub fn spawn_restore_with(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  shutdown_signal: CancellationToken,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
) -> oneshot::Receiver<RestoreOutcome> {
  let (sender, receiver) = oneshot::channel();
  tokio::spawn(async move {
    let outcome =
      perform_restore_with(worker, data_dir, filename, logger, now, ops, deadline).await;
    let succeeded = outcome.is_ok();
    // The receiver is dropped when the client disconnects or the caller
    // future is aborted; that is expected, not an error to report.
    let _ = sender.send(outcome);
    if succeeded {
      shutdown_signal.cancel();
    }
  });
  receiver
}

/// Validates the candidate without blocking a Tokio worker: on a multi-GB
/// backup `integrity_check`/`foreign_key_check` run for minutes, and the
/// inspect route does the same through its own `spawn_blocking`.
async fn inspect_backup_blocking(
  data_dir: std::path::PathBuf,
  filename: String,
  logger: SharedLogger,
) -> std::result::Result<InspectOutcome, tokio::task::JoinError> {
  tokio::task::spawn_blocking(move || inspect_backup(&data_dir, &filename, logger.as_ref())).await
}

/// Performs the swap (`performRestore`, `restore-service.ts:135-282`).
///
/// Assumes nothing: the candidate is validated first, and on refusal no
/// file has been touched and the database is still open. On success the
/// database is left closed (the caller requests shutdown); on failure it is
/// reopened when the rollback succeeded, and left closed when it did not.
///
/// Every input is owned, so the whole lifecycle can run on a detached task
/// ([`spawn_restore_with`]) that outlives its caller.
///
/// Internal application API: public only so integration tests can inject
/// [`RestoreFileOps`] and a deadline; it is not a stable library contract.
#[allow(clippy::too_many_arguments)]
pub async fn perform_restore_with(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
) -> RestoreOutcome {
  // Serialised like Bun's event loop serialises two restore requests.
  let _gate = restore_gate().acquire().await;

  let candidate: BackupCandidate =
    match inspect_backup_blocking(data_dir.clone(), filename, logger.clone()).await {
      Ok(InspectOutcome::Validation(ValidationOutcome::Ok(candidate))) => candidate,
      Ok(InspectOutcome::Validation(outcome @ ValidationOutcome::Err(_))) => {
        return RestoreOutcome::Err(RestoreFailure::Invalid(outcome));
      }
      Ok(InspectOutcome::Unavailable) => return RestoreOutcome::Err(RestoreFailure::Unavailable),
      Ok(InspectOutcome::PathOutsideBackups(filename)) => {
        return RestoreOutcome::Err(RestoreFailure::PathOutsideBackups(filename));
      }
      Err(join) => {
        return RestoreOutcome::Err(RestoreFailure::SwapFailed {
          detail: format!("backup validation task failed: {join}"),
          reopen_error: None,
        });
      }
    };
  let source = candidate.path;
  let live = data_dir.join(DATABASE_FILENAME);
  let pre_restore = pre_restore_path(&data_dir, now);

  // A running backup's read-only connection keeps a read transaction open:
  // on Windows it holds the database file (the renames below would fail with
  // a sharing violation) and it keeps the WAL from being truncated (the
  // close's checkpoint would report busy). Interrupt the VACUUM, wait for it
  // to let go, and keep the gate for the whole close-and-swap so no backup
  // can start in between. A backup that will not stop within the deadline
  // means the database is not touched at all.
  //
  // One budget for these three stages: the gate, the vacuum-idle wait and
  // the close each get what is left, so the swap is bounded by `deadline`
  // rather than by three times it. Validation above is deliberately outside
  // it: checking a multi-GB candidate can take minutes and must not leave
  // the close with nothing.
  let end = Instant::now() + deadline;
  let Some(_backup) = backup_gate()
    .lock_after_interrupt(remaining_until(end))
    .await
  else {
    return RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail: "a backup is still running; the database was not moved".to_string(),
      reopen_error: None,
    });
  };
  if !backup_gate().wait_vacuum_idle(remaining_until(end)).await {
    return RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail:
        "a backup's database read did not stop within the deadline; the database was not moved"
          .to_string(),
      reopen_error: None,
    });
  }

  // The connection is closed *before* anything is moved, not after. If it
  // cannot close within the deadline the files may still be held open, so
  // the swap is refused without touching anything -- moving them then would
  // race the worker still writing.
  let close = worker.close(remaining_until(end)).await;
  if !close.closed {
    return RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail: close
        .full_save
        .detail
        .unwrap_or_else(|| "database worker did not close".to_string()),
      reopen_error: None,
    });
  }

  // From here until the function returns the database file is being moved,
  // copied or reopened: the shell's synchronous settings reads/writes fail
  // fast instead of opening it (see `gate`'s module docs).
  let _swap = restore_gate().begin_swap();

  // 1. Move the current database aside, with its WAL sidecars. Nothing is
  //    deleted at any point in this function.
  let moved: std::io::Result<()> = (|| {
    for suffix in PRE_RESTORE_SIDECARS {
      let from = with_suffix(&live, suffix);
      if !ops.exists(&from) {
        continue;
      }
      ops.rename(&from, &with_suffix(&pre_restore, suffix))?;
    }
    Ok(())
  })();

  // 2. Put the backup in place. Copied rather than moved: moving would
  //    consume the slot, leaving no daily after a daily restore and making a
  //    second attempt impossible. The production copy is a blocking
  //    filesystem operation, so it runs off the Tokio workers.
  let swap = match moved {
    Ok(()) => copy_candidate(Arc::clone(&ops), source, live.clone()).await,
    Err(error) => Err(error),
  };

  let Err(error) = swap else {
    logger.info(
      "Database replaced from backup",
      &[
        ("event", json!("restore_written")),
        // Bun's code passes the full pre-restore path although its comment
        // says filename; the filename is logged here so the data directory
        // (which carries the user's name) never reaches a log file
        // (SECURITY.md §10). The 202 response still carries the full path.
        (
          "preRestore",
          json!(pre_restore
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()),
        ),
      ],
    );
    return RestoreOutcome::Ok {
      pre_restore_path: pre_restore,
    };
  };

  let detail = error.to_string();

  // A partial swap is the one state this cannot leave behind, so the
  // previous wiki is put back and the half-written `live` is removed.
  //
  // The condition is "the pre-restore copy exists", not "live is missing":
  // a failed copy very often leaves a truncated destination behind (a full
  // disk does exactly that), and whether `live` exists says nothing about
  // whether it is valid.
  let mut rollback_failed = false;
  let mut rollback_error_detail: Option<String> = None;
  if ops.exists(&pre_restore) {
    let rollback: std::io::Result<()> = (|| {
      // The partial `live` goes first. On Windows a rename over an existing
      // file succeeds, so moving the pre-restore main file into place would
      // otherwise work -- but only after `live` is gone, and leaving a
      // truncated file in either name is not a rollback.
      ops.remove_file(&live)?;
      for suffix in PRE_RESTORE_SIDECARS {
        let preserved = with_suffix(&pre_restore, suffix);
        if ops.exists(&preserved) {
          ops.rename(&preserved, &with_suffix(&live, suffix))?;
        }
      }
      Ok(())
    })();
    match rollback {
      Ok(()) => logger.error(
        "Restore rolled back after a failed replacement",
        &[("event", json!("restore_rollback"))],
      ),
      Err(rollback_error) => {
        rollback_failed = true;
        rollback_error_detail = Some(rollback_error.to_string());
        logger.error(
          "Restore rollback failed; the previous database is at the pre-restore path",
          &[
            ("event", json!("restore_rollback_failed")),
            (
              "detail",
              json!(rollback_error_detail.clone().unwrap_or_default()),
            ),
          ],
        );
      }
    }
  }

  // Reopen is gated on rollback success. If the rollback itself failed --
  // after `live` may already have been removed -- reopening would create a
  // NEW EMPTY database at `live` and the server would continue on it while
  // the previous wiki sits at the pre-restore path. Leave the connection
  // closed instead and say so in the detail.
  let mut reopen_error: Option<String> = None;
  let effective_detail = if rollback_failed {
    let rollback_detail = rollback_error_detail.unwrap_or_else(|| "unknown error".to_string());
    format!(
      "{detail} Rollback failed ({rollback_detail}); previous database preserved at pre-restore path: {}. Database left closed; restart RTWiki after manual recovery.",
      pre_restore.display()
    )
  } else {
    match worker.reopen(deadline).await {
      Ok(()) => detail,
      Err(reopen_err) => {
        let message = reopen_err.to_string();
        logger.error(
          "Restore failed and the database could not be reopened; the previous database may be at the pre-restore path",
          &[
            ("event", json!("restore_reopen_failed")),
            ("detail", json!(message)),
          ],
        );
        reopen_error = Some(message);
        detail
      }
    }
  };

  // The backup is NOT touched. Deleting it here would be the worst possible
  // outcome: the user asked to restore from it, the restore failed, and the
  // one intact copy of their data would be gone with nothing to retry from.
  RestoreOutcome::Err(RestoreFailure::SwapFailed {
    detail: effective_detail,
    reopen_error,
  })
}

/// Runs the candidate copy on a blocking thread when the operations are a
/// real filesystem copy, and inline for the recorded test doubles.
///
/// The blocking branch calls the trait object's own [`RestoreFileOps::copy`],
/// not a hard-coded implementation: an operation that reports itself blocking
/// is the one that runs.
async fn copy_candidate(
  ops: Arc<dyn RestoreFileOps>,
  source: PathBuf,
  destination: PathBuf,
) -> std::io::Result<()> {
  if !ops.copy_is_blocking() {
    return ops.copy(&source, &destination).map(|_| ());
  }
  tokio::task::spawn_blocking(move || ops.copy(&source, &destination).map(|_| ()))
    .await
    .map_err(|err| std::io::Error::other(format!("restore copy task failed: {err}")))?
}
