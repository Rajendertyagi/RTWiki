use super::super::ledger::{ControlLedger, ManifestEntry};
use super::super::types::with_suffix;
use super::{timestamp, LIVE_DATABASE_SUFFIXES, LIVE_PATH_QUARANTINE_SUBDIR};
use crate::core::config::DATABASE_FILENAME;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Checks whether `path` is a regular file, distinguishing a genuinely absent
/// entry (`Ok(false)`) from non-file entries (`Err`) and permission/I/O errors
/// (`Err`).
fn is_existing_file(path: &Path) -> Result<bool, String> {
  match std::fs::metadata(path) {
    Ok(meta) if meta.is_file() => Ok(true),
    Ok(_) => Err(format!(
      "{} is not a regular file; refusing to treat it as absent",
      path.display()
    )),
    Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
    Err(err) => Err(format!("{} cannot be inspected: {err}", path.display())),
  }
}

/// Lists every entry path inside `directory`, propagating directory-entry errors
/// instead of silently skipping unreadable entries.
fn read_dir_entries(directory: &Path, label: &str) -> Result<Vec<std::fs::DirEntry>, String> {
  let reader =
    std::fs::read_dir(directory).map_err(|err| format!("{label} cannot be listed: {err}"))?;
  let mut out = Vec::new();
  for entry in reader {
    out.push(entry.map_err(|err| format!("{label} entry cannot be read: {err}"))?);
  }
  Ok(out)
}

/// The manifest of the files that would be quarantined now: every existing
/// live database file with its exact identity. The complete associated set
/// (database, WAL, shared memory and rollback journal) is included, so a hot
/// journal always moves into the quarantine together with its database.
pub(super) fn current_live_manifest(data_dir: &Path) -> Result<Vec<ManifestEntry>, String> {
  let live = data_dir.join(DATABASE_FILENAME);
  let mut existing = Vec::new();
  for suffix in LIVE_DATABASE_SUFFIXES {
    let path = with_suffix(&live, suffix);
    if is_existing_file(&path)? {
      existing.push(path);
    }
  }
  file_manifest(existing)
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
fn unique_preserved_name(directory: &Path, source: &Path) -> Result<String, String> {
  let base = source
    .file_name()
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_default();
  let mut name = base.clone();
  let mut counter = 1;
  loop {
    let candidate = directory.join(&name);
    match candidate.try_exists() {
      Ok(true) => {
        name = format!("{base}.{counter}");
        counter += 1;
      }
      Ok(false) => return Ok(name),
      Err(err) => {
        return Err(format!(
          "{} cannot be inspected: {err}",
          candidate.display()
        ));
      }
    }
  }
}

/// Preserves every file left at the live path into `quarantine/live-path`,
/// then records the exceptional-recovery phase with the exact identity of
/// everything preserved. Nothing is deleted: a file that cannot be moved
/// refuses the recovery, and a crash between a move and the record is adopted
/// by identity on the next attempt.
///
/// **Preservation-sink contract:** Unlike `quarantine/` itself (which rejects
/// unexpected files), `quarantine/live-path/` is a preservation sink so files
/// moved before a crash but not yet recorded remain recoverable on resume.
/// Entries in `quarantine/live-path/` never influence recovery-source
/// selection (which reads `preserved_*` strictly from the control ledger) and
/// never overwrite existing files (`unique_preserved_name`) or existing
/// recorded identities (`record_recovery` aborts on any identity mismatch).
/// Post-persistence verification (`verify_preserved_files`) runs after every
/// merge.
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
    let meta = match std::fs::metadata(&source) {
      Ok(meta) => meta,
      Err(err) if err.kind() == ErrorKind::NotFound => continue,
      Err(err) => {
        return Err(format!(
          "the live-path entry {} cannot be inspected ({err}); nothing was deleted",
          source.display()
        ));
      }
    };
    if !meta.is_file() {
      return Err(format!(
        "the live-path entry {} is not a file; refusing to recover over it (nothing was deleted)",
        source.display()
      ));
    }
    let name = unique_preserved_name(&subdir, &source)?;
    std::fs::rename(&source, subdir.join(&name)).map_err(|err| {
      format!(
        "the live-path file {} could not be preserved into the quarantine ({err}); nothing was deleted",
        source.display()
      )
    })?;
  }
  let dir_entries = read_dir_entries(&subdir, "the recovery live-path quarantine")?;
  let entries = file_manifest(dir_entries.into_iter().map(|entry| entry.path()))?;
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
  for entry in read_dir_entries(directory, "the recovery live-path quarantine")? {
    let name = entry.file_name().to_string_lossy().into_owned();
    if !recorded.contains(&name.as_str()) {
      return Err(format!(
        "the recovery live-path quarantine holds an unrecorded file ({name})"
      ));
    }
  }
  Ok(())
}

/// Ensures every recorded manifest file is present in `quarantine` with its
/// recorded size and SHA-256 (hashing each file at most once per call) and
/// that no unexpected extra files exist in `quarantine` (checked even on
/// resume). Already-present files with mismatched identity are refused instead
/// of overwritten.
pub(super) fn ensure_quarantined_and_verified(
  data_dir: &Path,
  quarantine: &Path,
  manifest: &[ManifestEntry],
) -> Result<(), String> {
  for entry in manifest {
    let target = quarantine.join(&entry.name);
    if is_existing_file(&target)? {
      let (size, sha256) = super::super::file_ops::file_size_and_sha256(&target)
        .map_err(|err| format!("a quarantined file cannot be hashed: {err}"))?;
      if size != entry.size || sha256 != entry.sha256 {
        return Err(format!(
          "the quarantine file {} does not match its recorded identity",
          entry.name
        ));
      }
      continue;
    }
    let source = data_dir.join(&entry.name);
    if !is_existing_file(&source)? {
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
  for entry in read_dir_entries(quarantine, "the recovery quarantine")? {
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
