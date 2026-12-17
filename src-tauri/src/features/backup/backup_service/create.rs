use super::paths::{backups_dir_for, ensure_backups_dir, partial_path_for, slot_path};
use super::space::{
  error_code, error_detail, expected_output_bytes, has_room_for, is_disk_full, remove_if_present,
};
use super::super::models::{BackupFailure, BackupOutcome, BackupSlot};
use super::super::validation::{count_attachments_awaiting_bytes, quick_check_file};
use crate::core::db::DbWorker;
use crate::core::error::{CoreError, Result};
use crate::core::logging::Logger;
use rusqlite::params;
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

/// Serialises backup creation in this process.
///
/// Bun's `VACUUM INTO` is synchronous on its single event loop, so the
/// remove-partial / vacuum / rename sequence is atomic there: no second
/// request can delete the first one's `.partial` between those steps. In
/// Rust the VACUUM awaits on the DB worker, so without this gate two
/// concurrent backups of the same slot could interleave their filesystem
/// steps and make both fail (the second removes the first's in-progress
/// file, then the first's rename finds nothing). The DB worker already
/// serialises the SQL itself; this gate extends that to the file dance
/// around it. Backups are rare, so process-wide serialisation costs
/// nothing real.
fn backup_gate() -> &'static tokio::sync::Mutex<()> {
  static GATE: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
  GATE.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Takes one slot's backup (`createBackup`, `backup-service.ts:211-306`).
///
/// Returns `Ok(Err(..))` for every classified backup failure and
/// `Err(CoreError)` only when the database worker itself cannot run a step
/// the Bun implementation does not catch (the equivalent of `getDb()`
/// throwing).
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

  let _gate = backup_gate().lock().await;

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

  // `VACUUM INTO` is not a write on the source, so it takes no write lock
  // and leaves concurrent readers and WAL writers alone. It is immune to
  // `incremental_vacuum`, which truncates the main file in this database's
  // `auto_vacuum = INCREMENTAL` mode -- the pragma appears only in a
  // comment at `database/index.ts` and is never called. Do not add a call
  // here: a file-copy backup would be reading a shrinking file, and this
  // one would not.
  let vacuum = {
    let partial = partial.clone();
    worker
      .submit(move |conn| {
        let target = partial.to_string_lossy().to_string();
        conn
          .execute("VACUUM INTO ?1", params![target])
          .map(|_| ())
          .map_err(CoreError::Database)
      })
      .await
  };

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
