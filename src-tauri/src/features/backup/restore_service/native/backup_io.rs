use super::super::verify::prove_database;
use crate::core::config::{RESTORE_BACKUP_PAGES_PER_STEP, RESTORE_BACKUP_RETRY_DELAY_MS};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::path::Path;
use std::time::Duration;

/// What one Backup step loop did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::features::backup::restore_service) enum BackupStepOutcome {
  Done,
  BusyExhausted,
}

/// Restores a connection's previous `busy_timeout` when dropped, so every
/// exit path - success, error and `?` - leaves the connection as it was found.
/// It derefs to the connection, so the guarded scope reads like the original.
pub(super) struct BusyTimeoutRestore<'a> {
  connection: &'a mut Connection,
  previous: Option<i64>,
}

impl<'a> BusyTimeoutRestore<'a> {
  /// Captures the current timeout and takes the connection for the scope.
  pub(super) fn new(connection: &'a mut Connection) -> Self {
    let previous = crate::core::db::pragmas::read_pragma(connection, "busy_timeout");
    Self {
      connection,
      previous,
    }
  }
}

impl std::ops::Deref for BusyTimeoutRestore<'_> {
  type Target = Connection;

  fn deref(&self) -> &Connection {
    self.connection
  }
}

impl std::ops::DerefMut for BusyTimeoutRestore<'_> {
  fn deref_mut(&mut self) -> &mut Connection {
    self.connection
  }
}

impl Drop for BusyTimeoutRestore<'_> {
  fn drop(&mut self) {
    if let Some(previous) = self.previous {
      let _ = self
        .connection
        .busy_timeout(Duration::from_millis(previous.max(0) as u64));
    }
  }
}

/// Runs `Backup::step()` in bounded steps with a bounded BUSY/LOCKED retry.
/// Only [`StepResult::Done`] is success. Caps the destination connection's
/// internal `busy_timeout` for the duration of the backup so a single step
/// cannot overshoot `retry_budget`, and restores the previous `busy_timeout`
/// on every exit path through [`BusyTimeoutRestore`].
/// The `Backup` is dropped before returning: on Done SQLite commits the
/// destination, on any other return it rolls it back.
pub(in crate::features::backup::restore_service) fn run_backup(
  source: &Connection,
  destination: &mut Connection,
  retry_budget: Duration,
) -> rusqlite::Result<BackupStepOutcome> {
  let step_busy = retry_budget.min(Duration::from_millis(RESTORE_BACKUP_RETRY_DELAY_MS));
  // Declared before the `Backup` so it drops after it: the transaction is
  // settled first, then the timeout is restored.
  let mut restore = BusyTimeoutRestore::new(destination);
  restore.busy_timeout(step_busy)?;
  let backup = Backup::new(source, &mut restore)?;
  let deadline = std::time::Instant::now() + retry_budget;
  loop {
    match backup.step(RESTORE_BACKUP_PAGES_PER_STEP)? {
      StepResult::Done => return Ok(BackupStepOutcome::Done),
      StepResult::Busy | StepResult::Locked => {
        let now = std::time::Instant::now();
        if now >= deadline {
          // Dropping `backup` abandons the destination transaction.
          return Ok(BackupStepOutcome::BusyExhausted);
        }
        let remaining = deadline.saturating_duration_since(now);
        std::thread::sleep(remaining.min(Duration::from_millis(RESTORE_BACKUP_RETRY_DELAY_MS)));
      }
      // `More`, and any future non-terminal variant: keep stepping. Only
      // `Done` is success.
      _ => {}
    }
  }
}

/// Copies `source` into `destination` through the SQLite Online Backup API
/// with verified `synchronous = FULL`, `busy_timeout`, `wal_checkpoint(TRUNCATE)`,
/// and a checked `.close()`. Shared by Step 13 (preserved pre-restore snapshot)
/// and exceptional recorded-artifact recovery.
pub(in crate::features::backup::restore_service) fn backup_to_fresh_file(
  source: &Connection,
  destination: &Path,
  retry_budget: Duration,
  label: &str,
) -> Result<(), String> {
  use crate::core::db::pragmas::{read_pragma, BUSY_TIMEOUT_MS, SYNCHRONOUS_FULL};

  let mut dest_conn = Connection::open_with_flags(
    destination,
    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
  )
  .map_err(|err| format!("{label} cannot be opened: {err}"))?;
  // The guard restores the connection's previous timeout on every exit path,
  // including the `?`s below (a stepped timeout must never outlive its step).
  let mut restore = BusyTimeoutRestore::new(&mut dest_conn);
  restore
    .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS as u64))
    .map_err(|err| format!("{label} busy timeout failed: {err}"))?;
  restore
    .execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON")
    .map_err(|err| format!("{label} settings failed: {err}"))?;
  let synchronous = read_pragma(&restore, "synchronous");
  if synchronous != Some(SYNCHRONOUS_FULL) {
    return Err(format!(
      "{label} did not take synchronous = FULL (got {synchronous:?})"
    ));
  }
  match run_backup(source, &mut restore, retry_budget) {
    Ok(BackupStepOutcome::Done) => {}
    Ok(BackupStepOutcome::BusyExhausted) => {
      return Err(format!("{label} stayed busy within the retry budget"));
    }
    Err(err) => return Err(format!("{label} failed: {err}")),
  }
  let checkpoint: (i64, i64, i64) = restore
    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
      Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })
    .map_err(|err| format!("{label} checkpoint failed: {err}"))?;
  if checkpoint.0 != 0 {
    return Err(format!("{label} checkpoint stayed busy ({})", checkpoint.0));
  }
  // The timeout is restored before the connection is consumed by `close`.
  drop(restore);
  dest_conn
    .close()
    .map_err(|(_, err)| format!("{label} did not close: {err}"))
}

/// Maps the SQLite primary result code: 13 is `SQLITE_FULL`, 8 is
/// `SQLITE_READONLY`.
fn primary_code(err: &rusqlite::Error) -> Option<i32> {
  match err {
    rusqlite::Error::SqliteFailure(inner, _) => Some(inner.extended_code & 0xff),
    _ => None,
  }
}

pub(super) fn is_full(err: &rusqlite::Error) -> bool {
  primary_code(err) == Some(13)
}

pub(super) fn is_readonly(err: &rusqlite::Error) -> bool {
  primary_code(err) == Some(8)
}

/// Proves the live database is the intact original after an abandoned copy.
pub(super) fn prove_original(
  live: &Path,
  original: &str,
  logger: &dyn crate::core::logging::Logger,
) -> bool {
  match prove_database(live, &[original], logger) {
    Ok(_) => true,
    Err(detail) => {
      logger.error(
        "The original database could not be proven after an abandoned restore copy",
        &[
          ("event", json!("restore_original_unproven")),
          ("detail", json!(detail)),
        ],
      );
      false
    }
  }
}
