//! Shared non-mutating database admission classifier and policy gate.
//!
//! Classifies any SQLite target file (or already-opened [`InspectConnection`])
//! into a typed [`AdmissionClassification`] without writing to the database or
//! creating sidecars, then enforces the caller's [`AdmissionPolicy`]:
//! - [`AdmissionPolicy::CreateOrOpen`] (startup): admits `Missing`, `Empty`,
//!   `BaselineValid`, or `HistoricalValid` (a verified non-empty strict prefix
//!   whose schema matches its historical reference schema, eligible for
//!   transactional forward migration).
//! - [`AdmissionPolicy::ExistingBaselineOnly`] (`OpenMode::OpenExisting` in
//!   worker reopen, post-migration verification, restore proof): admits
//!   `BaselineValid` only (exact latest migration history and latest schema).

use crate::core::db::inspect::{open_for_inspection, InspectOpen};
use crate::core::db::migrations::{
  check_against_reference_with, classify_migration_history, MigrationDef, MigrationHistoryStatus,
  SchemaMismatch, MIGRATIONS,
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
  /// The database has exact current `_migrations` history AND matches the
  /// latest `ReferenceSchema` identically across tables, views, indexes, and
  /// triggers.
  BaselineValid,
  /// The database has a verified non-empty strict prefix of the authoritative
  /// migration list (`1 <= applied.len() < expected.len()`) AND matches the
  /// corresponding historical `ReferenceSchema` identically across tables,
  /// views, indexes, and triggers.
  HistoricalValid { applied: Vec<String> },
  /// `_migrations` exists but is neither the exact current history nor a valid
  /// non-empty strict prefix (e.g. empty, legacy 17-migration history, unknown
  /// or future migration, reordered, duplicated, skipped, or malformed table).
  LegacyOrInvalidHistory { found: Vec<String> },
  /// The database contains user schema objects (`sqlite_master`) but has no
  /// `_migrations` table.
  PopulatedWithoutHistory { objects: Vec<String> },
  /// `_migrations` is a valid current or historical prefix, but the actual
  /// schema does not match the corresponding `ReferenceSchema`.
  SchemaMismatch(SchemaMismatch),
  /// The file is non-empty but does not have a valid 100-byte SQLite header.
  CorruptHeader(String),
  /// Permissions, sharing violation, lock conflict, or inspection I/O error.
  IoOrLockError(String),
}

/// Mode-aware admission policy enforced by callers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionPolicy {
  /// Initial startup: may initialize a missing or empty database, open an
  /// existing `BaselineValid` database, or upgrade a verified
  /// `HistoricalValid` database transactionally.
  CreateOrOpen,
  /// Restore reopen, post-migration verification, and live-database proof:
  /// only an existing `BaselineValid` (latest schema) database is admitted.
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

/// Classifies an already-open read-only inspection connection against the
/// production [`MIGRATIONS`] registry without mutating the database.
pub fn classify_connection(conn: &Connection) -> AdmissionClassification {
  classify_connection_with(conn, MIGRATIONS)
}

/// Classifies an already-open read-only inspection connection against an
/// explicit ordered `migrations` registry without mutating the database.
pub fn classify_connection_with(
  conn: &Connection,
  migrations: &[MigrationDef],
) -> AdmissionClassification {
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

  let expected_names: Vec<&str> = migrations.iter().map(|m| m.name).collect();
  match classify_migration_history(&applied, &expected_names) {
    MigrationHistoryStatus::Current => {
      match check_against_reference_with(conn, migrations, migrations.len()) {
        Ok(None) => AdmissionClassification::BaselineValid,
        Ok(Some(mismatch)) => AdmissionClassification::SchemaMismatch(mismatch),
        Err(err) => AdmissionClassification::IoOrLockError(err),
      }
    }
    MigrationHistoryStatus::HistoricalPrefix { applied_count } => {
      match check_against_reference_with(conn, migrations, applied_count) {
        Ok(None) => AdmissionClassification::HistoricalValid { applied },
        Ok(Some(mismatch)) => AdmissionClassification::SchemaMismatch(mismatch),
        Err(err) => AdmissionClassification::IoOrLockError(err),
      }
    }
    MigrationHistoryStatus::UnknownOrTooNew { found }
    | MigrationHistoryStatus::InvalidOrderOrIncomplete { found } => {
      AdmissionClassification::LegacyOrInvalidHistory { found }
    }
  }
}

/// Classifies `path` via [`open_for_inspection`] against [`MIGRATIONS`]
/// without mutating the target.
pub fn classify_database(path: &Path) -> AdmissionClassification {
  classify_database_with(path, MIGRATIONS)
}

