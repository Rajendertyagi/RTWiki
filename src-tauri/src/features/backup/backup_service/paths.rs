use super::super::models::{
  BackupSlot, BackupSlotFile, BackupSnapshotFile, BACKUP_FILENAME_PREFIX, BACKUP_PARTIAL_SUFFIX,
};
use crate::core::config::{BACKUPS_DIR, PRE_PRESET_SNAPSHOT_PREFIX, PRE_PRESET_SNAPSHOT_SUFFIX};
use crate::core::logging::Logger;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The backups directory beside the database (`backupsDirFor`,
/// `backup-service.ts:69-71`): `joinPaths(dataDir, BACKUPS_DIR)`.
pub fn backups_dir_for(data_dir: &Path) -> PathBuf {
  data_dir.join(BACKUPS_DIR)
}

/// `rtwiki-backup-<slot>` (`slotFilename`, `backup-service.ts:73-75`).
pub fn slot_filename(slot: BackupSlot) -> String {
  format!("{}{}", BACKUP_FILENAME_PREFIX, slot.as_str())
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

pub(super) fn ensure_backups_dir(data_dir: &Path) -> std::io::Result<()> {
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
  // Match the open directly instead of pre-checking `exists`: the check
  // would race the filesystem, and a missing directory is simply nothing
  // to sweep. Every other failure (permissions, a file where the
  // directory belongs) still propagates, as Bun's `readdirSync` would
  // throw.
  let entries = match std::fs::read_dir(&dir) {
    Ok(entries) => entries,
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
    Err(err) => return Err(err),
  };
  let mut removed = 0usize;
  for entry in entries {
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
      &[
        ("event", json!("backup_sweep")),
        ("removed", json!(removed)),
      ],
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

/// Every pre-preset timetable snapshot in the backups directory, newest
/// first. The file time decides, with the timestamped name as a tie-break (a
/// same-millisecond collision appends `-2`, which sorts before the base name,
/// so the name alone is not a reliable order). An unreadable directory lists
/// nothing -- the overview then shows no snapshots rather than failing.
pub fn list_pre_preset_snapshots(data_dir: &Path) -> Vec<BackupSnapshotFile> {
  let Ok(entries) = std::fs::read_dir(backups_dir_for(data_dir)) else {
    return Vec::new();
  };
  let mut snapshots: Vec<BackupSnapshotFile> = entries
    .filter_map(|entry| entry.ok())
    .filter_map(|entry| {
      let filename = entry.file_name().to_string_lossy().into_owned();
      if !filename.starts_with(PRE_PRESET_SNAPSHOT_PREFIX)
        || !filename.ends_with(PRE_PRESET_SNAPSHOT_SUFFIX)
      {
        return None;
      }
      let stat = entry.metadata().ok()?;
      if !stat.is_file() {
        return None;
      }
      Some(BackupSnapshotFile {
        filename,
        path: entry.path(),
        byte_size: stat.len(),
        modified_at: stat.modified().ok().map(iso_string),
      })
    })
    .collect();
  snapshots.sort_by(|a, b| {
    b.modified_at
      .cmp(&a.modified_at)
      .then_with(|| b.filename.cmp(&a.filename))
  });
  snapshots
}
