use super::super::models::BackupSlot;
use crate::core::db::DbWorker;
use crate::features::settings::repo::{BackupSettings, SettingsError};
use crate::features::settings::service as settings_service;

/// Which slots are due at `now`, ignoring whether one is already running
/// (`dueSlots`, `schedule.ts:49-68`).
///
/// - Never taken: due immediately. On a fresh install this fires all three
///   slots once, which establishes them.
/// - Otherwise due when at least `intervalHours` have elapsed.
///
/// A stored timestamp that cannot be parsed is treated as not due, which is
/// what JavaScript's `NaN >= interval` comparison does.
pub fn due_slots_from_settings(
  settings: &BackupSettings,
  now: chrono::DateTime<chrono::Utc>,
) -> Vec<BackupSlot> {
  let mut due = Vec::new();
  for (name, config) in &settings.slots {
    let Some(slot) = BackupSlot::parse(name) else {
      continue;
    };
    if !config.enabled {
      continue;
    }
    let Some(last_run_at) = config.last_run_at.as_deref() else {
      due.push(slot);
      continue;
    };
    let Some(last) = parse_stored_timestamp(last_run_at) else {
      continue;
    };
    let elapsed_ms = (now - last).num_milliseconds();
    if elapsed_ms >= config.interval_hours.saturating_mul(3_600_000) {
      due.push(slot);
    }
  }
  due
}

/// Reads the schedule and returns every due slot (`dueSlots(getDb)`,
/// `schedule.ts:49-68`).
pub async fn due_slots(
  worker: &DbWorker,
  now: chrono::DateTime<chrono::Utc>,
) -> Result<Vec<BackupSlot>, SettingsError> {
  let settings = settings_service::read_backup_settings(worker).await?;
  Ok(due_slots_from_settings(&settings, now))
}

/// Parses a stored `lastRunAt` the way `Date.parse` accepted it when the
/// setting was read: `toISOString()` output, or the date-only form.
pub(super) fn parse_stored_timestamp(value: &str) -> Option<chrono::DateTime<chrono::Utc>> {
  if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(value) {
    return Some(parsed.with_timezone(&chrono::Utc));
  }
  let date = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
  let midnight = date.and_hms_opt(0, 0, 0)?;
  Some(chrono::DateTime::from_naive_utc_and_offset(
    midnight,
    chrono::Utc,
  ))
}
