use super::super::models::{BackupFailure, BackupOutcome, BackupSlot};
use super::super::validation::quick_check_file;
use super::gate::{backup_gate, BackupGate, BackupGuard};
use super::paths::{backups_dir_for, ensure_backups_dir, partial_path_for, slot_path};
use super::space::{
  error_code, error_detail, has_room_for, is_disk_full, remove_if_present, BackupDbFigures,
};
use crate::core::db::DbWorker;
use crate::core::error::{CoreError, Result};
use crate::core::logging::{Logger, SharedLogger};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::json;
use std::convert::Infallible;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// The slot rename is retried briefly because on Windows a concurrent
/// inspect/restore validation holds the slot open, and a rename over a held
/// file fails with a sharing violation. The previous slot survives such a
/// failure, so the retry is a latency win, never a correctness one -- which
/// is why the bound stays short.
const SLOT_RENAME_ATTEMPTS: u32 = 5;
const SLOT_RENAME_RETRY_DELAY: Duration = Duration::from_millis(100);

/// Windows error codes for a rename target another process holds open:
/// access denied, sharing violation, lock violation.
#[cfg(windows)]
const WINDOWS_TRANSIENT_RENAME_ERRORS: [i32; 3] = [5, 32, 33];

/// How long the read-only VACUUM connection waits on a lock before reporting
/// `SQLITE_BUSY`. A backup is a background convenience: waiting forever on a
/// checkpoint or schema lock would hold the backup gate -- and thus a restore
/// or quit that waits on it -- for an unbounded time. Five seconds is long
/// enough to ride out an ordinary checkpoint, and a busy result is reported as
/// a classified failure, never thrown.
const BACKUP_BUSY_TIMEOUT_MS: u64 = 5_000;

/// Whether a failed rename is transient: the target is held open by another
/// process (a concurrent inspect/restore validation on Windows). Everything
/// else -- `NotFound` above all -- is permanent and must fail at once.
fn is_transient_rename_error(error: &std::io::Error) -> bool {
  if error.kind() == std::io::ErrorKind::PermissionDenied {
    return true;
  }
  #[cfg(windows)]
  {
    error
      .raw_os_error()
      .is_some_and(|code| WINDOWS_TRANSIENT_RENAME_ERRORS.contains(&code))
  }
  #[cfg(not(windows))]
  {
    false
  }
}

/// Retries `rename` only while it fails transiently, then returns the last
/// error. Blocking by design: it sleeps between attempts.
fn retry_rename<F>(attempts: u32, delay: Duration, mut rename: F) -> std::io::Result<()>
where
  F: FnMut() -> std::io::Result<()>,
{
  let attempts = attempts.max(1);
  let mut last_error = None;
  for attempt in 0..attempts {
    match rename() {
      Ok(()) => return Ok(()),
      Err(error) => {
        let retry = is_transient_rename_error(&error) && attempt + 1 < attempts;
        last_error = Some(error);
        if !retry {
          break;
        }
        std::thread::sleep(delay);
      }
    }
  }
  Err(last_error.unwrap_or_else(|| std::io::Error::other("rename made no attempt")))
}

/// Renames `from` onto `to`, retrying a transient sharing violation.
///
/// Blocking: the caller runs it on a blocking thread so the sleeps do not
/// hold a Tokio worker.
pub(super) fn rename_with_retry(
  from: &Path,
  to: &Path,
  attempts: u32,
  delay: Duration,
) -> std::io::Result<()> {
  retry_rename(attempts, delay, || std::fs::rename(from, to))
}

/// A panicked (or cancelled) blocking task is not a classified backup
/// failure: surface it as an I/O error, like the vacuum task's join failure.
fn blocking_task_error(step: &str, join: tokio::task::JoinError) -> CoreError {
  CoreError::Io(std::io::Error::other(format!(
    "backup {step} task failed: {join}"
  )))
}

/// Opens the short-lived read-only connection the backup's `VACUUM INTO`
/// runs on.
///
/// `synchronous = FULL` is set on it because that connection is also the one
/// writing the backup file: the finished file must be durable before the slot
/// is replaced. `busy_timeout` bounds a contended database (see
/// [`BACKUP_BUSY_TIMEOUT_MS`]).
fn open_vacuum_connection(db_path: &Path) -> rusqlite::Result<Connection> {
  let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
  conn.execute_batch("PRAGMA synchronous = FULL")?;
  conn.busy_timeout(Duration::from_millis(BACKUP_BUSY_TIMEOUT_MS))?;
  Ok(conn)
}

