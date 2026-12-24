use super::super::backup_gate;
use super::super::models::{BackupCandidate, BackupValidationReason, ValidationOutcome};
use super::super::validation::{quick_check_file, validate_backup_file};
use super::candidate::resolve_backup_candidate;
use super::file_ops::{RealRestoreFileOps, RestoreFileOps};
use super::gate::{restore_gate, RestoreGuard};
use super::operation::{JournalWorkerState, RestoreOperation, RestoreSettlement, RestoreStage};
use super::staging::{stage_backup, StageFailure, StagedCandidate};
use super::types::{
  default_restore_deadline, pre_restore_path, with_suffix, RestoreFailure, RestoreOutcome,
};
use super::verify::{prove_database, recorded_generations};
use super::PRE_RESTORE_SIDECARS;
use crate::core::config::{DATABASE_FILENAME, PRE_RESTORE_FILENAME_PREFIX};
use crate::core::db::DbWorker;
use crate::core::logging::SharedLogger;
use crate::core::remaining_until;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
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

/// Runs the whole restore on an independent supervised task
/// ([`spawn_restore_with`] with the real filesystem and the default deadline)
/// and returns the operation handle the route waits on.
///
/// Dropping the handle -- the HTTP caller disconnecting, or its future being
/// aborted -- does **not** cancel the restore: the supervisor task owns
/// everything it needs. When the restore succeeds (or needs recovery) the
/// supervisor cancels `shutdown_signal` itself, even if nobody is left to
/// receive the outcome.
pub fn spawn_restore(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  shutdown_signal: CancellationToken,
  now: chrono::DateTime<chrono::Utc>,
) -> Arc<RestoreOperation> {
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

/// [`perform_restore_with`] detached onto a supervised task, returning the
/// observable operation handle.
///
/// The supervisor owns the restore's admission permit: it is released only
/// after the terminal outcome is recorded and any rollback or fail-closed
/// recovery has finished, so a shutdown's admission barrier (HTTP, Tauri quit
/// or restore-triggered) waits for settlement before it closes the database.
/// On success **or** recovery the supervisor cancels `shutdown_signal`
/// unconditionally, so a disconnected or aborted caller never leaves the
/// process running on a database that was replaced underneath it.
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
) -> Arc<RestoreOperation> {
  let operation = RestoreOperation::new(data_dir.clone());
  spawn_restore_for_operation(
    worker,
    data_dir,
    filename,
    logger,
    shutdown_signal,
    now,
    ops,
    deadline,
    Arc::clone(&operation),
  );
  operation
}

/// Starts the supervisor for an operation the caller already created (and,
/// for the route, already registered and journaled).
#[allow(clippy::too_many_arguments)]
pub fn spawn_restore_for_operation(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  shutdown_signal: CancellationToken,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
  operation: Arc<RestoreOperation>,
) {
  let supervised = Arc::clone(&operation);
  // The legacy path's supervisor task still runs, but the restore task's
  // handle is no longer retained on the operation: the one handle slot lives
  // on the `RestoreGate` for the native route (`P2-T6`). Nothing joins this
  // handle any more; dropping the runtime unwinds nothing it owns, because
  // settlement is recorded before the task ends.
  tokio::spawn(async move {
    supervise_restore(
      worker,
      data_dir,
      filename,
      logger,
      now,
      ops,
      deadline,
      supervised,
      Some(shutdown_signal),
    )
    .await;
  });
}

/// Performs the swap (`performRestore`, `restore-service.ts:135-282`) through
/// the supervisor.
///
/// Assumes nothing: the backup lease is taken first, the candidate is staged
/// and validated, and on refusal no file has been touched and the database is
/// still open. On success the database is left closed (the caller requests
/// shutdown); on failure it is reopened when the rollback succeeded, and left
/// closed when it did not.
///
/// Every input is owned, so the whole operation can run on a detached task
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
  let operation = RestoreOperation::new(data_dir.clone());
  match supervise_restore(
    worker, data_dir, filename, logger, now, ops, deadline, operation, None,
  )
  .await
  {
    RestoreSettlement::Finished(outcome) => outcome,
    RestoreSettlement::NeedsRecovery { detail } => {
      RestoreOutcome::Err(RestoreFailure::SwapFailed {
        detail,
        reopen_error: None,
      })
    }
  }
}

