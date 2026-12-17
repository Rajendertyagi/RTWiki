//! One immediate-transaction helper for the whole backend.
//!
//! Bun's transactional wrappers are synchronous, so a Rust port must hold
//! SQLite's write lock explicitly. `BEGIN IMMEDIATE` takes it up front
//! instead of on the first write, which is what makes concurrent readers
//! and writers queue instead of deadlock on a lock upgrade.
//!
//! Every exit path rolls back: a closure error, a failed `COMMIT` (for
//! example a deferred foreign key checked at commit time) and a panic
//! unwinding through the closure. The worker connection is the single
//! writer for the whole process, so it must never be left inside a
//! transaction for the next job.
//!
//! rusqlite's own [`rusqlite::Transaction`] was considered, but it only
//! dereferences to `&Connection` (rusqlite 0.43 `transaction.rs`), while
//! the repository cores take `&mut Connection` to keep exclusive access to
//! the statement cache and connection state. The panic is therefore
//! contained with `catch_unwind` here and re-raised after the rollback,
//! which gives the same rollback-on-unwind guarantee without changing a
//! hundred core signatures.

use rusqlite::Connection;

/// Runs `f` inside `BEGIN IMMEDIATE` … `COMMIT`, rolling back on any
/// error, early return or unwind.
///
/// `E` only needs `From<rusqlite::Error>` so each feature keeps its own
/// error type (`PageError`, `AttachmentError`, …); the transaction
/// bookkeeping itself lives here once.
pub fn with_immediate_tx<T, E, F>(conn: &mut Connection, f: F) -> Result<T, E>
where
  F: FnOnce(&mut Connection) -> Result<T, E>,
  E: From<rusqlite::Error>,
{
  conn.execute_batch("BEGIN IMMEDIATE")?;
  // `AssertUnwindSafe`: after a panic the connection is rolled back before
  // the payload is re-raised, so no caller observes torn state.
  let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(conn)));
  match outcome {
    Ok(Ok(value)) => match conn.execute_batch("COMMIT") {
      Ok(()) => Ok(value),
      Err(commit_err) => {
        let _ = conn.execute_batch("ROLLBACK");
        Err(commit_err.into())
      }
    },
    Ok(Err(err)) => {
      let _ = conn.execute_batch("ROLLBACK");
      Err(err)
    }
    Err(payload) => {
      let _ = conn.execute_batch("ROLLBACK");
      std::panic::resume_unwind(payload)
    }
  }
}