/// Runs the backup's `VACUUM INTO` and drops the connection immediately after.
///
/// Uses the passed `&BackupGate` (never global `backup_gate()` directly) so
/// isolated tests and production share one path. Re-checks
/// `gate.is_closed_or_restore_in_progress()` right after `install_interrupt`
/// (`re-audit H1`, `R3`) to narrow the pre-statement `sqlite3_interrupt` race
/// alongside the bounded `INTERRUPT_RETRY` loop.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum BackupStageHook {
  Vacuum,
  QuickCheck,
  Rename,
  PartialCleanup,
}

#[cfg(test)]
struct StageBarrier {
  stage: BackupStageHook,
  data_dir: PathBuf,
  reached: tokio::sync::oneshot::Sender<()>,
  release: std::sync::mpsc::Receiver<()>,
}

#[cfg(test)]
static STAGE_BARRIER: std::sync::OnceLock<std::sync::Mutex<Option<StageBarrier>>> =
  std::sync::OnceLock::new();

#[cfg(test)]
fn install_stage_barrier(
  stage: BackupStageHook,
  data_dir: PathBuf,
) -> (
  tokio::sync::oneshot::Receiver<()>,
  std::sync::mpsc::Sender<()>,
) {
  let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
  let (release_tx, release_rx) = std::sync::mpsc::channel();
  let slot = STAGE_BARRIER.get_or_init(|| std::sync::Mutex::new(None));
  *slot.lock().expect("stage barrier lock") = Some(StageBarrier {
    stage,
    data_dir,
    reached: reached_tx,
    release: release_rx,
  });
  (reached_rx, release_tx)
}

#[cfg(test)]
fn maybe_pause_at_stage(stage: BackupStageHook, path: &Path) {
  let slot = STAGE_BARRIER.get_or_init(|| std::sync::Mutex::new(None));
  let barrier = {
    let mut guard = slot.lock().expect("stage barrier lock");
    if guard
      .as_ref()
      .is_some_and(|b| b.stage == stage && path.starts_with(&b.data_dir))
    {
      guard.take()
    } else {
      None
    }
  };
  if let Some(barrier) = barrier {
    let _ = barrier.reached.send(());
    let _ = barrier.release.recv();
  }
}

fn cleanup_partial_file(partial: &Path) {
  #[cfg(test)]
  maybe_pause_at_stage(BackupStageHook::PartialCleanup, partial);
  let _ = std::fs::remove_file(partial);
}

fn vacuum_into_slot(gate: &BackupGate, db_path: &Path, target: &Path) -> rusqlite::Result<()> {
  let conn = open_vacuum_connection(db_path)?;
  let _activity = gate.vacuum_activity();
  // Declared after the activity, so it drops first: the handle is cleared
  // before the running count falls.
  let _interrupt = gate.install_interrupt(conn.get_interrupt_handle());
  if gate.is_closed_or_restore_in_progress() {
    return Err(rusqlite::Error::SqliteFailure(
      rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT),
      None,
    ));
  }
  #[cfg(test)]
  maybe_pause_at_stage(BackupStageHook::Vacuum, target);
  let result = conn
    .execute(
      "VACUUM INTO ?1",
      params![target.to_string_lossy().to_string()],
    )
    .map(|_| ());
  // Dropped before the caller verifies and renames: on Windows an open handle
  // would make the rename fail with a sharing violation.
  drop(conn);
  result
}

/// The detail a quick_check failure reports to the caller, unchanged from the
/// port; the log line carries the specific cause.
const QUICK_CHECK_FAILED_DETAIL: &str = "the new backup failed PRAGMA quick_check";

/// Classifies a finished `quick_check` result: `None` when the new file passed,
/// otherwise the detail (and SQLite code, when there is one) to log.
fn quick_check_failure(checked: rusqlite::Result<bool>) -> Option<(String, Option<&'static str>)> {
  match checked {
    Ok(true) => None,
    Ok(false) => Some((QUICK_CHECK_FAILED_DETAIL.to_string(), None)),
    Err(err) => {
      let err = CoreError::Database(err);
      Some((error_detail(&err), error_code(&err)))
    }
  }
}

/// Logs one classified backup failure with its detail, the shape the VACUUM
/// failure has always used: `backup_failed`, slot, detail, and the SQLite code
/// when there is one.
fn log_backup_failure(logger: &dyn Logger, slot: BackupSlot, detail: &str, code: Option<&str>) {
  let mut context = vec![
    ("event", json!("backup_failed")),
    ("slot", json!(slot.as_str())),
    ("detail", json!(detail)),
  ];
  if let Some(code) = code {
    context.push(("code", json!(code)));
  }
  logger.error("Backup failed", &context);
}