/// Supervises one restore: owns the admission permit, spawns the restore body,
/// keeps its `JoinHandle`, classifies an abnormal end and records the terminal
/// settlement before releasing the permit.
///
/// The permit is the settlement barrier: `restore_gate().begin_shutdown` (every
/// shutdown path) waits for it, and it is dropped only after the outcome is in
/// [`RestoreOperation`] and any recovery has finished.
#[allow(clippy::too_many_arguments)]
async fn supervise_restore(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
  operation: Arc<RestoreOperation>,
  shutdown_signal: Option<CancellationToken>,
) -> RestoreSettlement {
  // Serialised like Bun's event loop serialises two restore requests, and
  // refused outright once a shutdown has closed admission. The supervisor --
  // not the restore task -- holds this for the whole settlement.
  let permit: RestoreGuard<'static> = match restore_gate().acquire().await {
    Ok(permit) => permit,
    Err(_refused) => {
      let settlement =
        RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::AdmissionClosed));
      operation.settle(settlement.clone());
      return settlement;
    }
  };

  let recovery_worker = Arc::clone(&worker);
  let recovery_dir = data_dir.clone();
  let recovery_logger = logger.clone();
  let settlement_logger = logger.clone();
  let task_operation = Arc::clone(&operation);
  let task = tokio::spawn(async move {
    run_restore(
      worker,
      data_dir,
      filename,
      logger,
      now,
      ops,
      deadline,
      task_operation,
    )
    .await
  });

  // Classify and recover on their own task so a panic *there* (a bug in the
  // recovery itself) also becomes a recorded settlement instead of leaving the
  // operation unsettled and the admission permit to unwind silently.
  let classifier = {
    let operation = Arc::clone(&operation);
    tokio::spawn(async move {
      match task.await {
        Ok(outcome) => {
          settle_finished(
            &recovery_worker,
            &recovery_dir,
            &operation,
            &recovery_logger,
            outcome,
          )
          .await
        }
        Err(join) => {
          recover_task_failure(
            &recovery_worker,
            &recovery_dir,
            &operation,
            &recovery_logger,
            join,
            deadline,
          )
          .await
        }
      }
    })
  };
  let settlement = match classifier.await {
    Ok(settlement) => settlement,
    Err(join) => RestoreSettlement::NeedsRecovery {
      detail: format!(
        "The restore supervisor ended abnormally while settling the restore ({join}). The recovery copies were preserved; restart RTWiki to recover."
      ),
    },
  };

  // The route answers the 202 before the outcome exists, so the settlement is
  // where a failure is reported.
  match &settlement {
    RestoreSettlement::Finished(RestoreOutcome::Err(reason)) => settlement_logger.warn(
      "Restore refused",
      &[
        ("event", json!("restore_refused")),
        ("kind", json!(reason.kind())),
      ],
    ),
    RestoreSettlement::NeedsRecovery { .. } => settlement_logger.error(
      "Restore needs recovery",
      &[("event", json!("restore_needs_recovery"))],
    ),
    RestoreSettlement::Finished(RestoreOutcome::Ok { .. }) => {}
  }
  // Durable completion is part of the settlement barrier: the completed id is
  // written (and the operation slot released) BEFORE the permit is released,
  // so a shutdown cannot overtake an unresolved persistence. The journal is
  // only discarded afterwards.
  let effective = super::operation::finish_restore_operation(&operation, settlement.clone()).await;
  // Settlement is recorded, recovery is over and the history is durable: only
  // now may a shutdown waiting on the admission barrier proceed to close the
  // database.
  drop(permit);
  if let Some(signal) = shutdown_signal {
    if !matches!(
      settlement,
      RestoreSettlement::Finished(RestoreOutcome::Err(_))
    ) {
      // Success or needs-recovery: stop the process so the user reopens
      // RTWiki (the shell lifecycle observes this token).
      signal.cancel();
    }
  }
  // The single terminal writer stored `effective` in memory; notify waiters
  // with that exact value last.
  operation.complete(effective.clone());
  // A history write failure applies needs-recovery in memory (the decided
  // outcome itself is never rewritten by this caller).
  if effective != settlement {
    settlement_logger.warn(
      "Restore history is not durable",
      &[
        ("event", json!("restore_history_unsettled")),
        ("operationId", json!(operation.id())),
      ],
    );
  }
  settlement
}

/// The bounded budget for proving the database can serve again during the
/// settlement of a failed restore (a close or reopen that is already in flight
/// is waited for, never assumed).
const RECOVERY_REOPEN_BUDGET: Duration = Duration::from_secs(5);

