//! Schedule-entry storage cores (`schedule_entries`).

use super::super::models::{ScheduleEntry, ScheduleResult};
use super::common::row_to_entry;
use rusqlite::{params, Connection};

const ENTRY_COLUMNS: &str = "id, recurrence_kind, title, weekdays, date, start_time, \
  end_time, linked_page_id, category, color, notes, notifications, enabled, \
  created_at, updated_at";

/// `listScheduleEntries` (`schedule-repository.ts:70-78`).
pub fn list_schedule_entries(conn: &Connection) -> ScheduleResult<Vec<ScheduleEntry>> {
  // Hot statement: prepared once per connection and reused from the
  // worker's statement cache.
  let mut stmt = conn.prepare_cached(&format!("SELECT {ENTRY_COLUMNS} FROM schedule_entries"))?;
  let mut rows = stmt.query([])?;
  let mut entries = Vec::new();
  while let Some(row) = rows.next()? {
    entries.push(row_to_entry(row)?);
  }
  Ok(entries)
}

/// `getScheduleEntry` (`schedule-repository.ts:80-87`).
pub fn get_schedule_entry(conn: &Connection, id: &str) -> ScheduleResult<Option<ScheduleEntry>> {
  let mut stmt = conn.prepare_cached(&format!(
    "SELECT {ENTRY_COLUMNS} FROM schedule_entries WHERE id = ?1"
  ))?;
  let mut rows = stmt.query(params![id])?;
  match rows.next()? {
    Some(row) => Ok(Some(row_to_entry(row)?)),
    None => Ok(None),
  }
}

fn entry_params(entry: &ScheduleEntry) -> (String, Option<String>, String) {
  (
    entry.recurrence_kind.as_str().to_string(),
    entry
      .weekdays
      .as_ref()
      .map(|days| serde_json::to_string(days).unwrap_or_else(|_| "null".to_string())),
    serde_json::to_string(&entry.notifications).unwrap_or_else(|_| "{}".to_string()),
  )
}

/// `insertScheduleEntry` (`schedule-repository.ts:89-110`).
pub fn insert_schedule_entry(conn: &Connection, entry: &ScheduleEntry) -> ScheduleResult<()> {
  let (kind, weekdays, notifications) = entry_params(entry);
  conn.execute(
    "INSERT INTO schedule_entries (id, recurrence_kind, title, weekdays, date, \
     start_time, end_time, linked_page_id, category, color, notes, notifications, \
     enabled, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, \
     ?10, ?11, ?12, ?13, ?14, ?15)",
    params![
      entry.id,
      kind,
      entry.title,
      weekdays,
      entry.date,
      entry.start_time,
      entry.end_time,
      entry.linked_page_id,
      entry.category,
      entry.color,
      entry.notes,
      notifications,
      i64::from(entry.enabled),
      entry.created_at,
      entry.updated_at,
    ],
  )?;
  Ok(())
}

/// `updateScheduleEntry` (`schedule-repository.ts:112-139`): `None`
/// when no such entry exists.
pub fn update_schedule_entry(
  conn: &Connection,
  id: &str,
  entry: &ScheduleEntry,
) -> ScheduleResult<Option<ScheduleEntry>> {
  if get_schedule_entry(conn, id)?.is_none() {
    return Ok(None);
  }
  let (kind, weekdays, notifications) = entry_params(entry);
  conn.execute(
    "UPDATE schedule_entries SET recurrence_kind = ?1, title = ?2, weekdays = ?3, \
     date = ?4, start_time = ?5, end_time = ?6, linked_page_id = ?7, category = ?8, \
     color = ?9, notes = ?10, notifications = ?11, enabled = ?12, updated_at = ?13 \
     WHERE id = ?14",
    params![
      kind,
      entry.title,
      weekdays,
      entry.date,
      entry.start_time,
      entry.end_time,
      entry.linked_page_id,
      entry.category,
      entry.color,
      entry.notes,
      notifications,
      i64::from(entry.enabled),
      entry.updated_at,
      id,
    ],
  )?;
  get_schedule_entry(conn, id)
}

/// `deleteScheduleEntry` (`schedule-repository.ts:141-144`).
pub fn delete_schedule_entry(conn: &Connection, id: &str) -> ScheduleResult<bool> {
  let changed = conn.execute("DELETE FROM schedule_entries WHERE id = ?1", params![id])?;
  Ok(changed > 0)
}

/// `deleteAllScheduleEntries` (`schedule-repository.ts:146-148`): the
/// unqualified delete preset-replace relies on.
pub fn delete_all_schedule_entries(conn: &Connection) -> ScheduleResult<()> {
  conn.execute("DELETE FROM schedule_entries", [])?;
  Ok(())
}

/// `bulkInsertScheduleEntries` (`schedule-repository.ts:150-175`).
pub fn bulk_insert_schedule_entries(
  conn: &Connection,
  entries: &[ScheduleEntry],
) -> ScheduleResult<()> {
  let mut stmt = conn.prepare(
    "INSERT INTO schedule_entries (id, recurrence_kind, title, weekdays, date, \
     start_time, end_time, linked_page_id, category, color, notes, notifications, \
     enabled, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, \
     ?10, ?11, ?12, ?13, ?14, ?15)",
  )?;
  for entry in entries {
    let (kind, weekdays, notifications) = entry_params(entry);
    stmt.execute(params![
      entry.id,
      kind,
      entry.title,
      weekdays,
      entry.date,
      entry.start_time,
      entry.end_time,
      entry.linked_page_id,
      entry.category,
      entry.color,
      entry.notes,
      notifications,
      i64::from(entry.enabled),
      entry.created_at,
      entry.updated_at,
    ])?;
  }
  Ok(())
}
