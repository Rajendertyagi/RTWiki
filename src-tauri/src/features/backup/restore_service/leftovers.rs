//! Startup assessment of what an interrupted restore leaves behind.
//!
//! A restore can leave a preserved pre-restore database, a staged candidate or a
//! partial copy. The control ledger is the durable operation record; this module
//! is only a file scan used to refuse a start that would silently create an
//! empty wiki when restore files exist without a live database.
//!
//! A successful restore deliberately keeps its pre-restore copy for manual
//! recovery, so the presence of `rtwiki.pre-restore-*` alone is not an error:
//! the deciding fact is whether the live database exists.

use super::file_ops::RESTORE_PARTIAL_FILENAME;
use super::staging::RESTORE_STAGING_FILENAME;
use crate::core::config::{DATABASE_FILENAME, PRE_RESTORE_FILENAME_PREFIX};
use std::path::{Path, PathBuf};

/// What a leftover file means for startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreLeftover {
  /// The live database exists: these are a completed restore's kept previous
  /// wiki (and possibly a stale staged candidate or partial copy). Reported,
  /// never deleted.
  Completed {
    pre_restore: Vec<PathBuf>,
    partial: Option<PathBuf>,
    staged: Option<PathBuf>,
  },
  /// No live database, but preserved, staged or partial files exist: an
  /// interrupted restore. Startup must refuse rather than create an empty
  /// wiki.
  Interrupted {
    pre_restore: Vec<PathBuf>,
    partial: Option<PathBuf>,
    staged: Option<PathBuf>,
  },
  /// Files disagree in a way that cannot be safely interpreted.
  Ambiguous {
    pre_restore: Vec<PathBuf>,
    partial: Option<PathBuf>,
    staged: Option<PathBuf>,
    detail: String,
  },
}

impl RestoreLeftover {
  pub fn pre_restore(&self) -> &[PathBuf] {
    match self {
      RestoreLeftover::Completed { pre_restore, .. } => pre_restore,
      RestoreLeftover::Interrupted { pre_restore, .. } => pre_restore,
      RestoreLeftover::Ambiguous { pre_restore, .. } => pre_restore,
    }
  }

  pub fn partial(&self) -> Option<&Path> {
    match self {
      RestoreLeftover::Completed { partial, .. } => partial.as_deref(),
      RestoreLeftover::Interrupted { partial, .. } => partial.as_deref(),
      RestoreLeftover::Ambiguous { partial, .. } => partial.as_deref(),
    }
  }

  pub fn staged(&self) -> Option<&Path> {
    match self {
      RestoreLeftover::Completed { staged, .. } => staged.as_deref(),
      RestoreLeftover::Interrupted { staged, .. } => staged.as_deref(),
      RestoreLeftover::Ambiguous { staged, .. } => staged.as_deref(),
    }
  }

  /// Whether startup must refuse to start.
  pub fn refuses_startup(&self) -> bool {
    matches!(
      self,
      RestoreLeftover::Interrupted { .. } | RestoreLeftover::Ambiguous { .. }
    )
  }
}

fn scan_restore_files(data_dir: &Path) -> (Vec<PathBuf>, Option<PathBuf>, Option<PathBuf>) {
  let mut pre_restore = Vec::new();
  let mut partial = None;
  let mut staged = None;
  let Ok(entries) = std::fs::read_dir(data_dir) else {
    return (pre_restore, partial, staged);
  };
  for entry in entries.flatten() {
    let name = entry.file_name();
    let name = name.to_string_lossy();
    if name.starts_with(PRE_RESTORE_FILENAME_PREFIX) {
      pre_restore.push(entry.path());
    } else if name == RESTORE_PARTIAL_FILENAME {
      partial = Some(entry.path());
    } else if name == RESTORE_STAGING_FILENAME {
      staged = Some(entry.path());
    }
  }
  pre_restore.sort();
  (pre_restore, partial, staged)
}

/// Prefix of recovery quarantine directories created beside the live database.
pub const RESTORE_QUARANTINE_PREFIX: &str = "rtwiki.restore-quarantine-";

