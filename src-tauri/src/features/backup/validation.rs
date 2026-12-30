//! Restore validation (Phase 8 Round A) — port of
//! `src/server/backup/validation.ts` (`docs/BACKUP_PLAN.md` §7.1,
//! `docs/SECURITY.md` §8).
//!
//! A restore replaces a live wiki, so this is the one place where a wrong
//! answer destroys data. Every check exists because a weaker one was
//! measured to pass on a file that should have been refused. The steps run
//! in order and stop at the first failure, returning a classified reason
//! rather than a message; the UI resolves the reason through its own text
//! dictionary.
//!
//! Nothing here writes, and nothing here touches the live connection: a
//! candidate is opened through its own **read-only** handle, so validating
//! a file can never corrupt the database a restore would replace.
//!
//! The required-migration set is derived from the build's migration calls
//! (`core/db/migrations.rs::required_migration_names`), never a second
//! hand-written list. Tests that cannot rely on the process-wide set use
//! [`validate_backup_file_with_required`].

use super::models::{BackupCandidate, BackupValidationReason, ValidationOutcome};
use crate::core::db::admission::{classify_connection_with, AdmissionClassification};
use crate::core::db::migrations::{
  classify_migration_history, required_migration_names, MigrationDef, MigrationHistoryStatus,
  MIGRATIONS,
};
use crate::core::logging::Logger;
use rusqlite::Connection;
use serde_json::json;
use std::path::Path;

/// Bytes 0-15 of every SQLite file: "SQLite format 3" plus a NUL
/// terminator (`SQLITE_HEADER`, `validation.ts:24-26`).
pub const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

fn refuse(
  reason: BackupValidationReason,
  detail: Option<&str>,
  logger: &dyn Logger,
) -> ValidationOutcome {
  // Detail is a SQLite message or a file stat, never user content and
  // never a path -- the backup directory carries the user's name
  // (SECURITY.md §10).
  let mut context = vec![
    ("event", json!("backup_validate")),
    ("reason", json!(reason.as_str())),
  ];
  if let Some(detail) = detail {
    context.push(("detail", json!(detail)));
  }
  logger.warn("Backup file refused", &context);
  ValidationOutcome::Err(reason)
}

/// Steps 3 and 4: `PRAGMA integrity_check`, where a throw is a failure
/// (`passesIntegrityCheck`, `validation.ts:74-96`).
///
/// `integrity_check` does not always answer -- it throws. Measured on
/// SQLite 3.53.2: a database truncated to 60% raises `database disk image
/// is malformed` and a file that is not a database raises `file is not a
/// database`. Both are corruption. A validator that only inspected
/// returned rows would read the throw as "no rows returned" and could
/// report a wrecked file as merely unverified.
fn passes_integrity_check(conn: &Connection, logger: &dyn Logger) -> bool {
  let rows: rusqlite::Result<Vec<String>> = (|| {
    let mut stmt = conn.prepare("PRAGMA integrity_check")?;
    let mapped = stmt.query_map([], |row| row.get::<_, String>(0))?;
    mapped.collect()
  })();
  match rows {
    Ok(rows) => rows.len() == 1 && rows[0] == "ok",
    Err(err) => {
      logger.error(
        "Backup integrity check threw",
        &[
          ("event", json!("backup_validate")),
          ("detail", json!(err.to_string())),
        ],
      );
      false
    }
  }
}

/// Step 5: `PRAGMA foreign_key_check`, which must return zero rows
/// (`hasForeignKeyViolations`, `validation.ts:98-108`).
///
/// Separate from `integrity_check` because SQLite documents that
/// `integrity_check` "does not find FOREIGN KEY errors". An orphaned row
/// passes every other check and would be restored into a database whose own
/// `PRAGMA foreign_keys = ON` then rejects writes against it.
fn has_foreign_key_violations(conn: &Connection) -> rusqlite::Result<bool> {
  let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
  let mut rows = stmt.query([])?;
  Ok(rows.next()?.is_some())
}

/// Explicit schema-version policy for the shared connection/file validator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaValidationPolicy {
  /// Require the exact latest migration history and latest reference schema
  /// (`AdmissionClassification::BaselineValid` only). Used for post-migration
  /// startup, restore candidate verification, and live/restored activation proof.
  LatestOnly,
  /// Accept either the exact latest schema (`BaselineValid`) or a verified
  /// non-empty strict historical prefix (`HistoricalValid`, validated against
  /// its corresponding historical reference schema without mutating the DB).
  /// Used for read-only backup inspection, pre-migration staged validation,
  /// read-only startup reconciliation proof, and exceptional recovery proof.
  CurrentOrHistorical,
}

