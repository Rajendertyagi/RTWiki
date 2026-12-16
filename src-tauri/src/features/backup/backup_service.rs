//! Backup creation (Phase 8 Round A) — port of
//! `src/server/backup/backup-service.ts`.
//!
//! One SQL statement -- `VACUUM INTO` -- against the live database on the
//! DB worker's connection. Chosen over a file copy because a copy of a WAL
//! database passes `integrity_check` while having lost committed data still
//! living in the `-wal` sidecar (see `docs/BACKUP_PLAN.md` §3.1).
//!
//! Three fixed slots, each owning one file and overwriting only itself.
//! There is deliberately no retention code: storage is bounded at three
//! files with nothing to configure, and each period can never overwrite
//! another.
//!
//! The write goes to a `.partial` file and is renamed onto the slot only
//! after `VACUUM INTO` completes. A backup that fails partway through
//! while overwriting a slot would destroy the previous good copy -- the
//! one needed precisely when backups are failing. Leftover `.partial`
//! files from a crash are swept at startup ([`sweep_partial_backups`]).
//!
//! `VACUUM INTO` runs as one DB-worker job, so it is never inside another
//! job's transaction (the worker serialises jobs) and never overlaps a
//! request's statements. It must still never be called from inside a
//! write transaction, exactly as the Bun comment requires.

use super::models::{
  BackupFailure, BackupOutcome, BackupSlot, BackupSlotFile, BACKUP_PARTIAL_SUFFIX,
};
use super::validation::count_attachments_awaiting_bytes;
use crate::core::config::BACKUPS_DIR;
use crate::core::db::pragmas::read_pragma;
use crate::core::db::DbWorker;
use crate::core::error::{CoreError, Result};
use crate::core::logging::Logger;
use rusqlite::params;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Bytes of headroom over the expected compacted output before a backup is
/// allowed. The compacted output is what has to fit -- not twice the
/// database: `VACUUM` documents "as much as twice the size of the original
/// database file", but that figure covers copying the vacuumed database back
/// over the original, a step `VACUUM INTO` omits. A 2x threshold would
/// refuse backups that would fit, and a user told their disk is full when it
/// is not stops backing up.
const FREE_SPACE_SLACK_BYTES: u64 = 16 * 1024 * 1024;

/// The backups directory beside the database (`backupsDirFor`,
/// `backup-service.ts:69-71`): `joinPaths(dataDir, BACKUPS_DIR)`.
pub fn backups_dir_for(data_dir: &Path) -> PathBuf {
  data_dir.join(BACKUPS_DIR)
}

/// `rtwiki-backup-<slot>` (`slotFilename`, `backup-service.ts:73-75`).
pub fn slot_filename(slot: BackupSlot) -> String {
  format!("{}{}", super::models::BACKUP_FILENAME_PREFIX, slot.as_str())
}

/// The slot's file inside the backups directory (`slotPath`,
/// `backup-service.ts:77-79`).
pub fn slot_path(data_dir: &Path, slot: BackupSlot) -> PathBuf {
  backups_dir_for(data_dir).join(slot_filename(slot))
}

/// The in-progress name (`partialPathFor`, `backup-service.ts:81-85`):
/// `VACUUM INTO` refuses a target that exists, so the backup is always
/// written here first and moved onto the slot on success.
pub fn partial_path_for(data_dir: &Path, slot: BackupSlot) -> PathBuf {
  let mut name = slot_path(data_dir, slot).into_os_string();
  name.push(BACKUP_PARTIAL_SUFFIX);
  PathBuf::from(name)
}

fn ensure_backups_dir(data_dir: &Path) -> std::io::Result<()> {
  std::fs::create_dir_all(backups_dir_for(data_dir))
}

