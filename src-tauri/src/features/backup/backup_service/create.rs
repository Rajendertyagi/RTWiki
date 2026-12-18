use super::super::models::{BackupFailure, BackupOutcome, BackupSlot};
use super::super::validation::{count_attachments_awaiting_bytes, quick_check_file};
use super::gate::backup_gate;
use super::paths::{backups_dir_for, ensure_backups_dir, partial_path_for, slot_path};
use super::space::{
  error_code, error_detail, expected_output_bytes, has_room_for, is_disk_full, remove_if_present,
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

/// How long the read-only VACUUM connection waits on a lock before reporting
/// `SQLITE_BUSY`. A backup is a background convenience: waiting forever on a
/// checkpoint or schema lock would hold the backup gate -- and thus a restore
/// or quit that waits on it -- for an unbounded time. Five seconds is long
/// enough to ride out an ordinary checkpoint, and a busy result is reported as
/// a classified failure, never thrown.
const BACKUP_BUSY_TIMEOUT_MS: u64 = 5_000;

/// Renames `from` onto `to`, retrying a transient sharing violation.
pub(super) async fn rename_with_retry(
  from: &Path,
  to: &Path,
  attempts: u32,
  delay: Duration,
) -> std::io::Result<()> {
  let attempts = attempts.max(1);
  let mut last_error = None;
  for attempt in 0..attempts {
    match std::fs::rename(from, to) {
      Ok(()) => return Ok(()),
      Err(error) => {
        last_error = Some(error);
        if attempt + 1 < attempts {
          tokio::time::sleep(delay).await;
        }
      }
    }
  }
  Err(last_error.unwrap_or_else(|| std::io::Error::other("rename made no attempt")))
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
/// database file open on Windows. Both the registration and the interrupt
/// handle are cleared here, inside the blocking task, so a cancelled async
/// caller cannot leave them behind.
fn vacuum_into_slot(db_path: &Path, target: &Path) -> rusqlite::Result<()> {
  let conn = open_vacuum_connection(db_path)?;
  let activity = backup_gate().vacuum_activity();
  let interrupt = backup_gate().install_interrupt(conn.get_interrupt_handle());
  let result = conn
    .execute(
      "VACUUM INTO ?1",
      params![target.to_string_lossy().to_string()],
    )
    .map(|_| ());
  // Dropped before the caller verifies and renames: on Windows an open handle
  // would make the rename fail with a sharing violation.
  drop(conn);
  backup_gate().clear_interrupt(interrupt);
  drop(activity);
  result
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
  // the gate a restore or quit interrupts and waits on.
  let _gate = backup_gate().acquire().await;

  // A one-file backup cannot include bytes that still live in
  // `data/attachments/`. Refuse rather than produce a backup that looks
  // complete and is not; the migration resolves on the next boot.
  let awaiting = worker
    .submit(|conn| Ok(count_attachments_awaiting_bytes(conn)))
    .await?;
  if awaiting > 0 {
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

  if let Err(err) = ensure_backups_dir(data_dir) {
    return Ok(BackupOutcome::Err {
      reason: BackupFailure::Unavailable,
      detail: Some(err.to_string()),
    });
  }

  let dir = backups_dir_for(data_dir);
  if !has_room_for(expected_output_bytes(worker).await, &dir) {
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
  remove_if_present(&partial).map_err(CoreError::Io)?;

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
    .map_err(|join| {
      CoreError::Io(std::io::Error::other(format!(
        "backup vacuum task failed: {join}"
      )))
    })?
    .map_err(CoreError::Database);

  if let Err(err) = vacuum {
    let _ = std::fs::remove_file(&partial);
    let detail = error_detail(&err);
    let mut context = vec![
      ("event", json!("backup_failed")),
      ("slot", json!(slot.as_str())),
      ("detail", json!(detail.clone())),
    ];
    if let Some(code) = error_code(&err) {
      context.push(("code", json!(code)));
    }
    logger.error("Backup failed", &context);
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
  match checked {
    Ok(Ok(true)) => {}
    Ok(Ok(false)) | Ok(Err(_)) | Err(_) => {
      let _ = std::fs::remove_file(&partial);
      return Ok(BackupOutcome::Err {
        reason: BackupFailure::WriteFailed,
        detail: Some("the new backup failed PRAGMA quick_check".to_string()),
      });
    }
  }

  // Rename over an existing file replaces it on Windows (measured), which
  // is what makes the fixed-slot model work. If it fails, the safe state is
  // by construction: the slot was never touched, so the previous good
  // backup survives, and the orphaned `.partial` is swept next startup.
  if let Err(err) = rename_with_retry(
    &partial,
    &target,
    SLOT_RENAME_ATTEMPTS,
    SLOT_RENAME_RETRY_DELAY,
  )
  .await
  {
    let _ = std::fs::remove_file(&partial);
    return Ok(BackupOutcome::Err {
      reason: BackupFailure::WriteFailed,
      detail: Some(err.to_string()),
    });
  }

  let byte_size = std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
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
