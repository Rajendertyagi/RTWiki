//! Desktop shell (close-behaviour) settings.

use super::models::{DesktopSettings, SettingsError, SettingsResult};
use super::raw::{parse_json, read_raw_core, write_raw_core};
use super::validation::is_close_behavior;
use crate::core::config::{
  CLOSE_BEHAVIORS, SETTINGS_KEY_CLOSE_BEHAVIOR, SETTINGS_KEY_REMEMBER_CLOSE_CHOICE,
};
use rusqlite::Connection;
use serde_json::Value;

/// `defaultDesktopSettings` (`settings/index.ts:234-236`).
pub fn default_desktop_settings() -> DesktopSettings {
  DesktopSettings::default()
}

/// Desktop shell preferences on an open connection
/// (`readDesktopSettings`, `settings/index.ts:239-247`): each field
/// falls back independently.
pub fn read_desktop_settings_core(conn: &Connection) -> DesktopSettings {
  let fallback = default_desktop_settings();
  let parsed = parse_json(read_raw_core(conn, SETTINGS_KEY_CLOSE_BEHAVIOR).as_deref());
  let close_behavior = parsed
    .as_ref()
    .and_then(Value::as_str)
    .filter(|behavior| is_close_behavior(behavior))
    .unwrap_or(&fallback.close_behavior)
    .to_string();
  let remember_raw = parse_json(read_raw_core(conn, SETTINGS_KEY_REMEMBER_CLOSE_CHOICE).as_deref());
  let remember_close_choice = remember_raw
    .as_ref()
    .and_then(Value::as_bool)
    .unwrap_or(fallback.remember_close_choice);
  DesktopSettings {
    close_behavior,
    remember_close_choice,
  }
}

/// Persists the desktop shell preferences on an open connection
/// (`writeDesktopSettings`, `settings/index.ts:250-260`).
pub fn write_desktop_settings_core(
  conn: &Connection,
  settings: &DesktopSettings,
) -> SettingsResult<DesktopSettings> {
  if !is_close_behavior(&settings.close_behavior) {
    return Err(SettingsError::Invalid(format!(
      "closeBehavior must be one of: {}",
      CLOSE_BEHAVIORS.join(", ")
    )));
  }
  // The two keys are one logical update: a single transaction so a crash
  // between the upserts cannot leave a mixed pair behind.
  let tx = conn.unchecked_transaction()?;
  write_raw_core(
    &tx,
    SETTINGS_KEY_CLOSE_BEHAVIOR,
    &serde_json::to_string(&settings.close_behavior).unwrap_or_default(),
  )?;
  write_raw_core(
    &tx,
    SETTINGS_KEY_REMEMBER_CLOSE_CHOICE,
    if settings.remember_close_choice {
      "true"
    } else {
      "false"
    },
  )?;
  tx.commit()?;
  Ok(settings.clone())
}