/// Reports a failed slot rename: logs it with its detail and returns the
/// classified outcome. The previous slot was never touched, so this is always
/// `WriteFailed`, never a disk-full refusal.
fn rename_failure(logger: &dyn Logger, slot: BackupSlot, error: std::io::Error) -> BackupOutcome {
  let detail = error.to_string();
  log_backup_failure(logger, slot, &detail, None);
  BackupOutcome::Err {
    reason: BackupFailure::WriteFailed,
    detail: Some(detail),
  }
}

fn log_unavailable_refusal(logger: &dyn Logger, slot: BackupSlot, closed: bool) -> BackupOutcome {
  let (message, reason, detail) = if closed {
    (
      "Backup refused: shutdown in progress",
      "shutdown-in-progress",
      "shutdown is in progress",
    )
  } else {
    (
      "Backup refused: restore in progress",
      "restore-in-progress",
      "a restore is in progress",
    )
  };
  logger.warn(
    message,
    &[
      ("event", json!("backup_refused")),
      ("slot", json!(slot.as_str())),
      ("reason", json!(reason)),
    ],
  );
  BackupOutcome::Err {
    reason: BackupFailure::Unavailable,
    detail: Some(detail.to_string()),
  }
}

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

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::logging::LogContext;
  use std::sync::{Arc, Mutex};

  /// Captures every event as `level|message|key=value â€¦`.
  #[derive(Clone, Default)]
  struct CapturingLogger {
    events: Arc<Mutex<Vec<String>>>,
  }

  impl CapturingLogger {
    fn events(&self) -> Vec<String> {
      self.events.lock().expect("log lock").clone()
    }
  }

  impl Logger for CapturingLogger {
    fn info(&self, _message: &str, _context: LogContext<'_>) {}
    fn warn(&self, _message: &str, _context: LogContext<'_>) {}
    fn error(&self, message: &str, context: LogContext<'_>) {
      let fields = context
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(" ");
      self
        .events
        .lock()
        .expect("log lock")
        .push(format!("error|{message}|{fields}"));
    }
  }

  #[test]
  fn quick_check_failure_carries_the_detail_of_each_failure() {
    assert_eq!(quick_check_failure(Ok(true)), None);

    let (detail, code) = quick_check_failure(Ok(false)).expect("a non-ok row fails");
    assert!(detail.contains("quick_check"), "{detail}");
    assert_eq!(code, None);

    let (detail, code) =
      quick_check_failure(Err(rusqlite::Error::InvalidQuery)).expect("a throw fails");
    assert!(!detail.is_empty(), "the SQLite message is the detail");
    assert_eq!(code, None);

    let disk_full =
      rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL), None);
    let (_, code) = quick_check_failure(Err(disk_full)).expect("a full disk fails");
    assert_eq!(code, Some("SQLITE_FULL"));
  }

  #[test]
  fn a_quick_check_failure_is_logged_with_its_detail() {
    let logger = CapturingLogger::default();
    let (detail, code) = quick_check_failure(Ok(false)).expect("fails");
    log_backup_failure(&logger, BackupSlot::Daily, &detail, code);
    let events = logger.events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(events[0].contains("error|Backup failed|"), "{events:?}");
    assert!(events[0].contains("event=\"backup_failed\""), "{events:?}");
    assert!(events[0].contains("quick_check"), "{events:?}");
  }

  #[test]
  fn a_rename_failure_is_logged_with_its_detail() {
    let logger = CapturingLogger::default();
    let outcome = rename_failure(
      &logger,
      BackupSlot::Weekly,
      std::io::Error::new(std::io::ErrorKind::PermissionDenied, "sharing violation"),
    );
    match outcome {
      BackupOutcome::Err { reason, detail } => {
        assert_eq!(reason, BackupFailure::WriteFailed);
        let detail = detail.expect("detail");
        assert!(detail.contains("sharing violation"), "{detail}");
      }
      other => panic!("expected a write failure: {other:?}"),
    }
    let events = logger.events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(events[0].contains("error|Backup failed|"), "{events:?}");
    assert!(events[0].contains("event=\"backup_failed\""), "{events:?}");
    assert!(events[0].contains("sharing violation"), "{events:?}");
  }

  #[test]
  fn transient_rename_errors_are_only_sharing_violations_and_access_denials() {
    use std::io::{Error, ErrorKind};

    assert!(is_transient_rename_error(&Error::from(
      ErrorKind::PermissionDenied
    )));
    assert!(!is_transient_rename_error(&Error::from(
      ErrorKind::NotFound
    )));
    assert!(!is_transient_rename_error(&Error::from(
      ErrorKind::InvalidInput
    )));

    #[cfg(windows)]
    {
      // Access denied, sharing violation, lock violation: a held-open target.
      for code in [5, 32, 33] {
        assert!(
          is_transient_rename_error(&Error::from_raw_os_error(code)),
          "os error {code} is transient"
        );
      }
      // A permanent code: file not found and invalid parameter are never
      // retried.
      for code in [2, 87] {
        assert!(
          !is_transient_rename_error(&Error::from_raw_os_error(code)),
          "os error {code} is permanent"
        );
      }
    }
  }

  #[test]
  fn retry_rename_retries_a_transient_error_until_it_succeeds() {
    let calls = std::cell::Cell::new(0);
    retry_rename(5, Duration::ZERO, || {
      calls.set(calls.get() + 1);
      if calls.get() < 3 {
        Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
      } else {
        Ok(())
      }
    })
    .expect("the third attempt succeeds");
    assert_eq!(calls.get(), 3);
  }

  #[test]
  fn retry_rename_fails_at_once_on_not_found() {
    let calls = std::cell::Cell::new(0);
    let started = std::time::Instant::now();
    let error = retry_rename(5, Duration::from_secs(1), || {
      calls.set(calls.get() + 1);
      Err(std::io::Error::from(std::io::ErrorKind::NotFound))
    })
    .expect_err("not found is permanent");
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(calls.get(), 1, "a single attempt");
    assert!(
      started.elapsed() < Duration::from_secs(1),
      "no retry delay was slept"
    );
  }

  #[test]
  fn retry_rename_does_not_retry_a_permanent_error() {
    let calls = std::cell::Cell::new(0);
    let error = retry_rename(5, Duration::ZERO, || {
      calls.set(calls.get() + 1);
      Err(std::io::Error::from(std::io::ErrorKind::InvalidInput))
    })
    .expect_err("invalid input is permanent");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(calls.get(), 1);
  }

  async fn stage_test_lock() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK
      .get_or_init(|| tokio::sync::Mutex::new(()))
      .lock()
      .await
  }

  async fn assert_caller_cancellation_holds_lease_at_stage(stage: BackupStageHook) {
    use crate::core::logging::create_console_logger;

    let _serial = stage_test_lock().await;
    let dir = std::env::temp_dir().join(format!("rtwiki-cancel-stage-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("data dir");
    let worker = Arc::new(
      DbWorker::start_blocking(
        dir.join("rtwiki.sqlite"),
        dir.join("attachments"),
        create_console_logger(),
      )
      .expect("worker"),
    );
    let gate = BackupGate::new();
    let slot = BackupSlot::Daily;
    let target = slot_path(&dir, slot);
    let partial = partial_path_for(&dir, slot);

    if stage == BackupStageHook::PartialCleanup {
      // Force rename_with_retry to fail deterministically so execution enters
      // synchronous partial-file cleanup under the exclusive lease.
      std::fs::create_dir_all(&target).expect("blocking target dir");
    }

    let (reached, release) = install_stage_barrier(stage, dir.clone());
    let caller = tokio::spawn(run_backup_on(
      gate.clone(),
      Arc::clone(&worker),
      dir.clone(),
      slot,
      create_console_logger(),
    ));

    tokio::time::timeout(Duration::from_secs(10), reached)
      .await
      .expect("blocking task reached stage")
      .expect("stage signal");

    // Cancel the caller future while the blocking body is mid-stage.
    caller.abort();
    let _ = caller.await;

    assert_eq!(
      gate.admitted_owners(),
      1,
      "caller cancellation mid-stage must not release admitted owner"
    );
    assert!(
      !gate.wait_idle(Duration::from_millis(20)).await,
      "caller cancellation mid-stage must not release the exclusive backup lease"
    );
    if stage == BackupStageHook::PartialCleanup {
      assert!(
        partial.exists(),
        "partial file must still exist while paused before cleanup"
      );
    }

    release.send(()).expect("release stage barrier");
    assert!(
      gate.wait_owners_idle_passive(Duration::from_secs(10)).await,
      "independent owner must finish cleanly after release"
    );
    assert!(
      gate.wait_idle(Duration::from_millis(50)).await,
      "exclusive lease must be released once the blocking body completes"
    );
    assert!(
      !partial.exists(),
      "partial file must not remain after completion"
    );
    if stage == BackupStageHook::PartialCleanup {
      assert!(target.is_dir(), "failed rename leaves target untouched");
    } else {
      assert!(target.is_file(), "completed backup slot file must exist");
    }

    let _ = worker.close(Duration::from_secs(5)).await;
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn caller_cancellation_during_vacuum_retains_lease_until_completion() {
    assert_caller_cancellation_holds_lease_at_stage(BackupStageHook::Vacuum).await;
  }

  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn caller_cancellation_during_quick_check_retains_lease_until_completion() {
    assert_caller_cancellation_holds_lease_at_stage(BackupStageHook::QuickCheck).await;
  }

  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn caller_cancellation_during_rename_retains_lease_until_completion() {
    assert_caller_cancellation_holds_lease_at_stage(BackupStageHook::Rename).await;
  }

  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn caller_cancellation_during_partial_cleanup_retains_lease_until_cleanup_finishes() {
    assert_caller_cancellation_holds_lease_at_stage(BackupStageHook::PartialCleanup).await;
  }

  /// F4: prove caller cancellation after SQLite starts `VACUUM INTO` and
  /// creates `.partial` still retains the exclusive lease and owner count
  /// until the blocking task finishes cleanly. A post-VACUUM `QuickCheck`
  /// barrier deterministically holds the blocking task before publication so
  /// mid-flight assertions remain race-free regardless of disk speed.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn caller_cancellation_after_vacuum_starts_retains_lease_until_completion() {
    use crate::core::logging::create_console_logger;

    let _serial = stage_test_lock().await;
    let dir = std::env::temp_dir().join(format!("rtwiki-cancel-live-vac-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("data dir");
    let worker = Arc::new(
      DbWorker::start_blocking(
        dir.join("rtwiki.sqlite"),
        dir.join("attachments"),
        create_console_logger(),
      )
      .expect("worker"),
    );
    // Seed ~64 MB of filler rows so SQLite's `VACUUM INTO` stays actively
    // executing after creating `.partial`.
    worker
      .submit(|conn| {
        conn.execute_batch(
          "CREATE TABLE filler (id INTEGER PRIMARY KEY, blob BLOB);
           INSERT INTO filler(blob)
           SELECT zeroblob(65536) FROM (
             WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1024)
             SELECT x FROM c
           );",
        )?;
        Ok(())
      })
      .await
      .expect("seed filler");

    let gate = BackupGate::new();
    let slot = BackupSlot::Daily;
    let target = slot_path(&dir, slot);
    let partial = partial_path_for(&dir, slot);
    let (reached_post_vacuum, release_post_vacuum) =
      install_stage_barrier(BackupStageHook::QuickCheck, dir.clone());

    let caller = tokio::spawn(run_backup_on(
      gate.clone(),
      Arc::clone(&worker),
      dir.clone(),
      slot,
      create_console_logger(),
    ));

    // Wait until SQLite has created `.partial` inside `VACUUM INTO`.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !partial.exists() {
      assert!(
        tokio::time::Instant::now() < deadline,
        "SQLite VACUUM INTO never created .partial"
      );
      tokio::time::sleep(Duration::from_millis(2)).await;
    }

    // Cancel the caller future while SQLite is executing VACUUM INTO.
    caller.abort();
    let _ = caller.await;

    assert_eq!(
      gate.admitted_owners(),
      1,
      "caller cancellation during active VACUUM INTO must not release owner"
    );
    assert!(
      !gate.wait_idle(Duration::from_millis(20)).await,
      "caller cancellation during active VACUUM INTO must not release the exclusive lease"
    );

    // Confirm VACUUM INTO finishes and reaches post-VACUUM validation despite
    // caller cancellation, then release it to publish the slot.
    tokio::time::timeout(Duration::from_secs(30), reached_post_vacuum)
      .await
      .expect("VACUUM INTO completed and reached quick_check")
      .expect("post-vacuum signal");
    release_post_vacuum
      .send(())
      .expect("release post-vacuum barrier");

    assert!(
      gate.wait_owners_idle_passive(Duration::from_secs(30)).await,
      "independent owner must finish cleanly after caller disconnect"
    );
    assert!(gate.wait_idle(Duration::from_millis(50)).await);
    assert!(target.is_file(), "completed backup slot file must exist");
    assert!(!partial.exists(), "partial file must be cleaned up");

    let _ = worker.close(Duration::from_secs(5)).await;
    let _ = std::fs::remove_dir_all(&dir);
  }
}
