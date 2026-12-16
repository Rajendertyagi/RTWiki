//! Read-only settings access (Phase 4 Round A scope).
//!
//! Faithful port of the read paths in `src/server/settings/index.ts`:
//! each key is validated independently on read and an invalid value
//! resets only that key to its default, in memory only — the stored row
//! is left untouched (`settings/index.ts:6-7,144-156,270-283`). Writes
//! and the full settings API are Phase 5; nothing here writes.
//!
//! Stored values are JSON text (`writeRaw` JSON-stringifies), so reads
//! parse JSON first and treat malformed/absent/`null` uniformly as
//! "no usable value" (`parseJson`, `settings/index.ts:101-108`).

use crate::core::config::{
  AI_TOOL_GROUPS, COLOR_SCHEMES, DEFAULT_COLOR_SCHEME, DEFAULT_THEME_ID, SETTINGS_KEY_AI_TOOLS,
  SETTINGS_KEY_COLOR_SCHEME, SETTINGS_KEY_THEME_ID,
};
use crate::core::db::DbWorker;
use crate::core::error::{CoreError, Result};
use rusqlite::{params, Connection};
use serde_json::Value;

/// `ai.tools` settings (`AiToolsSettings`, `settings/index.ts:175-178`).
/// `groups` is kept in [`AI_TOOL_GROUPS`] order so serialisation matches
/// Bun's insertion-ordered record.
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
      theme_id: DEFAULT_THEME_ID.to_string(),
      color_scheme: DEFAULT_COLOR_SCHEME.to_string(),
    }
  }
}

/// True for a non-null, non-array JSON object (`isRecord`,
/// `src/server/utils/shared.ts:12-14`).
pub fn is_record(value: &Value) -> bool {
  value.is_object()
}

/// Theme ids are filenames, restricted to `THEME_ID_PATTERN`
/// (`/^[a-z0-9][a-z0-9-]*$/`, `src/shared/constants/index.ts:423`):
/// first char `[a-z0-9]`, the rest `[a-z0-9-]`, no length cap.
pub fn is_valid_theme_id(value: &str) -> bool {
  let mut chars = value.chars();
  match chars.next() {
    Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
    _ => return false,
  }
  chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// True when `value` is one of [`COLOR_SCHEMES`]
/// (`isValidColorScheme`, `settings/index.ts:62-64`).
pub fn is_valid_color_scheme(value: &str) -> bool {
  COLOR_SCHEMES.contains(&value)
}

/// Reads one raw settings value on an open connection; `None` when the
/// key is absent or the query fails (`readRaw`, `settings/index.ts:81-90`
/// — Bun catches and returns null, so a bad row can never throw here).
pub fn read_raw_core(conn: &Connection, key: &str) -> Option<String> {
  let row: std::result::Result<Option<String>, rusqlite::Error> = conn.query_row(
    "SELECT value FROM settings WHERE key = ?",
    params![key],
    |row| row.get(0),
  );
  match row {
    Ok(value) => value,
    Err(rusqlite::Error::QueryReturnedNoRows) => None,
    Err(_) => None,
  }
}

/// Parses stored JSON text; `None` on absent/malformed/`null` input
/// (`parseJson`, `settings/index.ts:101-108`). JSON `false`/`0`/`""`
/// remain `Some` values, distinct from "no usable value".
pub fn parse_json(raw: Option<&str>) -> Option<Value> {
  let raw = raw?;
  match serde_json::from_str::<Value>(raw) {
    Ok(Value::Null) => None,
    Ok(value) => Some(value),
    Err(_) => None,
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
  let theme_raw = parse_json(read_raw_core(conn, SETTINGS_KEY_THEME_ID).as_deref());
  let scheme_raw = parse_json(read_raw_core(conn, SETTINGS_KEY_COLOR_SCHEME).as_deref());
  let theme_id = theme_raw
    .as_ref()
    .and_then(Value::as_str)
    .filter(|id| is_valid_theme_id(id))
    .unwrap_or(DEFAULT_THEME_ID)
    .to_string();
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

#[cfg(test)]
mod tests {
  use super::*;

  fn conn_with(settings: &[(&str, &str)]) -> Connection {
    let conn = Connection::open_in_memory().expect("in-memory db");
    conn
      .execute(
        "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
        [],
      )
      .expect("create settings");
    for (key, value) in settings {
      conn
        .execute(
          "INSERT INTO settings (key, value) VALUES (?1, ?2)",
          params![key, value],
        )
        .expect("seed setting");
    }
    conn
  }

  #[test]
  fn ai_tools_defaults_when_unset_or_invalid() {
    let conn = conn_with(&[]);
    assert_eq!(read_ai_tools_settings_core(&conn), default_ai_tools_settings());

    let conn = conn_with(&[(SETTINGS_KEY_AI_TOOLS, "not json")]);
    assert_eq!(read_ai_tools_settings_core(&conn), default_ai_tools_settings());

    let conn = conn_with(&[(SETTINGS_KEY_AI_TOOLS, "[1,2]")]);
    assert_eq!(read_ai_tools_settings_core(&conn), default_ai_tools_settings());
  }

  #[test]
  fn ai_tools_fields_fall_back_independently() {
    let conn = conn_with(&[(
      SETTINGS_KEY_AI_TOOLS,
      r#"{"enabled":true,"groups":{"pages":false,"schedule":"yes"}}"#,
    )]);
    let read = read_ai_tools_settings_core(&conn);
    assert!(read.enabled);
    assert!(!read.group_enabled("pages"));
    assert!(read.group_enabled("schedule"), "non-boolean group falls back to default true");
    assert!(read.group_enabled("import"), "missing group falls back to default true");
  }

  #[test]
  fn appearance_fields_fall_back_independently() {
    let conn = conn_with(&[
      (SETTINGS_KEY_THEME_ID, r#""mono-zinc""#),
      (SETTINGS_KEY_COLOR_SCHEME, r#""dark""#),
    ]);
    let read = read_appearance_settings_core(&conn);
    assert_eq!(read.theme_id, "mono-zinc");
    assert_eq!(read.color_scheme, "dark");

    let conn = conn_with(&[
      (SETTINGS_KEY_THEME_ID, r#""Bad Theme!""#),
      (SETTINGS_KEY_COLOR_SCHEME, r#""neon""#),
    ]);
    assert_eq!(read_appearance_settings_core(&conn), AppearanceSettings::default());
  }

  #[test]
  fn theme_id_pattern_matches_shared_definition() {
    for valid in ["default", "a", "0abc", "classic-indigo", "a-"] {
      assert!(is_valid_theme_id(valid), "{valid} must be valid");
    }
    for invalid in ["", "-abc", "Abc", "a_b", "a b", "a/b", "../x"] {
      assert!(!is_valid_theme_id(invalid), "{invalid} must be invalid");
    }
  }
}
