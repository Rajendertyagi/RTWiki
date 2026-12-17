//! Request-body parsing for the schedule routes: Bun's Zod schemas
//! reproduced field by field (first issue wins).

use super::super::models::{
  PeriodTemplate, PresetApplyMode, PresetSource, RecurrenceKind, ReminderInput, ReminderTemplate,
  ScheduleEntryInput, SchedulePresetData,
};
use super::validation::{
  check_string_length, color_field, date_field, is_datetime_string, length_checked_string,
  opt_nullable_string, opt_nullable_uuid, period_notifications_field, recurrence_kind_field,
  reminder_notifications_field, required_string, time_field, weekdays_field,
};
use crate::features::pages::models::is_schema_uuid;
use crate::features::pages::routes::{body_object, enum_error, received};
use serde_json::Value;

/// `scheduleEntrySchema` in declaration order, then its
/// `superRefine` cross-field rules (`schemas/schedule.ts:37-90`).
/// Field issues precede refinement issues in Zod's list, and the
/// route answers the first issue — so fields validate first here.
pub(super) fn parse_schedule_entry(body: &Value) -> Result<ScheduleEntryInput, String> {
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
pub(super) fn parse_reminder(body: &Value) -> Result<ReminderInput, String> {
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
pub(super) fn parse_period_template(body: &Value) -> Result<PeriodTemplate, String> {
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
pub(super) fn parse_reminder_template(body: &Value) -> Result<ReminderTemplate, String> {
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
pub(super) fn parse_preset_data(body: &Value) -> Result<SchedulePresetData, String> {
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
pub(super) fn parse_create_preset(body: &Value) -> Result<(String, SchedulePresetData), String> {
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
pub(super) fn parse_update_preset(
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
pub(super) fn parse_apply_preset(body: &Value) -> Result<(PresetSource, PresetApplyMode), String> {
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
