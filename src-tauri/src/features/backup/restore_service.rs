//! Restore execution (Phase 8 Round B) — port of
//! `src/server/backup/restore-service.ts` (`docs/BACKUP_PLAN.md` §7).
//!
//! A restore replaces a live wiki, so this module is deliberately the most
//! conservative code in the feature:
//!
//! - The candidate is validated by [`validate_backup_file`] before anything
//!   is moved, through its own read-only connection.
//! - The current database is **moved aside**, never deleted, so a bad
//!   restore is recoverable by hand (SECURITY.md §8).
//! - The WAL sidecars move with it. RTWiki runs in WAL mode, so a working
//!   database is three files: the main file plus `-wal` and `-shm`.
//!   Replacing only the main file would leave the previous database's
//!   `-wal` beside the new one, and SQLite treats a WAL whose contents do
//!   not match its database as a hot journal -- it replays it, writing the
//!   old wiki's pages straight back over the one just restored. The
//!   failure is silent and the restore appears to have worked.
//! - The backup file is copied, not consumed, so restoring a slot leaves
//!   that slot intact and a second restore of the same file is possible.
//! - The database connection is closed **before** anything moves (on
//!   Windows SQLite does not open its files with `FILE_SHARE_DELETE`, so a
//!   rename of an open database fails with `EBUSY`/`EPERM`), and reopened
//!   after a failed restore that rolled back, so the running server stays
//!   usable. On success it stays closed for the shutdown the route requests.
//!
//! There is no relaunch. Nothing respawns this process, so the user is
//! told plainly to close and reopen RTWiki.
//!
//! Nothing is recorded in the database -- Bun cannot record history here,
//! because the database is closed for the swap; the only record is the log
//! (`restore_written`, `restore_rollback`, `restore_rollback_failed`,
//! `restore_reopen_failed`) and the preserved pre-restore file.

use super::models::{BackupCandidate, InspectOutcome, ValidationOutcome};
use super::validation::validate_backup_file;
use crate::core::config::{
  DATABASE_FILENAME, PRE_RESTORE_FILENAME_PREFIX, SHUTDOWN_DRAIN_TIMEOUT_MS,
  SHUTDOWN_FULL_SAVE_TIMEOUT_MS,
};
use crate::core::db::DbWorker;
use crate::core::logging::Logger;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// The live database's own sidecars, moved aside alongside it
/// (`PRE_RESTORE_SIDECARS`, `restore-service.ts:47`).
const PRE_RESTORE_SIDECARS: [&str; 3] = ["", "-wal", "-shm"];

/// Why a restore did not happen (`RestoreFailure`,
/// `restore-service.ts:49-53`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreFailure {
  /// No data directory (the route answers 503 before this).
  Unavailable,
  /// The candidate failed validation; the full outcome is carried, as Bun
  /// carries it.
  Invalid(ValidationOutcome),
  /// The requested name was not a bare filename inside `backups/`.
  PathOutsideBackups(String),
  /// The swap failed. When a rollback was possible and succeeded, the
  /// database has been reopened; `reopen_error` is set when that reopen
  /// itself failed and the database was deliberately left closed.
  SwapFailed {
    detail: String,
    reopen_error: Option<String>,
  },
}

impl RestoreFailure {
  /// The `kind` the route logs (`outcome.reason.kind`, `routes/backup.ts:148`).
  pub fn kind(&self) -> &'static str {
    match self {
      RestoreFailure::Unavailable => "unavailable",
      RestoreFailure::Invalid(_) => "invalid",
      RestoreFailure::PathOutsideBackups(_) => "path-outside-backups",
      RestoreFailure::SwapFailed { .. } => "swap-failed",
    }
  }

  /// The `reason` object of the 409 response, in Bun's key order.
  pub fn to_json(&self) -> Value {
    let mut object = Map::new();
    object.insert("kind".to_string(), Value::String(self.kind().to_string()));
    match self {
      RestoreFailure::Unavailable => {}
      RestoreFailure::Invalid(outcome) => {
        object.insert("outcome".to_string(), outcome.to_json());
      }
      RestoreFailure::PathOutsideBackups(filename) => {
        object.insert("filename".to_string(), Value::String(filename.clone()));
      }
      RestoreFailure::SwapFailed {
        detail,
        reopen_error,
      } => {
        object.insert("detail".to_string(), Value::String(detail.clone()));
        if let Some(reopen_error) = reopen_error {
          object.insert(
            "reopenError".to_string(),
            Value::String(reopen_error.clone()),
          );
        }
      }
    }
    Value::Object(object)
  }
}

/// Result of a restore (`RestoreOutcome`, `restore-service.ts:55-57`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreOutcome {
  Ok { pre_restore_path: PathBuf },
  Err(RestoreFailure),
}