/// Step 6: validate the backup's `_migrations` history and real schema through
/// the shared [`classify_connection_with`] admission validator under `policy`.
fn schema_matches_migrations(
  conn: &Connection,
  migrations: &[MigrationDef],
  policy: SchemaValidationPolicy,
  logger: &dyn Logger,
) -> rusqlite::Result<Option<BackupValidationReason>> {
  if migrations.is_empty() {
    logger.error(
      "Cannot validate backup schema: no migrations required by this build",
      &[],
    );
    return Ok(Some(BackupValidationReason::SchemaMissingMigration));
  }

  let expected_names: Vec<&str> = migrations.iter().map(|m| m.name).collect();
  match classify_connection_with(conn, migrations) {
    AdmissionClassification::BaselineValid => Ok(None),
    AdmissionClassification::HistoricalValid { .. }
      if policy == SchemaValidationPolicy::CurrentOrHistorical =>
    {
      Ok(None)
    }
    AdmissionClassification::HistoricalValid { applied } => {
      logger.warn(
        "Database is at a historical schema where the latest schema is required",
        &[
          ("event", json!("backup_validate")),
          (
            "reason",
            json!(BackupValidationReason::SchemaMissingMigration.as_str()),
          ),
          ("appliedCount", json!(applied.len())),
          ("expectedCount", json!(migrations.len())),
        ],
      );
      Ok(Some(BackupValidationReason::SchemaMissingMigration))
    }
    AdmissionClassification::LegacyOrInvalidHistory { found } => {
      match classify_migration_history(&found, &expected_names) {
        MigrationHistoryStatus::UnknownOrTooNew { .. } => {
          Ok(Some(BackupValidationReason::SchemaTooNew))
        }
        _ => Ok(Some(BackupValidationReason::SchemaMissingMigration)),
      }
    }
    AdmissionClassification::Empty
    | AdmissionClassification::Missing
    | AdmissionClassification::PopulatedWithoutHistory { .. } => {
      Ok(Some(BackupValidationReason::SchemaMissingMigration))
    }
    AdmissionClassification::SchemaMismatch(mismatch) => {
      logger.warn(
        "Backup schema does not match reference schema",
        &[
          ("event", json!("backup_validate")),
          (
            "reason",
            json!(BackupValidationReason::SchemaMissingMigration.as_str()),
          ),
          ("detail", json!(mismatch.to_string())),
        ],
      );
      Ok(Some(BackupValidationReason::SchemaMissingMigration))
    }
    AdmissionClassification::CorruptHeader(detail) => {
      logger.error(
        "Backup database reported corruption during schema inspection",
        &[
          ("event", json!("backup_validate")),
          ("detail", json!(detail)),
        ],
      );
      Ok(Some(BackupValidationReason::Corrupt))
    }
    AdmissionClassification::IoOrLockError(detail) => {
      logger.error(
        "Cannot validate backup schema against this build",
        &[
          ("event", json!("backup_validate")),
          ("detail", json!(detail)),
        ],
      );
      Ok(Some(BackupValidationReason::SchemaMissingMigration))
    }
  }
}

/// Runs the file-level validation steps against a candidate backup, in
/// order (`validateBackupFile`, `validation.ts:162-212`), using this
/// build's authoritative [`MIGRATIONS`] registry. Accepts both current and
/// verified historical backups without modifying the original file.
pub fn validate_backup_file(path: &Path, logger: &dyn Logger) -> ValidationOutcome {
  validate_backup_file_with_migrations(path, MIGRATIONS, logger)
}

/// [`validate_backup_file`] against an explicit ordered `migrations` registry.
/// Accepts both current and verified historical backups without modifying the
/// original file.
pub fn validate_backup_file_with_migrations(
  path: &Path,
  migrations: &[MigrationDef],
  logger: &dyn Logger,
) -> ValidationOutcome {
  match validate_file_inner(
    path,
    migrations,
    None,
    SchemaValidationPolicy::CurrentOrHistorical,
    logger,
  ) {
    Ok((candidate, _)) => ValidationOutcome::Ok(candidate),
    Err(StagedValidationError::Reason(reason)) => ValidationOutcome::Err(reason),
    Err(StagedValidationError::IdentityOrPageSize(detail)) => {
      refuse(BackupValidationReason::Corrupt, Some(&detail), logger);
      ValidationOutcome::Err(BackupValidationReason::Corrupt)
    }
  }
}

