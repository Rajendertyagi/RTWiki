//! Restore generation identity at the file boundary (plan §3.3, §7.2).
//!
//! The generation row itself lives in the main database's `settings` table
//! ([`crate::features::settings::repo::generation`]). This module reads it from
//! a database file without a `DbWorker` (startup reconciliation runs before the
//! worker exists) and writes the expected restored generation into the private
//! staged candidate, so it commits with the restore.

use crate::core::config::DATABASE_FILENAME;
use crate::features::settings::repo::{
  read_generation_strict, write_generation_core, GENERATION_BASELINE,
};
use rusqlite::{Connection, OpenFlags};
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

/// Opens an existing database for read-only inspection. Uses
/// `SQLITE_OPEN_READ_WRITE` (never `CREATE`) plus `PRAGMA query_only = ON` so
/// SQLite can recover a crashed WAL file; falls back to
/// `SQLITE_OPEN_READ_ONLY` only if the OS denies write access.
pub(super) fn open_readonly_wal_safe(database: &Path) -> rusqlite::Result<Connection> {
  if let Ok(conn) = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_WRITE) {
    if conn.execute_batch("PRAGMA query_only = ON").is_ok() {
      return Ok(conn);
    }
  }
  Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)
}

/// Reads the generation from `database` through its own read-only connection.
/// Never creates a database and never writes.
pub fn read_generation_file(database: &Path) -> GenerationState {
  if !database.is_file() {
    return GenerationState::Absent;
  }
  let conn = match open_readonly_wal_safe(database) {
    Ok(conn) => conn,
    Err(err) => {
      return GenerationState::Unreadable(format!("the database cannot be opened: {err}"))
    }
  };
  match read_generation_strict(&conn) {
    Ok(None) => GenerationState::Baseline,
    Ok(Some(generation)) => GenerationState::Value(generation),
    Err(detail) => GenerationState::Unreadable(detail),
  }
}

/// Reads the live database's original generation from `data_dir` without a
/// `DbWorker`, failing closed when the file is missing or unreadable.
pub(super) fn read_original_generation(data_dir: &Path) -> Result<String, String> {
  match read_generation_file(&data_dir.join(DATABASE_FILENAME)) {
    GenerationState::Value(value) => Ok(value),
    GenerationState::Baseline => Ok(GENERATION_BASELINE.to_string()),
    GenerationState::Absent => {
      Err("the live database is missing; cannot read its generation".to_string())
    }
    GenerationState::Unreadable(detail) => Err(format!(
      "the live database generation could not be read: {detail}"
    )),
  }
}

/// Writes `R` into the staged candidate and checkpoints it, so the generation
/// is in the file the Backup API copies (and therefore commits with the
/// restore). The candidate is private to the restore, so a read-write open
/// without create is safe.
pub fn write_generation_into_candidate(candidate: &Path, generation: &str) -> Result<(), String> {
  use crate::core::db::pragmas::{read_pragma, BUSY_TIMEOUT_MS, SYNCHRONOUS_FULL};
  let conn = Connection::open_with_flags(candidate, OpenFlags::SQLITE_OPEN_READ_WRITE)
    .map_err(|err| format!("the staged candidate cannot be opened: {err}"))?;
  conn
    .busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS as u64))
    .map_err(|err| format!("the staged candidate busy timeout failed: {err}"))?;
  conn
    .execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON")
    .map_err(|err| format!("the staged candidate settings failed: {err}"))?;
  let synchronous = read_pragma(&conn, "synchronous");
  if synchronous != Some(SYNCHRONOUS_FULL) {
    return Err(format!(
      "the staged candidate did not take synchronous = FULL (got {synchronous:?})"
    ));
  }
  write_generation_core(&conn, generation).map_err(|err| {
    format!("the restore generation cannot be written to the staged candidate: {err}")
  })?;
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
  conn
    .close()
    .map_err(|(_, err)| format!("the staged candidate cannot be closed: {err}"))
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
