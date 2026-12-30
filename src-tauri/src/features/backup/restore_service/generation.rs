//! Restore generation identity at the file boundary (plan §3.3, §7.2).
//!
//! The generation row itself lives in the main database's `settings` table
//! ([`crate::features::settings::repo::generation`]). This module reads it from
//! a database file without a `DbWorker` (startup reconciliation runs before the
//! worker exists) and writes the expected restored generation into the private
//! staged candidate, so it commits with the restore.

use crate::core::db::admission::{classify_connection_with, AdmissionClassification};
use crate::core::db::inspect::{open_for_inspection, InspectOpen};
use crate::core::db::migrations::{run_migrations_with, MigrationDef, MIGRATIONS};
use crate::core::logging::Logger;
use crate::features::backup::validation::{
  validate_connection_with_migrations, SchemaValidationPolicy,
};
use crate::features::settings::repo::{
  read_generation_strict, write_generation_core, GENERATION_BASELINE,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::path::Path;

/// What a database file says about its generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenerationState {
  /// No database file at the path.
  Absent,
  /// A database with no generation row: never restored.
  Baseline,
  /// A committed restore generation.
  Value(String),
  /// The database or its stored value cannot be trusted. Fail closed.
  Unreadable(String),
}

impl GenerationState {
  /// The generation as the reconciliation matrix compares it: the baseline
  /// when no restore has run.
  pub fn normalized(&self) -> Option<String> {
    match self {
      GenerationState::Baseline => Some(GENERATION_BASELINE.to_string()),
      GenerationState::Value(generation) => Some(generation.clone()),
      GenerationState::Absent | GenerationState::Unreadable(_) => None,
    }
  }

  pub fn is_readable(&self) -> bool {
    matches!(self, GenerationState::Baseline | GenerationState::Value(_))
  }
}

/// Reads the generation from an already-open read-only inspection connection.
pub fn read_generation_from_connection(conn: &Connection) -> GenerationState {
  match read_generation_strict(conn) {
    Ok(None) => GenerationState::Baseline,
    Ok(Some(generation)) => GenerationState::Value(generation),
    Err(detail) => GenerationState::Unreadable(detail),
  }
}

/// Reads the generation from `database` through the unified offline
/// non-mutating inspection opener. Never creates a database and never writes.
pub fn read_generation_file(database: &Path) -> GenerationState {
  match open_for_inspection(database) {
    InspectOpen::Missing | InspectOpen::EmptyFile => GenerationState::Absent,
    InspectOpen::CorruptHeader(detail) | InspectOpen::IoOrLockError(detail) => {
      GenerationState::Unreadable(detail)
    }
    InspectOpen::Ready(insp) => read_generation_from_connection(insp.conn()),
  }
}

/// Writes `R` into the staged candidate and checkpoints it, so the generation
/// is in the file the Backup API copies (and therefore commits with the
/// restore). The candidate is private to the restore, so a read-write open
/// without create is safe.
pub fn write_generation_into_candidate(candidate: &Path, generation: &str) -> Result<(), String> {
  use crate::core::db::pragmas::apply_and_verify_connection_pragmas;
  let conn = Connection::open_with_flags(candidate, OpenFlags::SQLITE_OPEN_READ_WRITE)
    .map_err(|err| format!("the staged candidate cannot be opened: {err}"))?;
  apply_and_verify_connection_pragmas(&conn, "the staged candidate")?;
  write_generation_core(&conn, generation).map_err(|err| {
    format!("the restore generation cannot be written to the staged candidate: {err}")
  })?;
  checkpoint_if_wal(&conn)?;
  conn
    .close()
    .map_err(|(_, err)| format!("the staged candidate cannot be closed: {err}"))
}

/// Prepares the private staged restore candidate before closing `DbWorker` or
/// touching the live database:
/// 1. Validates history and schema via [`classify_connection_with`].
/// 2. If the candidate is a verified historical prefix (`HistoricalValid`),
///    runs pending migrations transactionally (`run_migrations_with`).
/// 3. Writes the restore generation `R` into `settings`.
/// 4. Verifies integrity, foreign keys, exact latest migration history, and
///    exact latest `ReferenceSchema` (`allow_historical = false`).
/// 5. Checkpoints WAL (if applicable) and closes the connection cleanly.
///
/// Any failure returns `Err` before activation, leaving both the original
/// backup and the live database completely untouched.
pub fn prepare_staged_candidate(
  candidate: &Path,
  generation: &str,
  logger: &dyn Logger,
) -> Result<(), String> {
  prepare_staged_candidate_with_migrations(candidate, generation, MIGRATIONS, logger)
}

