use super::super::models::ValidationOutcome;
use crate::core::config::{
  DATABASE_FILENAME, PRE_RESTORE_FILENAME_PREFIX, SHUTDOWN_DRAIN_TIMEOUT_MS,
  SHUTDOWN_FULL_SAVE_TIMEOUT_MS,
};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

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
pub(super) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
  let mut name = path.as_os_str().to_os_string();
  name.push(suffix);
  PathBuf::from(name)
}

/// The deadline a restore uses for closing and reopening the worker: the
/// same drain + full-save budget shutdown uses, because closing is the same
/// job.
pub fn default_restore_deadline() -> Duration {
  Duration::from_millis(SHUTDOWN_DRAIN_TIMEOUT_MS + SHUTDOWN_FULL_SAVE_TIMEOUT_MS)
}
