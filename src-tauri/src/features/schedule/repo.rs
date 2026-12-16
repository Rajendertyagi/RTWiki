//! Schedule storage cores (Phase 5 Round A) — port of
//! `src/server/repositories/schedule-repository.ts`.
//!
//! Parameterised SQL only, over the caller's connection; the service
//! owns transaction boundaries (`BEGIN IMMEDIATE` for preset apply,
//! exactly as Bun's `applyPreset`). Row mapping preserves Bun's
//! falsy rules: empty strings read as null (`|| null`), a missing
//! `enabled` reads as 1, and unparseable JSON notification/weekday
//! columns fall back to the defaults (`parseNotifications`).

use super::models::{
  default_period_notifications, default_reminder_notifications, RecurrenceKind, Reminder,
  ScheduleEntry, ScheduleError, SchedulePreset, SchedulePresetData, ScheduleResult,
};
use crate::core::error::CoreError;
use rusqlite::{params, Connection};
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Runs `f` on the DB worker thread, flattening the worker's
/// `CoreError` channel into [`ScheduleError::Database`] (the pages
/// slice's `run` shape).
pub(crate) async fn run<T, F>(
  worker: &crate::core::db::DbWorker,
  f: F,
) -> ScheduleResult<T>
where
  F: FnOnce(&mut Connection) -> ScheduleResult<T> + Send + 'static,
  T: Send + 'static,
{
  let inner = worker
    .submit(move |conn| Ok::<ScheduleResult<T>, CoreError>(f(conn)))
    .await
    .map_err(ScheduleError::Database)?;
  inner
}

/// `BEGIN IMMEDIATE`, run `f`, `COMMIT` on success, `ROLLBACK` on any
/// error — Bun's `applyPreset` transaction shape verbatim
/// (`schedule-service.ts:232-244`). A failed `COMMIT` is followed by a
/// best-effort `ROLLBACK` so the worker connection is never left
/// inside a transaction for the next job.
pub(crate) fn with_immediate_tx<T>(
  conn: &mut Connection,
  f: impl FnOnce(&mut Connection) -> ScheduleResult<T>,
) -> ScheduleResult<T> {
  conn.execute_batch("BEGIN IMMEDIATE")?;
  match f(conn) {
    Ok(value) => match conn.execute_batch("COMMIT") {
      Ok(()) => Ok(value),
      Err(commit_err) => {
        let _ = conn.execute_batch("ROLLBACK");
        Err(commit_err.into())
      }
    },
    Err(err) => {
      let _ = conn.execute_batch("ROLLBACK");
      Err(err)
    }
  }
}

/// `parseNotifications` (`schedule-repository.ts:13-20`): a missing,
/// empty or unparseable column yields the fallback.
fn parse_notifications<T: DeserializeOwned>(raw: Option<String>, fallback: T) -> T {
  let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
    return fallback;
  };
  serde_json::from_str::<T>(&raw).unwrap_or(fallback)
}

/// Bun's `|| null`: an empty string reads as unset.
fn empty_as_none(value: Option<String>) -> Option<String> {
  value.filter(|value| !value.is_empty())
}

fn row_to_entry(row: &rusqlite::Row) -> ScheduleResult<ScheduleEntry> {
  let kind_raw: String = row.get(1)?;
  let recurrence_kind = RecurrenceKind::from_str_exact(&kind_raw).ok_or_else(|| {
    ScheduleError::Database(CoreError::Migration(format!(
      "unknown schedule recurrence_kind: {kind_raw}"
    )))
  })?;
  let weekdays_raw: Option<String> = row.get(3)?;
  let weekdays = match weekdays_raw {
    None => None,
    Some(raw) => serde_json::from_str::<Value>(&raw)
      .ok()
      .and_then(|value| {
        if value.is_null() {
          None
        } else {
          serde_json::from_value::<Vec<i64>>(value).ok()
        }
      }),
  };
  let notifications_raw: Option<String> = row.get(11)?;
  let enabled_raw: Option<i64> = row.get(12)?;
  Ok(ScheduleEntry {
    id: row.get(0)?,
    recurrence_kind,
    title: row.get(2)?,
    weekdays,
    date: empty_as_none(row.get(4)?),
    start_time: row.get(5)?,
    end_time: row.get(6)?,
    linked_page_id: empty_as_none(row.get(7)?),
    category: empty_as_none(row.get(8)?),
    color: empty_as_none(row.get(9)?),
    notes: empty_as_none(row.get(10)?),
    notifications: parse_notifications(notifications_raw, default_period_notifications()),
    enabled: enabled_raw.unwrap_or(1) == 1,
    created_at: row.get(13)?,
    updated_at: row.get(14)?,
  })
}