/// [`validate_backup_file`] with the build's required migration names supplied
/// explicitly (retained for existing callers/tests). Delegates directly to
/// [`validate_backup_file_with_migrations`] when `required` matches the
/// production registry; refuses empty or non-matching lists cleanly after
/// file/header/integrity/FK checks.
pub fn validate_backup_file_with_required(
  path: &Path,
  required: &[String],
  logger: &dyn Logger,
) -> ValidationOutcome {
  let migrations = if required == required_migration_names().as_slice() {
    MIGRATIONS
  } else {
    &[]
  };
  validate_backup_file_with_migrations(path, migrations, logger)
}

/// Validates a private staged restore candidate using the same canonical path
/// as ordinary backup validation: verifies the exact `(expected_size,
/// expected_sha256)` and reads `PRAGMA page_size` while `InspectConnection`
/// holds Windows `FILE_SHARE_READ`, then runs integrity/FK/schema validation
/// on that same handle. Accepts both current and verified historical prefixes
/// (which step 9 migrates and re-verifies before activation).
pub(crate) fn validate_staged_backup_file(
  path: &Path,
  expected_size: u64,
  expected_sha256: &str,
  logger: &dyn Logger,
) -> Result<i64, String> {
  validate_staged_backup_file_with_migrations(
    path,
    expected_size,
    expected_sha256,
    MIGRATIONS,
    logger,
  )
}

pub(crate) fn validate_staged_backup_file_with_migrations(
  path: &Path,
  expected_size: u64,
  expected_sha256: &str,
  migrations: &[MigrationDef],
  logger: &dyn Logger,
) -> Result<i64, String> {
  match validate_file_inner(
    path,
    migrations,
    Some((expected_size, expected_sha256)),
    SchemaValidationPolicy::CurrentOrHistorical,
    logger,
  ) {
    Ok((_, Some(page_size))) => Ok(page_size),
    Ok((_, None)) => Err("the staged backup reported no page_size".to_string()),
    Err(StagedValidationError::Reason(reason)) => {
      Err(format!("the backup did not pass validation ({reason:?})"))
    }
    Err(StagedValidationError::IdentityOrPageSize(detail)) => Err(detail),
  }
}

enum StagedValidationError {
  Reason(BackupValidationReason),
  IdentityOrPageSize(String),
}

fn validate_file_inner(
  path: &Path,
  migrations: &[MigrationDef],
  expected_identity: Option<(u64, &str)>,
  policy: SchemaValidationPolicy,
  logger: &dyn Logger,
) -> Result<(BackupCandidate, Option<i64>), StagedValidationError> {
  let refuse_err = |reason, detail: Option<&str>| {
    let _ = refuse(reason, detail, logger);
    StagedValidationError::Reason(reason)
  };

  // Existence and size, which the confirmation dialog also reports.
  let (byte_size, modified_ms) = match std::fs::metadata(path) {
    Ok(stat) if stat.is_file() => {
      let modified = stat
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
      (stat.len(), modified)
    }
    Ok(_) => return Err(refuse_err(BackupValidationReason::NotAFile, None)),
    Err(err) => {
      return Err(refuse_err(
        BackupValidationReason::NotAFile,
        Some(&err.to_string()),
      ))
    }
  };

  // Its own offline non-mutating read-only inspection connection (F05).
  let insp = match crate::core::db::inspect::open_for_inspection(path) {
    crate::core::db::inspect::InspectOpen::Ready(insp) => insp,
    crate::core::db::inspect::InspectOpen::Missing => {
      return Err(refuse_err(BackupValidationReason::NotAFile, None));
    }
    crate::core::db::inspect::InspectOpen::EmptyFile
    | crate::core::db::inspect::InspectOpen::CorruptHeader(_) => {
      return Err(refuse_err(BackupValidationReason::NotADatabase, None));
    }
    crate::core::db::inspect::InspectOpen::IoOrLockError(detail) => {
      return Err(refuse_err(
        BackupValidationReason::NotADatabase,
        Some(&detail),
      ));
    }
  };

  // For staged restores, verify exact size + SHA-256 and read page_size while
  // `InspectConnection` holds Windows `FILE_SHARE_READ` (no continuous write
  // exclusion is claimed after this handle drops).
  let page_size = if let Some((expected_size, expected_sha256)) = expected_identity {
    let (actual_size, actual_sha256) =
      super::restore_service::file_size_and_sha256(path).map_err(|err| {
        StagedValidationError::IdentityOrPageSize(format!(
          "the staged backup identity cannot be read: {err}"
        ))
      })?;
    if actual_size != expected_size || actual_sha256 != expected_sha256 {
      return Err(StagedValidationError::IdentityOrPageSize(
        "the staged backup changed after it was staged".to_string(),
      ));
    }
    let size =
      crate::core::db::pragmas::read_pragma(insp.conn(), "page_size").ok_or_else(|| {
        StagedValidationError::IdentityOrPageSize(
          "the staged backup reported no page_size".to_string(),
        )
      })?;
    Some(size)
  } else {
    None
  };

  let verdict = validate_connection_with_migrations(insp.conn(), migrations, policy, logger);
  drop(insp);

  match verdict {
    Ok(None) => {
      let modified_at = chrono::DateTime::<chrono::Utc>::from(
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(modified_ms.max(0) as u64),
      )
      .format("%Y-%m-%dT%H:%M:%S%.3fZ")
      .to_string();
      Ok((
        BackupCandidate {
          path: path.to_path_buf(),
          byte_size,
          modified_at,
        },
        page_size,
      ))
    }
    Ok(Some(reason)) => Err(refuse_err(reason, None)),
    // A throw from any step is a refusal, never a pass. Same rule as
    // `integrity_check` itself, applied to the whole sequence.
    Err(err) => Err(refuse_err(
      BackupValidationReason::Corrupt,
      Some(&err.to_string()),
    )),
  }
}