/// A `SystemTime` as JavaScript's `toISOString()` renders a `Date`:
/// UTC, millisecond precision, `Z`.
fn iso_string(time: SystemTime) -> String {
  let date: chrono::DateTime<chrono::Utc> = time.into();
  date.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// Deletes every leftover `.partial` in the backups directory
/// (`sweepPartialBackups`, `backup-service.ts:144-173`).
///
/// "Delete on failure" does not cover a hard kill, and SQLite states that an
/// interrupted `VACUUM INTO` "might be incomplete and corrupt" -- so an
/// orphaned `.partial` is a corrupt file sitting where a backup belongs.
/// Called at startup, where a leftover from a previous crash is the expected
/// case. A `.partial` that cannot be removed is harmless and simply swept
/// again next startup; a directory that cannot be read at all is an error,
/// as Bun's `readdirSync` would throw.
pub fn sweep_partial_backups(data_dir: &Path, logger: &dyn Logger) -> std::io::Result<usize> {
  let dir = backups_dir_for(data_dir);
  if !dir.exists() {
    return Ok(0);
  }
  let mut removed = 0usize;
  for entry in std::fs::read_dir(&dir)? {
    let entry = entry?;
    let name = entry.file_name();
    if !name.to_string_lossy().ends_with(BACKUP_PARTIAL_SUFFIX) {
      continue;
    }
    if std::fs::remove_file(entry.path()).is_ok() {
      removed += 1;
    }
  }
  if removed > 0 {
    logger.info(
      "Removed incomplete backups from a previous run",
      &[("event", json!("backup_sweep")), ("removed", json!(removed))],
    );
  }
  Ok(removed)
}

/// Every slot, present or not, so the UI can show an empty state per
/// period (`listBackups`, `backup-service.ts:175-193`).
pub fn list_backups(data_dir: &Path) -> Vec<BackupSlotFile> {
  BackupSlot::all()
    .into_iter()
    .map(|slot| {
      let path = slot_path(data_dir, slot);
      let filename = slot_filename(slot);
      match std::fs::metadata(&path) {
        Ok(stat) => BackupSlotFile {
          slot,
          filename,
          path,
          byte_size: Some(stat.len()),
          modified_at: stat.modified().ok().map(iso_string),
        },
        Err(_) => BackupSlotFile {
          slot,
          filename,
          path,
          byte_size: None,
          modified_at: None,
        },
      }
    })
    .collect()
}

/// Bytes the compacted output is expected to need, as a necessary
/// condition (`expectedOutputBytes`, `backup-service.ts:91-112`).
///
/// `page_count - freelist_count` is the live content in pages, and the
/// compacted output cannot exceed it -- deleted pages are exactly what a
/// vacuum discards. Using the file size instead would be looser (it includes
/// the freelist) and would refuse backups that fit. A pragma read that fails
/// counts as 0, as Bun's per-read catch does.
async fn expected_output_bytes(worker: &DbWorker) -> u64 {
  let (page_size, page_count, freelist_count) = worker
    .submit(|conn| {
      let read = |pragma: &str| read_pragma(conn, pragma).unwrap_or(0);
      Ok((read("page_size"), read("page_count"), read("freelist_count")))
    })
    .await
    .unwrap_or((0, 0, 0));
  let page_size = if page_size != 0 { page_size } else { 4096 };
  let live = (page_count - freelist_count).max(0);
  (live as u64)
    .saturating_mul(page_size as u64)
    .saturating_add(FREE_SPACE_SLACK_BYTES)
}

/// Free bytes available to the caller on the volume holding `dir`, or
/// `None` when it cannot be determined. `None` is not a reason to refuse:
/// the write is attempted anyway and a genuine full disk is reported with
/// its own reason. Refusing on an unreadable stat would make backups stop
/// for a reason the user cannot act on.
#[cfg(windows)]
fn free_space_bytes(dir: &Path) -> Option<u64> {
  use std::os::windows::ffi::OsStrExt;

  #[link(name = "kernel32")]
  extern "system" {
    #[link_name = "GetDiskFreeSpaceExW"]
    fn get_disk_free_space_ex_w(
      directory_name: *const u16,
      free_bytes_available_to_caller: *mut u64,
      total_number_of_bytes: *mut u64,
      total_number_of_free_bytes: *mut u64,
    ) -> i32;
  }

  let wide: Vec<u16> = dir
    .as_os_str()
    .encode_wide()
    .chain(std::iter::once(0))
    .collect();
  let mut available: u64 = 0;
  let mut total: u64 = 0;
  let mut free: u64 = 0;
  let ok = unsafe {
    get_disk_free_space_ex_w(wide.as_ptr(), &mut available, &mut total, &mut free)
  };
  if ok == 0 {
    None
  } else {
    Some(available)
  }
}

/// Non-Windows: no portable free-space query here, so the precheck cannot
/// tell and proceeds -- the same outcome as Bun's `statfs` catch branch.
#[cfg(not(windows))]
fn free_space_bytes(_dir: &Path) -> Option<u64> {
  None
}

/// The free-space precheck (`hasRoomFor`, `backup-service.ts:114-125`).
fn has_room_for(bytes: u64, dir: &Path) -> bool {
  free_space_bytes(dir).is_none_or(|available| available >= bytes)
}

/// The SQLite message for the log, never a path
/// (`backup-service.ts:269`).
fn error_detail(err: &CoreError) -> String {
  match err {
    CoreError::Database(sqlite) => sqlite.to_string(),
    other => other.to_string(),
  }
}

/// The `code` Bun logs with a failed backup, when there is one. Bun reads a
/// `NodeJS.ErrnoException.code`; for a SQLite failure that is the SQLite
/// code name. Only `SQLITE_FULL` is mapped here -- it is the one the reason
/// classification depends on -- and other failures log no code rather than
/// a wrong one.
fn error_code(err: &CoreError) -> Option<&'static str> {
  match err {
    CoreError::Database(rusqlite::Error::SqliteFailure(code, _))
      if code.code == rusqlite::ErrorCode::DiskFull =>
    {
      Some("SQLITE_FULL")
    }
    _ => None,
  }
}

