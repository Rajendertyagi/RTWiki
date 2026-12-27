//! Schedule service: business rules over the repository cores
//! (Phase 5 Round A) — port of `src/server/services/schedule-service.ts`.
//!
//! Bun's functions take a synchronous `Database`; the Rust split
//! mirrors the pages slice: `*_core` functions in `repo.rs` run on
//! the worker thread, and these wrappers submit one closure each.
//! `applyPreset` runs its delete+bulk-insert inside one
//! `BEGIN IMMEDIATE` transaction, exactly as Bun does
//! (`schedule-service.ts:232-244`), so a failure leaves the timetable
//! untouched. Creates mint UUIDs and ISO timestamps here; updates
//! preserve `createdAt` and stamp a fresh `updatedAt` — and, as in
//! Bun, an update always re-enables the row (`toEntry`/`toReminder`
//! hard-code `enabled: true`).

use super::models::{
  default_period_notifications, default_reminder_notifications, PeriodTemplate, PresetApplyMode,
  PresetSource, Reminder, ReminderInput, ReminderTemplate, ScheduleEntry, ScheduleEntryInput,
  ScheduleError, SchedulePreset, SchedulePresetData, ScheduleResult,
};
use super::presets;
use super::repo::{self, with_immediate_tx};
use super::snapshot;
use crate::core::db::DbWorker;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// `nowIso` (`schedule-service.ts:24-26`): `new Date().toISOString()`.
fn now_iso() -> String {
  chrono::Utc::now()
    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
    .to_string()
}

fn to_entry(input: &ScheduleEntryInput, id: String, created_at: String) -> ScheduleEntry {
  ScheduleEntry {
    id,
    recurrence_kind: input.recurrence_kind,
    title: input.title.clone(),
    weekdays: input.weekdays.clone(),
    date: input.date.clone(),
    start_time: input.start_time.clone(),
    end_time: input.end_time.clone(),
    linked_page_id: input.linked_page_id.clone(),
    category: input.category.clone(),
    color: input.color.clone(),
    notes: input.notes.clone(),
    notifications: input.notifications.clone(),
    enabled: true,
    created_at: created_at.clone(),
    updated_at: created_at,
  }
}

fn to_reminder(input: &ReminderInput, id: String, created_at: String) -> Reminder {
  Reminder {
    id,
    title: input.title.clone(),
    due_datetime: input.due_datetime.clone(),
    linked_page_id: input.linked_page_id.clone(),
    message: input.message.clone(),
    notifications: input.notifications.clone(),
    enabled: true,
    created_at: created_at.clone(),
    updated_at: created_at,
  }
}

// ---------------- Entries ----------------

/// `listScheduleEntries` (`schedule-service.ts:64-66`).
pub async fn list_schedule_entries(worker: &DbWorker) -> ScheduleResult<Vec<ScheduleEntry>> {
  repo::run(worker, |conn| repo::list_schedule_entries(conn)).await
}

/// `getScheduleEntry` (`schedule-service.ts:68-70`).
pub async fn get_schedule_entry(
  worker: &DbWorker,
  id: &str,
) -> ScheduleResult<Option<ScheduleEntry>> {
  let id = id.to_string();
  repo::run(worker, move |conn| repo::get_schedule_entry(conn, &id)).await
}

/// `createScheduleEntry` (`schedule-service.ts:72-78`).
pub async fn create_schedule_entry(
  worker: &DbWorker,
  input: ScheduleEntryInput,
) -> ScheduleResult<ScheduleEntry> {
  repo::run(worker, move |conn| {
    let entry = to_entry(&input, Uuid::new_v4().to_string(), now_iso());
    repo::insert_schedule_entry(conn, &entry)?;
    Ok(entry)
  })
  .await
}

/// `updateScheduleEntry` (`schedule-service.ts:80-89`).
pub async fn update_schedule_entry(
  worker: &DbWorker,
  id: &str,
  input: ScheduleEntryInput,
) -> ScheduleResult<Option<ScheduleEntry>> {
  let id = id.to_string();
  repo::run(worker, move |conn| {
    let Some(existing) = repo::get_schedule_entry(conn, &id)? else {
      return Ok(None);
    };
    let mut entry = to_entry(&input, id.clone(), existing.created_at);
    entry.updated_at = now_iso();
    repo::update_schedule_entry(conn, &id, &entry)
  })
  .await
}

