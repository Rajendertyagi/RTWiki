//! Bounded full save at shutdown: `PRAGMA wal_checkpoint(TRUNCATE)`.
//!
//! Port of `fullSaveToMainFile` in `src/server/database/index.ts`.
//!
//! `timeout_ms` is applied as the connection's `busy_timeout` for the
//! duration of the checkpoint. Per the SQLite `sqlite3_wal_checkpoint_v2`
//! documentation, `TRUNCATE` **does** invoke the busy handler while it
//! waits for the writer lock and for readers; the handler is skipped only
//! when another checkpoint already holds the checkpoint lock (that case
//! returns `SQLITE_BUSY` without invoking it). The caller's overall
//! deadline still bounds shutdown.
//!
//! All three returned integers are judged: a busy result is a failure, a
//! non-WAL database answers `(0, -1, -1)` and is a failure too, and a
//! successful `TRUNCATE` must end at `(0, 0, 0)` because the WAL file is
//! truncated to zero bytes. A failed checkpoint is *reported*, never
//! thrown past shutdown, and the connection's prior `busy_timeout` is
//! restored afterwards (exactly the value it had, never a hardcoded
//! default).

use super::pragmas::read_pragma;
use rusqlite::Connection;
use std::time::Duration;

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
  // The caller's deadline is applied only for the checkpoint: remember the
  // connection's actual timeout so it can be restored exactly (the worker's
  // configured value is not necessarily the default).
  let prior_timeout = read_pragma(conn, "busy_timeout");
  let result = (|| -> FullSaveResult {
    if let Err(err) = conn.busy_timeout(Duration::from_millis(timeout_ms)) {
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
      Ok((busy, log, checkpointed)) => {
        if busy != 0 {
          FullSaveResult::failure(format!(
            "wal_checkpoint could not acquire the lock (busy={busy})"
          ))
        } else if log < 0 || checkpointed < 0 {
          // A non-WAL database answers (0, -1, -1): nothing was saved.
          FullSaveResult::failure(format!(
            "wal_checkpoint is not available (log={log}, checkpointed={checkpointed})"
          ))
        } else if log != 0 || checkpointed != 0 {
          // A successful TRUNCATE ends at (0, 0, 0): the WAL is zero bytes.
          FullSaveResult::failure(format!(
            "wal_checkpoint did not truncate the WAL (log={log}, checkpointed={checkpointed})"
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

  // Restore the connection's prior timeout in case the caller keeps using
  // the handle. Non-fatal if it fails: the connection is about to close.
  if let Some(prior) = prior_timeout {
    let _ = conn.busy_timeout(Duration::from_millis(prior.max(0) as u64));
  }
  result
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn non_wal_connection_is_a_reported_failure() {
    // An in-memory database cannot be in WAL mode, so SQLite answers
    // (0, -1, -1): SQLITE_OK with no log or checkpointed frames. That must
    // be judged a failure instead of read as a successful checkpoint.
    let conn = Connection::open_in_memory().expect("in-memory db");
    let result = full_save_to_main_file(&conn, 1000);
    assert!(!result.ok, "non-WAL checkpoint is a failure: {result:?}");
  }
}
