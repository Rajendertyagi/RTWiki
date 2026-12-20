//! Manual recovery of an interrupted restore (P2.1).
//!
//! Startup refuses on an interrupted or ambiguous restore; the desktop shell
//! then offers the two safe ways forward. Both are implemented here, headless:
//!
//! - **Retry**: a live database is the truth only if it validates. The journal
//!   is cleared after that check -- never on a guess.
//! - **Restore the previous database**: the newest preserved copy is validated
//!   *before* anything is replaced, the current live files are moved aside
//!   (never deleted), and the preserved copy is put back with its sidecars.

use super::leftovers::assess_restore_leftovers;
use super::operation::{
  read_restore_journal, remove_restore_journal, write_restore_journal, JournalWorkerState,
  RestoreJournal, RestoreJournalRead, RestoreStage, RESTORE_JOURNAL_SCHEMA_VERSION,
};
use super::types::{pre_restore_path, pre_restore_stamp, with_suffix};
use crate::core::config::{DATABASE_FILENAME, PRE_RESTORE_FILENAME_PREFIX};
use crate::core::logging::Logger;
use crate::features::backup::models::ValidationOutcome;
use crate::features::backup::validation::validate_backup_file;
use std::path::{Path, PathBuf};

/// The sidecars a WAL database may have.
const SIDECARS: [&str; 3] = ["", "-wal", "-shm"];

/// What retrying recovery found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryRetryOutcome {
  /// The live database validated; the journal was cleared.
  Recovered,
  /// There is no live database to verify.
  NoLiveDatabase,
  /// The live database exists but failed validation (it was not changed).
  LiveDatabaseInvalid(String),
}

/// Retries recovery when the live database is present: it is validated
/// read-only with the same checks a backup gets (integrity, foreign keys,
/// schema), and only then is the journal cleared. Any other file left by the
/// restore stays untouched for the user.
pub fn retry_restore_recovery(data_dir: &Path, logger: &dyn Logger) -> RecoveryRetryOutcome {
  let live = data_dir.join(DATABASE_FILENAME);
  if !live.is_file() {
    return RecoveryRetryOutcome::NoLiveDatabase;
  }
  match validate_backup_file(&live, logger) {
    ValidationOutcome::Ok(_) => {
      remove_restore_journal(data_dir);
      RecoveryRetryOutcome::Recovered
    }
    ValidationOutcome::Err(reason) => {
      RecoveryRetryOutcome::LiveDatabaseInvalid(format!("{reason:?}"))
    }
  }
}

/// Puts the newest preserved previous database back on the live path.
///
/// Order matters: the preserved candidate is validated first (nothing is
/// changed on a refusal), the current live files are moved aside under a fresh
/// `rtwiki.pre-restore-*` name, the preserved main file and its sidecars are
/// renamed into place, and the result is validated again. Every file is kept
/// on every path: a late failure reverses the moves it already made, and the
/// recovery journal stays so startup refuses if even that rollback fails.
pub fn restore_previous_database(
  data_dir: &Path,
  now: chrono::DateTime<chrono::Utc>,
  logger: &dyn Logger,
) -> Result<PathBuf, String> {
  restore_previous_database_with(data_dir, now, logger, &mut |from, to| {
    std::fs::rename(from, to)
  })
}

