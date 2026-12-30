//! Full proof of a database's identity, shared by the native restore, its
//! settlement and recovery (plan §7.1, §8 step 15).
//!
//! `quick_check` alone is never proof: it skips the index-order checks and says
//! nothing about foreign keys, the schema this build needs, or which database
//! the file actually is. Proving that a database is recovered requires all of:
//! `integrity_check`, `foreign_key_check`, the schema check and the generation
//! identity.

use crate::core::db::inspect::{open_for_inspection, InspectOpen};
use crate::core::db::migrations::{MigrationDef, MIGRATIONS};
use crate::core::logging::Logger;
use crate::features::backup::validation::{
  validate_connection_with_migrations, SchemaValidationPolicy,
};
use rusqlite::Connection;
use std::path::Path;

/// Proves an already-open read-only inspection connection requires the latest
/// schema ([`SchemaValidationPolicy::LatestOnly`]). Used for active restore
/// activation, live/preserved snapshot verification, and post-migration proof.
pub fn prove_database_connection(
  conn: &Connection,
  allowed: &[&str],
  logger: &dyn Logger,
) -> Result<String, String> {
  prove_database_connection_with_policy(conn, allowed, SchemaValidationPolicy::LatestOnly, logger)
}

/// Proves an already-open read-only inspection connection under an explicit
/// [`SchemaValidationPolicy`] (`F08`: allows `reconcile_startup` to reuse
/// `StartupInspectionSession` without opening or copying the database a second
/// time).
pub fn prove_database_connection_with_policy(
  conn: &Connection,
  allowed: &[&str],
  policy: SchemaValidationPolicy,
  logger: &dyn Logger,
) -> Result<String, String> {
  prove_database_connection_with_migrations(conn, allowed, MIGRATIONS, policy, logger)
}

/// Testable core of [`prove_database_connection_with_policy`] accepting an
/// explicit `migrations` registry.
pub fn prove_database_connection_with_migrations(
  conn: &Connection,
  allowed: &[&str],
  migrations: &[MigrationDef],
  policy: SchemaValidationPolicy,
  logger: &dyn Logger,
) -> Result<String, String> {
  match validate_connection_with_migrations(conn, migrations, policy, logger) {
    Ok(None) => {}
    Ok(Some(reason)) => return Err(format!("the database did not pass validation ({reason:?})")),
    Err(err) => {
      return Err(format!(
        "the database did not pass validation (Corrupt: {err})"
      ))
    }
  }
  let generation = match crate::features::settings::repo::read_generation_strict(conn) {
    Ok(None) => crate::features::settings::repo::GENERATION_BASELINE.to_string(),
    Ok(Some(generation)) => generation,
    Err(detail) => return Err(format!("the database generation cannot be read: {detail}")),
  };
  if !allowed.contains(&generation.as_str()) {
    return Err(format!(
      "the database generation {generation} is not one of the expected generations ({})",
      allowed.join(", ")
    ));
  }
  let pages: i64 = conn
    .query_row("SELECT count(*) FROM pages", [], |row| row.get(0))
    .map_err(|err| format!("the database has no readable pages table: {err}"))?;
  let _ = pages;
  Ok(generation)
}

/// Proves that `path` is an intact RTWiki database at the latest schema
/// ([`SchemaValidationPolicy::LatestOnly`]) whose generation is one of
/// `allowed`. Returns the matching generation, or a refusal explaining which
/// proof failed.
pub fn prove_database(
  path: &Path,
  allowed: &[&str],
  logger: &dyn Logger,
) -> Result<String, String> {
  prove_database_with_policy(path, allowed, SchemaValidationPolicy::LatestOnly, logger)
}

/// Proves `path` under an explicit [`SchemaValidationPolicy`]. Opens `path`
/// via the unified offline non-mutating inspection opener so crashed
/// WAL/rollback journals recover on a private copy without mutating original
/// files.
pub fn prove_database_with_policy(
  path: &Path,
  allowed: &[&str],
  policy: SchemaValidationPolicy,
  logger: &dyn Logger,
) -> Result<String, String> {
  prove_database_with_migrations(path, allowed, MIGRATIONS, policy, logger)
}

/// Testable core of [`prove_database_with_policy`] accepting an explicit
/// `migrations` registry.
pub fn prove_database_with_migrations(
  path: &Path,
  allowed: &[&str],
  migrations: &[MigrationDef],
  policy: SchemaValidationPolicy,
  logger: &dyn Logger,
) -> Result<String, String> {
  let insp = match open_for_inspection(path) {
    InspectOpen::Missing => return Err("the database file is missing".to_string()),
    InspectOpen::EmptyFile | InspectOpen::CorruptHeader(_) => {
      return Err("the database did not pass validation (NotADatabase)".to_string());
    }
    InspectOpen::IoOrLockError(detail) => {
      return Err(format!("the database cannot be opened read-only: {detail}"));
    }
    InspectOpen::Ready(insp) => insp,
  };
  prove_database_connection_with_migrations(insp.conn(), allowed, migrations, policy, logger)
}