/// Proves the live database is one of the generations the operation recorded
/// (C1). `quick_check` and "the file has a pages table" are deliberately not
/// enough: an incomplete rollback can leave a structurally valid database that
/// is the wrong one. The proof is `integrity_check`, `foreign_key_check`, the
/// schema check and generation identity, from [`prove_database`].
async fn prove_live_database(
  data_dir: &Path,
  operation_id: &str,
  logger: &SharedLogger,
) -> Result<String, String> {
  let live = data_dir.join(DATABASE_FILENAME);
  let scan_dir = data_dir.to_path_buf();
  let scan_id = operation_id.to_string();
  let allowed = tokio::task::spawn_blocking(move || recorded_generations(&scan_dir, &scan_id))
    .await
    .map_err(|err| format!("the recovery identity task failed: {err}"))?;
  if allowed.is_empty() {
    return Err("no recorded generation identifies the database".to_string());
  }
  let logger = logger.clone();
  tokio::task::spawn_blocking(move || {
    let allowed: Vec<&str> = allowed.iter().map(String::as_str).collect();
    prove_database(&live, &allowed, logger.as_ref())
  })
  .await
  .map_err(|err| format!("the recovery proof task failed: {err}"))?
}

/// Whether a failed restore provably never touched the filesystem: no
/// preserved, partial or staged artifact exists, and the live database fully
/// validates (integrity, foreign keys, schema). A rename is atomic and the copy
/// starts only after every preserved file moved, so the absence of all restore
/// artifacts is real evidence, unlike a mere `quick_check` pass.
fn untouched_after_failure(data_dir: &Path, logger: &dyn crate::core::logging::Logger) -> bool {
  let disk = inspect_restore_disk(data_dir);
  if disk.has_restore_files() || !disk.live {
    return false;
  }
  matches!(
    validate_backup_file(&data_dir.join(DATABASE_FILENAME), logger),
    ValidationOutcome::Ok(_)
  )
}

/// Maps an ordinary body outcome to its settlement: a failure is only ordinary
/// when the database is actually serving afterwards.
///
/// Absence of file changes does not prove that: a failed close, or a journal
/// persistence failure whose reopening attempt then failed, can leave the
/// worker closed while nothing moved. A recovery state keeps the journal and
/// makes the supervisor request the controlled shutdown.
async fn settle_finished(
  worker: &Arc<DbWorker>,
  data_dir: &Path,
  operation: &RestoreOperation,
  logger: &SharedLogger,
  outcome: RestoreOutcome,
) -> RestoreSettlement {
  let RestoreOutcome::Err(failure) = &outcome else {
    return RestoreSettlement::Finished(outcome);
  };
  // Fast path: nothing destructive ran, so the database was never moved. If
  // the worker was closed anyway (a failure mid-close), it must serve again
  // before the failure is ordinary - but no generation proof is needed,
  // because no file-changing step happened.
  if !operation.stage().may_have_changed_files() {
    if worker.is_shutdown() {
      if let Err(err) = worker.reopen(RECOVERY_REOPEN_BUDGET).await {
        return RestoreSettlement::NeedsRecovery {
          detail: format!(
            "The restore failed before changing any file, and the database could not be reopened ({err}). Restart RTWiki to recover."
          ),
        };
      }
    }
    return RestoreSettlement::Finished(outcome);
  }
  let detail = match failure {
    RestoreFailure::SwapFailed { detail, .. } => detail.clone(),
    other => format!("The restore failed ({})", other.kind()),
  };
  let proof = prove_live_database(data_dir, operation.id(), logger).await;
  let proof = match proof {
    Ok(generation) => Ok(generation),
    // No recorded generation identifies the database. If nothing a restore
    // preserves or writes exists and the live database fully validates, no
    // restore step can have touched the filesystem (a rename is atomic, and
    // the copy only starts after every preserved file moved), so reopening is
    // safe. Any restore artifact keeps the uncertain state closed.
    Err(proof_detail) => {
      if untouched_after_failure(data_dir, logger.as_ref()) {
        Ok(String::new())
      } else {
        Err(proof_detail)
      }
    }
  };
  if let Err(proof_detail) = proof {
    return RestoreSettlement::NeedsRecovery {
      detail: format!(
        "{detail} The database could not be proven recovered ({proof_detail}); the recovery copies were preserved. Restart RTWiki to recover."
      ),
    };
  }
  if worker.is_shutdown() {
    // The live file is proven to be a recorded generation, so reopening
    // cannot create an empty one -- but it must be confirmed, not assumed.
    match worker.reopen(RECOVERY_REOPEN_BUDGET).await {
      Ok(()) => {}
      Err(err) => {
        return RestoreSettlement::NeedsRecovery {
          detail: format!(
            "{detail} The database could not be reopened ({err}); the recovery copies were preserved. Restart RTWiki to recover."
          ),
        }
      }
    }
  }
  RestoreSettlement::Finished(outcome)
}

