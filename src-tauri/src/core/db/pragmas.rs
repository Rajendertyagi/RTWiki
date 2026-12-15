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

use crate::core::error::Result;
use rusqlite::Connection;

/// `page_size` value (ADR-014: one of SQLite's two recommended sizes for
/// large BLOB I/O).
pub const PAGE_SIZE: i64 = 8192;
/// `auto_vacuum = INCREMENTAL` readback value.
pub const AUTO_VACUUM_INCREMENTAL: i64 = 2;
/// Normal connection busy timeout, milliseconds.
pub const BUSY_TIMEOUT_MS: i64 = 5000;
/// `synchronous = FULL` readback value.
pub const SYNCHRONOUS_FULL: i64 = 2;

/// Storage pragmas applied together, before anything else.
const STORAGE_PRAGMAS: [(&str, &str, i64); 2] = [
  ("page_size = 8192", "page_size", PAGE_SIZE),
  ("auto_vacuum = INCREMENTAL", "auto_vacuum", AUTO_VACUUM_INCREMENTAL),
];

/// Reads a single-value pragma. Returns `None` when there is no row or
/// the value is not an integer (mirrors `readPragma`).
pub fn read_pragma(conn: &Connection, name: &str) -> Option<i64> {
  let sql = format!("PRAGMA {name}");
  conn.query_row(&sql, [], |row| row.get::<_, i64>(0)).ok()
}

/// Applies the storage pragmas and confirms they took effect.
///
/// Safe on every startup: the pragmas are no-ops once correct, and the
/// readback is what makes an older database report stale settings rather
/// than quietly never reclaiming space. Returns the labels that did not
/// take effect (empty when all applied).
pub fn ensure_storage_pragmas(conn: &Connection) -> Result<Vec<String>> {
  for (pragma, _, _) in STORAGE_PRAGMAS {
    conn.execute_batch(&format!("PRAGMA {pragma}"))?;
  }
  let stale = STORAGE_PRAGMAS
    .iter()
    .filter(|(_, label, expected)| read_pragma(conn, label) != Some(*expected))
    .map(|(_, label, _)| label.to_string())
    .collect();
  Ok(stale)
}

/// Applies every startup pragma in the Bun order and returns the stale
/// storage-pragma labels (see [`ensure_storage_pragmas`]). The caller
/// logs the stale warning, mirroring `initDatabase`.
pub fn apply_pragmas(conn: &Connection) -> Result<Vec<String>> {
  // BEFORE journal_mode = WAL, and before any table.
  let stale = ensure_storage_pragmas(conn)?;

  let journal_mode: String =
    conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
  debug_assert_eq!(journal_mode.to_lowercase(), "wal");
  conn.execute_batch("PRAGMA foreign_keys = ON")?;
  conn.execute_batch(&format!("PRAGMA busy_timeout = {BUSY_TIMEOUT_MS}"))?;
  // FULL, not NORMAL, and not left unset (see module docs).
  conn.execute_batch("PRAGMA synchronous = FULL")?;
  Ok(stale)
}

/// Runs `PRAGMA integrity_check`. Returns true only when SQLite reports a
/// single `'ok'` row. Any error is failure: the pragma *throws* (in
/// rusqlite, returns `Err`) on a non-database file and on aggressive
/// truncation, and returns non-ok rows on gentler corruption — a
/// validator must refuse both. Mirrors `checkIntegrity` in
/// `database/index.ts`; the caller logs/reports the failure.
pub fn check_integrity(conn: &Connection) -> bool {
  let rows: std::result::Result<Vec<String>, rusqlite::Error> = (|| {
    let mut stmt = conn.prepare("PRAGMA integrity_check")?;
    let mapped = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in mapped {
      out.push(row?);
    }
    Ok(out)
  })();
  match rows {
    Ok(rows) => rows.len() == 1 && rows[0] == "ok",
    Err(_) => false,
  }
}