/// Testable core of [`prepare_staged_candidate`] accepting an explicit
/// `migrations` registry.
pub fn prepare_staged_candidate_with_migrations(
  candidate: &Path,
  generation: &str,
  migrations: &[MigrationDef],
  logger: &dyn Logger,
) -> Result<(), String> {
  use crate::core::db::pragmas::apply_and_verify_connection_pragmas;
  let mut conn = Connection::open_with_flags(candidate, OpenFlags::SQLITE_OPEN_READ_WRITE)
    .map_err(|err| format!("the staged candidate cannot be opened: {err}"))?;
  apply_and_verify_connection_pragmas(&conn, "the staged candidate")?;

  match classify_connection_with(&conn, migrations) {
    AdmissionClassification::BaselineValid => {}
    AdmissionClassification::HistoricalValid { applied } => {
      logger.info(
        "Migrating historical restore candidate to latest schema",
        &[
          ("event", json!("restore_candidate_migrate")),
          ("fromCount", json!(applied.len())),
          ("toCount", json!(migrations.len())),
        ],
      );
      run_migrations_with(&mut conn, migrations, logger).map_err(|err| {
        format!("the staged backup could not be migrated to this build's schema: {err}")
      })?;
    }
    other => {
      return Err(format!(
        "the staged backup did not pass schema admission before migration ({other:?})"
      ));
    }
  }

  write_generation_core(&conn, generation).map_err(|err| {
    format!("the restore generation cannot be written to the staged candidate: {err}")
  })?;

  match validate_connection_with_migrations(
    &conn,
    migrations,
    SchemaValidationPolicy::LatestOnly,
    logger,
  ) {
    Ok(None) => {}
    Ok(Some(reason)) => {
      return Err(format!(
        "the migrated restore candidate did not pass verification ({reason:?})"
      ));
    }
    Err(err) => {
      return Err(format!(
        "the migrated restore candidate verification failed: {err}"
      ));
    }
  }

  checkpoint_if_wal(&conn)?;
  conn
    .close()
    .map_err(|(_, err)| format!("the staged candidate cannot be closed: {err}"))
}

fn checkpoint_if_wal(conn: &Connection) -> Result<(), String> {
  let journal_mode: String = conn
    .query_row("PRAGMA journal_mode", [], |row| row.get(0))
    .map_err(|err| format!("the staged candidate journal mode cannot be read: {err}"))?;
  if journal_mode.eq_ignore_ascii_case("wal") {
    let (busy, _log, _checkpointed): (i64, i64, i64) = conn
      .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
      })
      .map_err(|err| format!("the staged candidate cannot be checkpointed: {err}"))?;
    if busy != 0 {
      return Err("the staged candidate checkpoint stayed busy".to_string());
    }
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::features::settings::repo::new_generation;

  struct TempDir(std::path::PathBuf);

  impl TempDir {
    fn new(label: &str) -> Self {
      let dir = std::env::temp_dir().join(format!(
        "rtwiki-generation-{label}-{}",
        uuid::Uuid::new_v4()
      ));
      std::fs::create_dir_all(&dir).expect("temp dir");
      Self(dir)
    }
    fn path(&self) -> &Path {
      &self.0
    }
  }

  impl Drop for TempDir {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }

  fn database(path: &Path) -> Connection {
    let conn = Connection::open(path).expect("database");
    conn
      .execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
      .expect("settings table");
    conn
  }

  #[test]
  fn absent_baseline_value_and_unreadable_are_distinguished() {
    let dir = TempDir::new("read");
    let path = dir.path().join("rtwiki.sqlite");
    assert_eq!(read_generation_file(&path), GenerationState::Absent);

    {
      let _conn = database(&path);
    }
    assert_eq!(read_generation_file(&path), GenerationState::Baseline);

    let generation = new_generation();
    {
      let conn = Connection::open(&path).expect("open");
      write_generation_core(&conn, &generation).expect("write");
    }
    assert_eq!(
      read_generation_file(&path),
      GenerationState::Value(generation)
    );

    std::fs::write(&path, b"not a database").expect("corrupt");
    assert!(matches!(
      read_generation_file(&path),
      GenerationState::Unreadable(_)
    ));
  }

  #[test]
  fn a_generation_written_into_the_candidate_is_committed_to_its_main_file() {
    let dir = TempDir::new("candidate");
    let path = dir.path().join("candidate.sqlite");
    {
      let conn = database(&path);
      conn
        .execute_batch("INSERT INTO settings (key, value) VALUES ('other', '1')")
        .expect("seed");
    }
    let generation = new_generation();
    write_generation_into_candidate(&path, &generation).expect("write");

    // Read through a fresh connection: the value is in the main file, not a
    // sidecar that a copy would miss.
    assert_eq!(
      read_generation_file(&path),
      GenerationState::Value(generation)
    );
    assert!(!path.with_extension("sqlite-wal").exists());
  }
}
