//! Shared non-mutating database admission classifier and policy gate.
//!
//! Classifies any SQLite target file (or already-opened [`InspectConnection`])
//! into a typed [`AdmissionClassification`] without writing to the database or
//! creating sidecars, then enforces the caller's [`AdmissionPolicy`]:
//! - [`AdmissionPolicy::CreateOrOpen`] (startup): admits `Missing`, `Empty`,
//!   or `BaselineValid`.
//! - [`AdmissionPolicy::ExistingBaselineOnly`] (`OpenMode::OpenExisting` in
//!   worker reopen, backup validation, restore proof): admits `BaselineValid`
//!   only.

use crate::core::db::inspect::{open_for_inspection, InspectOpen};
use crate::core::db::migrations::{
  check_against_reference, required_migration_names, SchemaMismatch,
};
use crate::core::error::{CoreError, Result};
use rusqlite::Connection;
use std::path::Path;

/// Classification of a candidate SQLite database target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionClassification {
  /// The database file does not exist on disk.
  Missing,
  /// The file is 0 bytes or is a valid SQLite database with zero non-`sqlite_*`
  /// schema objects.
  Empty,
  /// The database has `_migrations == ["001_initial"]` AND matches
  /// `ReferenceSchema` identically across tables, views, indexes, and triggers.
  BaselineValid,
  /// `_migrations` exists but does not equal `["001_initial"]` (e.g. legacy
  /// 17-migration history, partial history, unknown migration, or malformed
  /// `_migrations` table).
  LegacyOrInvalidHistory { found: Vec<String> },
  /// The database contains user schema objects (`sqlite_master`) but has no
  /// `_migrations` table.
  PopulatedWithoutHistory { objects: Vec<String> },
  /// `_migrations` equals `["001_initial"]`, but the actual schema does not
  /// match `ReferenceSchema`.
  SchemaMismatch(SchemaMismatch),
  /// The file is non-empty but does not have a valid 100-byte SQLite header.
  CorruptHeader(String),
  /// Permissions, sharing violation, lock conflict, or inspection I/O error.
  IoOrLockError(String),
}

/// Mode-aware admission policy enforced by callers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionPolicy {
  /// Initial startup: may initialize a missing or empty database, or open an
  /// existing `BaselineValid` database.
  CreateOrOpen,
  /// Restore reopen, backup validation, and restore proof: only an existing
  /// `BaselineValid` database is admitted.
  ExistingBaselineOnly,
}

fn classify_sqlite_error(context: &str, err: rusqlite::Error) -> AdmissionClassification {
  let msg = format!("{context}: {err}");
  if let rusqlite::Error::SqliteFailure(code, _) = &err {
    if matches!(
      code.code,
      rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
    ) {
      return AdmissionClassification::CorruptHeader(msg);
    }
  }
  AdmissionClassification::IoOrLockError(msg)
}

/// Classifies an already-open read-only inspection connection without mutating
/// the database.
pub fn classify_connection(conn: &Connection) -> AdmissionClassification {
  let mut stmt = match conn.prepare(
    "SELECT name FROM sqlite_master WHERE substr(name, 1, 7) != 'sqlite_' ORDER BY type, name",
  ) {
    Ok(stmt) => stmt,
    Err(err) => return classify_sqlite_error("failed to inspect sqlite_master", err),
  };

  let objects: Vec<String> = match stmt
    .query_map([], |row| row.get::<_, String>(0))
    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
  {
    Ok(objs) => objs,
    Err(err) => return classify_sqlite_error("failed to read sqlite_master rows", err),
  };

  if objects.is_empty() {
    return AdmissionClassification::Empty;
  }

  let has_migrations_table: bool = match conn.query_row(
    "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_migrations'",
    [],
    |_| Ok(true),
  ) {
    Ok(present) => present,
    Err(rusqlite::Error::QueryReturnedNoRows) => false,
    Err(err) => return classify_sqlite_error("failed to check _migrations table presence", err),
  };

  if !has_migrations_table {
    return AdmissionClassification::PopulatedWithoutHistory { objects };
  }

  let applied: Vec<String> = match conn
    .prepare("SELECT name FROM _migrations ORDER BY id")
    .and_then(|mut s| {
      s.query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()
    }) {
    Ok(names) => names,
    Err(err) => {
      return match &err {
        rusqlite::Error::SqliteFailure(code, _)
          if matches!(
            code.code,
            rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
          ) =>
        {
          classify_sqlite_error("failed to read _migrations table", err)
        }
        rusqlite::Error::SqliteFailure(code, _) if code.code == rusqlite::ErrorCode::Unknown => {
          AdmissionClassification::LegacyOrInvalidHistory { found: Vec::new() }
        }
        rusqlite::Error::SqlInputError { .. }
        | rusqlite::Error::InvalidColumnType(_, _, _)
        | rusqlite::Error::FromSqlConversionFailure(_, _, _) => {
          AdmissionClassification::LegacyOrInvalidHistory { found: Vec::new() }
        }
        _ => classify_sqlite_error("failed to read _migrations table", err),
      };
    }
  };

  let required = required_migration_names();
  if applied != required {
    return AdmissionClassification::LegacyOrInvalidHistory { found: applied };
  }

  match check_against_reference(conn) {
    Ok(None) => AdmissionClassification::BaselineValid,
    Ok(Some(mismatch)) => AdmissionClassification::SchemaMismatch(mismatch),
    Err(err) => AdmissionClassification::IoOrLockError(err),
  }
}

