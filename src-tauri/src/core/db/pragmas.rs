//! Startup pragmas, in the exact Bun order, plus the integrity check.
//!
//! Port of `src/server/database/index.ts` (`ensureStoragePragmas`,
//! `initDatabase` pragma block, `checkIntegrity`).
//!
//! Order is load-bearing and silent when wrong:
//! 1. `page_size = 8192` and `auto_vacuum = INCREMENTAL` **before**
//!    `journal_mode = WAL` — SQLite honours both only on a database with
//!    no tables yet, and `page_size` is ignored entirely once in WAL mode
//!    (not even `VACUUM` can undo that). Values are read back and stale
//!    names returned so a pre-existing database reports itself.
//! 2. `journal_mode = WAL`, `foreign_keys = ON`, `busy_timeout = 5000`,
//!    `synchronous = FULL` (FULL, not NORMAL: it is what makes
//!    `VACUUM INTO` fsync its output — see `database/index.ts`).

use crate::core::error::{CoreError, Result};
use rusqlite::Connection;
use std::time::Duration;

/// `page_size` value (ADR-014: one of SQLite's two recommended sizes for
/// large BLOB I/O).
pub const PAGE_SIZE: i64 = 8192;
/// `auto_vacuum = INCREMENTAL` readback value.
pub const AUTO_VACUUM_INCREMENTAL: i64 = 2;
/// Normal connection busy timeout, milliseconds.
pub const BUSY_TIMEOUT_MS: i64 = 5000;
/// `synchronous = FULL` readback value.
pub const SYNCHRONOUS_FULL: i64 = 2;
/// Bounded per-connection SQLite page cache (-32768 KiB = 32 MiB, allocated lazily).
/// Replaces bundled SQLite's compiled -2000 KiB (~2 MiB) default; verified by
/// WP-3E Rust-native benchmarks with zero durability changes.
pub const CACHE_SIZE_KIB: i64 = -32_768;

/// Storage pragmas applied together, before anything else.
const STORAGE_PRAGMAS: [(&str, i64); 2] = [
  ("page_size", PAGE_SIZE),
  ("auto_vacuum", AUTO_VACUUM_INCREMENTAL),
];

/// Connection pragmas applied after WAL, with the value each must read
/// back. A mismatch is a warning, never fatal: Bun tolerates SQLite
/// clamping silently, but the log line makes it visible.
const CONNECTION_PRAGMAS: [(&str, i64); 3] = [
  ("foreign_keys", 1),
  ("busy_timeout", BUSY_TIMEOUT_MS),
  ("synchronous", SYNCHRONOUS_FULL),
];

/// Reads a single-value pragma. Returns `None` when there is no row or
/// the value is not an integer (mirrors `readPragma`).
pub fn read_pragma(conn: &Connection, name: &str) -> Option<i64> {
  conn
    .pragma_query_value(None, name, |row| row.get::<_, i64>(0))
    .ok()
}

/// Applies the storage pragmas and confirms they took effect.
///
/// Safe on every startup: the pragmas are no-ops once correct, and the
/// readback is what makes an older database report stale settings rather
/// than quietly never reclaiming space. Returns the labels that did not
/// take effect (empty when all applied).
pub fn ensure_storage_pragmas(conn: &Connection) -> Result<Vec<String>> {
  for (name, value) in STORAGE_PRAGMAS {
    conn.pragma_update(None, name, value)?;
  }
  let stale = STORAGE_PRAGMAS
    .iter()
    .filter(|(label, expected)| read_pragma(conn, label) != Some(*expected))
    .map(|(label, _)| (*label).to_string())
    .collect();
  Ok(stale)
}

/// Outcome of applying the startup pragmas.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PragmaReport {
  /// Storage-pragma labels that did not take effect (see
  /// [`ensure_storage_pragmas`]); the caller logs them.
  pub storage_stale: Vec<String>,
  /// Connection pragmas whose readback disagreed (`pragma expected X, got Y`);
  /// the caller logs them through the same injected logger.
  pub connection_mismatches: Vec<String>,
}

