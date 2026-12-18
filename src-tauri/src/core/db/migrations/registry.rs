use crate::core::error::Result;
use crate::core::logging::Logger;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;
use std::sync::OnceLock;

// ---------------------------------------------------------------------------
// Required-migration set (derived from the calls, as in TypeScript)
// ---------------------------------------------------------------------------

/// The required-migration list of the first [`run_migrations`] that
/// completed in this process. Nothing writes it while a run is in
/// flight, so a reader can only see the empty pre-run value or one
/// complete list — never a partial one. A later run's identical list is
/// discarded.
static REQUIRED: OnceLock<Vec<String>> = OnceLock::new();

/// Adds `name` to this run's local required list. Deduplicated because
/// 008 is reached both at 007/008 entry and again from
/// [`super::attachments::drop_stored_name`].
pub(super) fn record_required(required: &mut Vec<String>, name: &str) {
  if !required.iter().any(|n| n == name) {
    required.push(name.to_string());
  }
}

/// Publishes a completed run's required list. `OnceLock::set` keeps the
/// first completed run's list; a later run's `Err` is deliberately
/// ignored because every run in one build derives the same list.
pub(super) fn publish_required(required: Vec<String>) {
  let _ = REQUIRED.set(required);
}

/// Migration names this build requires, in application order. Published
/// once by the first completed [`run_migrations`]; **empty before any run
/// in the process**. Derivation stays in the calls (see
/// [`record_required`]), so it cannot drift from them.
pub fn required_migration_names() -> Vec<String> {
  REQUIRED.get().cloned().unwrap_or_default()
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
  required: &mut Vec<String>,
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
    record_required(required, name);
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