/// Converts an abnormal task end (`JoinError`) into a classified settlement.
///
/// Before any destructive stage this is a normal failure: if the worker was
/// already closed it is reopened so RTWiki keeps serving. After one, it fails
/// closed: the disk is inspected on a blocking thread, every recovery copy is
/// preserved, and the worker is reopened only when the live database is proven
/// usable -- otherwise the settlement is [`RestoreSettlement::NeedsRecovery`]
/// and no empty database is ever opened.
async fn recover_task_failure(
  worker: &Arc<DbWorker>,
  data_dir: &Path,
  operation: &RestoreOperation,
  logger: &SharedLogger,
  join: tokio::task::JoinError,
  deadline: Duration,
) -> RestoreSettlement {
  let stage = operation.stage();
  let kind = if join.is_panic() {
    "panic"
  } else if join.is_cancelled() {
    "cancelled"
  } else {
    "unknown"
  };
  // The operation id and stage only: never user content or an absolute path.
  logger.error(
    "Restore task ended abnormally",
    &[
      ("event", json!("restore_task_failed")),
      ("operationId", json!(operation.id())),
      ("stage", json!(stage)),
      ("kind", json!(kind)),
    ],
  );

  if !stage.may_have_changed_files() {
    // Nothing destructive started. A close may still have been in flight
    // (the panic could have happened while awaiting it); settle it and reopen
    // so the running server stays usable.
    if worker.is_shutdown() {
      let _ = worker.close(deadline).await;
      match worker.reopen(deadline).await {
        Ok(()) => operation.worker_state(JournalWorkerState::Reopened),
        // A closed worker that cannot be reopened must not be reported as a
        // settled failure: the journal stays and the shutdown signal stops
        // the server instead of leaving it alive on a dead database.
        Err(err) => {
          return RestoreSettlement::NeedsRecovery {
            detail: format!(
              "The restore task ended unexpectedly ({kind}) at stage {}; the database could not be reopened ({err}). Restart RTWiki to recover.",
              stage
            ),
          }
        }
      }
    }
    return RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail: format!(
        "The restore task ended unexpectedly ({kind}) at stage {}; the database was not changed.",
        stage
      ),
      reopen_error: None,
    }));
  }

  // Fail closed, and prove before reopening. A structurally valid file is not
  // proof: an incomplete rollback can leave the wrong database or a main file
  // separated from its committed WAL. Only `integrity_check`,
  // `foreign_key_check`, the schema check and generation identity can prove
  // recovery, and the generations come from what the operation recorded.
  let proof = prove_live_database(data_dir, operation.id(), logger).await;
  let proof = match proof {
    Ok(generation) => Ok(generation),
    // See `settle_finished`: no restore artifact plus a fully valid live
    // database means no restore step touched the filesystem.
    Err(proof_detail) => {
      if untouched_after_failure(data_dir, logger.as_ref()) {
        Ok(String::new())
      } else {
        Err(proof_detail)
      }
    }
  };
  match proof {
    Ok(_) => match worker.reopen(deadline).await {
      Ok(()) => {
        operation.worker_state(JournalWorkerState::Reopened);
        RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed {
          detail: format!(
            "The restore task ended unexpectedly ({kind}) at stage {}; the live database was proven recovered and RTWiki keeps serving. Recovery copies were preserved in the data folder.",
            stage
          ),
          reopen_error: None,
        }))
      }
      Err(err) => RestoreSettlement::NeedsRecovery {
        detail: format!(
          "The restore task ended unexpectedly ({kind}) at stage {}; the live database was proven recovered but could not be reopened ({err}). Restart RTWiki to recover.",
          stage
        ),
      },
    },
    Err(proof_detail) => RestoreSettlement::NeedsRecovery {
      detail: format!(
        "The restore task ended unexpectedly ({kind}) at stage {} and the database could not be proven recovered ({proof_detail}). The recovery copies were preserved; restart RTWiki to recover.",
        stage
      ),
    },
  }
}

