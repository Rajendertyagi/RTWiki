use crate::core::error::Result;
use crate::core::logging::Logger;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;
use std::sync::{Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Required-migration set (derived from the calls, as in TypeScript)
// ---------------------------------------------------------------------------

fn required_set() -> &'static Mutex<Vec<String>> {
  static REQUIRED: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
  REQUIRED.get_or_init(|| Mutex::new(Vec::new()))
}

pub(super) fn required_add(name: &str) {
  if let Ok(mut set) = required_set().lock() {
    if !set.iter().any(|n| n == name) {
      set.push(name.to_string());
    }
  }
}

pub(super) fn clear_required() {
  if let Ok(mut set) = required_set().lock() {
    set.clear();
  }
}

/// Migration names this build requires, in application order. Populated
/// by [`run_migrations`] as it walks the migrations (including 007/008 at
/// entry to the blob backfill), so it reflects what this build insists
/// on rather than what a list claims — it cannot drift from the calls.
pub fn required_migration_names() -> Vec<String> {
  required_set()
    .lock()
    .map(|set| set.clone())
    .unwrap_or_default()
}
// ---------------------------------------------------------------------------
// applyMigration
// ---------------------------------------------------------------------------

/// Applies one migration in a transaction and records it only when its
/// work is done. An `up` returning `false` stands down: idempotent work
/// commits, but no `_migrations` row is written, so the next boot
/// retries it. Error → rollback + log + propagate.
pub(super) fn apply_migration<F>(
  conn: &mut Connection,
  name: &str,
  logger: &dyn Logger,
  up: F,
) -> Result<()>
where
  F: FnOnce(&mut Connection) -> Result<bool>,
{
  conn.execute_batch("BEGIN IMMEDIATE")?;
  let result: Result<()> = (|| {
    conn.execute_batch(
      "CREATE TABLE IF NOT EXISTS _migrations (\n\
         id INTEGER PRIMARY KEY AUTOINCREMENT,\n\
         name TEXT NOT NULL UNIQUE,\n\
         applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))\n\
       )",
    )?;
    let existing: Option<i64> = conn
      .query_row(
        "SELECT id FROM _migrations WHERE name = ?1",
        params![name],
        |r| r.get(0),
      )
      .optional()?;
    // Recorded on both paths: an already-applied migration is just as
    // much part of the required set as one applied a moment ago.
    required_add(name);
    if existing.is_some() {
      conn.execute_batch("COMMIT")?;
      logger.info(
        "Migration already applied",
        &[
          ("event", json!("migration")),
          ("name", json!(name)),
          ("skipped", json!(true)),
        ],
      );
      return Ok(());
    }
    let completed = up(conn)?;
    if !completed {
      conn.execute_batch("COMMIT")?;
      logger.warn(
        "Migration stood down; will retry on next boot",
        &[
          ("event", json!("migration")),
          ("name", json!(name)),
          ("stoodDown", json!(true)),
        ],
      );
      return Ok(());
    }
    conn.execute("INSERT INTO _migrations (name) VALUES (?1)", params![name])?;
    conn.execute_batch("COMMIT")?;
    logger.info(
      "Migration applied",
      &[("event", json!("migration")), ("name", json!(name))],
    );
    Ok(())
  })();
  match result {
    Ok(()) => Ok(()),
    Err(err) => {
      let _ = conn.execute_batch("ROLLBACK");
      logger.error(
        "Migration failed",
        &[
          ("event", json!("migration")),
          ("name", json!(name)),
          ("error", json!(err.to_string())),
        ],
      );
      Err(err)
    }
  }
}
