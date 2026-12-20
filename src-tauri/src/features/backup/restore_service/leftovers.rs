//! Startup assessment of what an interrupted restore leaves behind.
//!
//! A restore stages the selected backup as `rtwiki.restore-candidate`, then
//! renames the live database aside (`rtwiki.pre-restore-*`) and copies the
//! staged artifact into place through `rtwiki.restore-partial`. A crash can
//! therefore leave a staged candidate, preserved files and a partial copy --
//! and possibly **no live database**. SQLite happily creates and migrates an
//! empty database at the live path, so without this check the next start
//! would come up as an empty wiki and report a clean run -- the previous
//! wiki would still be on disk but nothing would ever say so.
//!
//! A successful restore deliberately keeps its pre-restore copy for manual
//! recovery, so the presence of `rtwiki.pre-restore-*` alone is not an error:
//! the deciding fact is whether the live database exists. The same rule
//! covers a stale staged candidate or partial copy: reported when the live
//! database exists, fatal when it does not.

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
}

impl RestoreLeftover {
  pub fn pre_restore(&self) -> &[PathBuf] {
    match self {
      RestoreLeftover::Completed { pre_restore, .. } => pre_restore,
      RestoreLeftover::Interrupted { pre_restore, .. } => pre_restore,
    }
  }

  pub fn partial(&self) -> Option<&Path> {
    match self {
      RestoreLeftover::Completed { partial, .. } => partial.as_deref(),
      RestoreLeftover::Interrupted { partial, .. } => partial.as_deref(),
    }
  }

  pub fn staged(&self) -> Option<&Path> {
    match self {
      RestoreLeftover::Completed { staged, .. } => staged.as_deref(),
      RestoreLeftover::Interrupted { staged, .. } => staged.as_deref(),
    }
  }
}

/// Inspects `data_dir` for files a restore leaves behind. `None` when there is
/// nothing to report (or the directory cannot be read, which is not this
/// check's failure to raise -- the database open reports it).
pub fn assess_restore_leftovers(data_dir: &Path) -> Option<RestoreLeftover> {
  if data_dir.as_os_str().is_empty() {
    return None;
  }
  let entries = std::fs::read_dir(data_dir).ok()?;
  let mut pre_restore = Vec::new();
  let mut partial = None;
  let mut staged = None;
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
  if pre_restore.is_empty() && partial.is_none() && staged.is_none() {
    return None;
  }
  pre_restore.sort();
  if data_dir.join(DATABASE_FILENAME).is_file() {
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

/// The user-facing message for an interrupted restore: what is on disk, why
/// RTWiki will not continue, and the two ways out.
pub fn interrupted_restore_message(leftover: &RestoreLeftover) -> String {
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
  format!(
    "A database restore did not finish: the live database is missing, but a preserved copy exists:\n  {}\n\nRTWiki will not start on an empty database. Rename the newest preserved file back to data/rtwiki.sqlite (or restore a backup) and start again.",
    files.join("\n  ")
  )
}
