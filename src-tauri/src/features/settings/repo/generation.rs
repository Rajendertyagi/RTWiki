//! The restore generation identity, stored in the main database's one
//! `settings` table ([ADR-061](../../../../../docs/adr/ADR-061-sqlite-native-restore-and-control-ledger.md)).
//!
//! A generation names the committed contents of the database. An absent row is
//! the [`GENERATION_BASELINE`]: every install starts there, and only a
//! completed native restore writes a new unique value. Startup reconciliation
//! compares this value with the control ledger's recorded expected original and
//! restored generations; a value that cannot be parsed is an error, never
//! silently the baseline.

use super::models::SettingsResult;
use super::raw::{read_raw_core, write_raw_core};
use crate::core::config::SETTINGS_KEY_RESTORE_GENERATION;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

/// The generation of a database that has never been restored.
pub const GENERATION_BASELINE: &str = "baseline";

/// Reads the generation through the lenient settings reader: an absent row or
/// an unreadable database is `None` (the baseline). Use
/// [`read_generation_strict`] wherever a corrupt value must fail closed.
pub fn read_generation_core(conn: &Connection) -> Option<String> {
  let raw = read_raw_core(conn, SETTINGS_KEY_RESTORE_GENERATION)?;
  let value = super::raw::parse_json(Some(&raw))?;
  value.as_str().map(str::to_string)
}

/// Reads the generation distinguishing three cases: no row (the baseline),
/// a stored generation, or an error when the database or the stored value
/// cannot be trusted. A malformed value is a refusal, not a baseline.
pub fn read_generation_strict(conn: &Connection) -> Result<Option<String>, String> {
  let has_settings: Option<String> = conn
    .query_row(
      "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'settings'",
      [],
      |row| row.get(0),
    )
    .optional()
    .map_err(|err| format!("the generation settings cannot be read: {err}"))?;
  if has_settings.is_none() {
    // A database from before migration 012: no generation was ever written.
    return Ok(None);
  }
  let raw: Option<String> = conn
    .query_row(
      "SELECT value FROM settings WHERE key = ?1",
      params![SETTINGS_KEY_RESTORE_GENERATION],
      |row| row.get(0),
    )
    .optional()
    .map_err(|err| format!("the generation settings cannot be read: {err}"))?;
  match raw {
    None => Ok(None),
    Some(raw) => match serde_json::from_str::<Value>(&raw) {
      Ok(Value::String(generation)) if !generation.is_empty() => Ok(Some(generation)),
      _ => Err("the stored restore generation is malformed".to_string()),
    },
  }
}

/// Writes a generation as the settings row stores every string: JSON text.
pub fn write_generation_core(conn: &Connection, generation: &str) -> SettingsResult<()> {
  let value = Value::String(generation.to_string()).to_string();
  write_raw_core(conn, SETTINGS_KEY_RESTORE_GENERATION, &value)
}

/// A fresh unique generation for one restore.
pub fn new_generation() -> String {
  uuid::Uuid::new_v4().to_string()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn settings_db() -> Connection {
    let conn = Connection::open_in_memory().expect("memory db");
    conn
      .execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
      .expect("settings table");
    conn
  }

  #[test]
  fn an_absent_row_is_the_baseline_and_a_written_one_round_trips() {
    let conn = settings_db();
    assert_eq!(read_generation_core(&conn), None);
    assert_eq!(read_generation_strict(&conn), Ok(None));

    let generation = new_generation();
    write_generation_core(&conn, &generation).expect("write");
    assert_eq!(read_generation_core(&conn), Some(generation.clone()));
    assert_eq!(read_generation_strict(&conn), Ok(Some(generation)));
  }

  #[test]
  fn a_malformed_value_is_refused_rather_than_read_as_the_baseline() {
    let conn = settings_db();
    conn
      .execute(
        "INSERT INTO settings (key, value) VALUES (?1, 'not-json')",
        params![SETTINGS_KEY_RESTORE_GENERATION],
      )
      .expect("malformed row");
    assert_eq!(read_generation_core(&conn), None, "the lenient reader");
    assert!(
      read_generation_strict(&conn).is_err(),
      "the strict reader refuses"
    );
  }

  #[test]
  fn a_database_without_the_settings_table_is_the_baseline() {
    let conn = Connection::open_in_memory().expect("memory db");
    assert_eq!(read_generation_strict(&conn), Ok(None));
  }
}
