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
  /// Shutdown had already closed restore admission when this restore asked to
  /// start. Nothing was read or moved; the backend is stopping (P1.2).
  AdmissionClosed,
}

/// The detail a restore reports when a backup held the backup gate past the
/// gate-wait budget (the existing 409 `swap-failed` shape).
pub const BACKUP_GATE_TIMEOUT_DETAIL: &str =
  "a backup is still running; the database was not moved";

/// The detail a restore reports when a VACUUM would not drain within the
/// gate-wait budget.
pub const VACUUM_WAIT_TIMEOUT_DETAIL: &str =
  "a backup's database read did not stop within the deadline; the database was not moved";

impl RestoreFailure {
  /// A restore that could not take the backup lease within the gate-wait
  /// budget. The database has not been touched.
  pub fn backup_gate_timeout() -> Self {
    RestoreFailure::SwapFailed {
      detail: BACKUP_GATE_TIMEOUT_DETAIL.to_string(),
      reopen_error: None,
    }
  }

  /// A restore whose VACUUM would not drain within the gate-wait budget.
  /// The database has not been touched.
  pub fn vacuum_wait_timeout() -> Self {
    RestoreFailure::SwapFailed {
      detail: VACUUM_WAIT_TIMEOUT_DETAIL.to_string(),
      reopen_error: None,
    }
  }

  /// The `kind` the route logs (`outcome.reason.kind`, `routes/backup.ts:148`).
  pub fn kind(&self) -> &'static str {
    match self {
      RestoreFailure::Unavailable => "unavailable",
      RestoreFailure::Invalid(_) => "invalid",
      RestoreFailure::PathOutsideBackups(_) => "path-outside-backups",
      RestoreFailure::SwapFailed { .. } => "swap-failed",
      RestoreFailure::AdmissionClosed => "admission-closed",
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
      RestoreFailure::AdmissionClosed => {}
    }
    Value::Object(object)
  }
}

/// Result of a restore (`RestoreOutcome`, `restore-service.ts:55-57`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreOutcome {
  Ok {
    pre_restore_path: PathBuf,
    /// The maintenance connection's final checkpoint result for the restored
    /// generation (`None` = clean checkpoint). Carried on the settlement so
    /// the exit class never falls back to an earlier worker close (`R10-H4`).
    checkpoint_warning: Option<String>,
  },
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

/// [`pre_restore_path`] made unique when another preserved copy already uses
/// that millisecond: the timestamp stays and a short tag is inserted before
/// the database filename, so `ends_with(DATABASE_FILENAME)` filters keep
/// working. Without this, two preserved copies in the same millisecond would
/// overwrite the earlier one instead of preserving it.
pub fn unique_pre_restore_path(data_dir: &Path, at: chrono::DateTime<chrono::Utc>) -> PathBuf {
  let base = pre_restore_path(data_dir, at);
  let taken = ["", "-wal", "-shm"]
    .iter()
    .any(|suffix| with_suffix(&base, suffix).exists());
  if !taken {
    return base;
  }
  let tag = uuid::Uuid::new_v4().simple().to_string();
  data_dir.join(format!(
    "{}{}-{}{}",
    PRE_RESTORE_FILENAME_PREFIX,
    pre_restore_stamp(at),
    &tag[..8],
    DATABASE_FILENAME
  ))
}

/// Validates that `value` is a bare pre-restore preservation filename matching
/// [`pre_restore_path`] or [`unique_pre_restore_path`]:
/// `{PRE_RESTORE_FILENAME_PREFIX}{YYYY-MM-DDTHH-MM-SS-mmmZ}[-{8 lowercase hex}]{DATABASE_FILENAME}`.
pub fn is_valid_pre_restore_filename(value: &str) -> bool {
  if !super::ledger::is_bare_name(value) {
    return false;
  }
  let Some(rest) = value.strip_prefix(PRE_RESTORE_FILENAME_PREFIX) else {
    return false;
  };
  let Some(middle) = rest.strip_suffix(DATABASE_FILENAME) else {
    return false;
  };
  let (stamp, suffix_hex) = match middle.len() {
    24 => (middle, None),
    33 if middle.as_bytes().get(24) == Some(&b'-') => (&middle[..24], Some(&middle[25..])),
    _ => return false,
  };
  if let Some(hex) = suffix_hex {
    if hex.len() != 8 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
      return false;
    }
  }
  let bytes = stamp.as_bytes();
  let digit_positions = [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18, 20, 21, 22];
  let dash_positions = [4, 7, 13, 16, 19];
  if !digit_positions.iter().all(|&i| bytes[i].is_ascii_digit())
    || !dash_positions.iter().all(|&i| bytes[i] == b'-')
    || bytes[10] != b'T'
    || bytes[23] != b'Z'
  {
    return false;
  }
  chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%dT%H-%M-%S-%3fZ").is_ok()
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

/// The one bounded close deadline for a privately reopened (`FencedOpen`)
/// worker during restore settlement and reconciliation (`L-A2`).
pub const RESTORE_FENCED_CLOSE_DEADLINE: Duration = Duration::from_secs(10);
