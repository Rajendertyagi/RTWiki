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
//! P1.4 adds the restore journal ([`super::operation`]): it records what the
//! operation was doing when it last updated. The journal says what was
//! attempted, the files say what exists, and the two are combined:
//!
//! - they **agree** (no live database and preserved files, or a live database
//!   with a settled operation) -> the usual report or refusal;
//! - they **disagree** (a journal that says files were being replaced while a
//!   live database exists, a terminal journal with no live database, an
//!   unreadable journal beside restore files) -> [`RestoreLeftover::Ambiguous`],
//!   and startup refuses rather than guessing which one is true.
//!
//! A successful restore deliberately keeps its pre-restore copy for manual
//! recovery, so the presence of `rtwiki.pre-restore-*` alone is not an error:
//! the deciding fact is whether the live database exists. The same rule
//! covers a stale staged candidate or partial copy: reported when the live
//! database exists, fatal when it does not.

use super::file_ops::RESTORE_PARTIAL_FILENAME;
use super::operation::{read_restore_journal, RestoreJournal, RestoreJournalRead, RestoreStage};
use super::staging::RESTORE_STAGING_FILENAME;
use crate::core::config::{DATABASE_FILENAME, PRE_RESTORE_FILENAME_PREFIX};
use std::path::{Path, PathBuf};

/// What a leftover file means for startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreLeftover {
  /// The live database exists and the journal (if any) is settled: these are
  /// a completed restore's kept previous wiki (and possibly a stale staged
  /// candidate or partial copy). Reported, never deleted.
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
    /// The journal of the interrupted operation, when one was readable.
    journal: Option<RestoreJournal>,
  },
  /// The journal and the files disagree, or the journal cannot be trusted
  /// beside restore files. Startup must refuse and let the user decide: one of
  /// the two records is stale and guessing could serve an empty or wrong wiki.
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

/// The restore-related files in `data_dir` (never modified).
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

/// Inspects `data_dir` for files a restore leaves behind and reconciles them
/// with the restore journal. `None` when there is nothing to report (or the
/// directory cannot be read, which is not this check's failure to raise --
/// the database open reports it).
pub fn assess_restore_leftovers(data_dir: &Path) -> Option<RestoreLeftover> {
  if data_dir.as_os_str().is_empty() {
    return None;
  }
  let (pre_restore, partial, staged) = scan_restore_files(data_dir);
  let has_files = !pre_restore.is_empty() || partial.is_some() || staged.is_some();
  let journal = read_restore_journal(data_dir);
  if !has_files && matches!(journal, RestoreJournalRead::Absent) {
    return None;
  }
  let live = data_dir.join(DATABASE_FILENAME).is_file();

  match journal {
    // No journal (a pre-P1.4 leftover or a crash before the first record):
    // the files alone decide, exactly as they always did.
    RestoreJournalRead::Absent => {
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
          journal: None,
        })
      }
    }
    RestoreJournalRead::Unreadable(detail) => {
      if live && !has_files {
        // Nothing on disk suggests a restore; a corrupt journal alone must
        // not refuse a working wiki (startup reports it and clears it).
        Some(RestoreLeftover::Completed {
          pre_restore,
          partial,
          staged,
        })
      } else {
        Some(RestoreLeftover::Ambiguous {
          pre_restore,
          partial,
          staged,
          detail: format!("{detail}; refusing to guess what the restore was doing"),
        })
      }
    }
    RestoreJournalRead::Valid(journal) => match journal.stage() {
      Some(RestoreStage::NeedsRecovery) => {
        // Recovery was recorded as required: a preserved copy with no live
        // database is the agreed interrupted state; a live database does not
        // override the journal (the user must verify it first).
        if !live && has_files {
          Some(RestoreLeftover::Interrupted {
            pre_restore,
            partial,
            staged,
            journal: Some(journal),
          })
        } else if live {
          Some(RestoreLeftover::Ambiguous {
            pre_restore,
            partial,
            staged,
            detail: format!(
              "the restore journal says the database needs recovery (stage '{}') but a live database exists; verify it before clearing the journal",
              journal.stage
            ),
          })
        } else {
          Some(RestoreLeftover::Ambiguous {
            pre_restore,
            partial,
            staged,
            detail: format!(
              "the restore journal says the database needs recovery (stage '{}') but no recovery file exists",
              journal.stage
            ),
          })
        }
      }
      Some(stage) if stage.is_terminal() => {
        if live {
          Some(RestoreLeftover::Completed {
            pre_restore,
            partial,
            staged,
          })
        } else {
          Some(RestoreLeftover::Ambiguous {
            pre_restore,
            partial,
            staged,
            detail: format!(
              "the restore journal says the last operation ended at stage '{}' but the live database is missing",
              journal.stage
            ),
          })
        }
      }
      Some(stage) if stage.may_have_changed_files() => {
        if live {
          Some(RestoreLeftover::Ambiguous {
            pre_restore,
            partial,
            staged,
            detail: format!(
              "the restore journal says the database was being replaced (stage '{}') but a live database exists",
              journal.stage
            ),
          })
        } else if has_files {
          // Journal and files agree: a restore was interrupted mid-swap.
          Some(RestoreLeftover::Interrupted {
            pre_restore,
            partial,
            staged,
            journal: Some(journal),
          })
        } else {
          Some(RestoreLeftover::Ambiguous {
            pre_restore,
            partial,
            staged,
            detail: format!(
              "the restore journal says the database was being replaced (stage '{}') but no recovery file exists",
              journal.stage
            ),
          })
        }
      }
      _ => {
        // The operation never reached the swap: nothing was moved.
        if live {
          Some(RestoreLeftover::Completed {
            pre_restore,
            partial,
            staged,
          })
        } else {
          Some(RestoreLeftover::Ambiguous {
            pre_restore,
            partial,
            staged,
            detail: format!(
              "the restore journal records stage '{}' but the live database is missing",
              journal.stage
            ),
          })
        }
      }
    },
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
  let operation = match leftover {
    RestoreLeftover::Interrupted {
      journal: Some(journal),
      ..
    } => format!(
      "\nThe interrupted operation was {} at stage '{}'.",
      journal.operation_id, journal.stage
    ),
    _ => String::new(),
  };
  format!(
    "A database restore did not finish: the live database is missing, but a preserved copy exists:\n  {}{}\n\nRTWiki will not start on an empty database. Rename the newest preserved file back to data/rtwiki.sqlite (or restore a backup) and start again.",
    files_list(leftover),
    operation
  )
}

/// The user-facing message for a journal/files disagreement: both records are
/// shown so the user can decide which one is stale.
pub fn ambiguous_restore_message(leftover: &RestoreLeftover) -> String {
  let detail = match leftover {
    RestoreLeftover::Ambiguous { detail, .. } => detail.as_str(),
    _ => "",
  };
  format!(
    "A database restore left records that disagree: {detail}.\n\nThe files found are:\n  {}\n\nRTWiki will not start until this is resolved. Check that data/rtwiki.sqlite is your wiki; if it is, delete data/{}; otherwise rename the preserved file back to data/rtwiki.sqlite. Keep a copy of everything before changing it.",
    files_list(leftover),
    super::operation::RESTORE_JOURNAL_FILENAME
  )
}
