use super::MigrationDef;
use crate::core::error::{CoreError, Result};
use crate::core::logging::Logger;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;

// ---------------------------------------------------------------------------
// Required-migration registry validation & history classification
// ---------------------------------------------------------------------------

/// Classification of an observed `_migrations` history against an authoritative
/// ordered migration name list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationHistoryStatus {
  /// Exact match with the full authoritative list (`applied == expected`).
  Current,
  /// Verified non-empty strict prefix (`1 <= applied_count < expected.len()`).
  HistoricalPrefix { applied_count: usize },
  /// Contains at least one migration name not present in `expected` (e.g. a
  /// newer build or legacy pre-baseline history).
  UnknownOrTooNew { found: Vec<String> },
  /// Empty, reordered, duplicated, or skipped history (no unknown names, but
  /// not a valid non-empty prefix of `expected`).
  InvalidOrderOrIncomplete { found: Vec<String> },
}

/// Validates that an ordered migration registry is non-empty and contains only
/// unique, non-empty migration names.
pub(super) fn validate_registry(migrations: &[MigrationDef]) -> Result<()> {
  if migrations.is_empty() {
    return Err(CoreError::Migration(
      "the authoritative migration registry must not be empty".to_string(),
    ));
  }
  for (idx, migration) in migrations.iter().enumerate() {
    if migration.name.trim().is_empty() {
      return Err(CoreError::Migration(format!(
        "migration at index {idx} has an empty name"
      )));
    }
    if migrations[..idx]
      .iter()
      .any(|prev| prev.name == migration.name)
    {
      return Err(CoreError::Migration(format!(
        "migration '{}' appears more than once in the registry",
        migration.name
      )));
    }
  }
  Ok(())
}

/// Classifies an observed `_migrations` name sequence (ordered by `id`) against
/// the authoritative ordered `expected_names`.
///
/// Accepts ONLY:
/// - exact current histories (`applied == expected_names`), or
/// - verified non-empty strict prefixes (`1 <= applied.len() < expected_names.len()`
///   with `applied[i] == expected_names[i]` for every `i`).
///
/// Rejects empty, unknown, reordered, duplicated, or skipped histories.
pub fn classify_migration_history(
  applied: &[String],
  expected_names: &[&str],
) -> MigrationHistoryStatus {
  if expected_names.is_empty() || applied.is_empty() {
    return MigrationHistoryStatus::InvalidOrderOrIncomplete {
      found: applied.to_vec(),
    };
  }
  if applied
    .iter()
    .any(|name| !expected_names.contains(&name.as_str()))
  {
    return MigrationHistoryStatus::UnknownOrTooNew {
      found: applied.to_vec(),
    };
  }
  if applied.len() <= expected_names.len()
    && applied
      .iter()
      .zip(expected_names.iter())
      .all(|(actual, expected)| actual == expected)
  {
    if applied.len() == expected_names.len() {
      MigrationHistoryStatus::Current
    } else {
      MigrationHistoryStatus::HistoricalPrefix {
        applied_count: applied.len(),
      }
    }
  } else {
    MigrationHistoryStatus::InvalidOrderOrIncomplete {
      found: applied.to_vec(),
    }
  }
}

/// Adds `name` to this run's required list, proving it comes in exact strict
/// order matching `expected_names` with no duplicates.
pub(super) fn record_required(
  required: &mut Vec<String>,
  expected_names: &[&str],
  name: &str,
) -> Result<()> {
  if required.iter().any(|n| n == name) {
    return Err(CoreError::Migration(format!(
      "migration '{name}' was invoked more than once"
    )));
  }
  match expected_names.get(required.len()) {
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
/// time, including before the first [`super::run_migrations`]: derived directly
/// from [`super::MIGRATIONS`].
pub fn required_migration_names() -> Vec<String> {
  super::MIGRATIONS
    .iter()
    .map(|migration| migration.name.to_string())
    .collect()
}

// ---------------------------------------------------------------------------
// apply_migration
// ---------------------------------------------------------------------------

/// Applies one migration in a `BEGIN IMMEDIATE ... COMMIT` transaction and
/// records it in `_migrations` only when its work succeeds. Any error rolls
/// back the entire transaction, logs, and propagates without recording.
pub(super) fn apply_migration<F>(
  conn: &mut Connection,
  name: &str,
  expected_names: &[&str],
  required: &mut Vec<String>,
  logger: &dyn Logger,
  up: F,
) -> Result<()>
where
  F: FnOnce(&mut Connection) -> Result<()>,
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
    record_required(required, expected_names, name)?;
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
    up(conn)?;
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
