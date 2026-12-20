//! The read path: the whole-settings read with its reset-key report
//! and the worker-backed readers the routes and bootstrap share.

use super::backup::read_backup_settings_core;
use super::desktop::read_desktop_settings_core;
use super::models::{AiToolsSettings, AppearanceSettings, SettingsReadResult};
use super::raw::{parse_json, read_raw_core, read_server_port_core, write_raw_core};
use super::validation::{
  is_close_behavior, is_record, is_valid_ai_tools_settings, is_valid_color_scheme,
  is_valid_theme_id, is_valid_user_port,
};
use crate::core::config::{
  AI_TOOL_GROUPS, DEFAULT_COLOR_SCHEME, DEFAULT_THEME_ID, SETTINGS_KEY_AI_TOOLS,
  SETTINGS_KEY_BACKUP_SLOTS, SETTINGS_KEY_CLOSE_BEHAVIOR, SETTINGS_KEY_COLOR_SCHEME,
  SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, SETTINGS_KEY_SERVER_PORT, SETTINGS_KEY_THEME_ID,
};
use crate::core::db::DbWorker;
use crate::core::error::{CoreError, Result};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::HashSet;

/// Reads every setting on an open connection (`readAllSettings`,
/// `settings/index.ts:195-232`): each key is validated independently
/// and `reset_keys` reports which keys fell back. Invalid values are
/// reset in memory only; stored rows are left untouched.
pub fn read_all_settings_core(conn: &Connection) -> SettingsReadResult {
  let mut reset_keys: Vec<String> = Vec::new();

  let port_raw = parse_json(read_raw_core(conn, SETTINGS_KEY_SERVER_PORT).as_deref());
  if !port_raw.as_ref().is_some_and(is_valid_user_port) {
    reset_keys.push(SETTINGS_KEY_SERVER_PORT.to_string());
  }

  let behavior_raw = parse_json(read_raw_core(conn, SETTINGS_KEY_CLOSE_BEHAVIOR).as_deref());
  if !behavior_raw
    .as_ref()
    .and_then(Value::as_str)
    .is_some_and(is_close_behavior)
  {
    reset_keys.push(SETTINGS_KEY_CLOSE_BEHAVIOR.to_string());
  }

  let remember_raw = parse_json(read_raw_core(conn, SETTINGS_KEY_REMEMBER_CLOSE_CHOICE).as_deref());
  if remember_raw.as_ref().and_then(Value::as_bool).is_none() {
    reset_keys.push(SETTINGS_KEY_REMEMBER_CLOSE_CHOICE.to_string());
  }

  let theme_stored = read_raw_core(conn, SETTINGS_KEY_THEME_ID);
  if theme_stored.is_some()
    && !parse_json(theme_stored.as_deref())
      .as_ref()
      .and_then(Value::as_str)
      .is_some_and(is_valid_theme_id)
  {
    reset_keys.push(SETTINGS_KEY_THEME_ID.to_string());
  }

  let scheme_stored = read_raw_core(conn, SETTINGS_KEY_COLOR_SCHEME);
  if scheme_stored.is_some()
    && !parse_json(scheme_stored.as_deref())
      .as_ref()
      .and_then(Value::as_str)
      .is_some_and(is_valid_color_scheme)
  {
    reset_keys.push(SETTINGS_KEY_COLOR_SCHEME.to_string());
  }

  let backup_raw = parse_json(read_raw_core(conn, SETTINGS_KEY_BACKUP_SLOTS).as_deref());
  if !backup_raw
    .as_ref()
    .is_some_and(|raw| is_record(raw) && raw.get("slots").is_some_and(is_record))
  {
    reset_keys.push(SETTINGS_KEY_BACKUP_SLOTS.to_string());
  }

  let ai_tools_stored = read_raw_core(conn, SETTINGS_KEY_AI_TOOLS);
  if ai_tools_stored.is_some()
    && !parse_json(ai_tools_stored.as_deref())
      .as_ref()
      .is_some_and(is_valid_ai_tools_settings)
  {
    reset_keys.push(SETTINGS_KEY_AI_TOOLS.to_string());
  }

  SettingsReadResult {
    port: read_server_port_core(conn),
    desktop: read_desktop_settings_core(conn),
    appearance: read_appearance_settings_core(conn),
    backup: read_backup_settings_core(conn),
    ai_tools: read_ai_tools_settings_core(conn),
    reset_keys,
  }
}

/// `defaultAiToolsSettings` (`settings/index.ts:128-132`): disabled,
/// every group on.
pub fn default_ai_tools_settings() -> AiToolsSettings {
  AiToolsSettings {
    enabled: false,
    groups: AI_TOOL_GROUPS
      .iter()
      .map(|group| (group.to_string(), true))
      .collect(),
  }
}

