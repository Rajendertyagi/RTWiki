//! Schedule HTTP routes (Phase 5 Round A) — port of
//! `src/server/routes/schedule.ts` and
//! `src/server/routes/schedule-presets.ts`, mounted at
//! `/api/schedule` and `/api/schedule/presets`.
//!
//! HTTP/extractors only: every handler reads the body through the
//! shared Round A reader under the schedule ceiling
//! (`MAX_SCHEDULE_JSON_BODY_BYTES`, 1 MiB — the reader's default),
//! validates it at the route layer with Bun's Zod first-issue
//! messages (probed against the installed Zod build: field
//! declaration order, unknown keys stripped, defaults applied, then
//! the entry schema's `superRefine` cross-field rules), then calls
//! the service. No SQL below this layer.
//!
//! OpenAPI: Bun documents only the four GET reads (`ai-safe`); every
//! write and every preset operation carries no `describeRoute`
//! metadata and stays out of `/openapi.json` and the AI manifest,
//! exactly as Bun omits them. Preset `replace` keeps Bun's
//! `?confirm=permanent` speed bump (`schedule-presets.ts:90-98`) —
//! preserved, not strengthened.

use super::models::{
  default_period_notifications, default_reminder_notifications, PeriodNotificationPrefs,
  PeriodTemplate, PresetApplyMode, PresetSource, RecurrenceKind, ReminderInput,
  ReminderNotificationPrefs, ReminderTemplate, ScheduleEntryInput, ScheduleError,
  SchedulePresetData, SCHEDULE_COLORS,
};
use super::service;
use crate::core::error::{internal_error_response, json_error, json_error_with_code, not_found_response};
use crate::core::state::AppState;
use crate::features::pages::models::is_schema_uuid;
use crate::features::pages::routes::{body_object, enum_error, expected_string, json_int, received};
use crate::http::middleware::read_json;
use axum::{
  body::Body,
  extract::{Path, Request, State},
  http::StatusCode,
  response::{IntoResponse, Response},
  routing::{get, patch, post},
  Json, Router,
};
use serde_json::{Map, Value};
use std::sync::Arc;

/// Wrong-method fallback: Bun has no 405 — an unmatched method+path
/// falls through to `app.notFound` (`app.ts:402`).
async fn method_not_found() -> Response {
  not_found_response()
}

fn validation_error(message: &str) -> Response {
  json_error(StatusCode::BAD_REQUEST, message)
}

/// Maps a schedule-slice error to its Bun HTTP shape: the service's
/// `ScheduleValidationError` answers 400 with its message
/// (`schedule.ts:54-56` and siblings); everything else is the
/// generic 500, so SQLite internals never leak.
fn schedule_error_response(err: &ScheduleError) -> Response {
  match err {
    ScheduleError::Validation(message) => validation_error(message),
    ScheduleError::Database(_) => internal_error_response(),
  }
}

// ---------------------------------------------------------------------------
// Route-layer validation (Zod first-issue messages, probed against the
// installed Zod build; field order is schema declaration order)
// ---------------------------------------------------------------------------