/// Runs integrity, foreign-key, and shared history/schema validation on an
/// already opened read-only (or `query_only`) connection under `policy`.
pub(crate) fn validate_connection_with_migrations(
  conn: &Connection,
  migrations: &[MigrationDef],
  policy: SchemaValidationPolicy,
  logger: &dyn Logger,
) -> rusqlite::Result<Option<BackupValidationReason>> {
  if !passes_integrity_check(conn, logger) {
    return Ok(Some(BackupValidationReason::Corrupt));
  }
  if has_foreign_key_violations(conn)? {
    return Ok(Some(BackupValidationReason::ForeignKeyViolation));
  }
  schema_matches_migrations(conn, migrations, policy, logger)
}

/// `PRAGMA quick_check` on a finished backup file, through its own read-only
/// connection (rusqlite 0.43's [`Connection::pragma_query_value`]).
///
/// `quick_check` is the cheap counterpart of `integrity_check`: it verifies
/// the b-tree structure but skips the index-order checks. It is enough to
/// stop a corrupted `VACUUM INTO` output from replacing a good slot. A throw
/// is a failure, exactly as in [`passes_integrity_check`].
pub fn quick_check_file(path: &Path) -> rusqlite::Result<bool> {
  // Uses the shared offline non-mutating inspector (F06: does NOT impose
  // RTWiki baseline admission, so ordinary SQLite databases still pass).
  let insp = match crate::core::db::inspect::open_for_inspection(path) {
    crate::core::db::inspect::InspectOpen::Ready(insp) => insp,
    crate::core::db::inspect::InspectOpen::Missing => {
      return Err(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
        Some("database file is missing".to_string()),
      ));
    }
    crate::core::db::inspect::InspectOpen::EmptyFile
    | crate::core::db::inspect::InspectOpen::CorruptHeader(_) => {
      return Err(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_NOTADB),
        Some("file is not a valid SQLite database".to_string()),
      ));
    }
    crate::core::db::inspect::InspectOpen::IoOrLockError(detail) => {
      return Err(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
        Some(detail),
      ));
    }
  };
  let first_row: String = insp
    .conn()
    .pragma_query_value(None, "quick_check", |row| row.get(0))?;
  Ok(first_row == "ok")
}

/// Counts attachment rows that claim stored bytes (`bytes_stored = 1`) yet
/// have `data IS NULL`, which indicates an incomplete/corrupt attachment row
/// that must refuse a backup.
pub fn count_attachments_awaiting_bytes(conn: &Connection) -> i64 {
  conn
    .query_row(
      "SELECT count(*) AS n FROM attachments WHERE data IS NULL AND bytes_stored = 1",
      [],
      |row| row.get::<_, i64>(0),
    )
    .unwrap_or(0)
}

#[cfg(test)]
#[path = "validation_tests.rs"]
mod tests;
