//! Settings value types and the slice's error type.

use crate::core::error::CoreError;
use serde_json::{json, Map, Value};
use thiserror::Error;

/// Settings-service failure: Bun's writers throw plain `Error`s with
/// fixed messages (`settings/index.ts` write paths); the routes catch
/// them into the generic 500, so the message is for logs/tests only.
#[derive(Debug, Error)]
pub enum SettingsError {
  /// A value failed the key's validation (Bun's thrown `Error`).
  #[error("{0}")]
  Invalid(String),
  /// Any core/database failure, wrapped so rusqlite types never leak.
  #[error(transparent)]
  Database(#[from] CoreError),
}

impl From<rusqlite::Error> for SettingsError {
  fn from(err: rusqlite::Error) -> Self {
    SettingsError::Database(CoreError::Database(err))
  }
}

/// Result alias for settings operations.
pub type SettingsResult<T> = std::result::Result<T, SettingsError>;

/// `ai.tools` settings (`AiToolsSettings`, `settings/index.ts:175-178`).
/// `groups` is kept in [`crate::core::config::AI_TOOL_GROUPS`] order so
/// serialisation matches Bun's insertion-ordered record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiToolsSettings {
  pub enabled: bool,
  /// `(group, enabled)` pairs in `AI_TOOL_GROUPS` order. Empty only on
  /// the `/api/ai/tools` catch-all path (`app.ts:364`).
  pub groups: Vec<(String, bool)>,
}

impl AiToolsSettings {
  /// Bun's `groups[group] === true` check (`app.ts:372`): a missing
  /// group is not enabled.
  pub fn group_enabled(&self, group: &str) -> bool {
    self
      .groups
      .iter()
      .find(|(name, _)| name == group)
      .map(|(_, on)| *on)
      .unwrap_or(false)
  }

  /// The settings as a JSON object, keys in `AI_TOOL_GROUPS` order.
  pub fn groups_json(&self) -> Value {
    let mut map = serde_json::Map::new();
    for (name, on) in &self.groups {
      map.insert(name.clone(), Value::Bool(*on));
    }
    Value::Object(map)
  }
}

/// Appearance preferences (`AppearanceSettings`, `settings/index.ts:50-53`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppearanceSettings {
  pub theme_id: String,
  pub color_scheme: String,
}

impl Default for AppearanceSettings {
  fn default() -> Self {
    Self {
      theme_id: crate::core::config::DEFAULT_THEME_ID.to_string(),
      color_scheme: crate::core::config::DEFAULT_COLOR_SCHEME.to_string(),
    }
  }
}

/// Desktop shell preferences (`DesktopSettings`, `settings/index.ts:43-47`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopSettings {
  pub close_behavior: String,
  pub remember_close_choice: bool,
}

impl Default for DesktopSettings {
  fn default() -> Self {
    Self {
      close_behavior: "ask".to_string(),
      remember_close_choice: false,
    }
  }
}

/// One backup slot's schedule state (`BackupSlotSettings`,
/// `settings/index.ts:306-310`). `last_run_at` is an ISO timestamp, or
/// `None` if the slot has never run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSlotSettings {
  pub enabled: bool,
  pub interval_hours: i64,
  pub last_run_at: Option<String>,
}

/// The backup schedule (`BackupSettings`, `settings/index.ts:312-314`).
/// `slots` is kept in [`crate::core::config::BACKUP_SLOTS`] order so
/// serialisation matches Bun's insertion-ordered record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSettings {
  pub slots: Vec<(String, BackupSlotSettings)>,
}

impl BackupSettings {
  /// The slot's settings; every name in `BACKUP_SLOTS` is present.
  pub fn slot(&self, name: &str) -> Option<&BackupSlotSettings> {
    self.slots.iter().find(|(n, _)| n == name).map(|(_, s)| s)
  }

  /// The settings as a JSON object, slots in `BACKUP_SLOTS` order and
  /// fields in Bun's `{enabled, intervalHours, lastRunAt}` order.
  pub fn to_json(&self) -> Value {
    let mut slots = Map::new();
    for (name, slot) in &self.slots {
      let mut entry = Map::new();
      entry.insert("enabled".to_string(), Value::Bool(slot.enabled));
      entry.insert("intervalHours".to_string(), json!(slot.interval_hours));
      entry.insert(
        "lastRunAt".to_string(),
        slot
          .last_run_at
          .as_ref()
          .map(|at| Value::String(at.clone()))
          .unwrap_or(Value::Null),
      );
      slots.insert(name.clone(), Value::Object(entry));
    }
    json!({ "slots": Value::Object(slots) })
  }
}

/// Result of the explicit settings read (`SettingsReadResult`,
/// `settings/index.ts:180-187`): `reset_keys` names the keys whose
/// stored value was invalid and therefore reset in memory only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsReadResult {
  pub port: i64,
  pub desktop: DesktopSettings,
  pub appearance: AppearanceSettings,
  pub backup: BackupSettings,
  pub ai_tools: AiToolsSettings,
  pub reset_keys: Vec<String>,
}
