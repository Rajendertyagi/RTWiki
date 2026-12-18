//! Storage-contract tests for the schedule `update_*` cores: one UPDATE,
//! returning the row it wrote (the exact `updated_at` it stored) or `None`
//! when no row matched, with `created_at` and omitted patch fields kept by
//! the service's pre-read/merge.

use super::*;
use rtwiki_lib::core::error::CoreError;
use rtwiki_lib::features::schedule::{
  default_period_notifications, default_reminder_notifications, repo, service, RecurrenceKind,
  ReminderInput, ScheduleEntryInput, SchedulePresetData,
};

/// Runs one job on the fixture's DB worker (test-local mirror of the
/// schedule repo's `run`, which is crate-private).
async fn with_conn<T: Send + 'static>(
  worker: &DbWorker,
  f: impl FnOnce(&mut rusqlite::Connection) -> T + Send + 'static,
) -> T {
  worker
    .submit(move |conn| Ok::<T, CoreError>(f(conn)))
    .await
    .expect("worker job must succeed")
}

fn weekly_input() -> ScheduleEntryInput {
  ScheduleEntryInput {
    recurrence_kind: RecurrenceKind::Weekly,
    title: "Mathematics".to_string(),
    weekdays: Some(vec![1, 3, 5]),
    date: None,
    start_time: "08:00".to_string(),
    end_time: "09:00".to_string(),
    linked_page_id: None,
    category: None,
    color: None,
    notes: None,
    notifications: default_period_notifications(),
  }
}

fn reminder_input() -> ReminderInput {
  ReminderInput {
    title: "Bring lab notes".to_string(),
    due_datetime: "2026-10-01T09:00".to_string(),
    linked_page_id: None,
    message: None,
    notifications: default_reminder_notifications(),
  }
}

const MISSING_ID: &str = "00000000-0000-4000-8000-000000000000";
/// A stamp no `now_iso()` ever produces, so a returned value can only come
/// from the UPDATE's own params.
const WRITTEN_STAMP: &str = "2999-12-31T23:59:59.999Z";

#[tokio::test]
async fn entry_update_returns_the_written_row_and_none_when_missing() {
  let fx = make_fixture();
  let created = service::create_schedule_entry(&fx.worker, weekly_input())
    .await
    .expect("create entry");

  // Service update: `created_at` is sourced from the stored row, never
  // from the patch.
  let mut patch = weekly_input();
  patch.title = "Physics".to_string();
  let updated = service::update_schedule_entry(&fx.worker, &created.id, patch)
    .await
    .expect("update entry")
    .expect("entry exists");
  assert_eq!(updated.id, created.id);
  assert_eq!(updated.created_at, created.created_at);
  assert_eq!(updated.title, "Physics");

  // Repo update: one UPDATE whose returned struct carries exactly the
  // `updated_at` it wrote (no re-select).
  let mut entry = updated.clone();
  entry.title = "Chemistry".to_string();
  // The read path maps an empty string to null; the update answer must too.
  entry.notes = Some(String::new());
  entry.updated_at = WRITTEN_STAMP.to_string();
  let id = created.id.clone();
  let returned = with_conn(&fx.worker, move |conn| {
    repo::update_schedule_entry(conn, &id, &entry)
  })
  .await
  .expect("repo update")
  .expect("row exists");
  assert_eq!(returned.updated_at, WRITTEN_STAMP);
  assert_eq!(returned.created_at, created.created_at);
  assert_eq!(returned.title, "Chemistry");
  assert_eq!(returned.notes, None, "empty notes read as null, as on GET");
  let id = created.id.clone();
  let stored = with_conn(&fx.worker, move |conn| repo::get_schedule_entry(conn, &id))
    .await
    .expect("read stored")
    .expect("stored");
  assert_eq!(stored, returned, "the returned struct is the stored row");

  // No matching row: `changed == 0` answers None without a second read.
  let missing = with_conn(&fx.worker, move |conn| {
    repo::update_schedule_entry(conn, MISSING_ID, &stored)
  })
  .await
  .expect("missing update");
  assert_eq!(missing, None);
}