fn row_to_reminder(row: &rusqlite::Row) -> ScheduleResult<Reminder> {
  let notifications_raw: Option<String> = row.get(5)?;
  let enabled_raw: Option<i64> = row.get(6)?;
  Ok(Reminder {
    id: row.get(0)?,
    title: row.get(1)?,
    due_datetime: row.get(2)?,
    linked_page_id: empty_as_none(row.get(3)?),
    message: empty_as_none(row.get(4)?),
    notifications: parse_notifications(notifications_raw, default_reminder_notifications()),
    enabled: enabled_raw.unwrap_or(1) == 1,
    created_at: row.get(7)?,
    updated_at: row.get(8)?,
  })
}

fn row_to_preset(row: &rusqlite::Row) -> ScheduleResult<SchedulePreset> {
  let data_raw: Option<String> = row.get(2)?;
  let data = parse_notifications(data_raw, SchedulePresetData::default());
  Ok(SchedulePreset {
    id: row.get(0)?,
    name: row.get(1)?,
    data,
    builtin: false,
    created_at: row.get(3)?,
    updated_at: row.get(4)?,
  })
}

const ENTRY_COLUMNS: &str = "id, recurrence_kind, title, weekdays, date, start_time, \
  end_time, linked_page_id, category, color, notes, notifications, enabled, \
  created_at, updated_at";

/// `listScheduleEntries` (`schedule-repository.ts:70-78`).
pub fn list_schedule_entries(conn: &Connection) -> ScheduleResult<Vec<ScheduleEntry>> {
  let mut stmt = conn.prepare(&format!("SELECT {ENTRY_COLUMNS} FROM schedule_entries"))?;
  let mut rows = stmt.query([])?;
  let mut entries = Vec::new();
  while let Some(row) = rows.next()? {
    entries.push(row_to_entry(row)?);
  }
  Ok(entries)
}