/// [`restore_previous_database`] with an injectable rename, so a test can fail
/// a late move deterministically.
fn restore_previous_database_with(
  data_dir: &Path,
  now: chrono::DateTime<chrono::Utc>,
  logger: &dyn Logger,
  rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<PathBuf, String> {
  let leftover = assess_restore_leftovers(data_dir)
    .ok_or_else(|| "there is no preserved database to restore".to_string())?;
  // The newest preserved main database (the timestamp in the name sorts).
  let preserved = leftover
    .pre_restore()
    .iter()
    .filter(|path| {
      path
        .file_name()
        .map(|name| name.to_string_lossy().ends_with(DATABASE_FILENAME))
        .unwrap_or(false)
    })
    .max()
    .cloned()
    .ok_or_else(|| "there is no preserved database to restore".to_string())?;

  // Validate before anything moves: a bad preserved copy changes nothing.
  match validate_backup_file(&preserved, logger) {
    ValidationOutcome::Ok(_) => {}
    ValidationOutcome::Err(reason) => {
      return Err(format!(
        "the preserved database did not pass validation ({reason:?}); nothing was changed"
      ))
    }
  }

  // From here files move. The fail-closed journal is guaranteed before the
  // first move: if it cannot be persisted, nothing is touched.
  ensure_fail_closed_journal(data_dir, &preserved)?;

  let live_main = data_dir.join(DATABASE_FILENAME);
  let aside = unique_pre_restore_path(data_dir, now);
  // Every completed move, in order, so a late failure can be reversed.
  let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
  let mut failure: Option<String> = None;

  // 1. Move the current live files aside (never delete them).
  for suffix in SIDECARS {
    let live = with_suffix(&live_main, suffix);
    if !live.exists() {
      continue;
    }
    let target = with_suffix(&aside, suffix);
    match rename(&live, &target) {
      Ok(()) => moves.push((live, target)),
      Err(err) => {
        failure = Some(format!(
          "the current database could not be moved aside ({err}); nothing was restored"
        ));
        break;
      }
    }
  }

  // 2. Put the preserved database back with its sidecars.
  if failure.is_none() {
    for suffix in SIDECARS {
      let from = with_suffix(&preserved, suffix);
      if !from.exists() {
        continue;
      }
      let to = with_suffix(&live_main, suffix);
      match rename(&from, &to) {
        Ok(()) => moves.push((from, to)),
        Err(err) => {
          failure = Some(format!(
            "the preserved database could not be restored: {err}"
          ));
          break;
        }
      }
    }
  }

  if let Some(error) = failure {
    // Reverse every completed move, newest first, so the live path is never a
    // mix of two databases. A reverse move that fails too is reported: the
    // journal is still at `needs_recovery`, so startup refuses.
    let mut rollback_failed = false;
    for (from, to) in moves.iter().rev() {
      if let Err(err) = rename(to, from) {
        rollback_failed = true;
        logger.error(
          &format!("Restore recovery rollback could not move a file back: {err}"),
          &[],
        );
      }
    }
    return Err(if rollback_failed {
      format!(
        "{error}; the rollback was incomplete and RTWiki will refuse to start until it is resolved"
      )
    } else {
      error
    });
  }

  // Prove what is now live before clearing the journal.
  match validate_backup_file(&live_main, logger) {
    ValidationOutcome::Ok(_) => {
      remove_restore_journal(data_dir);
      Ok(preserved)
    }
    ValidationOutcome::Err(reason) => Err(format!(
      "the restored database did not pass validation ({reason:?}); the recovery journal is kept"
    )),
  }
}

/// `pre_restore_path` made unique when another preserved copy already uses that
/// millisecond: the timestamp stays and a short tag is inserted before the
/// database filename, so `ends_with(DATABASE_FILENAME)` filters keep working.
/// Without this, two renames in the same millisecond would overwrite the
/// earlier aside file instead of preserving it.
fn unique_pre_restore_path(data_dir: &Path, now: chrono::DateTime<chrono::Utc>) -> PathBuf {
  let base = pre_restore_path(data_dir, now);
  let taken = SIDECARS
    .iter()
    .any(|suffix| with_suffix(&base, suffix).exists());
  if !taken {
    return base;
  }
  let tag = uuid::Uuid::new_v4().simple().to_string();
  data_dir.join(format!(
    "{PRE_RESTORE_FILENAME_PREFIX}{}-{}{DATABASE_FILENAME}",
    pre_restore_stamp(now),
    &tag[..8]
  ))
}

/// Guarantees a journal that makes startup refuse if the moves below are left
/// half-done: an existing journal already in a file-changing stage is kept,
/// otherwise one is written at `needs_recovery`. An error aborts the recovery
/// **before** any file moves.
fn ensure_fail_closed_journal(data_dir: &Path, preserved: &Path) -> Result<(), String> {
  let existing = read_restore_journal(data_dir);
  if let RestoreJournalRead::Valid(journal) = &existing {
    if journal.stage.may_have_changed_files() {
      return Ok(());
    }
  }
  let operation_id = match existing {
    RestoreJournalRead::Valid(journal) => journal.operation_id,
    _ => uuid::Uuid::new_v4().to_string(),
  };
  let journal = RestoreJournal {
    schema_version: RESTORE_JOURNAL_SCHEMA_VERSION,
    operation_id,
    stage: RestoreStage::NeedsRecovery,
    candidate_filename: None,
    pre_restore_filename: preserved
      .file_name()
      .map(|name| name.to_string_lossy().into_owned()),
    worker_state: JournalWorkerState::Closed,
    updated_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
  };
  write_restore_journal(data_dir, &journal).map_err(|err| {
    format!("the restore recovery journal could not be written ({err}); no file was moved")
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::db::DbWorker;
  use crate::core::logging::create_console_logger;

  struct TempDir(PathBuf);

  impl TempDir {
    fn new(label: &str) -> Self {
      let dir =
        std::env::temp_dir().join(format!("rtwiki-recovery-{label}-{}", uuid::Uuid::new_v4()));
      std::fs::create_dir_all(&dir).expect("temp dir");
      Self(dir)
    }
    fn path(&self) -> &Path {
      &self.0
    }
  }

  impl Drop for TempDir {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }

  fn console() -> crate::core::logging::SharedLogger {
    create_console_logger()
  }

  /// A real, migrated database at `path` (if missing) that serves one page.
  async fn make_database(dir: &Path, title: &str) -> DbWorker {
    let worker = DbWorker::start_blocking(
      dir.join(DATABASE_FILENAME),
      dir.join("attachments"),
      console(),
    )
    .expect("worker starts");
    let title = title.to_string();
    worker
      .submit(move |conn| {
        conn.execute(
          "INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version) \
           VALUES (?1, ?2, 'body', 'rich', NULL, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0)",
          rusqlite::params![title, title],
        )?;
        Ok(())
      })
      .await
      .expect("seed page");
    worker
  }

  #[tokio::test]
  async fn a_valid_live_database_is_recovered_and_clears_the_journal() {
    let dir = TempDir::new("retry-ok");
    let worker = make_database(dir.path(), "Live").await;
    let close = worker.close(std::time::Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    write_journal(dir.path());

    assert_eq!(
      retry_restore_recovery(dir.path(), console().as_ref()),
      RecoveryRetryOutcome::Recovered
    );
    assert!(!journal_path(dir.path()).exists());
  }

  #[tokio::test]
  async fn a_missing_or_corrupt_live_database_is_not_recovered() {
    let dir = TempDir::new("retry-bad");
    write_journal(dir.path());
    assert_eq!(
      retry_restore_recovery(dir.path(), console().as_ref()),
      RecoveryRetryOutcome::NoLiveDatabase
    );
    assert!(journal_path(dir.path()).exists(), "the journal is kept");

    std::fs::write(dir.path().join(DATABASE_FILENAME), b"not a database").expect("corrupt live");
    assert!(matches!(
      retry_restore_recovery(dir.path(), console().as_ref()),
      RecoveryRetryOutcome::LiveDatabaseInvalid(_)
    ));
    assert!(journal_path(dir.path()).exists(), "the journal is kept");
  }

  #[tokio::test]
  async fn the_previous_database_is_put_back_and_the_current_one_kept() {
    let dir = TempDir::new("restore-previous");
    // The preserved previous wiki...
    let previous = make_database(dir.path(), "Previous").await;
    let previous_close = previous.close(std::time::Duration::from_secs(10)).await;
    assert!(previous_close.closed);
    let preserved = dir
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
    std::fs::rename(dir.path().join(DATABASE_FILENAME), &preserved).expect("preserve");
    // ...and a current live one the user does not want any more.
    let current = make_database(dir.path(), "Current").await;
    let current_close = current.close(std::time::Duration::from_secs(10)).await;
    assert!(current_close.closed);
    write_journal(dir.path());

    let restored = restore_previous_database(dir.path(), chrono::Utc::now(), console().as_ref())
      .expect("restore the previous database");
    assert_eq!(restored, preserved);
    assert!(!journal_path(dir.path()).exists());

    // The live database is the previous one, and the current one was moved
    // aside, not deleted.
    let worker = DbWorker::start_blocking(
      dir.path().join(DATABASE_FILENAME),
      dir.path().join("attachments"),
      console(),
    )
    .expect("live opens");
    let title: String = worker
      .submit(|conn| Ok(conn.query_row("SELECT title FROM pages", [], |row| row.get(0))?))
      .await
      .expect("read");
    assert_eq!(title, "Previous");
    let close = worker.close(std::time::Duration::from_secs(10)).await;
    assert!(close.closed);
    let preserved_now = preserved_main_files(dir.path());
    assert_eq!(
      preserved_now.len(),
      1,
      "the current database was kept aside"
    );
    assert!(preserved_now[0] != preserved);
  }

  fn write_journal(dir: &Path) {
    super::super::operation::write_restore_journal(
      dir,
      &super::super::operation::RestoreJournal {
        schema_version: super::super::operation::RESTORE_JOURNAL_SCHEMA_VERSION,
        operation_id: "11111111-1111-4111-8111-111111111111".to_string(),
        stage: RestoreStage::NeedsRecovery,
        candidate_filename: Some("rtwiki-backup-daily".to_string()),
        pre_restore_filename: None,
        worker_state: super::super::operation::JournalWorkerState::Closed,
        updated_at: "2026-01-01T00:00:00.000Z".to_string(),
      },
    )
    .expect("journal");
  }

  /// A late rename failure must never leave a mixed live database: the moves
  /// already made are reversed, and the fail-closed journal remains.
  #[tokio::test]
  async fn a_late_rename_failure_rolls_back_and_keeps_the_journal() {
    let dir = TempDir::new("late-failure");
    // A preserved previous wiki, with no live database at all.
    let previous = make_database(dir.path(), "Previous").await;
    let close = previous.close(std::time::Duration::from_secs(10)).await;
    assert!(close.closed);
    let preserved = dir
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
    std::fs::rename(dir.path().join(DATABASE_FILENAME), &preserved).expect("preserve");
    assert!(!dir.path().join(DATABASE_FILENAME).exists());
    write_journal(dir.path());

    let preserved_wal = with_suffix(&preserved, "-wal");
    let mut calls = 0usize;
    let mut rename = |from: &Path, to: &Path| -> std::io::Result<()> {
      calls += 1;
      match calls {
        // The main database is restored first; materialise a sidecar so the
        // next rename has something to move.
        1 => {
          std::fs::rename(from, to)?;
          std::fs::write(&preserved_wal, b"sidecar")?;
          Ok(())
        }
        // ...and the sidecar rename fails after the main file already moved.
        2 => Err(std::io::Error::other("injected late rename failure")),
        _ => std::fs::rename(from, to),
      }
    };

    let error = restore_previous_database_with(
      dir.path(),
      chrono::Utc::now(),
      console().as_ref(),
      &mut rename,
    )
    .expect_err("the late failure is reported");
    assert!(error.contains("could not be restored"), "{error}");
    assert!(calls >= 3, "the rollback ran: {calls} renames");

    // Rolled back: the preserved database is back under its own name and the
    // live path is not a half-restored mix.
    assert!(preserved.exists(), "the preserved database is back");
    assert!(
      !dir.path().join(DATABASE_FILENAME).exists(),
      "no mixed live database is left"
    );
    // Fail closed: the journal remains, so startup still refuses.
    assert!(journal_path(dir.path()).exists());
    assert!(assess_restore_leftovers(dir.path())
      .expect("leftover")
      .refuses_startup());
  }

  fn journal_path(dir: &Path) -> PathBuf {
    super::super::operation::restore_journal_path(dir)
  }

  fn preserved_main_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
      .expect("data dir")
      .filter_map(|entry| entry.ok())
      .map(|entry| entry.path())
      .filter(|path| {
        path
          .file_name()
          .map(|name| {
            let name = name.to_string_lossy();
            name.starts_with("rtwiki.pre-restore-") && name.ends_with(DATABASE_FILENAME)
          })
          .unwrap_or(false)
      })
      .collect()
  }

  /// Two preserved copies in the same millisecond must not overwrite each
  /// other: the second aside name gets a tag but keeps the database suffix.
  #[test]
  fn a_same_millisecond_preserved_name_does_not_collide() {
    let dir = TempDir::new("unique-name");
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00.123Z")
      .expect("timestamp")
      .with_timezone(&chrono::Utc);
    let first = unique_pre_restore_path(dir.path(), now);
    assert_eq!(first, pre_restore_path(dir.path(), now));
    std::fs::write(&first, b"earlier copy").expect("earlier copy");

    let second = unique_pre_restore_path(dir.path(), now);
    assert_ne!(second, first, "the name is unique");
    assert!(
      second
        .file_name()
        .map(|name| name.to_string_lossy().ends_with(DATABASE_FILENAME))
        .unwrap_or(false),
      "the database suffix is preserved: {second:?}"
    );
    assert!(!second.exists());
    assert_eq!(std::fs::read(&first).expect("earlier"), b"earlier copy");
  }

  /// A journal that cannot be written aborts the recovery before any file move.
  #[tokio::test]
  async fn a_journal_write_failure_aborts_recovery_before_moving_anything() {
    let dir = TempDir::new("journal-blocked");
    let previous = make_database(dir.path(), "Previous").await;
    let close = previous.close(std::time::Duration::from_secs(10)).await;
    assert!(close.closed);
    let preserved = dir
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
    std::fs::rename(dir.path().join(DATABASE_FILENAME), &preserved).expect("preserve");
    // A directory at the journal's temp name makes the atomic write fail.
    std::fs::create_dir(dir.path().join("restore-journal.json.tmp"))
      .expect("block the journal temp file");

    let error = restore_previous_database(dir.path(), chrono::Utc::now(), console().as_ref())
      .expect_err("the recovery must abort when its state cannot be recorded");
    assert!(error.contains("could not be written"), "{error}");
    // Nothing moved: the preserved database is untouched and no aside copy
    // was created.
    assert!(preserved.exists());
    assert!(!dir.path().join(DATABASE_FILENAME).exists());
    assert_eq!(preserved_main_files(dir.path()).len(), 1);
  }
}