/// Classifies `path` via [`open_for_inspection`] against an explicit
/// `migrations` registry without mutating the target.
pub fn classify_database_with(path: &Path, migrations: &[MigrationDef]) -> AdmissionClassification {
  match open_for_inspection(path) {
    InspectOpen::Missing => AdmissionClassification::Missing,
    InspectOpen::EmptyFile => AdmissionClassification::Empty,
    InspectOpen::CorruptHeader(detail) => AdmissionClassification::CorruptHeader(detail),
    InspectOpen::IoOrLockError(detail) => AdmissionClassification::IoOrLockError(detail),
    InspectOpen::Ready(insp) => classify_connection_with(insp.conn(), migrations),
  }
}

/// Enforces `policy` on a previously computed [`AdmissionClassification`].
pub fn enforce_admission(
  classification: &AdmissionClassification,
  policy: AdmissionPolicy,
) -> Result<()> {
  enforce_admission_with(classification, policy, MIGRATIONS)
}

/// Enforces `policy` on a previously computed [`AdmissionClassification`] for
/// an explicit `migrations` registry.
pub fn enforce_admission_with(
  classification: &AdmissionClassification,
  policy: AdmissionPolicy,
  migrations: &[MigrationDef],
) -> Result<()> {
  let expected_names: Vec<&str> = migrations.iter().map(|m| m.name).collect();
  match (policy, classification) {
    (_, AdmissionClassification::BaselineValid) => Ok(()),
    (AdmissionPolicy::CreateOrOpen, AdmissionClassification::Missing)
    | (AdmissionPolicy::CreateOrOpen, AdmissionClassification::Empty)
    | (AdmissionPolicy::CreateOrOpen, AdmissionClassification::HistoricalValid { .. }) => Ok(()),
    (AdmissionPolicy::ExistingBaselineOnly, AdmissionClassification::Missing) => Err(
      CoreError::Migration("database file is missing; an existing baseline database is required".to_string()),
    ),
    (AdmissionPolicy::ExistingBaselineOnly, AdmissionClassification::Empty) => Err(
      CoreError::Migration("database file is empty; an existing baseline database is required".to_string()),
    ),
    (AdmissionPolicy::ExistingBaselineOnly, AdmissionClassification::HistoricalValid { applied }) => {
      Err(CoreError::Migration(format!(
        "database migration history {applied:?} is behind this build's latest schema ({expected_names:?}); migration is required before opening as an existing latest database"
      )))
    }
    (_, AdmissionClassification::LegacyOrInvalidHistory { found }) => Err(CoreError::Migration(
      format!(
        "database migration history {found:?} is incompatible with this build's schema ({expected_names:?}); refusing to open or mutate it"
      ),
    )),
    (_, AdmissionClassification::PopulatedWithoutHistory { objects }) => Err(CoreError::Migration(
      format!(
        "database contains existing objects ({}) without RTWiki migration history; refusing to open or mutate it",
        objects.join(", ")
      ),
    )),
    (_, AdmissionClassification::SchemaMismatch(mismatch)) => Err(CoreError::Migration(format!(
      "database schema does not match this build's reference schema: {mismatch}"
    ))),
    (_, AdmissionClassification::CorruptHeader(detail)) => {
      Err(CoreError::IntegrityFailed(detail.clone()))
    }
    (_, AdmissionClassification::IoOrLockError(detail)) => Err(CoreError::Config(detail.clone())),
  }
}

/// Classifies `path` non-mutatingly and enforces `policy`.
pub fn admit_database(path: &Path, policy: AdmissionPolicy) -> Result<AdmissionClassification> {
  admit_database_with(path, policy, MIGRATIONS)
}

/// Classifies `path` non-mutatingly against `migrations` and enforces `policy`.
pub fn admit_database_with(
  path: &Path,
  policy: AdmissionPolicy,
  migrations: &[MigrationDef],
) -> Result<AdmissionClassification> {
  let classification = classify_database_with(path, migrations);
  enforce_admission_with(&classification, policy, migrations)?;
  Ok(classification)
}

/// Classifies an already-open inspection connection and enforces `policy`.
pub fn admit_connection(
  conn: &Connection,
  policy: AdmissionPolicy,
) -> Result<AdmissionClassification> {
  admit_connection_with(conn, policy, MIGRATIONS)
}

/// Classifies an already-open inspection connection against `migrations` and
/// enforces `policy`.
pub fn admit_connection_with(
  conn: &Connection,
  policy: AdmissionPolicy,
  migrations: &[MigrationDef],
) -> Result<AdmissionClassification> {
  let classification = classify_connection_with(conn, migrations);
  enforce_admission_with(&classification, policy, migrations)?;
  Ok(classification)
}

#[cfg(test)]
#[path = "admission_tests.rs"]
mod tests;