#[tokio::test]
async fn reminder_update_returns_the_written_row_and_none_when_missing() {
  let fx = make_fixture();
  let created = service::create_reminder(&fx.worker, reminder_input())
    .await
    .expect("create reminder");

  let mut patch = reminder_input();
  patch.title = "Bring lab notes + kit".to_string();
  patch.message = Some("Room 4".to_string());
  let updated = service::update_reminder(&fx.worker, &created.id, patch)
    .await
    .expect("update reminder")
    .expect("reminder exists");
  assert_eq!(updated.created_at, created.created_at);
  assert_eq!(updated.message.as_deref(), Some("Room 4"));

  let mut reminder = updated.clone();
  // The read path maps an empty string to null; the update answer must too.
  reminder.message = Some(String::new());
  reminder.updated_at = WRITTEN_STAMP.to_string();
  let id = created.id.clone();
  let returned = with_conn(&fx.worker, move |conn| {
    repo::update_reminder(conn, &id, &reminder)
  })
  .await
  .expect("repo update")
  .expect("row exists");
  assert_eq!(returned.updated_at, WRITTEN_STAMP);
  assert_eq!(returned.created_at, created.created_at);
  assert_eq!(
    returned.message, None,
    "empty message reads as null, as on GET"
  );
  let id = created.id.clone();
  let stored = with_conn(&fx.worker, move |conn| repo::get_reminder(conn, &id))
    .await
    .expect("read stored")
    .expect("stored");
  assert_eq!(stored, returned, "the returned struct is the stored row");

  let missing = with_conn(&fx.worker, move |conn| {
    repo::update_reminder(conn, MISSING_ID, &stored)
  })
  .await
  .expect("missing update");
  assert_eq!(missing, None);
}

#[tokio::test]
async fn preset_update_keeps_omitted_fields_and_returns_the_written_row() {
  let fx = make_fixture();
  let created = service::create_preset(
    &fx.worker,
    "Autumn term".to_string(),
    SchedulePresetData::default(),
  )
  .await
  .expect("create preset");

  // Partial patch: name only; data and created_at stay stored values.
  let patched = service::update_preset(
    &fx.worker,
    &created.id,
    Some("Winter term".to_string()),
    None,
  )
  .await
  .expect("update preset")
  .expect("preset exists");
  assert_eq!(patched.name, "Winter term");
  assert_eq!(patched.data, created.data);
  assert_eq!(patched.created_at, created.created_at);
  assert!(!patched.builtin);

  let mut preset = patched.clone();
  preset.name = "Spring term".to_string();
  preset.updated_at = Some(WRITTEN_STAMP.to_string());
  let id = created.id.clone();
  let returned = with_conn(&fx.worker, move |conn| {
    repo::update_custom_preset(conn, &id, &preset)
  })
  .await
  .expect("repo update")
  .expect("row exists");
  assert_eq!(returned.updated_at.as_deref(), Some(WRITTEN_STAMP));
  assert_eq!(returned.created_at, created.created_at);
  assert_eq!(returned.name, "Spring term");
  let id = created.id.clone();
  let stored = with_conn(&fx.worker, move |conn| repo::get_custom_preset(conn, &id))
    .await
    .expect("read stored")
    .expect("stored");
  assert_eq!(stored, returned, "the returned struct is the stored row");

  let missing = with_conn(&fx.worker, move |conn| {
    repo::update_custom_preset(conn, MISSING_ID, &stored)
  })
  .await
  .expect("missing update");
  assert_eq!(missing, None);
}

// ---------------------------------------------------------------------------
// HTTP regression: empty optional text is stored as-is but answered as null,
// exactly as a following GET reads it (the audit finding).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn entry_patch_with_empty_text_answers_null_like_a_get() {
  let fx = make_fixture();
  let entry = create_entry_ok(&fx.router, weekly_entry()).await;
  let id = entry["id"].as_str().expect("id").to_string();

  let mut patch = weekly_entry();
  patch["notes"] = json!("");
  patch["category"] = json!("");
  let res = patch_json(&fx.router, &format!("/api/schedule/entries/{id}"), &patch).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let patched = json_body(&res)["entry"].clone();
  assert_eq!(patched["notes"], Value::Null, "empty notes read as null");
  assert_eq!(
    patched["category"],
    Value::Null,
    "empty category reads as null"
  );

  let res = get(&fx.router, &format!("/api/schedule/entries/{id}")).await;
  assert_eq!(
    json_body(&res)["entry"],
    patched,
    "the PATCH answer equals the following GET"
  );
}

#[tokio::test]
async fn reminder_patch_with_empty_message_answers_null_like_a_get() {
  let fx = make_fixture();
  let reminder = create_reminder_ok(
    &fx.router,
    json!({"title": "R", "dueDatetime": "2026-10-01T09:00"}),
  )
  .await;
  let id = reminder["id"].as_str().expect("id").to_string();

  let res = patch_json(
    &fx.router,
    &format!("/api/schedule/reminders/{id}"),
    &json!({"title": "R", "dueDatetime": "2026-10-01T09:00", "message": ""}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let patched = json_body(&res)["reminder"].clone();
  assert_eq!(
    patched["message"],
    Value::Null,
    "empty message reads as null"
  );

  let res = get(&fx.router, &format!("/api/schedule/reminders/{id}")).await;
  assert_eq!(
    json_body(&res)["reminder"],
    patched,
    "the PATCH answer equals the following GET"
  );
}
