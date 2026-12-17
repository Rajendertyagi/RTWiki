use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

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
    object.insert(
      "modifiedAt".to_string(),
      Value::String(self.modified_at.clone()),
    );
    Value::Object(object)
  }
}

/// A filesystem path as the JSON API reports it: Bun's `joinPaths`
/// normalises every separator to `/` (`config/index.ts:156-158`), so the
/// Rust response does the same instead of exposing Windows `\`.
pub fn path_for_json(path: &Path) -> String {
  path.to_string_lossy().replace('\\', "/")
}