/// Applies every startup pragma in the Bun order and reports what did not
/// take effect. The caller logs both lists through its injected logger,
/// mirroring `initDatabase`.
pub fn apply_pragmas(conn: &Connection) -> Result<PragmaReport> {
  // BEFORE journal_mode = WAL, and before any table.
  let storage_stale = ensure_storage_pragmas(conn)?;

  let journal_mode: String =
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
  // WAL is a hard requirement in every build profile: without it the
  // database silently runs in another journal mode (the old
  // debug_assert_eq! was compiled out of release builds).
  if !journal_mode.eq_ignore_ascii_case("wal") {
    return Err(CoreError::Config(format!(
      "SQLite could not enable WAL journal mode (journal_mode is '{journal_mode}')"
    )));
  }
  conn.pragma_update(None, "foreign_keys", "ON")?;
  // Typed setter instead of formatted SQL: the value is the same 5000 ms.
  conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS as u64))?;
  // FULL, not NORMAL, and not left unset (see module docs).
  conn.pragma_update(None, "synchronous", "FULL")?;
  // Bounded 32 MiB page cache for the main worker connection.
  conn.pragma_update(None, "cache_size", CACHE_SIZE_KIB)?;
  Ok(PragmaReport {
    storage_stale,
    connection_mismatches: readback_mismatches(conn),
  })
}

/// Sets `busy_timeout`, `synchronous = FULL`, and `foreign_keys = ON`, then
/// verifies all three through [`readback_mismatches`]. Never modifies
/// `journal_mode`, `query_only`, or storage pragmas (`page_size`, `auto_vacuum`).
pub(crate) fn apply_and_verify_connection_pragmas(
  conn: &Connection,
  label: &str,
) -> std::result::Result<(), String> {
  conn
    .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS as u64))
    .map_err(|err| format!("{label} busy timeout failed: {err}"))?;
  conn
    .pragma_update(None, "synchronous", "FULL")
    .and_then(|()| conn.pragma_update(None, "foreign_keys", "ON"))
    .map_err(|err| format!("{label} settings failed: {err}"))?;
  let mismatches = readback_mismatches(conn);
  if !mismatches.is_empty() {
    return Err(format!(
      "{label} did not take required settings ({})",
      mismatches.join("; ")
    ));
  }
  Ok(())
}

/// Reads back the connection pragmas and describes every mismatch as
/// `pragma expected X, got Y` (no user content). Empty when all applied.
pub(crate) fn readback_mismatches(conn: &Connection) -> Vec<String> {
  CONNECTION_PRAGMAS
    .iter()
    .filter_map(|(name, expected)| {
      let actual = read_pragma(conn, name);
      (actual != Some(*expected)).then(|| {
        format!(
          "{name} expected {expected}, got {}",
          actual.map_or_else(|| "no value".to_string(), |value| value.to_string())
        )
      })
    })
    .collect()
}

/// Judges an `integrity_check` row stream: exactly one row, exactly `ok`.
/// Pulls at most two rows, so a corrupted database fails fast instead of
/// being collected in full.
fn integrity_rows_ok<I>(mut rows: I) -> bool
where
  I: Iterator<Item = std::result::Result<String, rusqlite::Error>>,
{
  match rows.next() {
    Some(Ok(first)) if first == "ok" => {}
    // Zero rows, a query error, or a non-ok first row.
    _ => return false,
  }
  // SQLite reports a healthy database as the single row `ok`; a second
  // row means corruption.
  rows.next().is_none()
}

