use super::super::ledger::{ControlLedger, ManifestEntry};
use super::super::native::restore_into_destination_file;
use super::super::types::with_suffix;
use super::{timestamp, LIVE_DATABASE_SUFFIXES, LIVE_PATH_QUARANTINE_SUBDIR};
use crate::core::config::DATABASE_FILENAME;
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

/// The manifest of the files that would be quarantined now: every existing
/// live database file with its exact identity. The complete associated set
/// (database, WAL, shared memory and rollback journal) is included, so a hot
/// journal always moves into the quarantine together with its database.
pub(super) fn current_live_manifest(data_dir: &Path) -> Result<Vec<ManifestEntry>, String> {
  let live = data_dir.join(DATABASE_FILENAME);
  file_manifest(
    LIVE_DATABASE_SUFFIXES
      .iter()
      .map(|suffix| with_suffix(&live, suffix))
      .filter(|path| path.is_file()),
  )
}

/// The exact identity (bare name, size, SHA-256) of each given file.
fn file_manifest(files: impl IntoIterator<Item = PathBuf>) -> Result<Vec<ManifestEntry>, String> {
  let mut manifest = Vec::new();
  for path in files {
    let (size, sha256) = super::super::file_ops::file_size_and_sha256(&path)
      .map_err(|err| format!("{} cannot be hashed: {err}", path.display()))?;
    manifest.push(ManifestEntry {
      name: path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default(),
      size,
      sha256,
    });
  }
  Ok(manifest)
}

/// A name in `directory` that does not exist yet: the source's name, then
/// `name.1`, `name.2`, ... so a second leftover generation never overwrites the
/// first preserved one.
fn unique_preserved_name(directory: &Path, source: &Path) -> String {
  let base = source
    .file_name()
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_default();
  let mut name = base.clone();
  let mut counter = 1;
  while directory.join(&name).exists() {
    name = format!("{base}.{counter}");
    counter += 1;
  }
  name
}

/// Preserves every file left at the live path into `quarantine/live-path`,
/// then records the exceptional-recovery phase with the exact identity of
/// everything preserved. Nothing is deleted: a file that cannot be moved
/// refuses the recovery, and a crash between a move and the record is adopted
/// by identity on the next attempt.
pub(super) fn preserve_live_path_files(
  ledger: &ControlLedger,
  operation_id: &str,
  data_dir: &Path,
  quarantine: &Path,
) -> Result<(), String> {
  let subdir = quarantine.join(LIVE_PATH_QUARANTINE_SUBDIR);
  std::fs::create_dir_all(&subdir)
    .map_err(|err| format!("the recovery live-path quarantine cannot be created: {err}"))?;
  let live = data_dir.join(DATABASE_FILENAME);
  // The same complete associated set as the quarantine plan: a rollback
  // journal left beside the freshly restored database could be replayed over
  // it on the next open.
  for suffix in LIVE_DATABASE_SUFFIXES {
    let source = with_suffix(&live, suffix);
    if !source.exists() {
      continue;
    }
    if !source.is_file() {
      return Err(format!(
        "the live-path entry {} is not a file; refusing to recover over it (nothing was deleted)",
        source.display()
      ));
    }
    let name = unique_preserved_name(&subdir, &source);
    std::fs::rename(&source, subdir.join(&name)).map_err(|err| {
      format!(
        "the live-path file {} could not be preserved into the quarantine ({err}); nothing was deleted",
        source.display()
      )
    })?;
  }
  let entries = file_manifest(
    std::fs::read_dir(&subdir)
      .map_err(|err| format!("the recovery live-path quarantine cannot be listed: {err}"))?
      .flatten()
      .map(|entry| entry.path()),
  )?;
  let recorded = ledger
    .record_recovery(operation_id, &entries, &timestamp())
    .map_err(|err| err.0)?;
  verify_preserved_files(&subdir, &recorded)
}

/// Every recorded preserved file is present with its recorded identity, and
/// the `live-path` quarantine holds nothing that was not recorded.
pub(super) fn verify_preserved_files(
  directory: &Path,
  manifest: &[ManifestEntry],
) -> Result<(), String> {
  for entry in manifest {
    let path = directory.join(&entry.name);
    let (size, sha256) = super::super::file_ops::file_size_and_sha256(&path).map_err(|err| {
      format!(
        "the preserved live-path file {} is missing ({err})",
        entry.name
      )
    })?;
    if size != entry.size || sha256 != entry.sha256 {
      return Err(format!(
        "the preserved live-path file {} does not match its recorded identity",
        entry.name
      ));
    }
  }
  let recorded: Vec<&str> = manifest.iter().map(|entry| entry.name.as_str()).collect();
  for entry in std::fs::read_dir(directory)
    .map_err(|err| format!("the recovery live-path quarantine cannot be listed: {err}"))?
    .flatten()
  {
    let name = entry.file_name().to_string_lossy().into_owned();
    if !recorded.contains(&name.as_str()) {
      return Err(format!(
        "the recovery live-path quarantine holds an unrecorded file ({name})"
      ));
    }
  }
  Ok(())
}