impl RestoreOutcome {
  pub fn is_ok(&self) -> bool {
    matches!(self, RestoreOutcome::Ok { .. })
  }
}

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
  let Some(name) = Path::new(filename).file_name() else {
    return Err(filename.to_string());
  };
  let name = name.to_string_lossy().into_owned();
  if name.is_empty() || name == "." || name == ".." || name != filename {
    return Err(filename.to_string());
  }
  let dir = super::backup_service::backups_dir_for(data_dir);
  let resolved = dir.join(&name);
  let Ok(relative) = resolved.strip_prefix(&dir) else {
    return Err(filename.to_string());
  };
  // Bun checks `rel === '' || rel.startsWith('..') || isAbsolute(rel)` on
  // the string form; the string prefix test is kept so a file literally
  // named `..foo` is refused exactly as Bun refuses it.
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

// ---------------------------------------------------------------------------
// The swap
// ---------------------------------------------------------------------------

/// A filesystem-safe timestamp (`preRestoreStamp`, `restore-service.ts:92-94`):
/// `toISOString()` with `:` and `.` replaced by `-`, because Windows will
/// not accept colons in a filename.
pub fn pre_restore_stamp(at: chrono::DateTime<chrono::Utc>) -> String {
  at.format("%Y-%m-%dT%H:%M:%S%.3fZ")
    .to_string()
    .replace([':', '.'], "-")
}

/// The full path the previous database (and its sidecars) move to
/// (`restore-service.ts:145-148`).
pub fn pre_restore_path(data_dir: &Path, at: chrono::DateTime<chrono::Utc>) -> PathBuf {
  data_dir.join(format!(
    "{}{}{}",
    PRE_RESTORE_FILENAME_PREFIX,
    pre_restore_stamp(at),
    DATABASE_FILENAME
  ))
}

/// `path` with a SQLite sidecar suffix (`""`, `-wal`, `-shm`).
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
  let mut name = path.as_os_str().to_os_string();
  name.push(suffix);
  PathBuf::from(name)
}

/// The filesystem operations a restore performs. The real implementation is
/// [`RealRestoreFileOps`]; the trait is the Rust counterpart of the
/// `mock.module('node:fs', ...)` seam Bun's rollback tests use
/// (`tests/backup-restore-rollback.test.ts:104-107`), so a copy failure can
/// be forced deterministically without a test-only branch in production
/// code.
pub trait RestoreFileOps: Send + Sync {
  fn exists(&self, path: &Path) -> bool;
  fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()>;
  fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64>;
  fn remove_file(&self, path: &Path) -> std::io::Result<()>;
}

/// Serialises restores in this process.
///
/// Bun's single event loop is what keeps two restores from interleaving there;
/// in Rust the swap awaits the worker close, so without this gate a second
/// restore could start moving files while the first is between its renames.
/// Like the backup gate, this covers the file dance only -- the DB worker
/// already serialises the SQL.
fn restore_gate() -> &'static tokio::sync::Mutex<()> {
  static GATE: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
  GATE.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// The production filesystem operations.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealRestoreFileOps;

impl RestoreFileOps for RealRestoreFileOps {
  fn exists(&self, path: &Path) -> bool {
    path.exists()
  }
  fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
  }
  fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64> {
    std::fs::copy(from, to)
  }
  fn remove_file(&self, path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
      Ok(()) => Ok(()),
      Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
      Err(err) => Err(err),
    }
  }
}

/// The deadline a restore uses for closing and reopening the worker: the
/// same drain + full-save budget shutdown uses, because closing is the same
/// job.
pub fn default_restore_deadline() -> Duration {
  Duration::from_millis(SHUTDOWN_DRAIN_TIMEOUT_MS + SHUTDOWN_FULL_SAVE_TIMEOUT_MS)
}

/// Performs the swap with the real filesystem ([`perform_restore_with`]
/// plus [`RealRestoreFileOps`]).
pub async fn perform_restore(
  worker: &Arc<DbWorker>,
  data_dir: &Path,
  filename: &str,
  logger: &dyn Logger,
  now: chrono::DateTime<chrono::Utc>,
) -> RestoreOutcome {
  perform_restore_with(
    worker,
    data_dir,
    filename,
    logger,
    now,
    &RealRestoreFileOps,
    default_restore_deadline(),
  )
  .await
}