/// Runs `PRAGMA integrity_check`. Returns true only when SQLite reports a
/// single `'ok'` row. Any error is failure: the pragma *throws* (in
/// rusqlite, returns `Err`) on a non-database file and on aggressive
/// truncation, and returns non-ok rows on gentler corruption — a
/// validator must refuse both. Mirrors `checkIntegrity` in
/// `database/index.ts`; the caller logs/reports the failure.
pub fn check_integrity(conn: &Connection) -> bool {
  // `integrity_check(1)` stops after the first error: corruption is judged
  // from the first rows, never by collecting the whole report.
  let Ok(mut stmt) = conn.prepare("PRAGMA integrity_check(1)") else {
    return false;
  };
  let verdict = match stmt.query_map([], |row| row.get::<_, String>(0)) {
    Ok(rows) => integrity_rows_ok(rows),
    Err(_) => false,
  };
  verdict
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn wal_is_a_hard_error_when_it_cannot_be_enabled() {
    // WAL cannot be enabled on an in-memory database, so this is the one
    // connection that reliably fails. Asserted in a normal run, not only
    // under debug assertions.
    let conn = Connection::open_in_memory().expect("in-memory db");
    let err = apply_pragmas(&conn).expect_err("non-WAL connection is refused");
    assert!(matches!(err, CoreError::Config(_)), "{err:?}");
    assert!(err.to_string().contains("WAL"), "{err}");
  }

  #[test]
  fn readback_mismatches_names_a_tampered_pragma() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    conn
      .execute_batch(
        "PRAGMA foreign_keys = ON;\
         PRAGMA busy_timeout = 5000;\
         PRAGMA synchronous = FULL;",
      )
      .expect("apply connection pragmas");
    assert!(readback_mismatches(&conn).is_empty());

    conn
      .execute_batch("PRAGMA busy_timeout = 1")
      .expect("tamper with busy_timeout");
    let mismatches = readback_mismatches(&conn);
    assert_eq!(mismatches.len(), 1, "{mismatches:?}");
    assert!(mismatches[0].contains("busy_timeout"), "{mismatches:?}");
    assert!(mismatches[0].contains("expected 5000"), "{mismatches:?}");
    assert!(mismatches[0].contains("got 1"), "{mismatches:?}");
  }

  #[test]
  fn check_integrity_accepts_a_healthy_database() {
    let conn = Connection::open_in_memory().expect("in-memory db");
    conn
      .execute_batch("CREATE TABLE probe (id INTEGER PRIMARY KEY, body TEXT); INSERT INTO probe (body) VALUES ('x');")
      .expect("create schema");
    assert!(check_integrity(&conn));
  }

  #[test]
  fn check_integrity_rejects_garbage_and_truncated_files() {
    let base = std::env::temp_dir();
    let garbage_path = base.join(format!(
      "rtwiki-integrity-garbage-{}.sqlite",
      uuid::Uuid::new_v4()
    ));
    std::fs::write(&garbage_path, b"this is not a database").expect("write garbage");
    let conn = Connection::open(&garbage_path).expect("open garbage lazily");
    assert!(!check_integrity(&conn), "garbage is not a database");
    drop(conn);
    let _ = std::fs::remove_file(&garbage_path);

    // A truncated copy of a valid database: the pragma either errors or
    // reports non-ok rows, and both must be refused.
    let truncated_path = base.join(format!(
      "rtwiki-integrity-truncated-{}.sqlite",
      uuid::Uuid::new_v4()
    ));
    {
      let conn = Connection::open(&truncated_path).expect("create valid db");
      conn
        .execute_batch(
          "CREATE TABLE probe (id INTEGER PRIMARY KEY, body TEXT);\
           INSERT INTO probe (body) SELECT hex(randomblob(512)) FROM (SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3);",
        )
        .expect("create schema");
    }
    let bytes = std::fs::read(&truncated_path).expect("read valid db");
    std::fs::write(&truncated_path, &bytes[..bytes.len() / 3]).expect("write truncated copy");
    let conn = Connection::open(&truncated_path).expect("open truncated lazily");
    assert!(!check_integrity(&conn), "truncation is refused");
    drop(conn);
    let _ = std::fs::remove_file(&truncated_path);
  }

  #[test]
  fn integrity_verdict_fails_fast_on_multi_row_output() {
    // Zero rows is a failure.
    assert!(!integrity_rows_ok(std::iter::empty()));

    // A first non-ok row stops the stream immediately.
    let pulled = std::cell::Cell::new(0);
    let rows = std::iter::from_fn(|| {
      pulled.set(pulled.get() + 1);
      Some(Ok::<_, rusqlite::Error>("not ok".to_string()))
    });
    assert!(!integrity_rows_ok(rows));
    assert_eq!(pulled.get(), 1, "only the first row is pulled");

    // `ok` followed by a second row means corruption: fail fast after it.
    let rows = vec![Ok("ok".to_string()), Ok("second error".to_string())].into_iter();
    assert!(!integrity_rows_ok(rows));
  }
}

#[cfg(test)]
#[path = "pragmas_tests.rs"]
mod pragmas_tests;
