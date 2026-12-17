//! Appearance and AI-tools settings writers.

use super::models::{AiToolsSettings, AppearanceSettings, SettingsError, SettingsResult};
use super::raw::write_raw_core;
use super::validation::{is_valid_ai_tools_settings, is_valid_color_scheme, is_valid_theme_id};
use crate::core::config::{
  AI_TOOL_GROUPS, COLOR_SCHEMES, SETTINGS_KEY_AI_TOOLS, SETTINGS_KEY_COLOR_SCHEME,
  SETTINGS_KEY_THEME_ID,
};
use rusqlite::Connection;
use serde_json::json;

/// Persists appearance preferences on an open connection
/// (`writeAppearanceSettings`, `settings/index.ts:286-299`).
pub fn write_appearance_settings_core(
  conn: &Connection,
  settings: &AppearanceSettings,
) -> SettingsResult<AppearanceSettings> {
  if !is_valid_theme_id(&settings.theme_id) {
    return Err(SettingsError::Invalid(
      "themeId must match /^[a-z0-9][a-z0-9-]*$/".to_string(),
    ));
  }
  if !is_valid_color_scheme(&settings.color_scheme) {
    return Err(SettingsError::Invalid(format!(
      "colorScheme must be one of: {}",
      COLOR_SCHEMES.join(", ")
    )));
  }
  // The two keys are one logical update: a single transaction so a crash
  // between the upserts cannot leave a mixed pair behind.
  let tx = conn.unchecked_transaction()?;
  write_raw_core(
    &tx,
    SETTINGS_KEY_THEME_ID,
    &serde_json::to_string(&settings.theme_id).unwrap_or_default(),
  )?;
  write_raw_core(
    &tx,
    SETTINGS_KEY_COLOR_SCHEME,
    &serde_json::to_string(&settings.color_scheme).unwrap_or_default(),
  )?;
  tx.commit()?;
  Ok(settings.clone())
}

/// Persists `ai.tools` on an open connection (`writeAiToolsSettings`,
/// `settings/index.ts:158-167`): groups are rebuilt in
/// [`AI_TOOL_GROUPS`] order, exactly as Bun rebuilds the record.
pub fn write_ai_tools_settings_core(
  conn: &Connection,
  settings: &AiToolsSettings,
) -> SettingsResult<AiToolsSettings> {
  let candidate = json!({
    "enabled": settings.enabled,
    "groups": settings.groups_json(),
  });
  if !is_valid_ai_tools_settings(&candidate) {
    return Err(SettingsError::Invalid(
      "Invalid AI tools settings".to_string(),
    ));
  }
  let groups = AI_TOOL_GROUPS
    .iter()
    .map(|group| (group.to_string(), settings.group_enabled(group)))
    .collect();
  let next = AiToolsSettings {
    enabled: settings.enabled,
    groups,
  };
  let stored = json!({
    "enabled": next.enabled,
    "groups": next.groups_json(),
  });
  write_raw_core(
    conn,
    SETTINGS_KEY_AI_TOOLS,
    &serde_json::to_string(&stored).unwrap_or_default(),
  )?;
  Ok(next)
}