/// Classifies `path` via [`open_for_inspection`] without mutating the target.
pub fn classify_database(path: &Path) -> AdmissionClassification {
  match open_for_inspection(path) {
    InspectOpen::Missing => AdmissionClassification::Missing,
    InspectOpen::EmptyFile => AdmissionClassification::Empty,
    InspectOpen::CorruptHeader(detail) => AdmissionClassification::CorruptHeader(detail),
    InspectOpen::IoOrLockError(detail) => AdmissionClassification::IoOrLockError(detail),
    InspectOpen::Ready(insp) => classify_connection(insp.conn()),
  }
}

/// Enforces `policy` on a previously computed [`AdmissionClassification`].
pub fn enforce_admission(
  classification: &AdmissionClassification,
  policy: AdmissionPolicy,
) -> Result<()> {
  match (policy, classification) {
    (_, AdmissionClassification::BaselineValid) => Ok(()),
    (AdmissionPolicy::CreateOrOpen, AdmissionClassification::Missing)
    | (AdmissionPolicy::CreateOrOpen, AdmissionClassification::Empty) => Ok(()),
    (AdmissionPolicy::ExistingBaselineOnly, AdmissionClassification::Missing) => Err(
      CoreError::Migration("database file is missing; an existing baseline database is required".to_string()),
    ),
    (AdmissionPolicy::ExistingBaselineOnly, AdmissionClassification::Empty) => Err(
      CoreError::Migration("database file is empty; an existing baseline database is required".to_string()),
    ),
    (_, AdmissionClassification::LegacyOrInvalidHistory { found }) => Err(CoreError::Migration(
      format!(
        "database migration history {:?} is incompatible with this build's baseline schema ({:?}); refusing to open or mutate it",
        found,
        required_migration_names()
      ),
    )),
    (_, AdmissionClassification::PopulatedWithoutHistory { objects }) => Err(CoreError::Migration(
      format!(
        "database contains existing objects ({}) without RTWiki migration history; refusing to open or mutate it",
        objects.join(", ")
      ),
    )),
    (_, AdmissionClassification::SchemaMismatch(mismatch)) => Err(CoreError::Migration(format!(
      "database schema does not match this build's baseline schema: {mismatch}"
    ))),
    (_, AdmissionClassification::CorruptHeader(detail)) => {
      Err(CoreError::IntegrityFailed(detail.clone()))
    }
    (_, AdmissionClassification::IoOrLockError(detail)) => Err(CoreError::Config(detail.clone())),
  }
}

/// Classifies `path` non-mutatingly and enforces `policy`.
pub fn admit_database(path: &Path, policy: AdmissionPolicy) -> Result<AdmissionClassification> {
  let classification = classify_database(path);
  enforce_admission(&classification, policy)?;
  Ok(classification)
}

/// Classifies an already-open inspection connection and enforces `policy`.
pub fn admit_connection(
  conn: &Connection,
  policy: AdmissionPolicy,
) -> Result<AdmissionClassification> {
  let classification = classify_connection(conn);
  enforce_admission(&classification, policy)?;
  Ok(classification)
}

#[cfg(test)]
#[path = "admission_tests.rs"]
mod tests;
