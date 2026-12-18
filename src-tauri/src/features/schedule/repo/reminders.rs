//! Reminder storage cores (`reminders`).

use super::super::models::{Reminder, ScheduleResult};
use super::common::{normalize_reminder, row_to_reminder};
use rusqlite::{params, Connection};

/// The one reminder column list: the static statements below are
/// `concat!`-built from it, so `prepare_cached` always sees the same
/// `&'static str` and no `String` is allocated per query.
macro_rules! reminder_columns {
  () => {
    "id, title, due_datetime, linked_page_id, message, notifications, enabled, \
     created_at, updated_at"
  };
}

const SELECT_REMINDERS: &str = concat!("SELECT ", reminder_columns!(), " FROM reminders");

const SELECT_REMINDER_BY_ID: &str = concat!(
  "SELECT ",
  reminder_columns!(),
  " FROM reminders WHERE id = ?1"
);

const UPDATE_REMINDER: &str = "UPDATE reminders SET title = ?1, due_datetime = ?2, \
   linked_page_id = ?3, message = ?4, notifications = ?5, enabled = ?6, \
   updated_at = ?7 WHERE id = ?8";

/// `listReminders` (`schedule-repository.ts:177-185`).
pub fn list_reminders(conn: &Connection) -> ScheduleResult<Vec<Reminder>> {
  // Hot statement: prepared once per connection and reused from the
  // worker's statement cache.
  let mut stmt = conn.prepare_cached(SELECT_REMINDERS)?;
  let mut rows = stmt.query([])?;
  let mut reminders = Vec::new();
  while let Some(row) = rows.next()? {
    reminders.push(row_to_reminder(row)?);
  }
  Ok(reminders)
}

/// `getReminder` (`schedule-repository.ts:187-194`).
pub fn get_reminder(conn: &Connection, id: &str) -> ScheduleResult<Option<Reminder>> {
  let mut stmt = conn.prepare_cached(SELECT_REMINDER_BY_ID)?;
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

/// `updateReminder` (`schedule-repository.ts:213-230`): one UPDATE,
/// returning the row it wrote from the values it was given (including the
/// `updated_at` the UPDATE stored), or `None` when no such reminder
/// exists. The service's pre-read sources `created_at`.
pub fn update_reminder(
  conn: &Connection,
  id: &str,
  reminder: &Reminder,
) -> ScheduleResult<Option<Reminder>> {
  let changed = conn.execute(
    UPDATE_REMINDER,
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
  if changed == 0 {
    return Ok(None);
  }
  Ok(Some(normalize_reminder(Reminder {
    id: id.to_string(),
    ..reminder.clone()
  })))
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