/// The artifacts that mean an interrupted restore may have pinned or
/// half-written live files: a quarantine directory (with the files it holds), a
/// staged candidate, or a partial copy. A kept pre-restore snapshot is
/// deliberately not one of them: a completed restore keeps it on purpose and it
/// pins nothing at the live path.
fn is_unresolved_artifact(name: &str) -> bool {
  name == RESTORE_PARTIAL_FILENAME
    || name == RESTORE_STAGING_FILENAME
    || name.starts_with(RESTORE_QUARANTINE_PREFIX)
}

/// Whether unresolved restore evidence exists on disk, independent of the
/// control ledger. Startup decides with this before it opens SQLite: when the
/// ledger cannot be read or is missing, these artifacts are the only sign that
/// an unfinished quarantine may have pinned live files byte-for-byte.
///
/// `Err` when the directory exists but cannot be inspected: the caller treats
/// that as uncertainty (evidence may exist), never as its absence. A directory
/// that does not exist yet (a first run before it is created) holds no
/// artifacts, so `NotFound` is a definite "no evidence", not a failure.
pub fn has_unresolved_restore_evidence(data_dir: &Path) -> Result<bool, String> {
  let entries = match std::fs::read_dir(data_dir) {
    Ok(entries) => entries,
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
    Err(err) => return Err(format!("the data directory cannot be listed: {err}")),
  };
  for entry in entries {
    let entry = entry.map_err(|err| format!("the data directory cannot be listed: {err}"))?;
    let name = entry.file_name();
    if is_unresolved_artifact(&name.to_string_lossy()) {
      return Ok(true);
    }
  }
  Ok(false)
}

/// Whether `data_dir` contains any restore artifact (preserved snapshot,
/// partial copy, staged candidate, or quarantine directory) regardless of
/// whether the live database exists. Used by startup reconciliation to detect
/// lost control-ledger history (C4).
pub fn has_any_restore_artifacts(data_dir: &Path) -> bool {
  let Ok(entries) = std::fs::read_dir(data_dir) else {
    return false;
  };
  for entry in entries.flatten() {
    let name = entry.file_name();
    let name = name.to_string_lossy();
    if name.starts_with(PRE_RESTORE_FILENAME_PREFIX) || is_unresolved_artifact(&name) {
      return true;
    }
  }
  false
}

/// Inspects `data_dir` for files a restore leaves behind. `None` when there is
/// nothing to report. File scan only: the control ledger is the durable
/// operation record.
pub fn assess_restore_leftovers(data_dir: &Path) -> Option<RestoreLeftover> {
  if data_dir.as_os_str().is_empty() {
    return None;
  }
  let (pre_restore, partial, staged) = scan_restore_files(data_dir);
  let has_files = !pre_restore.is_empty() || partial.is_some() || staged.is_some();
  if !has_files {
    return None;
  }
  let live = data_dir.join(DATABASE_FILENAME).is_file();
  if live {
    Some(RestoreLeftover::Completed {
      pre_restore,
      partial,
      staged,
    })
  } else {
    Some(RestoreLeftover::Interrupted {
      pre_restore,
      partial,
      staged,
    })
  }
}

fn files_list(leftover: &RestoreLeftover) -> String {
  let mut files: Vec<String> = leftover
    .pre_restore()
    .iter()
    .map(|path| path.display().to_string())
    .collect();
  if let Some(partial) = leftover.partial() {
    files.push(partial.display().to_string());
  }
  if let Some(staged) = leftover.staged() {
    files.push(staged.display().to_string());
  }
  files.join("\n  ")
}

/// The user-facing message for an interrupted restore: what is on disk, why
/// RTWiki will not continue, and the two ways out.
pub fn interrupted_restore_message(leftover: &RestoreLeftover) -> String {
  format!(
    "A database restore did not finish: the live database is missing, but restore files exist:\n  {}\n\nRTWiki will not start on an empty database. Recover the exact recorded pre-restore artifact from the restore control ledger (or restore a verified backup) and start again.",
    files_list(leftover)
  )
}

/// The user-facing message for a journal/files disagreement.
pub fn ambiguous_restore_message(leftover: &RestoreLeftover) -> String {
  let detail = match leftover {
    RestoreLeftover::Ambiguous { detail, .. } => detail.as_str(),
    _ => "restore files were found in an unexpected state",
  };
  format!(
    "A database restore left records that disagree: {detail}.\n\nThe files found are:\n  {}\n\nRTWiki will not start until this is resolved. Check that data/rtwiki.sqlite is your wiki. Keep a copy of everything before changing it.",
    files_list(leftover)
  )
}