/// `deleteScheduleEntry` (`schedule-service.ts:91-93`).
pub async fn delete_schedule_entry(worker: &DbWorker, id: &str) -> ScheduleResult<bool> {
  let id = id.to_string();
  repo::run(worker, move |conn| repo::delete_schedule_entry(conn, &id)).await
}

// ---------------- Reminders ----------------

/// `listReminders` (`schedule-service.ts:97-99`).
pub async fn list_reminders(worker: &DbWorker) -> ScheduleResult<Vec<Reminder>> {
  repo::run(worker, |conn| repo::list_reminders(conn)).await
}

/// `getReminder` (`schedule-service.ts:101-103`).
pub async fn get_reminder(worker: &DbWorker, id: &str) -> ScheduleResult<Option<Reminder>> {
  let id = id.to_string();
  repo::run(worker, move |conn| repo::get_reminder(conn, &id)).await
}

/// `createReminder` (`schedule-service.ts:105-111`).
pub async fn create_reminder(worker: &DbWorker, input: ReminderInput) -> ScheduleResult<Reminder> {
  repo::run(worker, move |conn| {
    let reminder = to_reminder(&input, Uuid::new_v4().to_string(), now_iso());
    repo::insert_reminder(conn, &reminder)?;
    Ok(reminder)
  })
  .await
}

/// `updateReminder` (`schedule-service.ts:113-118`).
pub async fn update_reminder(
  worker: &DbWorker,
  id: &str,
  input: ReminderInput,
) -> ScheduleResult<Option<Reminder>> {
  let id = id.to_string();
  repo::run(worker, move |conn| {
    let Some(existing) = repo::get_reminder(conn, &id)? else {
      return Ok(None);
    };
    let mut reminder = to_reminder(&input, id.clone(), existing.created_at);
    reminder.updated_at = now_iso();
    repo::update_reminder(conn, &id, &reminder)
  })
  .await
}

/// `deleteReminder` (`schedule-service.ts:120-122`).
pub async fn delete_reminder(worker: &DbWorker, id: &str) -> ScheduleResult<bool> {
  let id = id.to_string();
  repo::run(worker, move |conn| repo::delete_reminder(conn, &id)).await
}

// ---------------- Presets ----------------

/// `listPresets` (`schedule-service.ts:126-128`): built-ins first,
/// then the custom rows in storage order.
pub async fn list_presets(worker: &DbWorker) -> ScheduleResult<Vec<SchedulePreset>> {
  let mut presets = presets::builtin_presets();
  let custom = repo::run(worker, |conn| repo::list_custom_presets(conn)).await?;
  presets.extend(custom);
  Ok(presets)
}

/// `createPreset` (`schedule-service.ts:130-143`).
pub async fn create_preset(
  worker: &DbWorker,
  name: String,
  data: SchedulePresetData,
) -> ScheduleResult<SchedulePreset> {
  repo::run(worker, move |conn| {
    let created_at = now_iso();
    let preset = SchedulePreset {
      id: Uuid::new_v4().to_string(),
      name,
      data,
      builtin: false,
      created_at: Some(created_at.clone()),
      updated_at: Some(created_at),
    };
    repo::insert_custom_preset(conn, &preset)?;
    Ok(preset)
  })
  .await
}

/// `updatePreset` (`schedule-service.ts:145-159`): a partial patch —
/// omitted fields keep their stored values.
pub async fn update_preset(
  worker: &DbWorker,
  id: &str,
  name: Option<String>,
  data: Option<SchedulePresetData>,
) -> ScheduleResult<Option<SchedulePreset>> {
  let id = id.to_string();
  repo::run(worker, move |conn| {
    let Some(existing) = repo::get_custom_preset(conn, &id)? else {
      return Ok(None);
    };
    let preset = SchedulePreset {
      name: name.unwrap_or(existing.name),
      data: data.unwrap_or(existing.data),
      updated_at: Some(now_iso()),
      ..existing
    };
    repo::update_custom_preset(conn, &id, &preset)
  })
  .await
}

/// `deletePreset` (`schedule-service.ts:161-163`): custom rows only —
/// a built-in id simply matches nothing.
pub async fn delete_preset(worker: &DbWorker, id: &str) -> ScheduleResult<bool> {
  let id = id.to_string();
  repo::run(worker, move |conn| repo::delete_custom_preset(conn, &id)).await
}