/// `HH:mm` (`timeString`, `schemas/schedule.ts:8`):
/// `^([01]\d|2[0-3]):[0-5]\d$`.
fn is_time_string(value: &str) -> bool {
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
fn is_date_string(value: &str) -> bool {
  let b = value.as_bytes();
  b.len() == 10
    && b[4] == b'-'
    && b[7] == b'-'
    && b.iter()
      .enumerate()
      .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// `YYYY-MM-DDTHH:mm` (`dateTimeString`, `schemas/schedule.ts:12-17`).
fn is_datetime_string(value: &str) -> bool {
  let b = value.as_bytes();
  b.len() == 16
    && b[10] == b'T'
    && is_date_string(&value[..10])
    && is_time_string(&value[11..])
}

/// Zod v4 string length counts Unicode code points (probed in
/// Phase 4): `min` takes the schema's custom message when given,
/// otherwise the standard too-small text; `max` is always standard.
fn check_string_length(
  value: &str,
  min: usize,
  max: usize,
  min_message: Option<&str>,
) -> Result<(), String> {
  let len = value.chars().count();
  if len < min {
    return Err(min_message
      .map(str::to_string)
      .unwrap_or_else(|| format!("Too small: expected string to have >={min} characters")));
  }
  if len > max {
    return Err(format!(
      "Too big: expected string to have <={max} characters"
    ));
  }
  Ok(())
}

fn required_string(obj: &Map<String, Value>, key: &str) -> Result<String, String> {
  expected_string(obj.get(key))
}

/// A required string with a length window (title/name fields).
fn length_checked_string(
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
fn opt_nullable_string(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
  match obj.get(key) {
    None | Some(Value::Null) => Ok(None),
    Some(value) => Ok(Some(expected_string(Some(value))?)),
  }
}

/// `z.string().uuid().nullable().default(null)` fields.
fn opt_nullable_uuid(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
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
fn int_item(value: &Value, minimum: Option<i64>, maximum: Option<i64>) -> Result<i64, String> {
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
fn weekdays_field(obj: &Map<String, Value>) -> Result<Option<Vec<i64>>, String> {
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
fn date_field(obj: &Map<String, Value>) -> Result<Option<String>, String> {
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

fn time_field(obj: &Map<String, Value>, key: &str) -> Result<String, String> {
  let text = required_string(obj, key)?;
  if !is_time_string(&text) {
    return Err("Expected a time in HH:mm format".to_string());
  }
  Ok(text)
}

fn recurrence_kind_field(obj: &Map<String, Value>) -> Result<RecurrenceKind, String> {
  match obj.get("recurrenceKind").and_then(Value::as_str) {
    Some(text) => RecurrenceKind::from_str_exact(text)
      .ok_or_else(|| enum_error(&["weekly", "oneoff"])),
    None => Err(enum_error(&["weekly", "oneoff"])),
  }
}

/// The nullable `color` field (`colorSchema.nullable().default(null)`):
/// any non-member — including a non-string — takes the enum message.
fn color_field(obj: &Map<String, Value>) -> Result<Option<String>, String> {
  match obj.get("color") {
    None | Some(Value::Null) => Ok(None),
    Some(value) => match value.as_str() {
      Some(text) if SCHEDULE_COLORS.contains(&text) => Ok(Some(text.to_string())),
      _ => Err(enum_error(&SCHEDULE_COLORS)),
    },
  }
}

fn bool_field(obj: &Map<String, Value>, key: &str) -> Result<bool, String> {
  match obj.get(key).and_then(Value::as_bool) {
    Some(flag) => Ok(flag),
    None => Err(format!(
      "Invalid input: expected boolean, received {}",
      received(obj.get(key))
    )),
  }
}

/// `customOffsets`: `z.array(z.number().int())` (unbounded ints).
fn custom_offsets_field(obj: &Map<String, Value>) -> Result<Vec<i64>, String> {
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
fn period_notifications_field(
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
fn reminder_notifications_field(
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

/// `scheduleEntrySchema` in declaration order, then its
/// `superRefine` cross-field rules (`schemas/schedule.ts:37-90`).
/// Field issues precede refinement issues in Zod's list, and the
/// route answers the first issue — so fields validate first here.
fn parse_schedule_entry(body: &Value) -> Result<ScheduleEntryInput, String> {
  let obj = body_object(body)?;
  let recurrence_kind = recurrence_kind_field(obj)?;
  let title = length_checked_string(obj, "title", 1, 200, Some("Title is required"))?;
  let weekdays = weekdays_field(obj)?;
  let date = date_field(obj)?;
  let start_time = time_field(obj, "startTime")?;
  let end_time = time_field(obj, "endTime")?;
  let linked_page_id = opt_nullable_uuid(obj, "linkedPageId")?;
  let category = match opt_nullable_string(obj, "category")? {
    Some(text) => {
      check_string_length(&text, 0, 80, None)?;
      Some(text)
    }
    None => None,
  };
  let color = color_field(obj)?;
  let notes = opt_nullable_string(obj, "notes")?;
  let notifications = period_notifications_field(obj)?;

  // superRefine, in source order.
  match recurrence_kind {
    RecurrenceKind::Weekly => {
      if weekdays.as_ref().is_none_or(|days| days.is_empty()) {
        return Err("Weekly periods need at least one weekday".to_string());
      }
      if date.is_some() {
        return Err("Weekly periods must not set a date".to_string());
      }
    }
    RecurrenceKind::Oneoff => {
      if date.is_none() {
        return Err("One-off periods need a date".to_string());
      }
      if weekdays.as_ref().is_some_and(|days| !days.is_empty()) {
        return Err("One-off periods must not set weekdays".to_string());
      }
    }
  }
  if start_time >= end_time {
    return Err("End time must be after start time".to_string());
  }

  Ok(ScheduleEntryInput {
    recurrence_kind,
    title,
    weekdays,
    date,
    start_time,
    end_time,
    linked_page_id,
    category,
    color,
    notes,
    notifications,
  })
}

/// `reminderSchema` (`schemas/schedule.ts:94-100`).
fn parse_reminder(body: &Value) -> Result<ReminderInput, String> {
  let obj = body_object(body)?;
  let title = length_checked_string(obj, "title", 1, 200, Some("Title is required"))?;
  let due_text = required_string(obj, "dueDatetime")?;
  if !is_datetime_string(&due_text) {
    return Err("Expected a date/time in YYYY-MM-DDTHH:mm format".to_string());
  }
  let linked_page_id = opt_nullable_uuid(obj, "linkedPageId")?;
  let message = opt_nullable_string(obj, "message")?;
  let notifications = reminder_notifications_field(obj)?;
  Ok(ReminderInput {
    title,
    due_datetime: due_text,
    linked_page_id,
    message,
    notifications,
  })
}

/// `periodTemplateSchema` (`schemas/schedule.ts:104-116`): note the
/// field order (category/color/notes before linkedPageId) and the
/// absence of any cross-field refinement — a template may be weekly
/// without weekdays, or end before it starts.
fn parse_period_template(body: &Value) -> Result<PeriodTemplate, String> {
  let obj = body_object(body)?;
  let title = length_checked_string(obj, "title", 1, 200, None)?;
  let recurrence_kind = recurrence_kind_field(obj)?;
  let weekdays = weekdays_field(obj)?;
  let date = date_field(obj)?;
  let start_time = time_field(obj, "startTime")?;
  let end_time = time_field(obj, "endTime")?;
  let category = match opt_nullable_string(obj, "category")? {
    Some(text) => {
      check_string_length(&text, 0, 80, None)?;
      Some(text)
    }
    None => None,
  };
  let color = color_field(obj)?;
  let notes = opt_nullable_string(obj, "notes")?;
  let linked_page_id = opt_nullable_uuid(obj, "linkedPageId")?;
  let notifications = Some(period_notifications_field(obj)?);
  Ok(PeriodTemplate {
    title,
    recurrence_kind,
    weekdays,
    date,
    start_time,
    end_time,
    category,
    color,
    notes,
    linked_page_id,
    notifications,
  })
}

/// `reminderTemplateSchema` (`schemas/schedule.ts:118-124`).
fn parse_reminder_template(body: &Value) -> Result<ReminderTemplate, String> {
  let obj = body_object(body)?;
  let title = length_checked_string(obj, "title", 1, 200, None)?;
  let due_text = required_string(obj, "dueDatetime")?;
  if !is_datetime_string(&due_text) {
    return Err("Expected a date/time in YYYY-MM-DDTHH:mm format".to_string());
  }
  let linked_page_id = opt_nullable_uuid(obj, "linkedPageId")?;
  let message = opt_nullable_string(obj, "message")?;
  let notifications = Some(reminder_notifications_field(obj)?);
  Ok(ReminderTemplate {
    title,
    due_datetime: due_text,
    linked_page_id,
    message,
    notifications,
  })
}

/// `schedulePresetDataSchema` (`schemas/schedule.ts:126-129`):
/// periods validate before reminders, items in array order.
fn parse_preset_data(body: &Value) -> Result<SchedulePresetData, String> {
  let obj = body_object(body)?;
  let periods = match obj.get("periods") {
    Some(Value::Array(items)) => {
      let mut periods = Vec::with_capacity(items.len());
      for item in items {
        periods.push(parse_period_template(item)?);
      }
      periods
    }
    other => {
      return Err(format!(
        "Invalid input: expected array, received {}",
        received(other)
      ))
    }
  };
  let reminders = match obj.get("reminders") {
    Some(Value::Array(items)) => {
      let mut reminders = Vec::with_capacity(items.len());
      for item in items {
        reminders.push(parse_reminder_template(item)?);
      }
      reminders
    }
    other => {
      return Err(format!(
        "Invalid input: expected array, received {}",
        received(other)
      ))
    }
  };
  Ok(SchedulePresetData { periods, reminders })
}

/// `createPresetSchema` (`schemas/schedule.ts:131-134`).
fn parse_create_preset(body: &Value) -> Result<(String, SchedulePresetData), String> {
  let obj = body_object(body)?;
  let name = length_checked_string(obj, "name", 1, 120, Some("Name is required"))?;
  let data_value = obj.get("data").cloned().unwrap_or(Value::Null);
  // A missing `data` reports `received undefined`, not null.
  let data = match obj.get("data") {
    None => {
      return Err(format!(
        "Invalid input: expected object, received {}",
        received(None)
      ))
    }
    Some(_) => parse_preset_data(&data_value)?,
  };
  Ok((name, data))
}

/// `updatePresetSchema` (`schemas/schedule.ts:136-139`): both fields
/// optional; a present `name` takes the standard min message.
fn parse_update_preset(
  body: &Value,
) -> Result<(Option<String>, Option<SchedulePresetData>), String> {
  let obj = body_object(body)?;
  let name = match obj.get("name") {
    None => None,
    Some(_) => Some(length_checked_string(obj, "name", 1, 120, None)?),
  };
  let data = match obj.get("data") {
    None => None,
    Some(value) => Some(parse_preset_data(value)?),
  };
  Ok((name, data))
}

/// `applyPresetSchema` (`schemas/schedule.ts:141-147`): the
/// discriminated-union source first, then the mode enum.
fn parse_apply_preset(body: &Value) -> Result<(PresetSource, PresetApplyMode), String> {
  let obj = body_object(body)?;
  let source_obj = match obj.get("source") {
    Some(value) => value.as_object().ok_or_else(|| {
      format!(
        "Invalid input: expected object, received {}",
        received(Some(value))
      )
    })?,
    None => {
      return Err(format!(
        "Invalid input: expected object, received {}",
        received(None)
      ))
    }
  };
  let source = match source_obj.get("type").and_then(Value::as_str) {
    Some("builtin") => PresetSource::Builtin {
      key: required_string(source_obj, "key")?,
    },
    Some("custom") => {
      let id = required_string(source_obj, "id")?;
      if !is_schema_uuid(&id) {
        return Err("Invalid UUID".to_string());
      }
      PresetSource::Custom { id }
    }
    _ => {
      return Err(
        "Invalid discriminator value. Expected 'builtin' | 'custom'".to_string(),
      )
    }
  };
  let mode = match obj.get("mode").and_then(Value::as_str) {
    Some(text) => PresetApplyMode::from_str_exact(text)
      .ok_or_else(|| enum_error(&["replace", "add"]))?,
    None => return Err(enum_error(&["replace", "add"])),
  };
  Ok((source, mode))
}

/// Percent-decoding with Hono `c.req.query` semantics, as in the
/// pages/attachments routes: `+` decodes to space, valid `%XX`
/// escapes decode, and malformed escapes (a `%` not followed by two
/// hex digits) stay literal. Hono's `tryDecodeURIComponent` falls
/// back to the raw string per undecodable `%XX` run on invalid
/// UTF-8; this byte-wise form instead lossy-decodes invalid UTF-8
/// to U+FFFD. For the `confirm` gate only the exact strings
/// `confirm`/`permanent` matter, so a malformed sequence can never
/// spuriously match under either fallback.
fn percent_decode(input: &str) -> String {
  let bytes = input.as_bytes();
  let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
  let mut i = 0;
  while i < bytes.len() {
    match bytes[i] {
      b'+' => {
        out.push(b' ');
        i += 1;
      }
      b'%' if i + 2 < bytes.len() => {
        let hex = |b: u8| -> Option<u8> {
          match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
          }
        };
        match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
          (Some(hi), Some(lo)) => {
            out.push(hi * 16 + lo);
            i += 3;
          }
          _ => {
            out.push(bytes[i]);
            i += 1;
          }
        }
      }
      b => {
        out.push(b);
        i += 1;
      }
    }
  }
  String::from_utf8_lossy(&out).into_owned()
}

/// The first `confirm` query value (`c.req.query('confirm')`): both
/// key and value are percent-decoded, so `con%66irm=permanent`
/// matches, as Hono's does.
fn query_confirm(query: Option<&str>) -> Option<String> {
  let query = query?;
  for pair in query.split('&') {
    if pair.is_empty() {
      continue;
    }
    let (key, value) = match pair.split_once('=') {
      Some((k, v)) => (k, v),
      None => (pair, ""),
    };
    if percent_decode(key) == "confirm" {
      return Some(percent_decode(value));
    }
  }
  None
}

// ---------------------------------------------------------------------------
// Handlers — schedule entries
// ---------------------------------------------------------------------------

/// `GET /api/schedule/entries` (`schedule.ts:25-40`).
#[utoipa::path(
  get,
  path = "/api/schedule/entries",
  operation_id = "getApiScheduleEntries",
  tags = ["ai-safe"],
  summary = "List schedule entries",
  responses(
    (status = 200, description = "Schedule entries"),
  )
)]
pub(crate) async fn list_entries(State(state): State<Arc<AppState>>) -> Response {
  match service::list_schedule_entries(&state.db).await {
    Ok(entries) => Json(serde_json::json!({"entries": entries})).into_response(),
    Err(err) => schedule_error_response(&err),
  }
}

/// `POST /api/schedule/entries` (`schedule.ts:42-59`).
pub(crate) async fn create_entry(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let input = match parse_schedule_entry(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::create_schedule_entry(&state.db, input).await {
    Ok(entry) => (StatusCode::CREATED, Json(serde_json::json!({"entry": entry}))).into_response(),
    Err(err) => schedule_error_response(&err),
  }
}

/// `GET /api/schedule/entries/{id}` (`schedule.ts:61-78`).
#[utoipa::path(
  get,
  path = "/api/schedule/entries/{id}",
  operation_id = "getApiScheduleEntriesById",
  tags = ["ai-safe"],
  summary = "Get a schedule entry by id",
  params(
    ("id" = String, Path),
  ),
  responses(
    (status = 200, description = "Schedule entry"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn get_entry(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::get_schedule_entry(&state.db, &id).await {
    Ok(Some(entry)) => Json(serde_json::json!({"entry": entry})).into_response(),
    Ok(None) => json_error(StatusCode::NOT_FOUND, "Entry not found"),
    Err(err) => schedule_error_response(&err),
  }
}

/// `PATCH /api/schedule/entries/{id}` (`schedule.ts:80-98`).
pub(crate) async fn update_entry(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let input = match parse_schedule_entry(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::update_schedule_entry(&state.db, &id, input).await {
    Ok(Some(entry)) => Json(serde_json::json!({"entry": entry})).into_response(),
    Ok(None) => json_error(StatusCode::NOT_FOUND, "Entry not found"),
    Err(err) => schedule_error_response(&err),
  }
}

/// `DELETE /api/schedule/entries/{id}` (`schedule.ts:100-109`).
pub(crate) async fn delete_entry(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::delete_schedule_entry(&state.db, &id).await {
    Ok(true) => Json(serde_json::json!({"ok": true})).into_response(),
    Ok(false) => json_error(StatusCode::NOT_FOUND, "Entry not found"),
    Err(err) => schedule_error_response(&err),
  }
}

// ---------------------------------------------------------------------------
// Handlers — reminders
// ---------------------------------------------------------------------------

/// `GET /api/schedule/reminders` (`schedule.ts:112-127`).
#[utoipa::path(
  get,
  path = "/api/schedule/reminders",
  operation_id = "getApiScheduleReminders",
  tags = ["ai-safe"],
  summary = "List reminders",
  responses(
    (status = 200, description = "Reminders"),
  )
)]
pub(crate) async fn list_reminders(State(state): State<Arc<AppState>>) -> Response {
  match service::list_reminders(&state.db).await {
    Ok(reminders) => Json(serde_json::json!({"reminders": reminders})).into_response(),
    Err(err) => schedule_error_response(&err),
  }
}

/// `POST /api/schedule/reminders` (`schedule.ts:129-146`).
pub(crate) async fn create_reminder(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let input = match parse_reminder(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::create_reminder(&state.db, input).await {
    Ok(reminder) => {
      (StatusCode::CREATED, Json(serde_json::json!({"reminder": reminder}))).into_response()
    }
    Err(err) => schedule_error_response(&err),
  }
}

/// `GET /api/schedule/reminders/{id}` (`schedule.ts:148-165`).
#[utoipa::path(
  get,
  path = "/api/schedule/reminders/{id}",
  operation_id = "getApiScheduleRemindersById",
  tags = ["ai-safe"],
  summary = "Get a reminder by id",
  params(
    ("id" = String, Path),
  ),
  responses(
    (status = 200, description = "Reminder"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn get_reminder(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::get_reminder(&state.db, &id).await {
    Ok(Some(reminder)) => Json(serde_json::json!({"reminder": reminder})).into_response(),
    Ok(None) => json_error(StatusCode::NOT_FOUND, "Reminder not found"),
    Err(err) => schedule_error_response(&err),
  }
}

/// `PATCH /api/schedule/reminders/{id}` (`schedule.ts:167-185`).
pub(crate) async fn update_reminder(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let input = match parse_reminder(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::update_reminder(&state.db, &id, input).await {
    Ok(Some(reminder)) => Json(serde_json::json!({"reminder": reminder})).into_response(),
    Ok(None) => json_error(StatusCode::NOT_FOUND, "Reminder not found"),
    Err(err) => schedule_error_response(&err),
  }
}

/// `DELETE /api/schedule/reminders/{id}` (`schedule.ts:187-196`).
pub(crate) async fn delete_reminder(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::delete_reminder(&state.db, &id).await {
    Ok(true) => Json(serde_json::json!({"ok": true})).into_response(),
    Ok(false) => json_error(StatusCode::NOT_FOUND, "Reminder not found"),
    Err(err) => schedule_error_response(&err),
  }
}

// ---------------------------------------------------------------------------
// Handlers — presets (all undocumented in Bun; never annotated)
// ---------------------------------------------------------------------------

/// `GET /api/schedule/presets` (`schedule-presets.ts:20-27`).
pub(crate) async fn list_presets(State(state): State<Arc<AppState>>) -> Response {
  match service::list_presets(&state.db).await {
    Ok(presets) => Json(serde_json::json!({"presets": presets})).into_response(),
    Err(err) => schedule_error_response(&err),
  }
}

/// `POST /api/schedule/presets` (`schedule-presets.ts:29-46`).
pub(crate) async fn create_preset(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let (name, data) = match parse_create_preset(&body) {
    Ok(parsed) => parsed,
    Err(message) => return validation_error(&message),
  };
  match service::create_preset(&state.db, name, data).await {
    Ok(preset) => {
      (StatusCode::CREATED, Json(serde_json::json!({"preset": preset}))).into_response()
    }
    Err(err) => schedule_error_response(&err),
  }
}

/// `PATCH /api/schedule/presets/{id}` (`schedule-presets.ts:48-66`).
pub(crate) async fn update_preset(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let (name, data) = match parse_update_preset(&body) {
    Ok(parsed) => parsed,
    Err(message) => return validation_error(&message),
  };
  match service::update_preset(&state.db, &id, name, data).await {
    Ok(Some(preset)) => Json(serde_json::json!({"preset": preset})).into_response(),
    Ok(None) => json_error(StatusCode::NOT_FOUND, "Preset not found"),
    Err(err) => schedule_error_response(&err),
  }
}

/// `DELETE /api/schedule/presets/{id}` (`schedule-presets.ts:68-77`).
pub(crate) async fn delete_preset(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::delete_preset(&state.db, &id).await {
    Ok(true) => Json(serde_json::json!({"ok": true})).into_response(),
    Ok(false) => json_error(StatusCode::NOT_FOUND, "Preset not found"),
    Err(err) => schedule_error_response(&err),
  }
}

/// `POST /api/schedule/presets/apply` (`schedule-presets.ts:80-109`):
/// `replace` requires `?confirm=permanent` before anything is
/// deleted; the apply itself is the service's single transaction.
pub(crate) async fn apply_preset(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let query = req.uri().query().map(str::to_string);
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let (source, mode) = match parse_apply_preset(&body) {
    Ok(parsed) => parsed,
    Err(message) => return validation_error(&message),
  };
  if mode == PresetApplyMode::Replace && query_confirm(query.as_deref()).as_deref() != Some("permanent") {
    return json_error_with_code(
      StatusCode::BAD_REQUEST,
      "Replacing the timetable requires confirmation",
      "confirmation_required",
    );
  }
  match service::apply_preset(&state.db, source, mode).await {
    Ok(()) => Json(serde_json::json!({"ok": true})).into_response(),
    Err(err) => schedule_error_response(&err),
  }
}

// ---------------------------------------------------------------------------
// Routers (mounted by `http/router.rs` under Bun's prefixes)
// ---------------------------------------------------------------------------

/// The presets router (`app.route('/api/schedule/presets', …)`,
/// `app.ts:280`), nested under the schedule router.
pub fn presets_router() -> Router<Arc<AppState>> {
  Router::new()
    .route(
      "/",
      get(list_presets)
        .post(create_preset)
        .fallback(method_not_found),
    )
    .route("/apply", post(apply_preset).fallback(method_not_found))
    .route(
      "/{id}",
      patch(update_preset)
        .delete(delete_preset)
        .fallback(method_not_found),
    )
}

/// The schedule router (`app.route('/api/schedule', …)`, `app.ts:279`).
pub fn schedule_router() -> Router<Arc<AppState>> {
  Router::new()
    .route(
      "/entries",
      get(list_entries)
        .post(create_entry)
        .fallback(method_not_found),
    )
    .route(
      "/entries/{id}",
      get(get_entry)
        .patch(update_entry)
        .delete(delete_entry)
        .fallback(method_not_found),
    )
    .route(
      "/reminders",
      get(list_reminders)
        .post(create_reminder)
        .fallback(method_not_found),
    )
    .route(
      "/reminders/{id}",
      get(get_reminder)
        .patch(update_reminder)
        .delete(delete_reminder)
        .fallback(method_not_found),
    )
    .nest("/presets", presets_router())
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn entry_error(body: Value) -> String {
    parse_schedule_entry(&body).expect_err("must refuse")
  }

  #[test]
  fn entry_field_order_and_defaults() {
    // Declaration order: recurrenceKind beats title beats startTime.
    assert_eq!(
      entry_error(json!({})),
      "Invalid option: expected one of \"weekly\"|\"oneoff\""
    );
    assert_eq!(
      entry_error(json!({"recurrenceKind": "weekly", "title": ""})),
      "Title is required"
    );
    // A field issue beats every superRefine issue (Zod list order).
    assert_eq!(
      entry_error(json!({
        "recurrenceKind": "weekly", "title": "t", "weekdays": null,
        "startTime": "bad", "endTime": "09:00"
      })),
      "Expected a time in HH:mm format"
    );
    // Minimal valid body takes every default.
    let parsed = parse_schedule_entry(&json!({
      "recurrenceKind": "weekly", "title": "Math", "weekdays": [1],
      "startTime": "08:00", "endTime": "09:00"
    }))
    .expect("valid");
    assert_eq!(parsed.date, None);
    assert_eq!(parsed.linked_page_id, None);
    assert_eq!(parsed.notifications, default_period_notifications());
  }

  #[test]
  fn entry_superrefine_rules_in_source_order() {
    let base = |extra: Value| {
      let mut body = json!({
        "recurrenceKind": "weekly", "title": "t", "weekdays": [1],
        "startTime": "08:00", "endTime": "09:00"
      });
      body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
      body
    };
    assert_eq!(
      entry_error(base(json!({"weekdays": null}))),
      "Weekly periods need at least one weekday"
    );
    assert_eq!(
      entry_error(base(json!({"weekdays": []}))),
      "Weekly periods need at least one weekday"
    );
    assert_eq!(
      entry_error(base(json!({"date": "2026-01-01"}))),
      "Weekly periods must not set a date"
    );
    // Weekdays is reported before date when both are wrong.
    assert_eq!(
      entry_error(base(json!({"weekdays": null, "date": "2026-01-01"}))),
      "Weekly periods need at least one weekday"
    );
    assert_eq!(
      entry_error(json!({
        "recurrenceKind": "oneoff", "title": "t",
        "startTime": "08:00", "endTime": "09:00"
      })),
      "One-off periods need a date"
    );
    assert_eq!(
      entry_error(json!({
        "recurrenceKind": "oneoff", "title": "t", "date": "2026-01-01",
        "weekdays": [1], "startTime": "08:00", "endTime": "09:00"
      })),
      "One-off periods must not set weekdays"
    );
    // An empty weekday list is allowed for one-off (and stored as-is).
    let parsed = parse_schedule_entry(&json!({
      "recurrenceKind": "oneoff", "title": "t", "date": "2026-01-01",
      "weekdays": [], "startTime": "08:00", "endTime": "09:00"
    }))
    .expect("empty weekdays pass for one-off");
    assert_eq!(parsed.weekdays, Some(Vec::new()));
    // End must be strictly after start, checked last.
    assert_eq!(
      entry_error(base(json!({"endTime": "08:00"}))),
      "End time must be after start time"
    );
    assert_eq!(
      entry_error(base(json!({"endTime": "07:59"}))),
      "End time must be after start time"
    );
  }

  #[test]
  fn entry_item_and_enum_messages() {
    let with = |extra: Value| {
      let mut body = json!({
        "recurrenceKind": "weekly", "title": "t", "weekdays": [1],
        "startTime": "08:00", "endTime": "09:00"
      });
      body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
      body
    };
    assert_eq!(
      entry_error(with(json!({"weekdays": [7]}))),
      "Too big: expected number to be <=6"
    );
    assert_eq!(
      entry_error(with(json!({"weekdays": [-1]}))),
      "Too small: expected number to be >=0"
    );
    assert_eq!(
      entry_error(with(json!({"weekdays": [1.5]}))),
      "Invalid input: expected int, received number"
    );
    assert_eq!(
      entry_error(with(json!({"weekdays": ["1"]}))),
      "Invalid input: expected number, received string"
    );
    assert_eq!(
      entry_error(with(json!({"color": "neon"}))),
      "Invalid option: expected one of \"blue\"|\"grape\"|\"violet\"|\"indigo\"|\"cyan\"|\"teal\"|\"green\"|\"lime\"|\"yellow\"|\"orange\"|\"red\"|\"pink\""
    );
    assert_eq!(
      entry_error(with(json!({"linkedPageId": "nope"}))),
      "Invalid UUID"
    );
    assert_eq!(
      entry_error(with(json!({"notifications": {"enabled": true}}))),
      "Invalid input: expected boolean, received undefined"
    );
    assert_eq!(
      entry_error(with(json!({"category": "x".repeat(81)}))),
      "Too big: expected string to have <=80 characters"
    );
  }

  #[test]
  fn reminder_and_preset_messages() {
    assert_eq!(
      parse_reminder(&json!({"title": "t", "dueDatetime": "2026-01-01 09:00"}))
        .expect_err("must refuse"),
      "Expected a date/time in YYYY-MM-DDTHH:mm format"
    );
    assert_eq!(
      parse_create_preset(&json!({"name": "", "data": {"periods": [], "reminders": []}}))
        .expect_err("must refuse"),
      "Name is required"
    );
    // Templates have no superRefine: weekly-with-date and end<start pass.
    let (name, data) = parse_create_preset(&json!({
      "name": "n",
      "data": {
        "periods": [{
          "title": "t", "recurrenceKind": "weekly", "weekdays": null,
          "date": "2026-01-01", "startTime": "09:00", "endTime": "08:00"
        }],
        "reminders": []
      }
    }))
    .expect("templates carry no cross-field rules");
    assert_eq!(name, "n");
    assert_eq!(data.periods.len(), 1);
    // Template title min takes the standard message, not the custom one.
    assert_eq!(
      parse_create_preset(&json!({
        "name": "n",
        "data": {
          "periods": [{"title": "", "recurrenceKind": "weekly", "startTime": "08:00", "endTime": "09:00"}],
          "reminders": []
        }
      }))
      .expect_err("must refuse"),
      "Too small: expected string to have >=1 characters"
    );
    // Update preset: empty patch passes; empty name takes standard msg.
    assert_eq!(parse_update_preset(&json!({})).expect("empty patch"), (None, None));
    assert_eq!(
      parse_update_preset(&json!({"name": ""})).expect_err("must refuse"),
      "Too small: expected string to have >=1 characters"
    );
  }

  #[test]
  fn apply_preset_messages() {
    assert_eq!(
      parse_apply_preset(&json!({})).expect_err("must refuse"),
      "Invalid input: expected object, received undefined"
    );
    assert_eq!(
      parse_apply_preset(&json!({"source": {"type": "weird"}, "mode": "add"}))
        .expect_err("must refuse"),
      "Invalid discriminator value. Expected 'builtin' | 'custom'"
    );
    assert_eq!(
      parse_apply_preset(&json!({"source": {"type": "builtin"}, "mode": "add"}))
        .expect_err("must refuse"),
      "Invalid input: expected string, received undefined"
    );
    assert_eq!(
      parse_apply_preset(&json!({
        "source": {"type": "custom", "id": "nope"}, "mode": "add"
      }))
      .expect_err("must refuse"),
      "Invalid UUID"
    );
    assert_eq!(
      parse_apply_preset(&json!({
        "source": {"type": "builtin", "key": "k"}, "mode": "overwrite"
      }))
      .expect_err("must refuse"),
      "Invalid option: expected one of \"replace\"|\"add\""
    );
    let (source, mode) = parse_apply_preset(&json!({
      "source": {"type": "builtin", "key": "builtin:blank"}, "mode": "replace"
    }))
    .expect("valid apply");
    assert_eq!(source, PresetSource::Builtin { key: "builtin:blank".to_string() });
    assert_eq!(mode, PresetApplyMode::Replace);
  }
}
