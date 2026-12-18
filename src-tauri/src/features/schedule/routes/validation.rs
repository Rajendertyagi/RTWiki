//! Route-layer validation shared by the schedule handlers: Bun's
//! Zod first-issue messages (probed against the installed Zod build;
//! field order is schema declaration order) and the slice's error
//! mapping.

use super::super::models::{
  default_period_notifications, default_reminder_notifications, PeriodNotificationPrefs,
  RecurrenceKind, ReminderNotificationPrefs, ScheduleError, SCHEDULE_COLORS,
};
use super::super::snapshot::SNAPSHOT_FAILED_MESSAGE;
use crate::core::error::{internal_error_response, json_error};
use crate::core::logging::SharedLogger;
use crate::features::pages::models::is_schema_uuid;
use crate::features::pages::routes::{enum_error, expected_string, json_int, received};
use axum::{http::StatusCode, response::Response};
use serde_json::{json, Map, Value};

/// Wrong-method fallback: Bun has no 405 — an unmatched method+path
/// falls through to `app.notFound` (`app.ts:402`).
pub(super) async fn method_not_found() -> Response {
  crate::core::error::not_found_response()
}

pub(super) fn validation_error(message: &str) -> Response {
  json_error(StatusCode::BAD_REQUEST, message)
}

/// Maps a schedule-slice error to its Bun HTTP shape: the service's
/// `ScheduleValidationError` answers 400 with its message
/// (`schedule.ts:54-56` and siblings); everything else is the generic 500
/// family, so SQLite internals never leak into the body. The typed detail
/// goes to the injected logger instead (the headless backend drops `log`
/// facade records).
pub(super) fn schedule_error_response(err: &ScheduleError, logger: &SharedLogger) -> Response {
  match err {
    ScheduleError::Validation(message) => validation_error(message),
    // The refusal is deliberate and user-facing: the replace was refused
    // and nothing was deleted. The underlying io/SQLite detail is logged,
    // never returned.
    ScheduleError::Snapshot(detail) => {
      logger.error(
        "schedule snapshot failed",
        &[
          ("event", json!("schedule_snapshot_failed")),
          ("detail", json!(detail)),
        ],
      );
      json_error(StatusCode::INTERNAL_SERVER_ERROR, SNAPSHOT_FAILED_MESSAGE)
    }
    ScheduleError::Database(core) => {
      logger.error(
        "schedule request failed",
        &[
          ("event", json!("schedule_request_failed")),
          ("detail", json!(core.to_string())),
        ],
      );
      internal_error_response()
    }
  }
}

/// `HH:mm` (`timeString`, `schemas/schedule.ts:8`):
/// `^([01]\d|2[0-3]):[0-5]\d$`.
pub(super) fn is_time_string(value: &str) -> bool {
  let b = value.as_bytes();
  b.len() == 5
    && b[2] == b':'
    && b[0].is_ascii_digit()
    && b[1].is_ascii_digit()
    && b[3].is_ascii_digit()
    && b[4].is_ascii_digit()
    && ((b[0] - b'0') * 10 + (b[1] - b'0')) <= 23
    && (b[3] - b'0') <= 5
}