/// Reads `ai.tools` on an open connection
/// (`readAiToolsSettings`, `settings/index.ts:144-156`): a non-record
/// stored value yields the defaults whole; otherwise `enabled` and
/// each group fall back independently.
pub fn read_ai_tools_settings_core(conn: &Connection) -> AiToolsSettings {
  let defaults = default_ai_tools_settings();
  let raw = read_raw_core(conn, SETTINGS_KEY_AI_TOOLS);
  let Some(parsed) = parse_json(raw.as_deref()) else {
    return defaults;
  };
  if !is_record(&parsed) {
    return defaults;
  }
  let enabled = parsed
    .get("enabled")
    .and_then(Value::as_bool)
    .unwrap_or(defaults.enabled);
  let raw_groups = parsed.get("groups").filter(|g| is_record(g));
  let groups = AI_TOOL_GROUPS
    .iter()
    .map(|group| {
      let on = raw_groups
        .and_then(|g| g.get(*group))
        .and_then(Value::as_bool)
        .unwrap_or(true);
      (group.to_string(), on)
    })
    .collect();
  AiToolsSettings { enabled, groups }
}

/// Reads appearance settings on an open connection
/// (`readAppearanceSettings` without an available-theme set,
/// `settings/index.ts:270-283` as called at `app.ts:393`): each field
/// falls back independently.
pub fn read_appearance_settings_core(conn: &Connection) -> AppearanceSettings {
  read_appearance_settings_with_available_core(conn, None)
}

/// Reads appearance settings with an available-theme set
/// (`readAppearanceSettings(getDb, availableThemeIds)`,
/// `settings/index.ts:270-283` as called by the appearance route): a
/// saved theme whose file was removed quietly falls back to default.
pub fn read_appearance_settings_with_available_core(
  conn: &Connection,
  available_theme_ids: Option<&HashSet<String>>,
) -> AppearanceSettings {
  let theme_raw = parse_json(read_raw_core(conn, SETTINGS_KEY_THEME_ID).as_deref());
  let scheme_raw = parse_json(read_raw_core(conn, SETTINGS_KEY_COLOR_SCHEME).as_deref());
  let valid_id = theme_raw
    .as_ref()
    .and_then(Value::as_str)
    .filter(|id| is_valid_theme_id(id))
    .unwrap_or(DEFAULT_THEME_ID);
  let theme_id = match available_theme_ids {
    Some(available) if !available.contains(valid_id) => DEFAULT_THEME_ID.to_string(),
    _ => valid_id.to_string(),
  };
  let color_scheme = scheme_raw
    .as_ref()
    .and_then(Value::as_str)
    .filter(|scheme| is_valid_color_scheme(scheme))
    .unwrap_or(DEFAULT_COLOR_SCHEME)
    .to_string();
  AppearanceSettings {
    theme_id,
    color_scheme,
  }
}

/// Generic raw key read through the worker (the read path Phase 5's
/// settings API will share). `None` when absent/unreadable.
pub async fn read_setting_raw(worker: &DbWorker, key: &str) -> Option<String> {
  let key = key.to_string();
  worker
    .submit(move |conn| Ok(read_raw_core(conn, &key)))
    .await
    .ok()
    .flatten()
}

/// Generic raw key write through the worker (the write half of
/// [`read_setting_raw`]): `false` when the worker is shut down or the upsert
/// fails, so a caller can treat it as best-effort. The key is not validated
/// here; only the shell's own geometry key uses it.
pub async fn write_setting_raw(worker: &DbWorker, key: &str, value: &str) -> bool {
  let key = key.to_string();
  let value = value.to_string();
  worker
    .submit(move |conn| Ok(write_raw_core(conn, &key, &value).is_ok()))
    .await
    .unwrap_or(false)
}

/// Reads `ai.tools` through the worker. Errors only when the worker is
/// shut down (per-query failures already degrade to defaults inside
/// [`read_ai_tools_settings_core`], as Bun's `readRaw` catch does).
pub async fn read_ai_tools_settings(worker: &DbWorker) -> Result<AiToolsSettings> {
  worker
    .submit(|conn| Ok(read_ai_tools_settings_core(conn)))
    .await
    .map_err(|_| CoreError::WorkerShutdown)
}

/// Reads appearance settings through the worker.
pub async fn read_appearance_settings(worker: &DbWorker) -> Result<AppearanceSettings> {
  worker
    .submit(|conn| Ok(read_appearance_settings_core(conn)))
    .await
    .map_err(|_| CoreError::WorkerShutdown)
}
