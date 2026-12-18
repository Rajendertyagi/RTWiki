//! Custom-preset storage cores (`schedule_presets`).

use super::super::models::{SchedulePreset, ScheduleResult};
use super::common::row_to_preset;
use rusqlite::{params, Connection};

/// The one preset column list: the static statements below are
/// `concat!`-built from it, so `prepare_cached` always sees the same
/// `&'static str` and no `String` is allocated per query.
macro_rules! preset_columns {
  () => {
    "id, name, data, created_at, updated_at"
  };
}

const SELECT_CUSTOM_PRESETS: &str = concat!("SELECT ", preset_columns!(), " FROM schedule_presets");

const SELECT_CUSTOM_PRESET_BY_ID: &str = concat!(
  "SELECT ",
  preset_columns!(),
  " FROM schedule_presets WHERE id = ?1"
);

const UPDATE_CUSTOM_PRESET: &str =
  "UPDATE schedule_presets SET name = ?1, data = ?2, updated_at = ?3 WHERE id = ?4";

/// `listCustomPresets` (`schedule-repository.ts:262-268`).
pub fn list_custom_presets(conn: &Connection) -> ScheduleResult<Vec<SchedulePreset>> {
  // Hot statement: prepared once per connection and reused from the
  // worker's statement cache.
  let mut stmt = conn.prepare_cached(SELECT_CUSTOM_PRESETS)?;
  let mut rows = stmt.query([])?;
  let mut presets = Vec::new();
  while let Some(row) = rows.next()? {
    presets.push(row_to_preset(row)?);
  }
  Ok(presets)
}

/// `getCustomPreset` (`schedule-repository.ts:270-275`).
pub fn get_custom_preset(conn: &Connection, id: &str) -> ScheduleResult<Option<SchedulePreset>> {
  let mut stmt = conn.prepare_cached(SELECT_CUSTOM_PRESET_BY_ID)?;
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

/// `updateCustomPreset` (`schedule-repository.ts:284-298`): one UPDATE,
/// returning the row it wrote from the values it was given (including the
/// `updated_at` the UPDATE stored), or `None` when no such preset exists.
/// The service's pre-read merges the omitted patch fields and keeps
/// `created_at` (the UPDATE never changes it).
pub fn update_custom_preset(
  conn: &Connection,
  id: &str,
  preset: &SchedulePreset,
) -> ScheduleResult<Option<SchedulePreset>> {
  let changed = conn.execute(
    UPDATE_CUSTOM_PRESET,
    params![
      preset.name,
      serde_json::to_string(&preset.data).unwrap_or_else(|_| "{}".to_string()),
      preset.updated_at,
      id,
    ],
  )?;
  if changed == 0 {
    return Ok(None);
  }
  // The read path's normalization: `row_to_preset` always reports a stored
  // row as non-builtin (only the in-code built-ins are), and `data` was
  // written as JSON of the same typed value, so it round-trips unchanged.
  Ok(Some(SchedulePreset {
    id: id.to_string(),
    builtin: false,
    ..preset.clone()
  }))
}

/// `deleteCustomPreset` (`schedule-repository.ts:300-303`).
pub fn delete_custom_preset(conn: &Connection, id: &str) -> ScheduleResult<bool> {
  let changed = conn.execute("DELETE FROM schedule_presets WHERE id = ?1", params![id])?;
  Ok(changed > 0)
}
