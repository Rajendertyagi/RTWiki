//! Custom-preset storage cores (`schedule_presets`).

use super::super::models::{SchedulePreset, ScheduleResult};
use super::common::row_to_preset;
use rusqlite::{params, Connection};

const PRESET_COLUMNS: &str = "id, name, data, created_at, updated_at";

/// `listCustomPresets` (`schedule-repository.ts:262-268`).
pub fn list_custom_presets(conn: &Connection) -> ScheduleResult<Vec<SchedulePreset>> {
  // Hot statement: prepared once per connection and reused from the
  // worker's statement cache.
  let mut stmt = conn.prepare_cached(&format!("SELECT {PRESET_COLUMNS} FROM schedule_presets"))?;
  let mut rows = stmt.query([])?;
  let mut presets = Vec::new();
  while let Some(row) = rows.next()? {
    presets.push(row_to_preset(row)?);
  }
  Ok(presets)
}

/// `getCustomPreset` (`schedule-repository.ts:270-275`).
pub fn get_custom_preset(conn: &Connection, id: &str) -> ScheduleResult<Option<SchedulePreset>> {
  let mut stmt = conn.prepare_cached(&format!(
    "SELECT {PRESET_COLUMNS} FROM schedule_presets WHERE id = ?1"
  ))?;
  let mut rows = stmt.query(params![id])?;
  match rows.next()? {
    Some(row) => Ok(Some(row_to_preset(row)?)),
    None => Ok(None),
  }
}

/// `insertCustomPreset` (`schedule-repository.ts:277-282`).
pub fn insert_custom_preset(conn: &Connection, preset: &SchedulePreset) -> ScheduleResult<()> {
  conn.execute(
    "INSERT INTO schedule_presets (id, name, data, created_at, updated_at) \
     VALUES (?1, ?2, ?3, ?4, ?5)",
    params![
      preset.id,
      preset.name,
      serde_json::to_string(&preset.data).unwrap_or_else(|_| "{}".to_string()),
      preset.created_at,
      preset.updated_at,
    ],
  )?;
  Ok(())
}

/// `updateCustomPreset` (`schedule-repository.ts:284-298`).
pub fn update_custom_preset(
  conn: &Connection,
  id: &str,
  preset: &SchedulePreset,
) -> ScheduleResult<Option<SchedulePreset>> {
  if get_custom_preset(conn, id)?.is_none() {
    return Ok(None);
  }
  conn.execute(
    "UPDATE schedule_presets SET name = ?1, data = ?2, updated_at = ?3 WHERE id = ?4",
    params![
      preset.name,
      serde_json::to_string(&preset.data).unwrap_or_else(|_| "{}".to_string()),
      preset.updated_at,
      id,
    ],
  )?;
  get_custom_preset(conn, id)
}

/// `deleteCustomPreset` (`schedule-repository.ts:300-303`).
pub fn delete_custom_preset(conn: &Connection, id: &str) -> ScheduleResult<bool> {
  let changed = conn.execute("DELETE FROM schedule_presets WHERE id = ?1", params![id])?;
  Ok(changed > 0)
}
