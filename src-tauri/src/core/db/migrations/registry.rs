use crate::core::error::{CoreError, Result};
use crate::core::logging::Logger;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;

// ---------------------------------------------------------------------------
// Required-migration set (one authoritative list)
// ---------------------------------------------------------------------------

/// Adds `name` to this run's required list, proving it comes exactly where
/// [`super::MIGRATION_NAMES`] puts it. Deduplicated because 008 is reached both
/// at 007/008 entry and again from [`super::attachments::drop_stored_name`].
///
/// The list is the authority, not the calls: drift between them is an error,
/// so a migration can never be applied in an order the cold-start readers
/// (backup validation, restore verification) do not expect.
pub(super) fn record_required(required: &mut Vec<String>, name: &str) -> Result<()> {
  if required.iter().any(|n| n == name) {
    return Ok(());
  }
  match super::MIGRATION_NAMES.get(required.len()) {
    Some(expected) if *expected == name => {
      required.push(name.to_string());
      Ok(())
    }
    Some(expected) => Err(CoreError::Migration(format!(
      "migration order drifted: '{name}' ran where the authoritative list has '{expected}'"
    ))),
    None => Err(CoreError::Migration(format!(
      "migration '{name}' is not in the authoritative list"
    ))),
  }
}

/// Migration names this build requires, in application order. Readable at any
/// time, including before the first [`super::run_migrations`]: it is the one
/// authoritative list, not a record of what a run happened to do.
pub fn required_migration_names() -> Vec<String> {
  super::MIGRATION_NAMES
    .iter()
    .map(|name| (*name).to_string())
    .collect()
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
    record_required(required, name)?;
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