/// Performs the swap (`performRestore`, `restore-service.ts:135-282`).
///
/// Assumes nothing: the candidate is validated first, and on refusal no
/// file has been touched and the database is still open. On success the
/// database is left closed (the route requests shutdown); on failure it is
/// reopened when the rollback succeeded, and left closed when it did not.
#[allow(clippy::too_many_arguments)]
pub async fn perform_restore_with(
  worker: &Arc<DbWorker>,
  data_dir: &Path,
  filename: &str,
  logger: &dyn Logger,
  now: chrono::DateTime<chrono::Utc>,
  ops: &dyn RestoreFileOps,
  deadline: Duration,
) -> RestoreOutcome {
  // Serialised like Bun's event loop serialises two restore requests.
  let _gate = restore_gate().lock().await;

  let candidate: BackupCandidate = match inspect_backup(data_dir, filename, logger) {
    InspectOutcome::Validation(ValidationOutcome::Ok(candidate)) => candidate,
    InspectOutcome::Validation(outcome @ ValidationOutcome::Err(_)) => {
      return RestoreOutcome::Err(RestoreFailure::Invalid(outcome));
    }
    InspectOutcome::Unavailable => return RestoreOutcome::Err(RestoreFailure::Unavailable),
    InspectOutcome::PathOutsideBackups(filename) => {
      return RestoreOutcome::Err(RestoreFailure::PathOutsideBackups(filename));
    }
  };
  let source = candidate.path;
  let live = data_dir.join(DATABASE_FILENAME);
  let pre_restore = pre_restore_path(data_dir, now);

  // The connection is closed *before* anything is moved, not after. If it
  // cannot close within the deadline the files may still be held open, so
  // the swap is refused without touching anything -- moving them then would
  // race the worker still writing.
  let close = worker.close(deadline).await;
  if !close.closed {
    return RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail: close
        .full_save
        .detail
        .unwrap_or_else(|| "database worker did not close".to_string()),
      reopen_error: None,
    });
  }

  let swap: std::io::Result<()> = (|| {
    // 1. Move the current database aside, with its WAL sidecars. Nothing is
    //    deleted at any point in this function.
    for suffix in PRE_RESTORE_SIDECARS {
      let from = with_suffix(&live, suffix);
      if !ops.exists(&from) {
        continue;
      }
      ops.rename(&from, &with_suffix(&pre_restore, suffix))?;
    }
    // 2. Put the backup in place. Copied rather than moved: moving would
    //    consume the slot, leaving no daily after a daily restore and making
    //    a second attempt impossible.
    ops.copy(&source, &live)?;
    Ok(())
  })();

  let Err(error) = swap else {
    logger.info(
      "Database replaced from backup",
      &[
        ("event", json!("restore_written")),
        // Bun's code passes the full pre-restore path although its comment
        // says filename; the filename is logged here so the data directory
        // (which carries the user's name) never reaches a log file
        // (SECURITY.md §10). The 202 response still carries the full path.
        (
          "preRestore",
          json!(pre_restore
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()),
        ),
      ],
    );
    return RestoreOutcome::Ok {
      pre_restore_path: pre_restore,
    };
  };

  let detail = error.to_string();

  // A partial swap is the one state this cannot leave behind, so the
  // previous wiki is put back and the half-written `live` is removed.
  //
  // The condition is "the pre-restore copy exists", not "live is missing":
  // a failed copy very often leaves a truncated destination behind (a full
  // disk does exactly that), and whether `live` exists says nothing about
  // whether it is valid.
  let mut rollback_failed = false;
  let mut rollback_error_detail: Option<String> = None;
  if ops.exists(&pre_restore) {
    let rollback: std::io::Result<()> = (|| {
      // The partial `live` goes first. On Windows a rename over an existing
      // file succeeds, so moving the pre-restore main file into place would
      // otherwise work -- but only after `live` is gone, and leaving a
      // truncated file in either name is not a rollback.
      ops.remove_file(&live)?;
      for suffix in PRE_RESTORE_SIDECARS {
        let preserved = with_suffix(&pre_restore, suffix);
        if ops.exists(&preserved) {
          ops.rename(&preserved, &with_suffix(&live, suffix))?;
        }
      }
      Ok(())
    })();
    match rollback {
      Ok(()) => logger.error(
        "Restore rolled back after a failed replacement",
        &[("event", json!("restore_rollback"))],
      ),
      Err(rollback_error) => {
        rollback_failed = true;
        rollback_error_detail = Some(rollback_error.to_string());
        logger.error(
          "Restore rollback failed; the previous database is at the pre-restore path",
          &[
            ("event", json!("restore_rollback_failed")),
            (
              "detail",
              json!(rollback_error_detail.clone().unwrap_or_default()),
            ),
          ],
        );
      }
    }
  }

  // Reopen is gated on rollback success. If the rollback itself failed --
  // after `live` may already have been removed -- reopening would create a
  // NEW EMPTY database at `live` and the server would continue on it while
  // the previous wiki sits at the pre-restore path. Leave the connection
  // closed instead and say so in the detail.
  let mut reopen_error: Option<String> = None;
  let effective_detail = if rollback_failed {
    let rollback_detail = rollback_error_detail.unwrap_or_else(|| "unknown error".to_string());
    format!(
      "{detail} Rollback failed ({rollback_detail}); previous database preserved at pre-restore path: {}. Database left closed; restart RTWiki after manual recovery.",
      pre_restore.display()
    )
  } else {
    match worker.reopen(deadline).await {
      Ok(()) => detail,
      Err(reopen_err) => {
        let message = reopen_err.to_string();
        logger.error(
          "Restore failed and the database could not be reopened; the previous database may be at the pre-restore path",
          &[
            ("event", json!("restore_reopen_failed")),
            ("detail", json!(message)),
          ],
        );
        reopen_error = Some(message);
        detail
      }
    }
  };

  // The backup is NOT touched. Deleting it here would be the worst possible
  // outcome: the user asked to restore from it, the restore failed, and the
  // one intact copy of their data would be gone with nothing to retry from.
  RestoreOutcome::Err(RestoreFailure::SwapFailed {
    detail: effective_detail,
    reopen_error,
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::logging::create_console_logger;
  use crate::features::backup::models::BackupValidationReason;

  fn temp_dir(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("rtwiki-backup-{label}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&path).expect("temp dir");
    path
  }

  #[test]
  fn candidate_resolution_accepts_only_a_bare_filename() {
    let dir = temp_dir("resolve");
    assert_eq!(
      resolve_backup_candidate(&dir, "rtwiki-backup-daily"),
      Ok(dir.join("backups").join("rtwiki-backup-daily"))
    );
    // `rtwiki.sqlite` is a legal bare filename -- and resolves inside
    // backups/, never to the live database.
    assert_eq!(
      resolve_backup_candidate(&dir, "rtwiki.sqlite"),
      Ok(dir.join("backups").join("rtwiki.sqlite"))
    );
    for attempt in [
      "../rtwiki.sqlite",
      "../../server.json",
      "..\\..\\server.json",
      "/etc/passwd",
      "C:/Windows/win.ini",
      "sub/dir/file.sqlite",
      "",
      ".",
      "..",
      "..foo",
    ] {
      assert_eq!(
        resolve_backup_candidate(&dir, attempt),
        Err(attempt.to_string()),
        "{attempt} must be refused"
      );
    }
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn inspect_refuses_an_outside_name_without_touching_anything() {
    let dir = temp_dir("inspect");
    let logger = create_console_logger();
    assert_eq!(
      inspect_backup(&dir, "../x", logger.as_ref()),
      InspectOutcome::PathOutsideBackups("../x".to_string())
    );
    assert_eq!(
      inspect_backup(&dir, "rtwiki-backup-daily", logger.as_ref()),
      InspectOutcome::Validation(ValidationOutcome::Err(BackupValidationReason::NotAFile))
    );
    assert_eq!(
      inspect_backup(Path::new(""), "x", logger.as_ref()),
      InspectOutcome::Unavailable
    );
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn stamp_is_a_windows_safe_iso_string() {
    let at = chrono::DateTime::parse_from_rfc3339("2026-12-16T12:34:56.789Z")
      .expect("timestamp")
      .with_timezone(&chrono::Utc);
    assert_eq!(pre_restore_stamp(at), "2026-12-16T12-34-56-789Z");
    assert_eq!(
      pre_restore_path(Path::new("C:/app/data"), at),
      PathBuf::from("C:/app/data/rtwiki.pre-restore-2026-12-16T12-34-56-789Zrtwiki.sqlite")
    );
  }

  #[test]
  fn failure_json_matches_the_route_contract() {
    assert_eq!(
      RestoreFailure::Unavailable.to_json(),
      json!({"kind": "unavailable"})
    );
    assert_eq!(
      RestoreFailure::PathOutsideBackups("../x".to_string()).to_json(),
      json!({"kind": "path-outside-backups", "filename": "../x"})
    );
    assert_eq!(
      RestoreFailure::Invalid(ValidationOutcome::Err(BackupValidationReason::Corrupt)).to_json(),
      json!({"kind": "invalid", "outcome": {"ok": false, "reason": "corrupt"}})
    );
    assert_eq!(
      RestoreFailure::SwapFailed {
        detail: "ENOSPC".to_string(),
        reopen_error: None
      }
      .to_json(),
      json!({"kind": "swap-failed", "detail": "ENOSPC"})
    );
    let with_reopen = RestoreFailure::SwapFailed {
      detail: "ENOSPC".to_string(),
      reopen_error: Some("malformed".to_string()),
    }
    .to_json();
    assert_eq!(
      with_reopen,
      json!({"kind": "swap-failed", "detail": "ENOSPC", "reopenError": "malformed"})
    );
    let keys: Vec<&str> = with_reopen
      .as_object()
      .expect("object")
      .keys()
      .map(String::as_str)
      .collect();
    assert_eq!(keys, ["kind", "detail", "reopenError"]);
  }
}
