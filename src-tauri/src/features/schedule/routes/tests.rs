use super::parse::{
  parse_apply_preset, parse_create_preset, parse_reminder, parse_schedule_entry,
  parse_update_preset,
};
use crate::features::schedule::models::{
  default_period_notifications, PresetApplyMode, PresetSource,
};
use serde_json::{json, Value};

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
    body
      .as_object_mut()
      .unwrap()
      .extend(extra.as_object().unwrap().clone());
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
    body
      .as_object_mut()
      .unwrap()
      .extend(extra.as_object().unwrap().clone());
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
  assert_eq!(
    parse_update_preset(&json!({})).expect("empty patch"),
    (None, None)
  );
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
  assert_eq!(
    source,
    PresetSource::Builtin {
      key: "builtin:blank".to_string()
    }
  );
  assert_eq!(mode, PresetApplyMode::Replace);
}