/// What a restore left on disk when it ended abnormally (or ambiguously).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreDiskState {
  pub live: bool,
  /// The live file exists, passes `quick_check` and holds the `pages` table:
  /// it is a real database, not an empty shell.
  pub live_usable: bool,
  pub pre_restore: Vec<PathBuf>,
  pub partial: Option<PathBuf>,
  pub staged: Option<PathBuf>,
}

impl RestoreDiskState {
  /// Whether any file a restore preserves or writes is present.
  pub fn has_restore_files(&self) -> bool {
    !self.pre_restore.is_empty() || self.partial.is_some() || self.staged.is_some()
  }
}

/// Inspects `data_dir` without modifying anything. Every open is read-only:
/// nothing here can create an empty live database.
pub fn inspect_restore_disk(data_dir: &Path) -> RestoreDiskState {
  if data_dir.as_os_str().is_empty() {
    return RestoreDiskState {
      live: false,
      live_usable: false,
      pre_restore: Vec::new(),
      partial: None,
      staged: None,
    };
  }
  let live_path = data_dir.join(DATABASE_FILENAME);
  let live = live_path.is_file();
  let live_usable = live && live_database_is_usable(&live_path);
  let mut pre_restore = Vec::new();
  let mut partial = None;
  let mut staged = None;
  if let Ok(entries) = std::fs::read_dir(data_dir) {
    for entry in entries.flatten() {
      let name = entry.file_name();
      let name = name.to_string_lossy();
      if name.starts_with(PRE_RESTORE_FILENAME_PREFIX) {
        pre_restore.push(entry.path());
      } else if name == super::file_ops::RESTORE_PARTIAL_FILENAME {
        partial = Some(entry.path());
      } else if name == super::staging::RESTORE_STAGING_FILENAME {
        staged = Some(entry.path());
      }
    }
  }
  pre_restore.sort();
  RestoreDiskState {
    live,
    live_usable,
    pre_restore,
    partial,
    staged,
  }
}

/// Whether `path` is a real, usable database: `quick_check` passes on a
/// read-only connection and the wiki schema is present. A freshly created
/// empty SQLite file would pass `quick_check`, which is exactly what must
/// never be mistaken for the user's wiki.
fn live_database_is_usable(path: &Path) -> bool {
  if !matches!(quick_check_file(path), Ok(true)) {
    return false;
  }
  let Ok(conn) =
    rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
  else {
    return false;
  };
  conn
    .query_row("SELECT count(*) FROM pages", [], |row| row.get::<_, i64>(0))
    .is_ok()
}

