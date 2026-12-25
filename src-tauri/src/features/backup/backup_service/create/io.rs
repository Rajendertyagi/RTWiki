#[cfg(test)]
use super::stage_hooks::{maybe_pause_at_stage, BackupStageHook};
use crate::core::error::CoreError;
use crate::core::logging::Logger;
use crate::features::backup::backup_service::gate::BackupGate;
use crate::features::backup::backup_service::space::{error_code, error_detail};
use crate::features::backup::models::{BackupFailure, BackupOutcome, BackupSlot};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::json;
use std::path::Path;
use std::time::Duration;

/// The slot rename is retried briefly because on Windows a concurrent
/// inspect/restore validation holds the slot open, and a rename over a held
/// file fails with a sharing violation. The previous slot survives such a
/// failure, so the retry is a latency win, never a correctness one -- which
/// is why the bound stays short.
pub(super) const SLOT_RENAME_ATTEMPTS: u32 = 5;
pub(super) const SLOT_RENAME_RETRY_DELAY: Duration = Duration::from_millis(100);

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

/// The detail a quick_check failure reports to the caller, unchanged from the
/// port; the log line carries the specific cause.
pub(super) const QUICK_CHECK_FAILED_DETAIL: &str = "the new backup failed PRAGMA quick_check";

/// Whether a failed rename is transient: the target is held open by another
/// process (a concurrent inspect/restore validation on Windows). Everything
/// else -- `NotFound` above all -- is permanent and must fail at once.
pub(super) fn is_transient_rename_error(error: &std::io::Error) -> bool {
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
pub(super) fn retry_rename<F>(attempts: u32, delay: Duration, mut rename: F) -> std::io::Result<()>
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
pub(in crate::features::backup::backup_service) fn rename_with_retry(
  from: &Path,
  to: &Path,
  attempts: u32,
  delay: Duration,
) -> std::io::Result<()> {
  retry_rename(attempts, delay, || std::fs::rename(from, to))
}

/// A panicked (or cancelled) blocking task is not a classified backup
/// failure: surface it as an I/O error, like the vacuum task's join failure.
pub(super) fn blocking_task_error(step: &str, join: tokio::task::JoinError) -> CoreError {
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

pub(super) fn cleanup_partial_file(partial: &Path) {
  #[cfg(test)]
  maybe_pause_at_stage(BackupStageHook::PartialCleanup, partial);
  let _ = std::fs::remove_file(partial);
}

/// Runs the backup's `VACUUM INTO` and drops the connection immediately after.
///
/// Uses the passed `&BackupGate` (never global `backup_gate()` directly) so
/// isolated tests and production share one path. Re-checks
/// `gate.is_closed_or_restore_in_progress()` right after `install_interrupt`
/// (`re-audit H1`, `R3`) to narrow the pre-statement `sqlite3_interrupt` race
/// alongside the bounded `INTERRUPT_RETRY` loop.
pub(super) fn vacuum_into_slot(
  gate: &BackupGate,
  db_path: &Path,
  target: &Path,
) -> rusqlite::Result<()> {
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

/// Classifies a finished `quick_check` result: `None` when the new file passed,
/// otherwise the detail (and SQLite code, when there is one) to log.
pub(super) fn quick_check_failure(
  checked: rusqlite::Result<bool>,
) -> Option<(String, Option<&'static str>)> {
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
pub(super) fn log_backup_failure(
  logger: &dyn Logger,
  slot: BackupSlot,
  detail: &str,
  code: Option<&str>,
) {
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
pub(super) fn rename_failure(
  logger: &dyn Logger,
  slot: BackupSlot,
  error: std::io::Error,
) -> BackupOutcome {
  let detail = error.to_string();
  log_backup_failure(logger, slot, &detail, None);
  BackupOutcome::Err {
    reason: BackupFailure::WriteFailed,
    detail: Some(detail),
  }
}

pub(super) fn log_unavailable_refusal(
  logger: &dyn Logger,
  slot: BackupSlot,
  closed: bool,
) -> BackupOutcome {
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