/// `getScheduleEntry` (`schedule-repository.ts:80-87`).
pub fn get_schedule_entry(conn: &Connection, id: &str) -> ScheduleResult<Option<ScheduleEntry>> {
  let mut stmt = conn.prepare(&format!(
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
    entry.weekdays.as_ref().map(|days| {
      serde_json::to_string(days).unwrap_or_else(|_| "null".to_string())
    }),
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

const REMINDER_COLUMNS: &str =
  "id, title, due_datetime, linked_page_id, message, notifications, enabled, \
   created_at, updated_at";

/// `listReminders` (`schedule-repository.ts:177-185`).
pub fn list_reminders(conn: &Connection) -> ScheduleResult<Vec<Reminder>> {
  let mut stmt = conn.prepare(&format!("SELECT {REMINDER_COLUMNS} FROM reminders"))?;
  let mut rows = stmt.query([])?;
  let mut reminders = Vec::new();
  while let Some(row) = rows.next()? {
    reminders.push(row_to_reminder(row)?);
  }
  Ok(reminders)
}

/// `getReminder` (`schedule-repository.ts:187-194`).
pub fn get_reminder(conn: &Connection, id: &str) -> ScheduleResult<Option<Reminder>> {
  let mut stmt = conn.prepare(&format!(
    "SELECT {REMINDER_COLUMNS} FROM reminders WHERE id = ?1"
  ))?;
  let mut rows = stmt.query(params![id])?;
  match rows.next()? {
    Some(row) => Ok(Some(row_to_reminder(row)?)),
    None => Ok(None),
  }
}

fn reminder_notifications(reminder: &Reminder) -> String {
  serde_json::to_string(&reminder.notifications).unwrap_or_else(|_| "{}".to_string())
}

/// `insertReminder` (`schedule-repository.ts:196-211`).
pub fn insert_reminder(conn: &Connection, reminder: &Reminder) -> ScheduleResult<()> {
  conn.execute(
    "INSERT INTO reminders (id, title, due_datetime, linked_page_id, message, \
     notifications, enabled, created_at, updated_at) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    params![
      reminder.id,
      reminder.title,
      reminder.due_datetime,
      reminder.linked_page_id,
      reminder.message,
      reminder_notifications(reminder),
      i64::from(reminder.enabled),
      reminder.created_at,
      reminder.updated_at,
    ],
  )?;
  Ok(())
}

/// `updateReminder` (`schedule-repository.ts:213-230`).
pub fn update_reminder(
  conn: &Connection,
  id: &str,
  reminder: &Reminder,
) -> ScheduleResult<Option<Reminder>> {
  if get_reminder(conn, id)?.is_none() {
    return Ok(None);
  }
  conn.execute(
    "UPDATE reminders SET title = ?1, due_datetime = ?2, linked_page_id = ?3, \
     message = ?4, notifications = ?5, enabled = ?6, updated_at = ?7 WHERE id = ?8",
    params![
      reminder.title,
      reminder.due_datetime,
      reminder.linked_page_id,
      reminder.message,
      reminder_notifications(reminder),
      i64::from(reminder.enabled),
      reminder.updated_at,
      id,
    ],
  )?;
  get_reminder(conn, id)
}

/// `deleteReminder` (`schedule-repository.ts:232-235`).
pub fn delete_reminder(conn: &Connection, id: &str) -> ScheduleResult<bool> {
  let changed = conn.execute("DELETE FROM reminders WHERE id = ?1", params![id])?;
  Ok(changed > 0)
}

/// `deleteAllReminders` (`schedule-repository.ts:237-239`).
pub fn delete_all_reminders(conn: &Connection) -> ScheduleResult<()> {
  conn.execute("DELETE FROM reminders", [])?;
  Ok(())
}

/// `bulkInsertReminders` (`schedule-repository.ts:241-260`).
pub fn bulk_insert_reminders(conn: &Connection, reminders: &[Reminder]) -> ScheduleResult<()> {
  let mut stmt = conn.prepare(
    "INSERT INTO reminders (id, title, due_datetime, linked_page_id, message, \
     notifications, enabled, created_at, updated_at) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
  )?;
  for reminder in reminders {
    stmt.execute(params![
      reminder.id,
      reminder.title,
      reminder.due_datetime,
      reminder.linked_page_id,
      reminder.message,
      reminder_notifications(reminder),
      i64::from(reminder.enabled),
      reminder.created_at,
      reminder.updated_at,
    ])?;
  }
  Ok(())
}

const PRESET_COLUMNS: &str = "id, name, data, created_at, updated_at";

/// `listCustomPresets` (`schedule-repository.ts:262-268`).
pub fn list_custom_presets(conn: &Connection) -> ScheduleResult<Vec<SchedulePreset>> {
  let mut stmt = conn.prepare(&format!("SELECT {PRESET_COLUMNS} FROM schedule_presets"))?;
  let mut rows = stmt.query([])?;
  let mut presets = Vec::new();
  while let Some(row) = rows.next()? {
    presets.push(row_to_preset(row)?);
  }
  Ok(presets)
}

/// `getCustomPreset` (`schedule-repository.ts:270-275`).
pub fn get_custom_preset(conn: &Connection, id: &str) -> ScheduleResult<Option<SchedulePreset>> {
  let mut stmt = conn.prepare(&format!(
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