/// `YYYY-MM-DD` (`dateString`, `schemas/schedule.ts:10`):
/// `^\d{4}-\d{2}-\d{2}$` — shape only, no calendar validity.
pub(super) fn is_date_string(value: &str) -> bool {
  let b = value.as_bytes();
  b.len() == 10
    && b[4] == b'-'
    && b[7] == b'-'
    && b
      .iter()
      .enumerate()
      .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// `YYYY-MM-DDTHH:mm` (`dateTimeString`, `schemas/schedule.ts:12-17`).
pub(super) fn is_datetime_string(value: &str) -> bool {
  let b = value.as_bytes();
  b.len() == 16 && b[10] == b'T' && is_date_string(&value[..10]) && is_time_string(&value[11..])
}

/// Zod v4 string length counts Unicode code points (probed in
/// Phase 4): `min` takes the schema's custom message when given,
/// otherwise the standard too-small text; `max` is always standard.
pub(super) fn check_string_length(
  value: &str,
  min: usize,
  max: usize,
  min_message: Option<&str>,
) -> Result<(), String> {
  let len = value.chars().count();
  if len < min {
    return Err(
      min_message
        .map(str::to_string)
        .unwrap_or_else(|| format!("Too small: expected string to have >={min} characters")),
    );
  }
  if len > max {
    return Err(format!(
      "Too big: expected string to have <={max} characters"
    ));
  }
  Ok(())
}

pub(super) fn required_string(obj: &Map<String, Value>, key: &str) -> Result<String, String> {
  expected_string(obj.get(key))
}

/// A required string with a length window (title/name fields).
pub(super) fn length_checked_string(
  obj: &Map<String, Value>,
  key: &str,
  min: usize,
  max: usize,
  min_message: Option<&str>,
) -> Result<String, String> {
  let value = required_string(obj, key)?;
  check_string_length(&value, min, max, min_message)?;
  Ok(value)
}

/// `z.string().nullable().default(null)` fields: absent or `null`
/// is `None`; a present non-string is the expected-string error.
pub(super) fn opt_nullable_string(
  obj: &Map<String, Value>,
  key: &str,
) -> Result<Option<String>, String> {
  match obj.get(key) {
    None | Some(Value::Null) => Ok(None),
    Some(value) => Ok(Some(expected_string(Some(value))?)),
  }
}

/// `z.string().uuid().nullable().default(null)` fields.
pub(super) fn opt_nullable_uuid(
  obj: &Map<String, Value>,
  key: &str,
) -> Result<Option<String>, String> {
  match obj.get(key) {
    None | Some(Value::Null) => Ok(None),
    Some(value) => {
      let text = expected_string(Some(value))?;
      if !is_schema_uuid(&text) {
        return Err("Invalid UUID".to_string());
      }
      Ok(Some(text))
    }
  }
}

/// One `z.number().int()` item (weekday / custom-offset element):
/// non-number, non-integer and out-of-range take Zod's messages in
/// that order.
pub(super) fn int_item(
  value: &Value,
  minimum: Option<i64>,
  maximum: Option<i64>,
) -> Result<i64, String> {
  if value.as_number().is_none() {
    return Err(format!(
      "Invalid input: expected number, received {}",
      received(Some(value))
    ));
  }
  let Some(int) = json_int(value) else {
    return Err("Invalid input: expected int, received number".to_string());
  };
  if let Some(min) = minimum {
    if int < min {
      return Err(format!("Too small: expected number to be >={min}"));
    }
  }
  if let Some(max) = maximum {
    if int > max {
      return Err(format!("Too big: expected number to be <={max}"));
    }
  }
  Ok(int)
}

/// `weekdays`: `z.array(z.number().int().min(0).max(6)).nullable().default(null)`.
pub(super) fn weekdays_field(obj: &Map<String, Value>) -> Result<Option<Vec<i64>>, String> {
  match obj.get("weekdays") {
    None | Some(Value::Null) => Ok(None),
    Some(Value::Array(items)) => {
      let mut days = Vec::with_capacity(items.len());
      for item in items {
        days.push(int_item(item, Some(0), Some(6))?);
      }
      Ok(Some(days))
    }
    Some(value) => Err(format!(
      "Invalid input: expected array, received {}",
      received(Some(value))
    )),
  }
}

/// The nullable `date` field (`dateString.nullable().default(null)`).
pub(super) fn date_field(obj: &Map<String, Value>) -> Result<Option<String>, String> {
  match obj.get("date") {
    None | Some(Value::Null) => Ok(None),
    Some(value) => {
      let text = expected_string(Some(value))?;
      if !is_date_string(&text) {
        return Err("Expected a date in YYYY-MM-DD format".to_string());
      }
      Ok(Some(text))
    }
  }
}

pub(super) fn time_field(obj: &Map<String, Value>, key: &str) -> Result<String, String> {
  let text = required_string(obj, key)?;
  if !is_time_string(&text) {
    return Err("Expected a time in HH:mm format".to_string());
  }
  Ok(text)
}

pub(super) fn recurrence_kind_field(obj: &Map<String, Value>) -> Result<RecurrenceKind, String> {
  match obj.get("recurrenceKind").and_then(Value::as_str) {
    Some(text) => {
      RecurrenceKind::from_str_exact(text).ok_or_else(|| enum_error(&["weekly", "oneoff"]))
    }
    None => Err(enum_error(&["weekly", "oneoff"])),
  }
}

/// The nullable `color` field (`colorSchema.nullable().default(null)`):
/// any non-member — including a non-string — takes the enum message.
pub(super) fn color_field(obj: &Map<String, Value>) -> Result<Option<String>, String> {
  match obj.get("color") {
    None | Some(Value::Null) => Ok(None),
    Some(value) => match value.as_str() {
      Some(text) if SCHEDULE_COLORS.contains(&text) => Ok(Some(text.to_string())),
      _ => Err(enum_error(&SCHEDULE_COLORS)),
    },
  }
}

pub(super) fn bool_field(obj: &Map<String, Value>, key: &str) -> Result<bool, String> {
  match obj.get(key).and_then(Value::as_bool) {
    Some(flag) => Ok(flag),
    None => Err(format!(
      "Invalid input: expected boolean, received {}",
      received(obj.get(key))
    )),
  }
}

/// `customOffsets`: `z.array(z.number().int())` (unbounded ints).
pub(super) fn custom_offsets_field(obj: &Map<String, Value>) -> Result<Vec<i64>, String> {
  match obj.get("customOffsets") {
    Some(Value::Array(items)) => {
      let mut offsets = Vec::with_capacity(items.len());
      for item in items {
        offsets.push(int_item(item, None, None)?);
      }
      Ok(offsets)
    }
    other => Err(format!(
      "Invalid input: expected array, received {}",
      received(other)
    )),
  }
}

/// `periodNotificationPrefsSchema.default(DEFAULT_PERIOD_NOTIFICATIONS)`:
/// absent takes the default; a present value must be a whole object.
pub(super) fn period_notifications_field(
  obj: &Map<String, Value>,
) -> Result<PeriodNotificationPrefs, String> {
  match obj.get("notifications") {
    None => Ok(default_period_notifications()),
    Some(value) => {
      let prefs = value.as_object().ok_or_else(|| {
        format!(
          "Invalid input: expected object, received {}",
          received(Some(value))
        )
      })?;
      Ok(PeriodNotificationPrefs {
        enabled: bool_field(prefs, "enabled")?,
        start: bool_field(prefs, "start")?,
        five_min_before: bool_field(prefs, "fiveMinBefore")?,
        custom_offsets: custom_offsets_field(prefs)?,
      })
    }
  }
}

/// `reminderNotificationPrefsSchema.default(DEFAULT_REMINDER_NOTIFICATIONS)`.
pub(super) fn reminder_notifications_field(
  obj: &Map<String, Value>,
) -> Result<ReminderNotificationPrefs, String> {
  match obj.get("notifications") {
    None => Ok(default_reminder_notifications()),
    Some(value) => {
      let prefs = value.as_object().ok_or_else(|| {
        format!(
          "Invalid input: expected object, received {}",
          received(Some(value))
        )
      })?;
      Ok(ReminderNotificationPrefs {
        enabled: bool_field(prefs, "enabled")?,
        custom_offsets: custom_offsets_field(prefs)?,
      })
    }
  }
}
