//! Reminder storage cores (`reminders`).

use super::super::models::{Reminder, ScheduleResult};
use super::common::row_to_reminder;
use rusqlite::{params, Connection};

const REMINDER_COLUMNS: &str =
  "id, title, due_datetime, linked_page_id, message, notifications, enabled, \
   created_at, updated_at";

/// `listReminders` (`schedule-repository.ts:177-185`).
pub fn list_reminders(conn: &Connection) -> ScheduleResult<Vec<Reminder>> {
  // Hot statement: prepared once per connection and reused from the
  // worker's statement cache.
  let mut stmt = conn.prepare_cached(&format!("SELECT {REMINDER_COLUMNS} FROM reminders"))?;
  let mut rows = stmt.query([])?;
  let mut reminders = Vec::new();
  while let Some(row) = rows.next()? {
    reminders.push(row_to_reminder(row)?);
  }
  Ok(reminders)
}

/// `getReminder` (`schedule-repository.ts:187-194`).
pub fn get_reminder(conn: &Connection, id: &str) -> ScheduleResult<Option<Reminder>> {
  let mut stmt = conn.prepare_cached(&format!(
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