/// `resolvePresetData` (`schedule-service.ts:165-178`).
fn resolve_preset_data(
  conn: &rusqlite::Connection,
  source: &PresetSource,
) -> ScheduleResult<SchedulePresetData> {
  match source {
    PresetSource::Builtin { key } => presets::get_builtin_preset(key)
      .map(|preset| preset.data)
      .ok_or_else(|| ScheduleError::Validation(format!("Unknown built-in preset: {key}"))),
    PresetSource::Custom { id } => {
      let preset = repo::get_custom_preset(conn, id)?;
      preset
        .map(|preset| preset.data)
        .ok_or_else(|| ScheduleError::Validation(format!("Preset not found: {id}")))
    }
  }
}

/// `templateToEntry` (`schedule-service.ts:180-203`).
fn template_to_entry(template: &PeriodTemplate, created_at: &str) -> ScheduleEntry {
  ScheduleEntry {
    id: Uuid::new_v4().to_string(),
    recurrence_kind: template.recurrence_kind,
    title: template.title.clone(),
    weekdays: template.weekdays.clone(),
    date: template.date.clone(),
    start_time: template.start_time.clone(),
    end_time: template.end_time.clone(),
    linked_page_id: template.linked_page_id.clone(),
    category: template.category.clone(),
    color: template.color.clone(),
    notes: template.notes.clone(),
    notifications: template
      .notifications
      .clone()
      .unwrap_or_else(default_period_notifications),
    enabled: true,
    created_at: created_at.to_string(),
    updated_at: created_at.to_string(),
  }
}

/// `templateToReminder` (`schedule-service.ts:205-219`).
fn template_to_reminder(template: &ReminderTemplate, created_at: &str) -> Reminder {
  Reminder {
    id: Uuid::new_v4().to_string(),
    title: template.title.clone(),
    due_datetime: template.due_datetime.clone(),
    linked_page_id: template.linked_page_id.clone(),
    message: template.message.clone(),
    notifications: template
      .notifications
      .clone()
      .unwrap_or_else(default_reminder_notifications),
    enabled: true,
    created_at: created_at.to_string(),
    updated_at: created_at.to_string(),
  }
}

/// `applyPreset` (`schedule-service.ts:226-245`): `replace` clears
/// existing entries/reminders first (the unqualified deletes in
/// `repo.rs`); `add` inserts alongside them. One transaction, so a
/// failure leaves the timetable untouched.
///
/// Before a `replace` deletes anything, a verified snapshot of the
/// database is written under `data/backups/` ([`snapshot`]); a snapshot
/// that cannot be created or verified refuses the replace. Returns the
/// snapshot path (`None` for `add`) so the route can record it.
pub async fn apply_preset(
  worker: &DbWorker,
  data_dir: &Path,
  source: PresetSource,
  mode: PresetApplyMode,
) -> ScheduleResult<Option<PathBuf>> {
  let data_dir = data_dir.to_path_buf();
  repo::run(worker, move |conn| {
    let data = resolve_preset_data(conn, &source)?;
    let created_at = now_iso();
    let entries: Vec<ScheduleEntry> = data
      .periods
      .iter()
      .map(|template| template_to_entry(template, &created_at))
      .collect();
    let reminders: Vec<Reminder> = data
      .reminders
      .iter()
      .map(|template| template_to_reminder(template, &created_at))
      .collect();
    // Same worker job as the deletes, so nothing can be written between the
    // snapshot and the replace it protects.
    let snapshot = if mode == PresetApplyMode::Replace {
      Some(snapshot::create_pre_preset_snapshot(
        conn,
        &data_dir,
        chrono::Utc::now(),
      )?)
    } else {
      None
    };
    with_immediate_tx(conn, |conn| {
      if mode == PresetApplyMode::Replace {
        repo::delete_all_schedule_entries(conn)?;
        repo::delete_all_reminders(conn)?;
      }
      repo::bulk_insert_schedule_entries(conn, &entries)?;
      repo::bulk_insert_reminders(conn, &reminders)?;
      Ok::<(), crate::features::schedule::models::ScheduleError>(())
    })?;
    Ok(snapshot)
  })
  .await
}