fn is_disk_full(err: &CoreError) -> bool {
  matches!(
    err,
    CoreError::Database(rusqlite::Error::SqliteFailure(code, _))
      if code.code == rusqlite::ErrorCode::DiskFull
  )
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
  match std::fs::remove_file(path) {
    Ok(()) => Ok(()),
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
    Err(err) => Err(err),
  }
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

  // Rename over an existing file replaces it on Windows (measured), which
  // is what makes the fixed-slot model work. If it fails, the safe state is
  // by construction: the slot was never touched, so the previous good
  // backup survives, and the orphaned `.partial` is swept next startup.
  if let Err(err) = std::fs::rename(&partial, &target) {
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

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn slot_paths_use_the_fixed_names_and_partial_suffix() {
    let dir = Path::new("C:/app/data");
    assert_eq!(
      backups_dir_for(dir),
      PathBuf::from("C:/app/data").join(BACKUPS_DIR)
    );
    assert_eq!(slot_filename(BackupSlot::Daily), "rtwiki-backup-daily");
    assert_eq!(
      slot_path(dir, BackupSlot::Weekly),
      backups_dir_for(dir).join("rtwiki-backup-weekly")
    );
    let partial = partial_path_for(dir, BackupSlot::Monthly);
    assert!(partial.to_string_lossy().ends_with(BACKUP_PARTIAL_SUFFIX));
    assert_eq!(
      partial,
      backups_dir_for(dir).join("rtwiki-backup-monthly.partial")
    );
  }

  #[test]
  fn room_check_proceeds_when_free_space_is_unknown_or_sufficient() {
    // Zero bytes always fit; an impossible request is refused only where
    // free space can actually be read.
    assert!(has_room_for(0, Path::new("C:/")));
    if free_space_bytes(Path::new("C:/")).is_some() {
      assert!(!has_room_for(u64::MAX, Path::new("C:/")));
    }
  }
}
