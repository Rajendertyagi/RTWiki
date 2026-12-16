//! Backup and restore canonical types (Phase 8 Round A).
//!
//! Faithful port of the type surface shared by
//! `src/server/backup/backup-service.ts` and
//! `src/server/backup/validation.ts`, plus the JSON shapes the backup
//! routes return:
//!
//! - [`BackupSlot`] mirrors the `BackupSlot` union of
//!   `BACKUP_SLOTS` (`src/shared/constants/index.ts:444-446`); the list
//!   itself stays in `core/config.rs` as the single source of truth.
//! - [`BackupFailure`] / [`BackupOutcome`] mirror `BackupFailure` /
//!   `BackupOutcome` (`backup-service.ts:51-59`): a classified failure
//!   reason, never prose, so the UI can resolve it through its own text
//!   dictionary.
//! - [`BackupValidationReason`] mirrors `BACKUP_VALIDATION_REASONS`
//!   (`src/shared/constants/index.ts:497-507`). `mid-migration-attachments`
//!   is part of the type on the Bun side but is produced by the backup
//!   service's refusal, not by file validation; the variant is kept so
//!   the reason vocabulary has one definition.
//! - [`ValidationOutcome`] / [`InspectOutcome`] mirror `ValidationOutcome`
//!   (`validation.ts:34-36`) and the `inspectBackup` return type
//!   (`restore-service.ts:110-120`), including the path-containment
//!   refusal the inspect route returns verbatim.
//!
//! JSON is hand-written to keep Bun's key order (the `preserve_order`
//! serde_json feature does the rest).

use crate::core::config::BACKUP_SLOTS;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// `rtwiki-backup-` — the period name is the filename
/// (`BACKUP_FILENAME_PREFIX`, `src/shared/constants/index.ts:474`).
pub use crate::core::config::BACKUP_FILENAME_PREFIX;
/// `.partial` on the in-progress file (`BACKUP_PARTIAL_SUFFIX`,
/// `src/shared/constants/index.ts:471`).
pub use crate::core::config::BACKUP_PARTIAL_SUFFIX;

/// One of the three fixed backup periods, in [`BACKUP_SLOTS`] order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BackupSlot {
  Daily,
  Weekly,
  Monthly,
}

impl BackupSlot {
  /// Every slot, in [`BACKUP_SLOTS`] order.
  pub fn all() -> Vec<BackupSlot> {
    BACKUP_SLOTS.iter().filter_map(|name| Self::parse(name)).collect()
  }

  /// The stored/displayed period name.
  pub fn as_str(self) -> &'static str {
    match self {
      BackupSlot::Daily => BACKUP_SLOTS[0],
      BackupSlot::Weekly => BACKUP_SLOTS[1],
      BackupSlot::Monthly => BACKUP_SLOTS[2],
    }
  }

  /// Parses a period name; anything else is not a slot
  /// (`isBackupSlot`, `routes/backup.ts:38-40`).
  pub fn parse(value: &str) -> Option<Self> {
    match value {
      name if name == BACKUP_SLOTS[0] => Some(BackupSlot::Daily),
      name if name == BACKUP_SLOTS[1] => Some(BackupSlot::Weekly),
      name if name == BACKUP_SLOTS[2] => Some(BackupSlot::Monthly),
      _ => None,
    }
  }
}

impl std::fmt::Display for BackupSlot {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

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

/// One slot file as the overview lists it (`BackupSlotFile`,
/// `backup-service.ts:61-67`): every slot is present, with `None` size
/// and date when the file does not exist, so the UI can show an empty
/// state per period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSlotFile {
  pub slot: BackupSlot,
  pub filename: String,
  pub path: PathBuf,
  pub byte_size: Option<u64>,
  pub modified_at: Option<String>,
}

impl BackupSlotFile {
  /// Bun's field order: slot, filename, path, byteSize, modifiedAt.
  pub fn to_json(&self) -> Value {
    let mut object = Map::new();
    object.insert("slot".to_string(), Value::String(self.slot.as_str().to_string()));
    object.insert("filename".to_string(), Value::String(self.filename.clone()));
    object.insert("path".to_string(), Value::String(path_for_json(&self.path)));
    object.insert(
      "byteSize".to_string(),
      self.byte_size.map(Value::from).unwrap_or(Value::Null),
    );
    object.insert(
      "modifiedAt".to_string(),
      self
        .modified_at
        .clone()
        .map(Value::String)
        .unwrap_or(Value::Null),
    );
    Value::Object(object)
  }
}

/// Classified reasons a backup file is refused (`BACKUP_VALIDATION_REASONS`,
/// `src/shared/constants/index.ts:497-507`). The order of the variants
/// matches the Bun tuple.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupValidationReason {
  NotAFile,
  NotADatabase,
  Corrupt,
  ForeignKeyViolation,
  SchemaTooNew,
  SchemaMissingMigration,
  /// Part of the shared vocabulary; produced by the backup service's
  /// mid-migration refusal, never by file validation.
  MidMigrationAttachments,
}

impl BackupValidationReason {
  pub fn as_str(self) -> &'static str {
    match self {
      BackupValidationReason::NotAFile => "not-a-file",
      BackupValidationReason::NotADatabase => "not-a-database",
      BackupValidationReason::Corrupt => "corrupt",
      BackupValidationReason::ForeignKeyViolation => "foreign-key-violation",
      BackupValidationReason::SchemaTooNew => "schema-too-new",
      BackupValidationReason::SchemaMissingMigration => "schema-missing-migration",
      BackupValidationReason::MidMigrationAttachments => "mid-migration-attachments",
    }
  }
}

