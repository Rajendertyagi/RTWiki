//! Bounded full save at shutdown: `PRAGMA wal_checkpoint(TRUNCATE)`.
//!
//! Port of `fullSaveToMainFile` in `src/server/database/index.ts`.
//!
//! `timeout_ms` is applied as the connection's `busy_timeout`, but note
//! that `wal_checkpoint(TRUNCATE)` does **not** honour `busy_timeout`: if
//! the WAL write lock is held it returns `busy=1` immediately rather than
//! waiting. The bound on shutdown therefore comes from the caller's
//! overall deadline (the DB worker's shutdown), not from a lock wait
//! here. A busy checkpoint is a *reported* failure, never thrown past
//! shutdown, and the normal `busy_timeout` is restored afterwards.

use super::pragmas::BUSY_TIMEOUT_MS;
use rusqlite::Connection;

/// Result of the bounded full save. `ok: false` is reported, never
/// thrown: a failed checkpoint must not prevent the database closing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullSaveResult {
  pub ok: bool,
  pub detail: Option<String>,
}

impl FullSaveResult {
  pub fn success() -> Self {
    Self {
      ok: true,
      detail: None,
    }
  }

  pub fn failure(detail: impl Into<String>) -> Self {
    Self {
      ok: false,
      detail: Some(detail.into()),
    }
  }
}

/// Copies all committed WAL pages into the main database file.
pub fn full_save_to_main_file(conn: &Connection, timeout_ms: u64) -> FullSaveResult {
  let result = (|| -> FullSaveResult {
    if let Err(err) = conn.execute_batch(&format!("PRAGMA busy_timeout = {timeout_ms}")) {
      return FullSaveResult::failure(err.to_string());
    }
    let row = conn.query_row(
      "PRAGMA wal_checkpoint(TRUNCATE)",
      [],
      |row| {
        Ok((
          row.get::<_, i64>(0)?,
          row.get::<_, i64>(1)?,
          row.get::<_, i64>(2)?,
        ))
      },
    );
    match row {
      Ok((busy, _, _)) => {
        if busy != 0 {
          FullSaveResult::failure(format!(
            "wal_checkpoint could not acquire the lock (busy={busy})"
          ))
        } else {
          FullSaveResult::success()
        }
      }
      Err(err) => {
        // `query_row` reports a missing row as `QueryReturnedNoRows`;
        // the TypeScript distinguishes "no row" in its detail string.
        if matches!(err, rusqlite::Error::QueryReturnedNoRows) {
          FullSaveResult::failure("wal_checkpoint returned no row")
        } else {
          FullSaveResult::failure(err.to_string())
        }
      }
    }
  })();

  // Restore the normal timeout in case the caller keeps using the handle.
  // Non-fatal if it fails: the connection is about to close.
  let _ = conn.execute_batch(&format!("PRAGMA busy_timeout = {BUSY_TIMEOUT_MS}"));
  result
}
