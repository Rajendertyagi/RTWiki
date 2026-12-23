use super::super::models::InspectOutcome;
use super::super::validation::validate_backup_file;
use super::ledger::is_bare_name;
use crate::core::logging::Logger;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Candidate resolution and inspection
// ---------------------------------------------------------------------------

/// Resolves a client-supplied filename to a file inside the backups
/// directory (`resolveBackupCandidate`, `restore-service.ts:68-83`).
///
/// A path from a client is a request to *name* a file, not permission to
/// reach one. The name is taken as a basename first, so `..` and absolute
/// paths cannot even be expressed, and the containment test is then
/// re-applied with `path.relative` semantics rather than a prefix
/// comparison -- a prefix test does not hold at a drive root, which is
/// exactly where this data lives.
pub fn resolve_backup_candidate(
  data_dir: &Path,
  filename: &str,
) -> std::result::Result<PathBuf, String> {
  // The one bare-name contract, shared with the control ledger: a single
  // normal component, no separator, no colon (NTFS stream or drive prefix)
  // and no `.`/`..` traversal. `Path::file_name` is platform-dependent
  // (`a\b` is one component on Unix), so the contract is checked here once
  // for every caller instead of relying on the join below.
  if !is_bare_name(filename) {
    return Err(filename.to_string());
  }
  let dir = super::super::backup_service::backups_dir_for(data_dir);
  let resolved = dir.join(filename);
  let Ok(relative) = resolved.strip_prefix(&dir) else {
    return Err(filename.to_string());
  };
  // The containment proof is kept independent of the bare-name contract: Bun
  // checks `rel === '' || rel.startsWith('..') || isAbsolute(rel)` on the
  // string form, and this must still refuse a name if that contract ever
  // regresses.
  let relative_text = relative.to_string_lossy().replace('\\', "/");
  if relative.as_os_str().is_empty() || relative_text.starts_with("..") || relative.is_absolute() {
    return Err(filename.to_string());
  }
  Ok(resolved)
}

/// Validates a candidate without changing anything (`inspectBackup`,
/// `restore-service.ts:96-120`): the confirmation dialog shows the date,
/// the size and the verdict before the user commits.
///
/// There is deliberately no "is this the live database?" branch: the
/// candidate is always `backups/<filename>` and the live database is always
/// `data/rtwiki.sqlite`, so containment already makes the two disjoint.
pub fn inspect_backup(data_dir: &Path, filename: &str, logger: &dyn Logger) -> InspectOutcome {
  if data_dir.as_os_str().is_empty() {
    return InspectOutcome::Unavailable;
  }
  match resolve_backup_candidate(data_dir, filename) {
    Err(outside) => InspectOutcome::PathOutsideBackups(outside),
    Ok(path) => InspectOutcome::Validation(validate_backup_file(&path, logger)),
  }
}
