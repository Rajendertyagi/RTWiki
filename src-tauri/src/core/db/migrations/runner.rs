use super::registry::apply_migration;
use crate::core::config::{
  backup_default_interval_hours, BACKUP_SLOTS, DEFAULT_PORT, SETTINGS_KEY_BACKUP_SLOTS,
  SETTINGS_KEY_CLOSE_BEHAVIOR, SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, SETTINGS_KEY_SERVER_PORT,
};
use crate::core::error::Result;
use crate::core::logging::Logger;
use rusqlite::{params, Connection};

const BASELINE_SQL: &str = include_str!("001_initial.sql");

/// Runs the RTWiki baseline migration (`001_initial`) against `conn` and
/// returns the applied migration names in order.
///
/// The DDL is loaded from `001_initial.sql` and executed inside a single
/// atomic `BEGIN IMMEDIATE ... COMMIT` transaction together with the 4
/// parameterized default `settings` rows sourced from `core::config` constants
/// and the `_migrations` record. On any error, the entire transaction rolls
/// back and `'001_initial'` is never recorded.
///
/// Safe to re-run against an already-initialized baseline database: if
/// `'001_initial'` is already present in `_migrations`, the migration is
/// skipped and existing data is preserved untouched.
pub fn run_migrations(conn: &mut Connection, logger: &dyn Logger) -> Result<Vec<String>> {
  let mut required: Vec<String> = Vec::with_capacity(super::MIGRATION_NAMES.len());

  apply_migration(conn, "001_initial", &mut required, logger, |db| {
    db.execute_batch(BASELINE_SQL)?;
    seed_default_settings(db)?;
    Ok(())
  })?;

  if required != super::required_migration_names() {
    return Err(crate::core::error::CoreError::Migration(
      "the migration run did not match the authoritative migration list".to_string(),
    ));
  }
  Ok(required)
}

fn seed_default_settings(db: &Connection) -> Result<()> {
  let slots_json = BACKUP_SLOTS
    .iter()
    .map(|slot| {
      format!(
        "\"{slot}\":{{\"enabled\":true,\"intervalHours\":{},\"lastRunAt\":null}}",
        backup_default_interval_hours(slot)
      )
    })
    .collect::<Vec<_>>()
    .join(",");
  let backup_slots_value = format!("{{\"slots\":{{{slots_json}}}}}");
  let defaults: [(&str, String); 4] = [
    (SETTINGS_KEY_SERVER_PORT, DEFAULT_PORT.to_string()),
    (SETTINGS_KEY_CLOSE_BEHAVIOR, "\"ask\"".to_string()),
    (SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, "false".to_string()),
    (SETTINGS_KEY_BACKUP_SLOTS, backup_slots_value),
  ];
  for (key, value) in &defaults {
    db.execute(
      "INSERT OR IGNORE INTO settings (key, value) VALUES (?1, ?2)",
      params![key, value],
    )?;
  }
  Ok(())
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;
