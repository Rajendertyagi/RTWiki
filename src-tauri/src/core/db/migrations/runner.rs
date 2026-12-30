use super::registry::{apply_migration, validate_registry};
use super::MigrationDef;
use crate::core::config::{
  backup_default_interval_hours, BACKUP_SLOTS, DEFAULT_PORT, SETTINGS_KEY_BACKUP_SLOTS,
  SETTINGS_KEY_CLOSE_BEHAVIOR, SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, SETTINGS_KEY_SERVER_PORT,
};
use crate::core::error::{CoreError, Result};
use crate::core::logging::Logger;
use rusqlite::{params, Connection};

const BASELINE_SQL: &str = include_str!("001_initial.sql");
const PAGE_PREVIEW_SQL: &str = include_str!("002_page_preview.sql");

pub(super) fn apply_001_initial(db: &mut Connection) -> Result<()> {
  db.execute_batch(BASELINE_SQL)?;
  seed_default_settings(db)?;
  Ok(())
}

/// Adds `pages.preview_text` and backfills every existing row (both living and
/// trashed) inside the surrounding `BEGIN IMMEDIATE ... COMMIT` migration
/// transaction.
pub(super) fn apply_002_page_preview(db: &mut Connection) -> Result<()> {
  db.execute_batch(PAGE_PREVIEW_SQL)?;

  let rows: Vec<(String, String)> = {
    let mut select = db.prepare("SELECT id, page_type, content FROM pages")?;
    let mapped = select.query_map([], |row| {
      let id: String = row.get(0)?;
      let page_type: String = row.get(1)?;
      let content: String = row.get(2)?;
      Ok((
        id,
        crate::features::pages::preview::extract_page_preview_text_for_type_str(
          &page_type, &content,
        ),
      ))
    })?;
    let mut out = Vec::new();
    for entry in mapped {
      let (id, preview_text) = entry?;
      if !preview_text.is_empty() {
        out.push((id, preview_text));
      }
    }
    out
  };

  let mut update = db.prepare("UPDATE pages SET preview_text = ?1 WHERE id = ?2")?;
  for (id, preview_text) in rows {
    update.execute(params![preview_text, id])?;
  }
  Ok(())
}

/// Runs all authoritative RTWiki migrations ([`super::MIGRATIONS`]) against
/// `conn` in order and returns the applied migration names.
///
/// Each pending migration executes inside its own `BEGIN IMMEDIATE ... COMMIT`
/// transaction together with its `_migrations` record. On any error, that
/// migration's transaction rolls back completely and its name is never
/// recorded. Already-applied migrations are skipped without modifying existing
/// data.
pub fn run_migrations(conn: &mut Connection, logger: &dyn Logger) -> Result<Vec<String>> {
  run_migrations_with(conn, super::MIGRATIONS, logger)
}

/// Runs every migration in `migrations` against `conn` in order.
/// Used by [`run_migrations`] for the production registry and by tests that
/// exercise multi-step forward upgrades and failure rollbacks with temporary
/// migration registries.
pub fn run_migrations_with(
  conn: &mut Connection,
  migrations: &[MigrationDef],
  logger: &dyn Logger,
) -> Result<Vec<String>> {
  run_migrations_up_to(conn, migrations, migrations.len(), logger)
}

/// Runs the first `count` migrations of `migrations` (`1..=migrations.len()`)
/// against `conn` in order. Used to generate historical reference schemas and
/// historical test fixtures with the exact same runner.
pub fn run_migrations_up_to(
  conn: &mut Connection,
  migrations: &[MigrationDef],
  count: usize,
  logger: &dyn Logger,
) -> Result<Vec<String>> {
  validate_registry(migrations)?;
  if count == 0 || count > migrations.len() {
    return Err(CoreError::Migration(format!(
      "invalid migration target count {count} for registry of length {}",
      migrations.len()
    )));
  }

  let target = &migrations[..count];
  let expected_names: Vec<&str> = target.iter().map(|m| m.name).collect();
  let mut applied: Vec<String> = Vec::with_capacity(count);

  for migration in target {
    apply_migration(
      conn,
      migration.name,
      &expected_names,
      &mut applied,
      logger,
      migration.up,
    )?;
  }

  if applied.len() != count
    || applied
      .iter()
      .zip(expected_names.iter())
      .any(|(actual, expected)| actual != expected)
  {
    return Err(CoreError::Migration(
      "the migration run did not match the authoritative migration list".to_string(),
    ));
  }
  Ok(applied)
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
