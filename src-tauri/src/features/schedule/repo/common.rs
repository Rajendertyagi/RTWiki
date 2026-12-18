//! Shared helpers for the schedule repository: the DB-worker bridge,
//! the `BEGIN IMMEDIATE` transaction shape, and Bun's row mapping.

use super::super::models::{
  default_period_notifications, default_reminder_notifications, RecurrenceKind, Reminder,
  ScheduleEntry, ScheduleError, SchedulePreset, SchedulePresetData, ScheduleResult,
};
use crate::core::error::CoreError;
use rusqlite::Connection;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Runs `f` on the DB worker thread, flattening the worker's
/// `CoreError` channel into [`ScheduleError::Database`] (the pages
/// slice's `run` shape).
pub(crate) async fn run<T, F>(worker: &crate::core::db::DbWorker, f: F) -> ScheduleResult<T>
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
pub(super) fn parse_notifications<T: DeserializeOwned>(raw: Option<String>, fallback: T) -> T {
  let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
    return fallback;
  };
  serde_json::from_str::<T>(&raw).unwrap_or(fallback)
}

/// Bun's `|| null`: an empty string reads as unset.
pub(super) fn empty_as_none(value: Option<String>) -> Option<String> {
  value.filter(|value| !value.is_empty())
}

/// The read path's value normalization for an entry, shared by
/// [`row_to_entry`] and the UPDATE cores: an empty string reads as null
/// (`|| null`). Applying it to the values an UPDATE just wrote makes the
/// update response identical to a later GET without a second SELECT.
pub(super) fn normalize_entry(mut entry: ScheduleEntry) -> ScheduleEntry {
  entry.date = empty_as_none(entry.date);
  entry.linked_page_id = empty_as_none(entry.linked_page_id);
  entry.category = empty_as_none(entry.category);
  entry.color = empty_as_none(entry.color);
  entry.notes = empty_as_none(entry.notes);
  entry
}

/// The read path's value normalization for a reminder, shared by
/// [`row_to_reminder`] and the UPDATE core (see [`normalize_entry`]).
pub(super) fn normalize_reminder(mut reminder: Reminder) -> Reminder {
  reminder.linked_page_id = empty_as_none(reminder.linked_page_id);
  reminder.message = empty_as_none(reminder.message);
  reminder
}

pub(super) fn row_to_entry(row: &rusqlite::Row) -> ScheduleResult<ScheduleEntry> {
  let kind_raw: String = row.get(1)?;
  let recurrence_kind = RecurrenceKind::from_str_exact(&kind_raw).ok_or_else(|| {
    ScheduleError::Database(CoreError::Migration(format!(
      "unknown schedule recurrence_kind: {kind_raw}"
    )))
  })?;
  // Accepted deviation (retained, documented): a corrupt/non-array
  // `weekdays` column reads as `null` rather than failing the row
  // (docs/PLAN_RUST_BACKEND_MIGRATION.md:880). Bun's try/catch around
  // the JSON parse behaves the same; kept as-is deliberately.
  let weekdays_raw: Option<String> = row.get(3)?;
  let weekdays = match weekdays_raw {
    None => None,
    Some(raw) => serde_json::from_str::<Value>(&raw).ok().and_then(|value| {
      if value.is_null() {
        None
      } else {
        serde_json::from_value::<Vec<i64>>(value).ok()
      }
    }),
  };
  let notifications_raw: Option<String> = row.get(11)?;
  let enabled_raw: Option<i64> = row.get(12)?;
  Ok(normalize_entry(ScheduleEntry {
    id: row.get(0)?,
    recurrence_kind,
    title: row.get(2)?,
    weekdays,
    date: row.get(4)?,
    start_time: row.get(5)?,
    end_time: row.get(6)?,
    linked_page_id: row.get(7)?,
    category: row.get(8)?,
    color: row.get(9)?,
    notes: row.get(10)?,
    notifications: parse_notifications(notifications_raw, default_period_notifications()),
    enabled: enabled_raw.unwrap_or(1) == 1,
    created_at: row.get(13)?,
    updated_at: row.get(14)?,
  }))
}

pub(super) fn row_to_reminder(row: &rusqlite::Row) -> ScheduleResult<Reminder> {
  let notifications_raw: Option<String> = row.get(5)?;
  let enabled_raw: Option<i64> = row.get(6)?;
  Ok(normalize_reminder(Reminder {
    id: row.get(0)?,
    title: row.get(1)?,
    due_datetime: row.get(2)?,
    linked_page_id: row.get(3)?,
    message: row.get(4)?,
    notifications: parse_notifications(notifications_raw, default_reminder_notifications()),
    enabled: enabled_raw.unwrap_or(1) == 1,
    created_at: row.get(7)?,
    updated_at: row.get(8)?,
  }))
}

pub(super) fn row_to_preset(row: &rusqlite::Row) -> ScheduleResult<SchedulePreset> {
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
