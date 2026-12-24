use super::super::models::{BackupFailure, BackupOutcome, BackupSlot};
use super::super::restore_service::restore_gate;
use super::super::validation::quick_check_file;
use super::gate::backup_gate;
use super::paths::{backups_dir_for, ensure_backups_dir, partial_path_for, slot_path};
use super::space::{
  error_code, error_detail, has_room_for, is_disk_full, remove_if_present, BackupDbFigures,
};
use crate::core::db::DbWorker;
use crate::core::error::{CoreError, Result};
use crate::core::logging::Logger;
use rusqlite::{params, Connection, OpenFlags};
use serde_json::json;
use std::path::Path;
use std::time::Duration;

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
/// The connection is registered with the backup gate while it runs, so a
/// restore or quit can interrupt it instead of closing the database under it:
/// a live read transaction keeps the WAL from being truncated and holds the
/// database file open on Windows. Both the activity count and the interrupt
/// handle are RAII guards cleared here, inside the blocking task, so neither a
/// cancelled async caller nor a panic can leave them behind.
fn vacuum_into_slot(db_path: &Path, target: &Path) -> rusqlite::Result<()> {
  let conn = open_vacuum_connection(db_path)?;
  let _activity = backup_gate().vacuum_activity();
  // Declared after the activity, so it drops first: the handle is cleared
  // before the running count falls.
  let _interrupt = backup_gate().install_interrupt(conn.get_interrupt_handle());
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

/// Best-effort removal of the in-progress file: errors are ignored, exactly
/// as the previous `let _ = std::fs::remove_file(..)` did. Runs on a blocking
/// thread so the async caller performs no filesystem work itself.
async fn remove_partial_async(path: &Path) {
  let path = path.to_path_buf();
  let _ = tokio::task::spawn_blocking(move || std::fs::remove_file(path)).await;
}

/// Classifies a finished `quick_check` task: `None` when the new file passed,
/// otherwise the detail (and SQLite code, when there is one) to log.
fn quick_check_failure(
  checked: std::result::Result<rusqlite::Result<bool>, tokio::task::JoinError>,
) -> Option<(String, Option<&'static str>)> {
  match checked {
    Ok(Ok(true)) => None,
    Ok(Ok(false)) => Some((QUICK_CHECK_FAILED_DETAIL.to_string(), None)),
    Ok(Err(err)) => {
      let err = CoreError::Database(err);
      Some((error_detail(&err), error_code(&err)))
    }
    Err(join) => Some((join.to_string(), None)),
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

/// Takes one slot's backup (`createBackup`, `backup-service.ts:211-306`).
///
/// Returns `Ok(Err(..))` for every classified backup failure and
/// `Err(CoreError)` only when a step the Bun implementation does not catch
/// fails (the DB worker itself cannot answer, or a blocking task panicked).
pub async fn create_backup(
  worker: &DbWorker,
  data_dir: &Path,
  slot: BackupSlot,
  logger: &dyn Logger,
) -> Result<BackupOutcome> {
  if data_dir.as_os_str().is_empty() {
    return Ok(BackupOutcome::Err {
      reason: BackupFailure::Unavailable,
      detail: None,
    });
  }

  // Serialises whole backups (and the file dance around the VACUUM) and is
  // the gate a restore or quit interrupts and waits on. Acquire first so a
  // restore that holds the backup lease blocks admission here (existing
  // contract), then refuse if restore settlement is still unresolved in the
  // gap where the lease is free (`R3`).
  let _gate = backup_gate().acquire().await;
  if restore_gate().is_restore_in_progress() {
    logger.warn(
      "Backup refused: restore in progress",
      &[
        ("event", json!("backup_refused")),
        ("slot", json!(slot.as_str())),
        ("reason", json!("restore-in-progress")),
      ],
    );
    return Ok(BackupOutcome::Err {
      reason: BackupFailure::Unavailable,
      detail: Some("a restore is in progress".to_string()),
    });
  }

  // One worker job for what used to be two: the mid-migration count and the
  // compacted-output estimate's inputs. The count is a safety gate, so a
  // failed job still refuses with its error, exactly as the old first job
  // did; a failed pragma read inside the job keeps the old per-read fallback.
  let figures = worker
    .submit(|conn| Ok(BackupDbFigures::read(conn)))
    .await?;

  // A one-file backup cannot include bytes that still live in
  // `data/attachments/`. Refuse rather than produce a backup that looks
  // complete and is not; the migration resolves on the next boot.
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

  // Every filesystem step runs on a blocking thread: a Tokio worker must not
  // sit in disk I/O (directory creation, the free-space query, deletion, the
  // rename retries or the final metadata read).
  let data_dir_owned = data_dir.to_path_buf();
  let ensured = tokio::task::spawn_blocking(move || ensure_backups_dir(&data_dir_owned))
    .await
    .map_err(|join| blocking_task_error("directory", join))?;
  if let Err(err) = ensured {
    return Ok(BackupOutcome::Err {
      reason: BackupFailure::Unavailable,
      detail: Some(err.to_string()),
    });
  }

  let dir = backups_dir_for(data_dir);
  let expected = figures.expected_output_bytes();
  let room_dir = dir.clone();
  let room = tokio::task::spawn_blocking(move || has_room_for(expected, &room_dir))
    .await
    .map_err(|join| blocking_task_error("free-space check", join))?;
  if !room {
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

  let partial = partial_path_for(data_dir, slot);
  let target = slot_path(data_dir, slot);

  // A stale `.partial` for this slot would make `VACUUM INTO` refuse the
  // target, so it is removed first. The startup sweep is the backstop for
  // the crash case; this covers a retry inside one session. Bun's
  // `rmSync(partial, {force: true})` ignores a missing file and throws on
  // anything else -- a directory in its place is such a case.
  let partial_for_remove = partial.clone();
  tokio::task::spawn_blocking(move || remove_if_present(&partial_for_remove))
    .await
    .map_err(|join| blocking_task_error("partial removal", join))?
    .map_err(CoreError::Io)?;

  // Its own short-lived read-only connection, off the DB worker: the worker
  // serves requests while a multi-GB VACUUM runs, and the VACUUM reads a
  // consistent snapshot (it is not a write on the source, so it takes no
  // write lock and leaves concurrent readers and WAL writers alone). It is
  // immune to `incremental_vacuum`, which truncates the main file in this
  // database's `auto_vacuum = INCREMENTAL` mode -- the pragma appears only in
  // a comment at `database/index.ts` and is never called. Do not add a call
  // here: a file-copy backup would be reading a shrinking file, and this one
  // would not.
  let db_path = worker.database_path().ok_or(CoreError::WorkerShutdown)?;
  let vacuum_partial = partial.clone();
  let vacuum = tokio::task::spawn_blocking(move || vacuum_into_slot(&db_path, &vacuum_partial))
    .await
    .map_err(|join| blocking_task_error("vacuum", join))?
    .map_err(CoreError::Database);

  if let Err(err) = vacuum {
    remove_partial_async(&partial).await;
    let detail = error_detail(&err);
    log_backup_failure(logger, slot, &detail, error_code(&err));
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

  // The fresh file is verified before it may replace a good slot: a
  // disk-level corruption would otherwise swap a working backup for an
  // unreadable one. `quick_check` is the cheap form (no index-order checks);
  // a throw or any non-`ok` row refuses.
  let check_path = partial.clone();
  let checked = tokio::task::spawn_blocking(move || quick_check_file(&check_path)).await;
  if let Some((log_detail, code)) = quick_check_failure(checked) {
    remove_partial_async(&partial).await;
    log_backup_failure(logger, slot, &log_detail, code);
    return Ok(BackupOutcome::Err {
      reason: BackupFailure::WriteFailed,
      detail: Some(QUICK_CHECK_FAILED_DETAIL.to_string()),
    });
  }

  // Rename over an existing file replaces it on Windows (measured), which
  // is what makes the fixed-slot model work. If it fails, the safe state is
  // by construction: the slot was never touched, so the previous good
  // backup survives, and the orphaned `.partial` is swept next startup.
  let rename_from = partial.clone();
  let rename_to = target.clone();
  let renamed = tokio::task::spawn_blocking(move || {
    rename_with_retry(
      &rename_from,
      &rename_to,
      SLOT_RENAME_ATTEMPTS,
      SLOT_RENAME_RETRY_DELAY,
    )
  })
  .await
  .map_err(|join| blocking_task_error("slot rename", join))?;
  if let Err(err) = renamed {
    remove_partial_async(&partial).await;
    return Ok(rename_failure(logger, slot, err));
  }

  let metadata_path = target.clone();
  let byte_size = tokio::task::spawn_blocking(move || {
    std::fs::metadata(&metadata_path).map(|metadata| metadata.len())
  })
  .await
  .ok()
  .and_then(std::result::Result::ok)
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
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::logging::LogContext;
  use std::sync::{Arc, Mutex};

  /// Captures every event as `level|message|key=value …`.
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
    assert_eq!(quick_check_failure(Ok(Ok(true))), None);

    let (detail, code) = quick_check_failure(Ok(Ok(false))).expect("a non-ok row fails");
    assert!(detail.contains("quick_check"), "{detail}");
    assert_eq!(code, None);

    let (detail, code) =
      quick_check_failure(Ok(Err(rusqlite::Error::InvalidQuery))).expect("a throw fails");
    assert!(!detail.is_empty(), "the SQLite message is the detail");
    assert_eq!(code, None);

    let disk_full =
      rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL), None);
    let (_, code) = quick_check_failure(Ok(Err(disk_full))).expect("a full disk fails");
    assert_eq!(code, Some("SQLITE_FULL"));
  }

  #[tokio::test]
  async fn a_panicked_quick_check_task_is_a_failure_with_its_detail() {
    let join = tokio::task::spawn_blocking(|| panic!("quick check panics"))
      .await
      .expect_err("the task panicked");
    let (detail, code) = quick_check_failure(Err(join)).expect("a join failure fails");
    assert!(!detail.is_empty());
    assert_eq!(code, None);
  }

  #[test]
  fn a_quick_check_failure_is_logged_with_its_detail() {
    let logger = CapturingLogger::default();
    let (detail, code) = quick_check_failure(Ok(Ok(false))).expect("fails");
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
}
