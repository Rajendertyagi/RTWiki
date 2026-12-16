//! Settings storage (Phase 4 Round A read path; Phase 5 Round A full
//! port).
//!
//! Faithful port of `src/server/settings/index.ts`: each key is
//! validated independently on read and an invalid value resets only
//! that key to its default, in memory only — the stored row is left
//! untouched (`settings/index.ts:6-7,144-156,270-283`). Writes upsert
//! JSON text exactly as Bun's `writeRaw` does (`:93-98`).
//!
//! Stored values are JSON text (`writeRaw` JSON-stringifies), so reads
//! parse JSON first and treat malformed/absent/`null` uniformly as
//! "no usable value" (`parseJson`, `settings/index.ts:101-108`).

use crate::core::config::{
  backup_default_interval_hours, AI_TOOL_GROUPS, BACKUP_SLOTS, CLOSE_BEHAVIORS, COLOR_SCHEMES,
  DEFAULT_COLOR_SCHEME, DEFAULT_PORT, DEFAULT_THEME_ID, MAX_BACKUP_INTERVAL_HOURS, MAX_USER_PORT,
  MIN_BACKUP_INTERVAL_HOURS, MIN_USER_PORT, SETTINGS_KEY_AI_TOOLS, SETTINGS_KEY_BACKUP_SLOTS,
  SETTINGS_KEY_CLOSE_BEHAVIOR, SETTINGS_KEY_COLOR_SCHEME, SETTINGS_KEY_REMEMBER_CLOSE_CHOICE,
  SETTINGS_KEY_SERVER_PORT, SETTINGS_KEY_THEME_ID,
};
use crate::core::db::DbWorker;
use crate::core::error::{CoreError, Result};
use rusqlite::{params, Connection};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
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
/// `slots` is kept in [`BACKUP_SLOTS`] order so serialisation matches
/// Bun's insertion-ordered record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSettings {
  pub slots: Vec<(String, BackupSlotSettings)>,
}

