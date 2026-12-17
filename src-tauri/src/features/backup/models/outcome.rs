use super::slot::BackupSlot;
use super::validation::{BackupCandidate, BackupValidationReason};
use serde_json::{json, Value};
use std::path::PathBuf;

/// Why a slot backup could not be taken (`BackupFailure`,
/// `backup-service.ts:51-55`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupFailure {
  /// No data directory, or the backups directory could not be created.
  Unavailable,
  /// Attachment bytes still live on disk outside the database.
  MidMigrationAttachments,
  /// The free-space precheck refused, or the write reported a full disk.
  InsufficientDiskSpace,
  /// `VACUUM INTO` or the rename onto the slot failed for another reason.
  WriteFailed,
}

impl BackupFailure {
  /// The code the route returns in `{ok: false, reason}`.
  pub fn as_str(self) -> &'static str {
    match self {
      BackupFailure::Unavailable => "unavailable",
      BackupFailure::MidMigrationAttachments => "mid-migration-attachments",
      BackupFailure::InsufficientDiskSpace => "insufficient-disk-space",
      BackupFailure::WriteFailed => "write-failed",
    }
  }
}

/// Result of taking one slot's backup (`BackupOutcome`,
/// `backup-service.ts:57-59`). On success the slot file is already in
/// place; on failure the previous slot file (if any) is untouched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupOutcome {
  Ok {
    slot: BackupSlot,
    path: PathBuf,
    byte_size: u64,
  },
  Err {
    reason: BackupFailure,
    /// A SQLite or filesystem message for the log. Never returned by
    /// the route and never a path: the backup directory carries the
    /// user's name (SECURITY.md §10).
    detail: Option<String>,
  },
}

impl BackupOutcome {
  pub fn is_ok(&self) -> bool {
    matches!(self, BackupOutcome::Ok { .. })
  }
}

/// `ValidationOutcome` (`validation.ts:34-36`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationOutcome {
  Ok(BackupCandidate),
  Err(BackupValidationReason),
}

impl ValidationOutcome {
  pub fn is_ok(&self) -> bool {
    matches!(self, ValidationOutcome::Ok(_))
  }

  pub fn to_json(&self) -> Value {
    match self {
      ValidationOutcome::Ok(candidate) => {
        json!({"ok": true, "candidate": candidate.to_json()})
      }
      ValidationOutcome::Err(reason) => json!({"ok": false, "reason": reason.as_str()}),
    }
  }
}

/// `inspectBackup`'s return (`restore-service.ts:110-120`):
/// a validation outcome, or one of the two pre-validation refusals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InspectOutcome {
  Validation(ValidationOutcome),
  /// No data directory. The route reports 503 before this is reached;
  /// kept because `inspectBackup` itself can return it.
  Unavailable,
  /// The requested name was not a bare filename inside `backups/`.
  PathOutsideBackups(String),
}

impl InspectOutcome {
  pub fn to_json(&self) -> Value {
    match self {
      InspectOutcome::Validation(outcome) => outcome.to_json(),
      InspectOutcome::Unavailable => json!({"kind": "unavailable"}),
      InspectOutcome::PathOutsideBackups(filename) => {
        json!({"kind": "path-outside-backups", "filename": filename})
      }
    }
  }
}
