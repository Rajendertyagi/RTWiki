//! Backup-slot settings: defaults, the per-slot fallback read and the
//! schedule's write/stamp cores.

use super::models::{BackupSettings, BackupSlotSettings, SettingsError, SettingsResult};
use super::raw::{parse_json, read_raw_core, write_raw_core};
use super::validation::{is_record, is_valid_backup_interval, json_integer};
use crate::core::config::{
  backup_default_interval_hours, BACKUP_SLOTS, MAX_BACKUP_INTERVAL_HOURS,
  MIN_BACKUP_INTERVAL_HOURS, SETTINGS_KEY_BACKUP_SLOTS,
};
use rusqlite::Connection;
use serde_json::Value;

/// `defaultBackupSettings` (`settings/index.ts:325-335`): every slot
/// enabled at its default interval, never run.
pub fn default_backup_settings() -> BackupSettings {
  BackupSettings {
    slots: BACKUP_SLOTS
      .iter()
      .map(|slot| {
        (
          slot.to_string(),
          BackupSlotSettings {
            enabled: true,
            interval_hours: backup_default_interval_hours(slot) as i64,
            last_run_at: None,
          },
        )
      })
      .collect(),
  }
}

/// One slot's read (`readSlot`, `settings/index.ts:337-348`): each
/// field falls back independently; `lastRunAt` survives only when it
/// is a string `Date.parse` accepts.
fn read_slot(raw: Option<&Value>, fallback: &BackupSlotSettings) -> BackupSlotSettings {
  let Some(raw) = raw.filter(|value| is_record(value)) else {
    return fallback.clone();
  };
  let last_run_at = raw
    .get("lastRunAt")
    .and_then(Value::as_str)
    .filter(|at| is_parseable_timestamp(at))
    .map(str::to_string);
  BackupSlotSettings {
    enabled: raw
      .get("enabled")
      .and_then(Value::as_bool)
      .unwrap_or(fallback.enabled),
    interval_hours: raw
      .get("intervalHours")
      .filter(|value| is_valid_backup_interval(value))
      .and_then(json_integer)
      .unwrap_or(fallback.interval_hours),
    last_run_at,
  }
}

/// Whether JS `Date.parse` accepts `value` (`!Number.isNaN(Date.parse(x))`).
/// Stored values are `toISOString()` output; the date-only form is
/// accepted too, as `Date.parse` accepts it. Anything else is refused.
fn is_parseable_timestamp(value: &str) -> bool {
  chrono::DateTime::parse_from_rfc3339(value).is_ok()
    || chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
}

/// The backup schedule on an open connection (`readBackupSettings`,
/// `settings/index.ts:355-364`): a missing or corrupt row yields
/// defaults, and a slot absent from the row falls back individually.
pub fn read_backup_settings_core(conn: &Connection) -> BackupSettings {
  let defaults = default_backup_settings();
  let raw = read_raw_core(conn, SETTINGS_KEY_BACKUP_SLOTS);
  let Some(parsed) = parse_json(raw.as_deref()) else {
    return defaults;
  };
  if !is_record(&parsed) {
    return defaults;
  }
  let Some(stored_slots) = parsed.get("slots").filter(|slots| is_record(slots)) else {
    return defaults;
  };
  let slots = BACKUP_SLOTS
    .iter()
    .map(|slot| {
      let fallback = defaults
        .slot(slot)
        .expect("default carries every slot")
        .clone();
      (
        slot.to_string(),
        read_slot(stored_slots.get(*slot), &fallback),
      )
    })
    .collect();
  BackupSettings { slots }
}

/// Persists the backup schedule on an open connection
/// (`writeBackupSettings`, `settings/index.ts:366-384`): every slot's
/// interval is validated before anything is written.
pub fn write_backup_settings_core(
  conn: &Connection,
  settings: &BackupSettings,
) -> SettingsResult<BackupSettings> {
  let mut slots: Vec<(String, BackupSlotSettings)> = Vec::with_capacity(BACKUP_SLOTS.len());
  for slot in BACKUP_SLOTS {
    let next = settings
      .slot(slot)
      .ok_or_else(|| SettingsError::Invalid(format!("missing backup slot: {slot}")))?;
    if !(MIN_BACKUP_INTERVAL_HOURS..=MAX_BACKUP_INTERVAL_HOURS).contains(&next.interval_hours) {
      return Err(SettingsError::Invalid(format!(
        "Backup interval must be a whole number of hours between {MIN_BACKUP_INTERVAL_HOURS} and {MAX_BACKUP_INTERVAL_HOURS}"
      )));
    }
    slots.push((
      slot.to_string(),
      BackupSlotSettings {
        enabled: next.enabled,
        interval_hours: next.interval_hours,
        last_run_at: next.last_run_at.clone(),
      },
    ));
  }
  let next = BackupSettings { slots };
  write_raw_core(
    conn,
    SETTINGS_KEY_BACKUP_SLOTS,
    &serde_json::to_string(&next.to_json()).unwrap_or_default(),
  )?;
  Ok(next)
}

/// Stamps a slot as taken on an open connection (`recordBackupRun`,
/// `settings/index.ts:391-399`). Called only after a backup has
/// actually landed, so a failed backup stays due.
pub fn record_backup_run_core(
  conn: &Connection,
  slot: &str,
  at_iso: &str,
) -> SettingsResult<BackupSettings> {
  let mut settings = read_backup_settings_core(conn);
  if let Some(entry) = settings.slots.iter_mut().find(|(name, _)| name == slot) {
    entry.1.last_run_at = Some(at_iso.to_string());
  }
  write_backup_settings_core(conn, &settings)
}