impl BackupSettings {
  /// The slot's settings; every name in [`BACKUP_SLOTS`] is present.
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
        slot.last_run_at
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

/// True for an integer in the unprivileged TCP range
/// (`isValidUserPort`, `settings/index.ts:67-74`): a JSON number that
/// is integral (`8080.0` counts, as JS `Number.isInteger` does) and
/// within [`MIN_USER_PORT`]..=[`MAX_USER_PORT`].
pub fn is_valid_user_port(value: &Value) -> bool {
  json_integer(value).is_some_and(|port| (MIN_USER_PORT..=MAX_USER_PORT).contains(&port))
}

/// The integer a JSON number denotes, when it is integral
/// (`Number.isInteger`): `1.0`/`1e2` count; magnitudes past `i64`
/// saturate, which preserves every range comparison made here.
pub fn json_integer(value: &Value) -> Option<i64> {
  let number = value.as_number()?;
  if let Some(int) = number.as_i64() {
    return Some(int);
  }
  if let Some(unsigned) = number.as_u64() {
    return Some(i64::try_from(unsigned).unwrap_or(i64::MAX));
  }
  let float = number.as_f64()?;
  if float.is_finite() && float.fract() == 0.0 {
    Some(float as i64)
  } else {
    None
  }
}

/// True when `value` is one of [`CLOSE_BEHAVIORS`]
/// (`isCloseBehavior`, `settings/index.ts:76-78`).
pub fn is_close_behavior(value: &str) -> bool {
  CLOSE_BEHAVIORS.contains(&value)
}

/// True for a whole number of hours within the configured bounds
/// (`isValidBackupInterval`, `settings/index.ts:316-323`).
pub fn is_valid_backup_interval(value: &Value) -> bool {
  json_integer(value)
    .is_some_and(|hours| (MIN_BACKUP_INTERVAL_HOURS..=MAX_BACKUP_INTERVAL_HOURS).contains(&hours))
}

/// Whole-shape validity (`isValidAiToolsSettings`,
/// `settings/index.ts:134-142`): a record whose `enabled` is boolean
/// and whose `groups` record carries a boolean for every group.
pub fn is_valid_ai_tools_settings(value: &Value) -> bool {
  if !is_record(value) {
    return false;
  }
  if value.get("enabled").and_then(Value::as_bool).is_none() {
    return false;
  }
  let Some(groups) = value.get("groups").filter(|g| is_record(g)) else {
    return false;
  };
  AI_TOOL_GROUPS
    .iter()
    .all(|group| groups.get(*group).and_then(Value::as_bool).is_some())
}

/// Runs `f` on the DB worker thread, flattening the worker's
/// `CoreError` channel into [`SettingsError::Database`] (the pages
/// slice's `run` shape).
pub(crate) async fn run<T, F>(worker: &DbWorker, f: F) -> SettingsResult<T>
where
  F: FnOnce(&mut Connection) -> SettingsResult<T> + Send + 'static,
  T: Send + 'static,
{
  let inner = worker
    .submit(move |conn| Ok::<SettingsResult<T>, CoreError>(f(conn)))
    .await
    .map_err(SettingsError::Database)?;
  inner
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

/// Writes one value (upsert) on an open connection (`writeRaw`,
/// `settings/index.ts:93-98`). Parameterized; no user content in SQL.
pub fn write_raw_core(conn: &Connection, key: &str, value: &str) -> SettingsResult<()> {
  conn.execute(
    "INSERT INTO settings (key, value) VALUES (?1, ?2) \
     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    params![key, value],
  )?;
  Ok(())
}

/// Effective listening port on an open connection (`readServerPort`,
/// `settings/index.ts:114-117`): the persisted value when valid,
/// otherwise the compiled default.
pub fn read_server_port_core(conn: &Connection) -> i64 {
  let raw = read_raw_core(conn, SETTINGS_KEY_SERVER_PORT);
  match parse_json(raw.as_deref()) {
    Some(value) if is_valid_user_port(&value) => json_integer(&value).unwrap_or(i64::from(DEFAULT_PORT)),
    _ => i64::from(DEFAULT_PORT),
  }
}

/// Persists the listening port on an open connection
/// (`writeServerPort`, `settings/index.ts:120-126`). Throws (here:
/// [`SettingsError::Invalid`]) on invalid values, writing nothing.
pub fn write_server_port_core(conn: &Connection, port: i64) -> SettingsResult<i64> {
  if !(MIN_USER_PORT..=MAX_USER_PORT).contains(&port) {
    return Err(SettingsError::Invalid(format!(
      "Port must be an integer between {MIN_USER_PORT} and {MAX_USER_PORT}"
    )));
  }
  write_raw_core(conn, SETTINGS_KEY_SERVER_PORT, &port.to_string())?;
  Ok(port)
}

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
  write_raw_core(
    conn,
    SETTINGS_KEY_CLOSE_BEHAVIOR,
    &serde_json::to_string(&settings.close_behavior).unwrap_or_default(),
  )?;
  write_raw_core(
    conn,
    SETTINGS_KEY_REMEMBER_CLOSE_CHOICE,
    if settings.remember_close_choice { "true" } else { "false" },
  )?;
  Ok(settings.clone())
}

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
  write_raw_core(
    conn,
    SETTINGS_KEY_THEME_ID,
    &serde_json::to_string(&settings.theme_id).unwrap_or_default(),
  )?;
  write_raw_core(
    conn,
    SETTINGS_KEY_COLOR_SCHEME,
    &serde_json::to_string(&settings.color_scheme).unwrap_or_default(),
  )?;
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
    return Err(SettingsError::Invalid("Invalid AI tools settings".to_string()));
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
      (slot.to_string(), read_slot(stored_slots.get(*slot), &fallback))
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
  if !backup_raw.as_ref().is_some_and(|raw| {
    is_record(raw) && raw.get("slots").is_some_and(is_record)
  }) {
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

  #[test]
  fn server_port_round_trip_and_invalid_write() {
    let conn = conn_with(&[]);
    assert_eq!(read_server_port_core(&conn), 8080, "unset falls back to the default");
    assert_eq!(write_server_port_core(&conn, 8090).expect("valid port"), 8090);
    assert_eq!(read_server_port_core(&conn), 8090);
    for invalid in [0, 80, 1023, 65536] {
      assert!(
        matches!(write_server_port_core(&conn, invalid), Err(SettingsError::Invalid(_))),
        "{invalid} must be refused"
      );
    }
    assert_eq!(read_server_port_core(&conn), 8090, "refused writes store nothing");

    let conn = conn_with(&[(SETTINGS_KEY_SERVER_PORT, "\"8090\"")]);
    assert_eq!(read_server_port_core(&conn), 8080, "a string port resets to the default");
    let conn = conn_with(&[(SETTINGS_KEY_SERVER_PORT, "8080.5")]);
    assert_eq!(read_server_port_core(&conn), 8080, "a fractional port resets");
  }

  #[test]
  fn desktop_settings_round_trip_and_independent_fallback() {
    let conn = conn_with(&[]);
    assert_eq!(read_desktop_settings_core(&conn), DesktopSettings::default());
    let written = write_desktop_settings_core(
      &conn,
      &DesktopSettings {
        close_behavior: "minimize".to_string(),
        remember_close_choice: true,
      },
    )
    .expect("valid desktop settings");
    assert_eq!(written.close_behavior, "minimize");
    assert_eq!(read_desktop_settings_core(&conn), written);
    assert!(matches!(
      write_desktop_settings_core(
        &conn,
        &DesktopSettings {
          close_behavior: "tray".to_string(),
          remember_close_choice: false,
        },
      ),
      Err(SettingsError::Invalid(_))
    ));

    // Each field falls back independently of the other.
    let conn = conn_with(&[
      (SETTINGS_KEY_CLOSE_BEHAVIOR, "\"bogus\""),
      (SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, "true"),
    ]);
    let read = read_desktop_settings_core(&conn);
    assert_eq!(read.close_behavior, "ask");
    assert!(read.remember_close_choice);
  }

  #[test]
  fn appearance_write_validation_and_available_set_fallback() {
    let conn = conn_with(&[]);
    let written = write_appearance_settings_core(
      &conn,
      &AppearanceSettings {
        theme_id: "mono-zinc".to_string(),
        color_scheme: "dark".to_string(),
      },
    )
    .expect("valid appearance");
    assert_eq!(read_appearance_settings_core(&conn), written);
    assert!(matches!(
      write_appearance_settings_core(
        &conn,
        &AppearanceSettings {
          theme_id: "Bad Theme".to_string(),
          color_scheme: "dark".to_string(),
        },
      ),
      Err(SettingsError::Invalid(_))
    ));
    assert!(matches!(
      write_appearance_settings_core(
        &conn,
        &AppearanceSettings {
          theme_id: "mono-zinc".to_string(),
          color_scheme: "neon".to_string(),
        },
      ),
      Err(SettingsError::Invalid(_))
    ));

    // A saved theme missing from the available set falls back quietly.
    let available: HashSet<String> = ["default".to_string()].into_iter().collect();
    let read = read_appearance_settings_with_available_core(&conn, Some(&available));
    assert_eq!(read.theme_id, "default");
    assert_eq!(read.color_scheme, "dark", "the scheme is unaffected");
  }

  #[test]
  fn ai_tools_write_round_trip_and_validation() {
    let conn = conn_with(&[]);
    let settings = AiToolsSettings {
      enabled: true,
      groups: AI_TOOL_GROUPS
        .iter()
        .map(|group| (group.to_string(), *group != "import"))
        .collect(),
    };
    let written = write_ai_tools_settings_core(&conn, &settings).expect("valid ai tools");
    assert_eq!(written, settings);
    assert_eq!(read_ai_tools_settings_core(&conn), settings);
    // Stored JSON keeps Bun's key order: enabled, then groups in order.
    let raw = read_raw_core(&conn, SETTINGS_KEY_AI_TOOLS).expect("stored");
    assert_eq!(
      raw,
      r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":true,"import":false}}"#
    );

    // A group missing from the value makes the whole write invalid.
    let incomplete = AiToolsSettings {
      enabled: true,
      groups: vec![("pages".to_string(), true)],
    };
    assert!(matches!(
      write_ai_tools_settings_core(&conn, &incomplete),
      Err(SettingsError::Invalid(_))
    ));
  }

  #[test]
  fn backup_settings_defaults_fallbacks_and_writes() {
    let conn = conn_with(&[]);
    let defaults = read_backup_settings_core(&conn);
    assert_eq!(defaults, default_backup_settings());
    assert_eq!(defaults.slot("daily").expect("daily").interval_hours, 24);
    assert_eq!(defaults.slot("weekly").expect("weekly").interval_hours, 168);
    assert_eq!(defaults.slot("monthly").expect("monthly").interval_hours, 720);
    assert!(defaults.slot("daily").expect("daily").enabled);
    assert_eq!(defaults.slot("daily").expect("daily").last_run_at, None);

    // Per-field fallback: bad interval and unparseable stamp reset,
    // a valid enabled flag survives.
    let conn = conn_with(&[(
      SETTINGS_KEY_BACKUP_SLOTS,
      r#"{"slots":{"daily":{"enabled":false,"intervalHours":0,"lastRunAt":"not-a-date"},"weekly":{"enabled":true,"intervalHours":48,"lastRunAt":"2026-01-02T03:04:05.000Z"}}}"#,
    )]);
    let read = read_backup_settings_core(&conn);
    let daily = read.slot("daily").expect("daily");
    assert!(!daily.enabled);
    assert_eq!(daily.interval_hours, 24, "out-of-range interval falls back");
    assert_eq!(daily.last_run_at, None, "unparseable stamp resets to null");
    let weekly = read.slot("weekly").expect("weekly");
    assert_eq!(weekly.interval_hours, 48);
    assert_eq!(weekly.last_run_at.as_deref(), Some("2026-01-02T03:04:05.000Z"));
    assert_eq!(
      read.slot("monthly").expect("monthly").interval_hours,
      720,
      "an absent slot falls back whole"
    );

    // Write round-trip + interval refusal writes nothing.
    let conn = conn_with(&[]);
    let mut next = default_backup_settings();
    next.slots[0].1.interval_hours = 12;
    let written = write_backup_settings_core(&conn, &next).expect("valid intervals");
    assert_eq!(read_backup_settings_core(&conn), written);
    let mut bad = default_backup_settings();
    bad.slots[1].1.interval_hours = 0;
    assert!(matches!(
      write_backup_settings_core(&conn, &bad),
      Err(SettingsError::Invalid(_))
    ));
    assert_eq!(read_backup_settings_core(&conn), written);

    // recordBackupRun stamps only the named slot.
    let stamped = record_backup_run_core(&conn, "weekly", "2026-02-03T04:05:06.000Z")
      .expect("stamp");
    assert_eq!(
      stamped.slot("weekly").expect("weekly").last_run_at.as_deref(),
      Some("2026-02-03T04:05:06.000Z")
    );
    assert_eq!(stamped.slot("daily").expect("daily").last_run_at, None);
  }

  #[test]
  fn read_all_settings_reports_reset_keys_in_bun_order() {
    // Fresh DB: the seeded migration keys are valid; theme/scheme/
    // ai.tools are absent (not reset — Bun only reports stored-but-
    // invalid for those three).
    let conn = conn_with(&[
      (SETTINGS_KEY_SERVER_PORT, "8080"),
      (SETTINGS_KEY_CLOSE_BEHAVIOR, "\"ask\""),
      (SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, "false"),
      (
        SETTINGS_KEY_BACKUP_SLOTS,
        r#"{"slots":{"daily":{"enabled":true,"intervalHours":24,"lastRunAt":null},"weekly":{"enabled":true,"intervalHours":168,"lastRunAt":null},"monthly":{"enabled":true,"intervalHours":720,"lastRunAt":null}}}"#,
      ),
    ]);
    let all = read_all_settings_core(&conn);
    assert_eq!(all.reset_keys, Vec::<String>::new(), "{all:?}");
    assert_eq!(all.port, 8080);

    // Corrupt every key: reset list follows Bun's check order, and
    // each read still yields its default.
    let conn = conn_with(&[
      (SETTINGS_KEY_SERVER_PORT, "\"nope\""),
      (SETTINGS_KEY_CLOSE_BEHAVIOR, "\"tray\""),
      (SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, "\"yes\""),
      (SETTINGS_KEY_THEME_ID, "\"Bad Theme\""),
      (SETTINGS_KEY_COLOR_SCHEME, "\"neon\""),
      (SETTINGS_KEY_BACKUP_SLOTS, "[1,2]"),
      (SETTINGS_KEY_AI_TOOLS, "{\"enabled\":\"yes\"}"),
    ]);
    let all = read_all_settings_core(&conn);
    assert_eq!(
      all.reset_keys,
      [
        SETTINGS_KEY_SERVER_PORT,
        SETTINGS_KEY_CLOSE_BEHAVIOR,
        SETTINGS_KEY_REMEMBER_CLOSE_CHOICE,
        SETTINGS_KEY_THEME_ID,
        SETTINGS_KEY_COLOR_SCHEME,
        SETTINGS_KEY_BACKUP_SLOTS,
        SETTINGS_KEY_AI_TOOLS,
      ]
    );
    assert_eq!(all.port, 8080);
    assert_eq!(all.desktop, DesktopSettings::default());
    assert_eq!(all.appearance, AppearanceSettings::default());
    assert_eq!(all.backup, default_backup_settings());
    assert_eq!(all.ai_tools, default_ai_tools_settings());
    // Reset is in-memory only: the corrupt rows are untouched.
    assert_eq!(
      read_raw_core(&conn, SETTINGS_KEY_SERVER_PORT).as_deref(),
      Some("\"nope\"")
    );
  }
}
