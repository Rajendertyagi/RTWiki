//! Per-key validation, ported from Bun's hand-written checks
//! (`src/server/settings/index.ts`).

use crate::core::config::{
  AI_TOOL_GROUPS, CLOSE_BEHAVIORS, COLOR_SCHEMES, MAX_BACKUP_INTERVAL_HOURS, MAX_USER_PORT,
  MIN_BACKUP_INTERVAL_HOURS, MIN_USER_PORT,
};
use serde_json::Value;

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