/// Whether every manifest file is already in `directory` with its recorded
/// identity (an interrupted quarantine that completed its moves).
pub(super) fn manifest_complete(
  directory: &Path,
  manifest: &[ManifestEntry],
) -> Result<bool, String> {
  for entry in manifest {
    let path = directory.join(&entry.name);
    if !path.is_file() {
      return Ok(false);
    }
    let (size, sha256) = super::super::file_ops::file_size_and_sha256(&path)
      .map_err(|err| format!("a quarantined file cannot be hashed: {err}"))?;
    if size != entry.size || sha256 != entry.sha256 {
      return Ok(false);
    }
  }
  Ok(true)
}

/// Moves each manifest file from the data directory into the quarantine:
/// already-present files are kept, missing ones are moved, and a source whose
/// identity is not the recorded one is refused (never quarantine a different
/// file). Extra files in the quarantine are refused.
pub(super) fn quarantine_files(
  data_dir: &Path,
  quarantine: &Path,
  manifest: &[ManifestEntry],
) -> Result<(), String> {
  for entry in manifest {
    let target = quarantine.join(&entry.name);
    if target.is_file() {
      continue;
    }
    let source = data_dir.join(&entry.name);
    if !source.is_file() {
      return Err(format!(
        "the recorded file {} is missing from both the data directory and the quarantine",
        entry.name
      ));
    }
    let (size, sha256) = super::super::file_ops::file_size_and_sha256(&source)
      .map_err(|err| format!("a live database file cannot be hashed: {err}"))?;
    if size != entry.size || sha256 != entry.sha256 {
      return Err(format!(
        "the live file {} changed since the quarantine was planned; refusing to move it",
        entry.name
      ));
    }
    std::fs::rename(&source, &target).map_err(|err| {
      format!(
        "the live file {} could not be quarantined: {err}",
        entry.name
      )
    })?;
  }
  let recorded: Vec<&str> = manifest.iter().map(|entry| entry.name.as_str()).collect();
  let entries = std::fs::read_dir(quarantine)
    .map_err(|err| format!("the recovery quarantine cannot be listed: {err}"))?;
  for entry in entries.flatten() {
    let name = entry.file_name().to_string_lossy().into_owned();
    // The live-path subdirectory is verified against its own recorded
    // manifest; it is never part of the quarantine manifest.
    if name == LIVE_PATH_QUARANTINE_SUBDIR {
      continue;
    }
    if !recorded.contains(&name.as_str()) {
      return Err(format!(
        "the recovery quarantine holds an unexpected file ({name}) that is not in the recorded manifest"
      ));
    }
  }
  Ok(())
}

/// Every recorded file is present with its recorded size and hash, and no
/// unexpected extra files exist in the quarantine directory (checked even when
/// resuming an already-complete quarantine).
pub(super) fn verify_manifest(directory: &Path, manifest: &[ManifestEntry]) -> Result<(), String> {
  for entry in manifest {
    let path = directory.join(&entry.name);
    let (size, sha256) = super::super::file_ops::file_size_and_sha256(&path).map_err(|err| {
      format!(
        "the quarantine does not hold the recorded file {} ({err})",
        entry.name
      )
    })?;
    if size != entry.size || sha256 != entry.sha256 {
      return Err(format!(
        "the quarantine file {} does not match its recorded identity",
        entry.name
      ));
    }
  }
  let recorded: Vec<&str> = manifest.iter().map(|entry| entry.name.as_str()).collect();
  let entries = std::fs::read_dir(directory)
    .map_err(|err| format!("the recovery quarantine cannot be listed: {err}"))?;
  for entry in entries.flatten() {
    let name = entry.file_name().to_string_lossy().into_owned();
    // The live-path subdirectory is verified against its own recorded
    // manifest; it is never part of the quarantine manifest.
    if name == LIVE_PATH_QUARANTINE_SUBDIR {
      continue;
    }
    if !recorded.contains(&name.as_str()) {
      return Err(format!(
        "the recovery quarantine holds an unexpected file ({name}) that is not in the recorded manifest"
      ));
    }
  }
  Ok(())
}

/// Restores `preserved` into `destination` through the Backup API. The
/// destination is opened (or created) but never deleted: an interrupted
/// attempt's file is overwritten transactionally.
pub(super) fn restore_snapshot_into(preserved: &Path, destination: &Path) -> Result<(), String> {
  let source = Connection::open_with_flags(preserved, OpenFlags::SQLITE_OPEN_READ_ONLY)
    .map_err(|err| format!("the recorded database cannot be opened: {err}"))?;
  restore_into_destination_file(
    &source,
    destination,
    std::time::Duration::from_millis(crate::core::config::RESTORE_BACKUP_RETRY_BUDGET_MS),
    "the recovery destination",
  )
}