impl std::fmt::Display for BackupValidationReason {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

/// A candidate that passed every file-level check
/// (`BackupCandidate`, `validation.ts:28-32`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupCandidate {
  pub path: PathBuf,
  pub byte_size: u64,
  pub modified_at: String,
}

impl BackupCandidate {
  pub fn to_json(&self) -> Value {
    let mut object = Map::new();
    object.insert("path".to_string(), Value::String(path_for_json(&self.path)));
    object.insert("byteSize".to_string(), Value::from(self.byte_size));
    object.insert("modifiedAt".to_string(), Value::String(self.modified_at.clone()));
    Value::Object(object)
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

/// A filesystem path as the JSON API reports it: Bun's `joinPaths`
/// normalises every separator to `/` (`config/index.ts:156-158`), so the
/// Rust response does the same instead of exposing Windows `\`.
pub fn path_for_json(path: &Path) -> String {
  path.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn slots_cover_the_configured_list_in_order() {
    assert_eq!(
      BackupSlot::all(),
      vec![BackupSlot::Daily, BackupSlot::Weekly, BackupSlot::Monthly]
    );
    for slot in BackupSlot::all() {
      assert_eq!(BackupSlot::parse(slot.as_str()), Some(slot));
      assert_eq!(slot.to_string(), slot.as_str());
    }
    assert_eq!(BackupSlot::parse("hourly"), None);
    assert_eq!(BackupSlot::parse(""), None);
  }

  #[test]
  fn reason_and_failure_codes_are_the_bun_vocabulary() {
    let reasons = [
      BackupValidationReason::NotAFile,
      BackupValidationReason::NotADatabase,
      BackupValidationReason::Corrupt,
      BackupValidationReason::ForeignKeyViolation,
      BackupValidationReason::SchemaTooNew,
      BackupValidationReason::SchemaMissingMigration,
      BackupValidationReason::MidMigrationAttachments,
    ];
    let codes: Vec<&str> = reasons.iter().map(|r| r.as_str()).collect();
    assert_eq!(
      codes,
      [
        "not-a-file",
        "not-a-database",
        "corrupt",
        "foreign-key-violation",
        "schema-too-new",
        "schema-missing-migration",
        "mid-migration-attachments"
      ]
    );

    assert_eq!(BackupFailure::Unavailable.as_str(), "unavailable");
    assert_eq!(
      BackupFailure::MidMigrationAttachments.as_str(),
      "mid-migration-attachments"
    );
    assert_eq!(
      BackupFailure::InsufficientDiskSpace.as_str(),
      "insufficient-disk-space"
    );
    assert_eq!(BackupFailure::WriteFailed.as_str(), "write-failed");
  }

  #[test]
  fn json_shapes_match_the_route_contracts() {
    let file = BackupSlotFile {
      slot: BackupSlot::Daily,
      filename: "rtwiki-backup-daily".to_string(),
      path: PathBuf::from("C:\\app\\data\\backups\\rtwiki-backup-daily"),
      byte_size: Some(42),
      modified_at: Some("2026-01-02T03:04:05.000Z".to_string()),
    };
    assert_eq!(
      file.to_json(),
      json!({
        "slot": "daily",
        "filename": "rtwiki-backup-daily",
        "path": "C:/app/data/backups/rtwiki-backup-daily",
        "byteSize": 42,
        "modifiedAt": "2026-01-02T03:04:05.000Z"
      })
    );
    // Key order is Bun's, not alphabetical.
    let rendered = file.to_json();
    let keys: Vec<&str> = rendered
      .as_object()
      .expect("object")
      .keys()
      .map(String::as_str)
      .collect();
    assert_eq!(keys, ["slot", "filename", "path", "byteSize", "modifiedAt"]);

    let absent = BackupSlotFile {
      slot: BackupSlot::Monthly,
      filename: "rtwiki-backup-monthly".to_string(),
      path: PathBuf::from("C:/app/data/backups/rtwiki-backup-monthly"),
      byte_size: None,
      modified_at: None,
    };
    assert_eq!(absent.to_json()["byteSize"], Value::Null);
    assert_eq!(absent.to_json()["modifiedAt"], Value::Null);

    assert_eq!(
      ValidationOutcome::Err(BackupValidationReason::Corrupt).to_json(),
      json!({"ok": false, "reason": "corrupt"})
    );
    assert_eq!(
      ValidationOutcome::Ok(BackupCandidate {
        path: PathBuf::from("C:/b"),
        byte_size: 1,
        modified_at: "2026-01-02T03:04:05.000Z".to_string(),
      })
      .to_json(),
      json!({"ok": true, "candidate": {"path": "C:/b", "byteSize": 1, "modifiedAt": "2026-01-02T03:04:05.000Z"}})
    );
    assert_eq!(
      InspectOutcome::PathOutsideBackups("../x".to_string()).to_json(),
      json!({"kind": "path-outside-backups", "filename": "../x"})
    );
    assert_eq!(
      InspectOutcome::Unavailable.to_json(),
      json!({"kind": "unavailable"})
    );
  }

  #[test]
  fn backup_outcome_reports_ok_only_for_a_written_slot() {
    let ok = BackupOutcome::Ok {
      slot: BackupSlot::Weekly,
      path: PathBuf::from("C:/b/rtwiki-backup-weekly"),
      byte_size: 7,
    };
    assert!(ok.is_ok());
    assert!(!BackupOutcome::Err {
      reason: BackupFailure::WriteFailed,
      detail: None,
    }
    .is_ok());
  }
}