/// The restore body: everything [`perform_restore_with`] used to do directly,
/// now reporting stages into `operation`.
#[allow(clippy::too_many_arguments)]
async fn run_restore(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
  operation: Arc<RestoreOperation>,
) -> RestoreOutcome {
  // The route answers 503 before this, but the service itself can be reached
  // with no data directory: refuse without touching anything.
  if data_dir.as_os_str().is_empty() {
    return RestoreOutcome::Err(RestoreFailure::Unavailable);
  }

  // The name is checked before any file is read: a client-supplied path is a
  // request to name a file inside backups/, never permission to reach one.
  let source = match resolve_backup_candidate(&data_dir, &filename) {
    Ok(source) => source,
    Err(outside) => return RestoreOutcome::Err(RestoreFailure::PathOutsideBackups(outside)),
  };
  // Only a resolved filename reaches the journal (never a path).
  operation.candidate(&filename);
  let live = data_dir.join(DATABASE_FILENAME);
  let pre_restore = pre_restore_path(&data_dir, now);

  // The backup lease is taken BEFORE the candidate is staged or validated.
  // A backup job replaces its slot while holding this gate, so taking it
  // first is what makes the slot's bytes stable for the staging copy; it
  // stays held until this function returns -- success, refusal or rollback.
  //
  // A running backup's read-only connection keeps a read transaction open:
  // on Windows it holds the database file (the renames below would fail with
  // a sharing violation) and it keeps the WAL from being truncated (the
  // close's checkpoint would report busy). Interrupt the VACUUM and wait for
  // it to let go. One budget covers the gate and the vacuum-idle wait; a
  // backup that will not stop within it means the database is not touched at
  // all.
  operation.note(RestoreStage::WaitingForBackup);
  let gate_end = Instant::now() + deadline;
  let Some(_backup) = backup_gate()
    .lock_after_interrupt(remaining_until(gate_end))
    .await
  else {
    return RestoreOutcome::Err(RestoreFailure::backup_gate_timeout());
  };
  if !backup_gate()
    .wait_vacuum_idle(remaining_until(gate_end))
    .await
  {
    return RestoreOutcome::Err(RestoreFailure::vacuum_wait_timeout());
  }

  // One private copy is both validated and restored, so a slot replaced
  // after validation cannot change what the live database receives.
  operation.note(RestoreStage::Validating);
  let staged = match stage_candidate(data_dir.clone(), source, filename, logger.clone()).await {
    Ok(staged) => staged,
    Err(failure) => return RestoreOutcome::Err(failure),
  };

  // The long validation stage runs OUTSIDE the close/swap deadline:
  // integrity_check on a multi-GB artifact can take minutes, and the short
  // budget below must not be spent on it.
  let candidate = match validate_staged(staged.path().to_path_buf(), logger.clone()).await {
    Ok(candidate) => candidate,
    Err(failure) => return RestoreOutcome::Err(failure),
  };
  if candidate.byte_size != staged.byte_size() {
    return RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail: "the staged backup changed after it was validated; the database was not moved"
        .to_string(),
      reopen_error: None,
    });
  }
  logger.info(
    "Restore candidate staged and validated",
    &[
      ("event", json!("restore_candidate_validated")),
      ("byteSize", json!(staged.byte_size())),
      ("sha256", json!(staged.sha256())),
    ],
  );

  // The close/swap budget starts only now. The connection is closed
  // *before* anything is moved, not after. If it cannot close within the
  // deadline the files may still be held open, so the swap is refused
  // without touching anything -- moving them then would race the worker
  // still writing.
  operation.note(RestoreStage::ClosingDatabase);
  let end = Instant::now() + deadline;
  let close = worker.close(remaining_until(end)).await;
  if !close.closed {
    operation.worker_state(JournalWorkerState::Unknown);
    return RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail: close
        .full_save
        .detail
        .unwrap_or_else(|| "database worker did not close".to_string()),
      reopen_error: None,
    });
  }
  operation.worker_state(JournalWorkerState::Closed);

  // From here until the function returns the database file is being moved,
  // copied or reopened: the shell's settings reads/writes fail fast instead
  // of opening it (see `gate`'s module docs).
  let _swap = restore_gate().begin_swap();
  // The preserved filename is recorded before the first rename, so a crash
  // mid-swap still says what to look for. The record must be durable before
  // the first file moves: if either write fails, nothing is renamed and the
  // worker is reopened so RTWiki keeps serving.
  let recorded = operation
    .pre_restore(&pre_restore)
    .and_then(|()| operation.enter(RestoreStage::PreservingLiveDatabase));
  if let Err(detail) = recorded {
    let reopen_error = match worker.reopen(deadline).await {
      Ok(()) => {
        operation.worker_state(JournalWorkerState::Reopened);
        None
      }
      Err(err) => Some(err.to_string()),
    };
    return RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail: format!(
        "The restore could not record its recovery state ({detail}); the database was not changed."
      ),
      reopen_error,
    });
  }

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
  // The shared ledger contract requires a successful operation to carry the
  // preserved identity. This swap is retired at Activation Cleanup, but until
  // then its history must stay readable, so the identity of the file it just
  // preserved is recorded before the copy begins. A failure here rolls back
  // exactly like any other swap failure.
  let moved = match moved {
    Ok(()) => {
      let preserved = pre_restore.clone();
      match tokio::task::spawn_blocking(move || super::file_ops::file_size_and_sha256(&preserved))
        .await
      {
        Ok(Ok((size, sha256))) => operation
          .record_preserved_identity(&sha256, size)
          .map_err(std::io::Error::other),
        Ok(Err(err)) => Err(std::io::Error::other(format!(
          "the preserved database identity cannot be read: {err}"
        ))),
        Err(join) => Err(std::io::Error::other(format!(
          "the preserved identity task failed: {join}"
        ))),
      }
    }
    Err(error) => Err(error),
  };

  // 2. Put the backup in place from the staged artifact -- the exact bytes
  //    validated above. Copied rather than moved: moving the slot would
  //    consume it, leaving no daily after a daily restore and making a
  //    second attempt impossible. The production copy is a blocking
  //    filesystem operation, so it runs off the Tokio workers.
  let swap = match moved {
    Ok(()) => {
      // Only after every preserved file moved: a rename failure must never
      // leave a misleading "copying" stage in the journal.
      // The recovery record (pre-restore name + preserving stage) is already
      // durable, so this informational stage only logs on failure.
      operation.note(RestoreStage::CopyingCandidate);
      copy_candidate(Arc::clone(&ops), staged.path().to_path_buf(), live.clone()).await
    }
    Err(error) => Err(error),
  };

  let Err(error) = swap else {
    operation.note(RestoreStage::Committing);
    logger.info(
      "Database replaced from backup",
      &[
        ("event", json!("restore_written")),
        // Bun's code passes the full pre-restore path although its comment
        // says filename; the filename is logged here so the data directory
        // (which carries the user's name) never reaches a log file
        // (SECURITY.md §10).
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
      checkpoint_warning: None,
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
    operation.note(RestoreStage::RollingBack);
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
      Ok(()) => {
        operation.worker_state(JournalWorkerState::Reopened);
        detail
      }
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

/// Copies the selected backup to the private staging name and reports the
/// staged artifact, without blocking a Tokio worker: the copy is a real
/// filesystem read of a possibly multi-GB file.
async fn stage_candidate(
  data_dir: std::path::PathBuf,
  source: std::path::PathBuf,
  filename: String,
  logger: SharedLogger,
) -> std::result::Result<StagedCandidate, RestoreFailure> {
  match tokio::task::spawn_blocking(move || stage_backup(&data_dir, &source)).await {
    Ok(Ok(staged)) => Ok(staged),
    Ok(Err(StageFailure::PathOutside)) => Err(RestoreFailure::PathOutsideBackups(filename)),
    Ok(Err(StageFailure::Missing)) => {
      // The same refusal (and log event) inspect used to produce for a
      // missing slot, now raised while staging instead of validating.
      logger.warn(
        "Backup file refused",
        &[
          ("event", json!("backup_validate")),
          ("reason", json!("not-a-file")),
        ],
      );
      Err(RestoreFailure::Invalid(ValidationOutcome::Err(
        BackupValidationReason::NotAFile,
      )))
    }
    Ok(Err(StageFailure::Io(detail))) => Err(RestoreFailure::SwapFailed {
      detail: format!("could not stage the backup: {detail}"),
      reopen_error: None,
    }),
    Err(join) => Err(RestoreFailure::SwapFailed {
      detail: format!("restore staging task failed: {join}"),
      reopen_error: None,
    }),
  }
}

/// Validates the exact staged artifact ([`validate_backup_file`]) without
/// blocking a Tokio worker -- `integrity_check`/`foreign_key_check` run for
/// minutes on a multi-GB database.
async fn validate_staged(
  path: std::path::PathBuf,
  logger: SharedLogger,
) -> std::result::Result<BackupCandidate, RestoreFailure> {
  match tokio::task::spawn_blocking(move || validate_backup_file(&path, logger.as_ref())).await {
    Ok(ValidationOutcome::Ok(candidate)) => Ok(candidate),
    Ok(outcome @ ValidationOutcome::Err(_)) => Err(RestoreFailure::Invalid(outcome)),
    Err(join) => Err(RestoreFailure::SwapFailed {
      detail: format!("backup validation task failed: {join}"),
      reopen_error: None,
    }),
  }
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

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::logging::create_console_logger;
  use crate::features::backup::restore_service::ledger::{
    ControlLedger, ExecutionPhase, LedgerStage, RestoreOperationRecord,
  };
  use crate::features::settings::repo::write_generation_core;

  struct TempDir(PathBuf);

  impl TempDir {
    fn new(label: &str) -> Self {
      let dir =
        std::env::temp_dir().join(format!("rtwiki-settle-{label}-{}", uuid::Uuid::new_v4()));
      std::fs::create_dir_all(&dir).expect("temp dir");
      Self(dir)
    }
    fn path(&self) -> &Path {
      &self.0
    }
  }

  impl Drop for TempDir {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }

  async fn worker(dir: &Path) -> Arc<DbWorker> {
    Arc::new(
      DbWorker::start(
        dir.join(DATABASE_FILENAME),
        dir.join("attachments"),
        create_console_logger(),
      )
      .await
      .expect("worker starts"),
    )
  }

  fn operation(dir: &Path) -> Arc<RestoreOperation> {
    let operation = RestoreOperation::new(dir.to_path_buf());
    operation.note(RestoreStage::ClosingDatabase);
    operation
  }

  fn swap_failed() -> RestoreOutcome {
    RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail: "injected failure".to_string(),
      reopen_error: None,
    })
  }

  /// A failure with a closed worker but a usable live database is not ordinary
  /// until the worker serves again.
  #[tokio::test]
  async fn a_closed_worker_is_reopened_before_a_failure_settles() {
    let dir = TempDir::new("reopen");
    let worker = worker(dir.path()).await;
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");

    let settlement = settle_finished(
      &worker,
      dir.path(),
      &operation(dir.path()),
      &create_console_logger(),
      swap_failed(),
    )
    .await;
    assert!(
      matches!(settlement, RestoreSettlement::Finished(_)),
      "{settlement:?}"
    );
    assert!(!worker.is_shutdown(), "the worker serves again");
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
  }

  /// A live file that is not a usable database is never reopened (that could
  /// create an empty wiki): the settlement is a recovery state.
  #[tokio::test]
  async fn an_unusable_live_database_after_a_failure_needs_recovery() {
    let dir = TempDir::new("recovery");
    let worker = worker(dir.path()).await;
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    std::fs::write(dir.path().join(DATABASE_FILENAME), b"not a database")
      .expect("corrupt the live file");

    let settlement = settle_finished(
      &worker,
      dir.path(),
      &operation(dir.path()),
      &create_console_logger(),
      swap_failed(),
    )
    .await;
    assert!(
      matches!(settlement, RestoreSettlement::NeedsRecovery { .. }),
      "{settlement:?}"
    );
    assert!(worker.is_shutdown(), "never reopened onto an unusable file");
  }

  /// A failure that may have changed files, with the live database fully valid
  /// but nothing recording which database it is: never reopened. The preserved
  /// artifact is what makes the state uncertain - without one, no restore step
  /// can have touched the filesystem.
  #[tokio::test]
  async fn a_structurally_valid_database_without_a_recorded_generation_needs_recovery() {
    let dir = TempDir::new("valid-uncertain");
    let worker = worker(dir.path()).await;
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    // A preserved copy from an interrupted restore: the live file cannot be
    // proven to be the original any more.
    std::fs::write(
      dir
        .path()
        .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
      b"preserved",
    )
    .expect("preserved");

    // Use `with_id` (not `new`) so no generation record is written to the ledger.
    let operation =
      RestoreOperation::with_id(dir.path().to_path_buf(), uuid::Uuid::new_v4().to_string());
    operation.note(RestoreStage::PreservingLiveDatabase);
    let settlement = settle_finished(
      &worker,
      dir.path(),
      &operation,
      &create_console_logger(),
      swap_failed(),
    )
    .await;
    assert!(
      matches!(settlement, RestoreSettlement::NeedsRecovery { .. }),
      "a structurally valid but unidentified database is never reopened: {settlement:?}"
    );
    assert!(worker.is_shutdown(), "no reopen without proof");
  }

  /// The same failure with the operation's recorded generation in the ledger is
  /// proven recovered and reopens.
  #[tokio::test]
  async fn a_recorded_generation_proves_recovery_and_reopens() {
    let dir = TempDir::new("valid-recorded");
    let worker = worker(dir.path()).await;
    let original = crate::features::settings::repo::new_generation();
    let original_for_write = original.clone();
    worker
      .submit(move |conn| {
        write_generation_core(conn, &original_for_write)
          .map_err(|err| crate::core::error::CoreError::Config(err.to_string()))?;
        Ok(())
      })
      .await
      .expect("generation");
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");

    let operation_id = "22222222-2222-4222-8222-222222222222";
    let ledger = ControlLedger::open(dir.path()).expect("ledger");
    let mut record = RestoreOperationRecord::accepted(
      operation_id.to_string(),
      original,
      "generation-restored".to_string(),
      None,
      "t",
    );
    record.stage = LedgerStage::Restoring;
    record.phase = ExecutionPhase::Restoring;
    // A restoring row always carries the preserved identity the copy starts
    // from; the ledger refuses an active record without it.
    record.preserved_filename = Some("rtwiki.pre-restore-fixture.sqlite".to_string());
    record.preserved_sha256 = Some("a".repeat(64));
    record.preserved_size = Some(1);
    ledger.record_accepted(&record).expect("record");

    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id.to_string());
    operation.note(RestoreStage::PreservingLiveDatabase);
    let settlement = settle_finished(
      &worker,
      dir.path(),
      &operation,
      &create_console_logger(),
      swap_failed(),
    )
    .await;
    assert!(
      matches!(settlement, RestoreSettlement::Finished(_)),
      "{settlement:?}"
    );
    assert!(!worker.is_shutdown(), "a proven recovery serves again");
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
  }
}
