//! Phase 5 Round A schedule-route tests: oneshot against
//! `build_router` with a temp DB (full migration chain via the real
//! `DbWorker`). Mirrors the Bun schedule behaviour in
//! `src/server/routes/{schedule,schedule-presets}.ts` and
//! `tests/{request-limits,destructive-confirmation}.test.ts` at the
//! route layer: entries/reminders CRUD, Zod first-issue validation
//! (probed messages, field order, superRefine rules), presets CRUD,
//! apply add/replace (incl. the `?confirm=permanent` gate and the
//! unqualified replace deletes), and the 1 MiB body ceiling at its
//! exact boundary. OpenAPI/manifest parity compares against the
//! committed Phase 0 capture slices. No listener is bound.

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides, MAX_SCHEDULE_JSON_BODY_BYTES};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::http::build_router;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const TIMEOUT: Duration = Duration::from_secs(15);
const ORIGIN: &str = "http://127.0.0.1:8080";
const HOST: &str = "127.0.0.1:8080";
const DEFAULT_PERIOD_NOTIFICATIONS: &str = r#"{"enabled":true,"start":true,"fiveMinBefore":true,"customOffsets":[]}"#;

struct Fixture {
  _temp: common::TempDir,
  worker: Arc<DbWorker>,
  _state: Arc<AppState>,
  router: axum::Router,
}

fn make_fixture() -> Fixture {
  let temp = common::TempDir::new();
  let web_dir = temp.join("web");
  std::fs::create_dir_all(&web_dir).expect("web dir");
  std::fs::write(
    web_dir.join("index.html"),
    "<!DOCTYPE html><html><head><title>RTWiki</title></head><body></body></html>",
  )
  .expect("index");
  let db_path = temp.join("data").join("rtwiki.sqlite");
  let attachments_dir = temp.join("data").join("attachments");
  let worker = Arc::new(
    DbWorker::start_blocking(db_path, attachments_dir, common::test_logger())
      .expect("db worker starts"),
  );
  let config = create_config(
    &temp.join("base"),
    CreateConfigOverrides {
      host: Some("127.0.0.1".to_string()),
      port: Some(8080),
    },
  );
  let state = Arc::new(AppState::new(
    config,
    web_dir,
    worker.clone(),
    common::test_logger(),
  ));
  let router = build_router(state.clone());
  Fixture {
    _temp: temp,
    worker,
    _state: state,
    router,
  }
}

struct Response {
  status: StatusCode,
  body: String,
}

async fn send(
  router: &axum::Router,
  method: Method,
  uri: &str,
  content_type: Option<&str>,
  body: &str,
) -> Response {
  let mut builder = Request::builder().method(method).uri(uri);
  builder = builder.header("host", HOST);
  if let Some(ct) = content_type {
    builder = builder.header(header::CONTENT_TYPE, ct);
  }
  let request = builder
    .body(Body::from(body.to_string()))
    .expect("build request");
  let response = timeout(TIMEOUT, router.clone().oneshot(request))
    .await
    .expect("oneshot must not time out")
    .expect("oneshot must succeed");
  let status = response.status();
  let bytes = timeout(TIMEOUT, axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024))
    .await
    .expect("collect must not time out")
    .expect("collect body");
  Response {
    status,
    body: String::from_utf8_lossy(&bytes).into_owned(),
  }
}

fn url(path: &str) -> String {
  format!("{ORIGIN}{path}")
}

async fn get(router: &axum::Router, path: &str) -> Response {
  send(router, Method::GET, &url(path), None, "").await
}

async fn post_json(router: &axum::Router, path: &str, body: &Value) -> Response {
  send(router, Method::POST, &url(path), Some("application/json"), &body.to_string()).await
}

async fn patch_json(router: &axum::Router, path: &str, body: &Value) -> Response {
  send(router, Method::PATCH, &url(path), Some("application/json"), &body.to_string()).await
}

async fn delete(router: &axum::Router, path: &str) -> Response {
  send(router, Method::DELETE, &url(path), None, "").await
}

fn json_body(response: &Response) -> Value {
  serde_json::from_str(&response.body)
    .unwrap_or_else(|err| panic!("body must be JSON: {err}; body: {}", response.body))
}

fn weekly_entry() -> Value {
  json!({
    "recurrenceKind": "weekly",
    "title": "Mathematics",
    "weekdays": [1, 3, 5],
    "startTime": "08:00",
    "endTime": "09:00",
  })
}

async fn create_entry_ok(router: &axum::Router, body: Value) -> Value {
  let res = post_json(router, "/api/schedule/entries", &body).await;
  assert_eq!(res.status, StatusCode::CREATED, "create entry: {}", res.body);
  json_body(&res)["entry"].clone()
}

async fn create_reminder_ok(router: &axum::Router, body: Value) -> Value {
  let res = post_json(router, "/api/schedule/reminders", &body).await;
  assert_eq!(res.status, StatusCode::CREATED, "create reminder: {}", res.body);
  json_body(&res)["reminder"].clone()
}

async fn entry_count(router: &axum::Router) -> usize {
  let res = get(router, "/api/schedule/entries").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  json_body(&res)["entries"].as_array().expect("entries").len()
}

async fn reminder_count(router: &axum::Router) -> usize {
  let res = get(router, "/api/schedule/reminders").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  json_body(&res)["reminders"].as_array().expect("reminders").len()
}

// ---------------------------------------------------------------------------
// Entries CRUD
// ---------------------------------------------------------------------------

#[tokio::test]
async fn entries_crud_round_trip_with_defaults() {
  let fx = make_fixture();
  let res = get(&fx.router, "/api/schedule/entries").await;
  assert_eq!(json_body(&res), json!({"entries": []}));

  let entry = create_entry_ok(&fx.router, weekly_entry()).await;
  assert_eq!(entry["title"], json!("Mathematics"));
  assert_eq!(entry["recurrenceKind"], json!("weekly"));
  assert_eq!(entry["weekdays"], json!([1, 3, 5]));
  assert_eq!(entry["date"], Value::Null);
  assert_eq!(entry["linkedPageId"], Value::Null);
  assert_eq!(entry["category"], Value::Null);
  assert_eq!(entry["color"], Value::Null);
  assert_eq!(entry["notes"], Value::Null);
  assert_eq!(
    entry["notifications"],
    serde_json::from_str::<Value>(DEFAULT_PERIOD_NOTIFICATIONS).expect("default parses")
  );
  assert_eq!(entry["enabled"], json!(true));
  assert_eq!(entry["createdAt"], entry["updatedAt"]);
  let id = entry["id"].as_str().expect("id").to_string();
  assert_eq!(id.len(), 36, "uuid id: {id}");

  // Get by id round-trips; list carries the same DTO.
  let res = get(&fx.router, &format!("/api/schedule/entries/{id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res)["entry"], entry);
  let res = get(&fx.router, "/api/schedule/entries").await;
  assert_eq!(json_body(&res)["entries"], json!([entry]));

  // Full-replace update: createdAt preserved, fields replaced.
  let mut replacement = weekly_entry();
  replacement["title"] = json!("Physics");
  replacement["color"] = json!("teal");
  replacement["category"] = json!("Subject");
  let res = patch_json(&fx.router, &format!("/api/schedule/entries/{id}"), &replacement).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let updated = json_body(&res)["entry"].clone();
  assert_eq!(updated["title"], json!("Physics"));
  assert_eq!(updated["color"], json!("teal"));
  assert_eq!(updated["createdAt"], entry["createdAt"]);
  assert_eq!(updated["id"], entry["id"]);

  // Delete, then every read 404s with Bun's body.
  let res = delete(&fx.router, &format!("/api/schedule/entries/{id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res), json!({"ok": true}));
  let res = get(&fx.router, &format!("/api/schedule/entries/{id}")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Entry not found"}));
  let res = delete(&fx.router, &format!("/api/schedule/entries/{id}")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Entry not found"}));
  let res = patch_json(
    &fx.router,
    "/api/schedule/entries/00000000-0000-4000-8000-000000000000",
    &weekly_entry(),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Entry not found"}));
}

#[tokio::test]
async fn entry_validation_messages() {
  let fx = make_fixture();
  let with = |extra: Value| {
    let mut body = weekly_entry();
    body
      .as_object_mut()
      .unwrap()
      .extend(extra.as_object().unwrap().clone());
    body
  };
  let cases: Vec<(Value, &str)> = vec![
    (json!({}), "Invalid option: expected one of \"weekly\"|\"oneoff\""),
    (with(json!({"recurrenceKind": "daily"})), "Invalid option: expected one of \"weekly\"|\"oneoff\""),
    (with(json!({"title": ""})), "Title is required"),
    (
      with(json!({"title": "x".repeat(201)})),
      "Too big: expected string to have <=200 characters",
    ),
    (with(json!({"title": 5})), "Invalid input: expected string, received number"),
    (with(json!({"weekdays": null})), "Weekly periods need at least one weekday"),
    (with(json!({"weekdays": []})), "Weekly periods need at least one weekday"),
    (with(json!({"date": "2026-01-01"})), "Weekly periods must not set a date"),
    (
      json!({"recurrenceKind": "oneoff", "title": "t", "startTime": "08:00", "endTime": "09:00"}),
      "One-off periods need a date",
    ),
    (
      json!({
        "recurrenceKind": "oneoff", "title": "t", "date": "2026-01-01",
        "weekdays": [1], "startTime": "08:00", "endTime": "09:00"
      }),
      "One-off periods must not set weekdays",
    ),
    (with(json!({"endTime": "08:00"})), "End time must be after start time"),
    (with(json!({"endTime": "07:00"})), "End time must be after start time"),
    (with(json!({"startTime": "8:00"})), "Expected a time in HH:mm format"),
    (with(json!({"startTime": "24:00"})), "Expected a time in HH:mm format"),
    (
      json!({
        "recurrenceKind": "oneoff", "title": "t", "date": "2026-1-1",
        "startTime": "08:00", "endTime": "09:00"
      }),
      "Expected a date in YYYY-MM-DD format",
    ),
    (with(json!({"weekdays": [7]})), "Too big: expected number to be <=6"),
    (with(json!({"weekdays": [-1]})), "Too small: expected number to be >=0"),
    (with(json!({"weekdays": [1.5]})), "Invalid input: expected int, received number"),
    (with(json!({"weekdays": ["1"]})), "Invalid input: expected number, received string"),
    (with(json!({"weekdays": 5})), "Invalid input: expected array, received number"),
    (
      with(json!({"color": "neon"})),
      "Invalid option: expected one of \"blue\"|\"grape\"|\"violet\"|\"indigo\"|\"cyan\"|\"teal\"|\"green\"|\"lime\"|\"yellow\"|\"orange\"|\"red\"|\"pink\"",
    ),
    (with(json!({"linkedPageId": "nope"})), "Invalid UUID"),
    (with(json!({"linkedPageId": 5})), "Invalid input: expected string, received number"),
    (
      with(json!({"category": "x".repeat(81)})),
      "Too big: expected string to have <=80 characters",
    ),
    (with(json!({"notes": 5})), "Invalid input: expected string, received number"),
    (
      with(json!({"notifications": {"enabled": true}})),
      "Invalid input: expected boolean, received undefined",
    ),
    (
      with(json!({"notifications": {"enabled": true, "start": true, "fiveMinBefore": true, "customOffsets": [1.5]}})),
      "Invalid input: expected int, received number",
    ),
    (
      with(json!({"notifications": 5})),
      "Invalid input: expected object, received number",
    ),
    // Field issues precede superRefine issues (Zod list order).
    (
      json!({
        "recurrenceKind": "weekly", "title": "", "weekdays": null,
        "startTime": "08:00", "endTime": "09:00"
      }),
      "Title is required",
    ),
  ];
  for (body, message) in cases {
    let res = post_json(&fx.router, "/api/schedule/entries", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}: {}", res.body);
    assert_eq!(json_body(&res), json!({"error": message}), "{body}");
  }
  assert_eq!(entry_count(&fx.router).await, 0, "refusals store nothing");

  // Non-object bodies.
  for (raw, message) in [
    ("null", "Invalid input: expected object, received null"),
    ("[]", "Invalid input: expected object, received array"),
    ("\"hi\"", "Invalid input: expected object, received string"),
  ] {
    let res = send(
      &fx.router,
      Method::POST,
      &url("/api/schedule/entries"),
      Some("application/json"),
      raw,
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{raw}");
    assert_eq!(json_body(&res), json!({"error": message}), "{raw}");
  }

  // Unknown keys are stripped; a one-off with an empty weekday list
  // is valid and stores the empty list verbatim.
  let entry = create_entry_ok(
    &fx.router,
    json!({
      "recurrenceKind": "oneoff", "title": "Dentist", "date": "2026-02-03",
      "weekdays": [], "startTime": "10:00", "endTime": "10:30", "bogus": 1
    }),
  )
  .await;
  assert_eq!(entry["weekdays"], json!([]));
  assert_eq!(entry["date"], json!("2026-02-03"));
}

// ---------------------------------------------------------------------------
// Reminders CRUD
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reminders_crud_and_validation() {
  let fx = make_fixture();
  let reminder = create_reminder_ok(
    &fx.router,
    json!({"title": "Bring lab notes", "dueDatetime": "2026-10-01T09:00"}),
  )
  .await;
  assert_eq!(reminder["linkedPageId"], Value::Null);
  assert_eq!(reminder["message"], Value::Null);
  assert_eq!(
    reminder["notifications"],
    json!({"enabled": true, "customOffsets": []})
  );
  assert_eq!(reminder["enabled"], json!(true));
  let id = reminder["id"].as_str().expect("id").to_string();

  let res = get(&fx.router, &format!("/api/schedule/reminders/{id}")).await;
  assert_eq!(json_body(&res)["reminder"], reminder);
  let res = get(&fx.router, "/api/schedule/reminders").await;
  assert_eq!(json_body(&res)["reminders"], json!([reminder]));

  let res = patch_json(
    &fx.router,
    &format!("/api/schedule/reminders/{id}"),
    &json!({
      "title": "Bring lab notes + kit", "dueDatetime": "2026-10-01T09:30",
      "message": "Room 4", "notifications": {"enabled": false, "customOffsets": [-15]}
    }),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let updated = json_body(&res)["reminder"].clone();
  assert_eq!(updated["title"], json!("Bring lab notes + kit"));
  assert_eq!(updated["message"], json!("Room 4"));
  assert_eq!(updated["notifications"], json!({"enabled": false, "customOffsets": [-15]}));
  assert_eq!(updated["createdAt"], reminder["createdAt"]);

  let cases: Vec<(Value, &str)> = vec![
    (json!({}), "Invalid input: expected string, received undefined"),
    (
      json!({"title": "", "dueDatetime": "2026-10-01T09:00"}),
      "Title is required",
    ),
    (
      json!({"title": "t", "dueDatetime": "2026-10-01 09:00"}),
      "Expected a date/time in YYYY-MM-DDTHH:mm format",
    ),
    (
      json!({"title": "t", "dueDatetime": "2026-10-01T24:00"}),
      "Expected a date/time in YYYY-MM-DDTHH:mm format",
    ),
    (
      json!({"title": "t", "dueDatetime": "2026-10-01T09:00", "linkedPageId": "x"}),
      "Invalid UUID",
    ),
    (
      json!({"title": "t", "dueDatetime": "2026-10-01T09:00", "message": 5}),
      "Invalid input: expected string, received number",
    ),
    (
      json!({
        "title": "t", "dueDatetime": "2026-10-01T09:00",
        "notifications": {"enabled": true}
      }),
      "Invalid input: expected array, received undefined",
    ),
  ];
  for (body, message) in cases {
    let res = post_json(&fx.router, "/api/schedule/reminders", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(json_body(&res), json!({"error": message}), "{body}");
  }

  let res = delete(&fx.router, &format!("/api/schedule/reminders/{id}")).await;
  assert_eq!(json_body(&res), json!({"ok": true}));
  let res = get(&fx.router, &format!("/api/schedule/reminders/{id}")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Reminder not found"}));
  let res = delete(&fx.router, &format!("/api/schedule/reminders/{id}")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Reminder not found"}));
}

// ---------------------------------------------------------------------------
// Presets CRUD
// ---------------------------------------------------------------------------

fn custom_preset_body() -> Value {
  json!({
    "name": "Autumn term",
    "data": {
      "periods": [{
        "title": "History", "recurrenceKind": "weekly", "weekdays": [2, 4],
        "startTime": "11:00", "endTime": "12:00", "color": "cyan"
      }],
      "reminders": [{
        "title": "Trip", "dueDatetime": "2026-11-05T08:30", "message": "Bus at 8"
      }]
    }
  })
}

#[tokio::test]
async fn presets_list_create_update_delete() {
  let fx = make_fixture();
  // Built-ins first, in Bun's order, with null timestamps.
  let res = get(&fx.router, "/api/schedule/presets").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let presets = json_body(&res)["presets"].as_array().expect("presets").clone();
  assert_eq!(presets.len(), 3);
  assert_eq!(presets[0]["id"], json!("builtin:blank"));
  assert_eq!(presets[0]["name"], json!("Blank timetable"));
  assert_eq!(presets[0]["builtin"], json!(true));
  assert_eq!(presets[0]["createdAt"], Value::Null);
  assert_eq!(presets[0]["updatedAt"], Value::Null);
  assert_eq!(presets[0]["data"], json!({"periods": [], "reminders": []}));
  assert_eq!(presets[1]["id"], json!("builtin:school"));
  assert_eq!(presets[1]["data"]["periods"].as_array().unwrap().len(), 4);
  assert_eq!(presets[1]["data"]["periods"][0]["title"], json!("Mathematics"));
  assert_eq!(
    presets[1]["data"]["periods"][0]["notifications"],
    serde_json::from_str::<Value>(DEFAULT_PERIOD_NOTIFICATIONS).expect("default parses")
  );
  assert_eq!(presets[2]["id"], json!("builtin:exam"));
  assert_eq!(presets[2]["data"]["periods"].as_array().unwrap().len(), 3);

  // Create a custom preset; template defaults are applied.
  let res = post_json(&fx.router, "/api/schedule/presets", &custom_preset_body()).await;
  assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
  let preset = json_body(&res)["preset"].clone();
  assert_eq!(preset["name"], json!("Autumn term"));
  assert_eq!(preset["builtin"], json!(false));
  assert!(preset["createdAt"].is_string());
  assert_eq!(preset["data"]["periods"][0]["date"], Value::Null);
  assert_eq!(
    preset["data"]["periods"][0]["notifications"],
    serde_json::from_str::<Value>(DEFAULT_PERIOD_NOTIFICATIONS).expect("default parses")
  );
  let preset_id = preset["id"].as_str().expect("preset id").to_string();

  // It lists after the built-ins.
  let res = get(&fx.router, "/api/schedule/presets").await;
  let presets = json_body(&res)["presets"].as_array().expect("presets").clone();
  assert_eq!(presets.len(), 4);
  assert_eq!(presets[3]["id"], json!(preset_id));

  // Partial patch: name only keeps data; empty patch is a no-op 200.
  let res = patch_json(
    &fx.router,
    &format!("/api/schedule/presets/{preset_id}"),
    &json!({"name": "Autumn term (revised)"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let patched = json_body(&res)["preset"].clone();
  assert_eq!(patched["name"], json!("Autumn term (revised)"));
  assert_eq!(patched["data"], preset["data"]);
  let res = patch_json(&fx.router, &format!("/api/schedule/presets/{preset_id}"), &json!({})).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res)["preset"]["name"], json!("Autumn term (revised)"));

  // Validation.
  for (body, message) in [
    (json!({"name": "", "data": {"periods": [], "reminders": []}}), "Name is required"),
    (
      json!({"name": "x".repeat(121), "data": {"periods": [], "reminders": []}}),
      "Too big: expected string to have <=120 characters",
    ),
    (json!({"name": "n"}), "Invalid input: expected object, received undefined"),
    (
      json!({"name": "n", "data": {"periods": 5}}),
      "Invalid input: expected array, received number",
    ),
    (
      json!({
        "name": "n",
        "data": {
          "periods": [{"title": "", "recurrenceKind": "weekly", "startTime": "08:00", "endTime": "09:00"}],
          "reminders": []
        }
      }),
      "Too small: expected string to have >=1 characters",
    ),
  ] {
    let res = post_json(&fx.router, "/api/schedule/presets", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(json_body(&res), json!({"error": message}), "{body}");
  }
  // Update with an empty name takes the standard message.
  let res = patch_json(
    &fx.router,
    &format!("/api/schedule/presets/{preset_id}"),
    &json!({"name": ""}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Too small: expected string to have >=1 characters"})
  );

  // Unknown ids 404; built-ins cannot be deleted (no custom row).
  let res = patch_json(
    &fx.router,
    "/api/schedule/presets/00000000-0000-4000-8000-000000000000",
    &json!({"name": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Preset not found"}));
  let res = delete(&fx.router, "/api/schedule/presets/builtin:blank").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Preset not found"}));

  // Delete the custom preset; the list returns to built-ins only.
  let res = delete(&fx.router, &format!("/api/schedule/presets/{preset_id}")).await;
  assert_eq!(json_body(&res), json!({"ok": true}));
  let res = get(&fx.router, "/api/schedule/presets").await;
  assert_eq!(json_body(&res)["presets"].as_array().unwrap().len(), 3);
  // There is no GET-by-id preset route in Bun.
  let res = get(&fx.router, &format!("/api/schedule/presets/{preset_id}")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
}

// ---------------------------------------------------------------------------
// Preset apply: add, replace (+confirm gate), resolution failures
// ---------------------------------------------------------------------------

#[tokio::test]
async fn preset_apply_add_and_replace() {
  let fx = make_fixture();
  create_entry_ok(&fx.router, weekly_entry()).await;
  create_reminder_ok(
    &fx.router,
    json!({"title": "Existing", "dueDatetime": "2026-10-01T09:00"}),
  )
  .await;
  assert_eq!(entry_count(&fx.router).await, 1);
  assert_eq!(reminder_count(&fx.router).await, 1);

  // Add mode: the school preset's four periods land alongside.
  let res = post_json(
    &fx.router,
    "/api/schedule/presets/apply",
    &json!({"source": {"type": "builtin", "key": "builtin:school"}, "mode": "add"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"ok": true}));
  assert_eq!(entry_count(&fx.router).await, 5);
  assert_eq!(reminder_count(&fx.router).await, 1);
  let res = get(&fx.router, "/api/schedule/entries").await;
  let entries_body = json_body(&res);
  let titles: Vec<&str> = entries_body["entries"]
    .as_array()
    .unwrap()
    .iter()
    .map(|e| e["title"].as_str().unwrap())
    .collect();
  assert!(titles.contains(&"Mathematics"), "{titles:?}");
  assert!(titles.contains(&"English"), "{titles:?}");
  assert!(titles.contains(&"Science"), "{titles:?}");
  assert!(titles.contains(&"Revision"), "{titles:?}");

  // Replace without confirmation refuses and changes nothing.
  let res = post_json(
    &fx.router,
    "/api/schedule/presets/apply",
    &json!({"source": {"type": "builtin", "key": "builtin:blank"}, "mode": "replace"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({
      "error": "Replacing the timetable requires confirmation",
      "code": "confirmation_required"
    })
  );
  assert_eq!(entry_count(&fx.router).await, 5);
  assert_eq!(reminder_count(&fx.router).await, 1);

  // Replace with confirmation: the unqualified deletes empty both
  // tables, then the (blank) preset inserts nothing.
  let res = post_json(
    &fx.router,
    "/api/schedule/presets/apply?confirm=permanent",
    &json!({"source": {"type": "builtin", "key": "builtin:blank"}, "mode": "replace"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(entry_count(&fx.router).await, 0);
  assert_eq!(reminder_count(&fx.router).await, 0);

  // A custom preset applies its periods and reminders.
  let res = post_json(&fx.router, "/api/schedule/presets", &custom_preset_body()).await;
  assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
  let preset_id = json_body(&res)["preset"]["id"].as_str().expect("id").to_string();
  let res = post_json(
    &fx.router,
    "/api/schedule/presets/apply",
    &json!({"source": {"type": "custom", "id": preset_id}, "mode": "add"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(entry_count(&fx.router).await, 1);
  assert_eq!(reminder_count(&fx.router).await, 1);
  let res = get(&fx.router, "/api/schedule/reminders").await;
  let reminders = json_body(&res)["reminders"].as_array().unwrap().clone();
  assert_eq!(reminders[0]["title"], json!("Trip"));
  assert_eq!(reminders[0]["message"], json!("Bus at 8"));
}

#[tokio::test]
async fn preset_apply_replace_percent_decoded_confirm() {
  // Hono `c.req.query('confirm')` percent-decodes the key (and the
  // value), so `con%66irm=permanent` must pass the replace gate
  // exactly as the plain form does; a wrong value still refuses.
  let fx = make_fixture();
  create_entry_ok(&fx.router, weekly_entry()).await;
  assert_eq!(entry_count(&fx.router).await, 1);
  let blank_replace = json!({"source": {"type": "builtin", "key": "builtin:blank"}, "mode": "replace"});

  // Wrong value: refused, nothing changes.
  let res = post_json(
    &fx.router,
    "/api/schedule/presets/apply?confirm=wrong",
    &blank_replace,
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({
      "error": "Replacing the timetable requires confirmation",
      "code": "confirmation_required"
    })
  );
  assert_eq!(entry_count(&fx.router).await, 1);

  // Percent-decoded key: accepted (blank preset empties the tables).
  let res = post_json(
    &fx.router,
    "/api/schedule/presets/apply?con%66irm=permanent",
    &blank_replace,
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(entry_count(&fx.router).await, 0);

  // Plain form still works.
  create_entry_ok(&fx.router, weekly_entry()).await;
  assert_eq!(entry_count(&fx.router).await, 1);
  let res = post_json(
    &fx.router,
    "/api/schedule/presets/apply?confirm=permanent",
    &blank_replace,
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(entry_count(&fx.router).await, 0);
}

#[tokio::test]
async fn preset_apply_validation_and_resolution() {
  let fx = make_fixture();
  for (body, message) in [
    (json!({}), "Invalid input: expected object, received undefined"),
    (
      json!({"source": {"type": "weird", "key": "x"}, "mode": "add"}),
      "Invalid discriminator value. Expected 'builtin' | 'custom'",
    ),
    (
      json!({"source": {"key": "x"}, "mode": "add"}),
      "Invalid discriminator value. Expected 'builtin' | 'custom'",
    ),
    (
      json!({"source": {"type": "builtin"}, "mode": "add"}),
      "Invalid input: expected string, received undefined",
    ),
    (
      json!({"source": {"type": "custom", "id": "nope"}, "mode": "add"}),
      "Invalid UUID",
    ),
    (
      json!({"source": {"type": "builtin", "key": "k"}, "mode": "overwrite"}),
      "Invalid option: expected one of \"replace\"|\"add\"",
    ),
    (
      json!({"source": 5, "mode": "add"}),
      "Invalid input: expected object, received number",
    ),
  ] {
    let res = post_json(&fx.router, "/api/schedule/presets/apply", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(json_body(&res), json!({"error": message}), "{body}");
  }

  // Resolution failures are service validation errors (400).
  let res = post_json(
    &fx.router,
    "/api/schedule/presets/apply",
    &json!({"source": {"type": "builtin", "key": "builtin:nope"}, "mode": "add"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Unknown built-in preset: builtin:nope"}));

  let missing = "00000000-0000-4000-8000-000000000000";
  let res = post_json(
    &fx.router,
    "/api/schedule/presets/apply",
    &json!({"source": {"type": "custom", "id": missing}, "mode": "add"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": format!("Preset not found: {missing}")}));
  assert_eq!(entry_count(&fx.router).await, 0, "a refused apply stores nothing");
}

// ---------------------------------------------------------------------------
// Body ceiling at the exact 1 MiB boundary
// ---------------------------------------------------------------------------

#[tokio::test]
async fn schedule_body_ceiling_at_exact_boundary() {
  let fx = make_fixture();
  // A valid entry whose JSON body is exactly MAX_SCHEDULE_JSON_BODY_BYTES.
  let skeleton = |notes: &str| {
    format!(
      "{{\"recurrenceKind\":\"weekly\",\"title\":\"Mathematics\",\"weekdays\":[1],\
       \"startTime\":\"08:00\",\"endTime\":\"09:00\",\"notes\":\"{notes}\"}}"
    )
  };
  let pad = MAX_SCHEDULE_JSON_BODY_BYTES - skeleton("").len();
  let exact = skeleton(&"n".repeat(pad));
  assert_eq!(exact.len(), MAX_SCHEDULE_JSON_BODY_BYTES);
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/schedule/entries"),
    Some("application/json"),
    &exact,
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "at-ceiling body must pass: {}", res.body);
  assert_eq!(entry_count(&fx.router).await, 1);

  // One byte over refuses 413 before parsing; nothing is stored.
  let over = skeleton(&"n".repeat(pad + 1));
  assert_eq!(over.len(), MAX_SCHEDULE_JSON_BODY_BYTES + 1);
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/schedule/entries"),
    Some("application/json"),
    &over,
  )
  .await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Request body too large"}));
  assert_eq!(entry_count(&fx.router).await, 1);

  // The preset routes share the same ceiling.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/schedule/presets"),
    Some("application/json"),
    &over,
  )
  .await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);

  // Malformed JSON is a 400, not a size refusal.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/schedule/entries"),
    Some("application/json"),
    "{ not json",
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Invalid JSON"}));
}

// ---------------------------------------------------------------------------
// Routing edges + OpenAPI/manifest parity
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unknown_schedule_paths_and_methods_are_json_not_found() {
  let fx = make_fixture();
  let res = send(
    &fx.router,
    Method::PUT,
    &url("/api/schedule/entries"),
    Some("application/json"),
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
  let res = get(&fx.router, "/api/schedule/unknown").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
  let res = get(&fx.router, "/api/schedule/presets/apply").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
}

const SCHEDULE_OPENAPI_FIXTURE: &str = include_str!("fixtures/phase0_schedule_openapi.json");
const SCHEDULE_TOOLS_FIXTURE: &str = include_str!("fixtures/phase0_schedule_ai_tools.json");

#[tokio::test]
async fn openapi_schedule_paths_match_phase0_capture() {
  let fx = make_fixture();
  let res = get(&fx.router, "/openapi.json").await;
  assert_eq!(res.status, StatusCode::OK);
  let spec = json_body(&res);
  let rust_paths = spec["paths"].as_object().expect("paths");

  let fixture: Value = serde_json::from_str(SCHEDULE_OPENAPI_FIXTURE).expect("fixture parses");
  let bun_paths = fixture["paths"].as_object().expect("fixture paths");
  assert_eq!(bun_paths.len(), 4, "fixture covers the four schedule reads");
  for (path, bun_item) in bun_paths {
    let rust_item = rust_paths
      .get(path)
      .unwrap_or_else(|| panic!("Rust spec must contain {path}: {rust_paths:?}"));
    assert_eq!(rust_item, bun_item, "operation mismatch for {path}");
    assert_eq!(rust_item.as_object().expect("operations").len(), 1, "{path}");
  }
  // No preset operations are documented, exactly as Bun.
  assert!(!rust_paths.contains_key("/api/schedule/presets"));
  assert!(!rust_paths.contains_key("/api/schedule/presets/apply"));
  assert!(!rust_paths.contains_key("/api/schedule/presets/{id}"));

  let rust_order: Vec<&str> = rust_paths
    .keys()
    .filter(|path| bun_paths.contains_key(path.as_str()))
    .map(String::as_str)
    .collect();
  let bun_order: Vec<&str> = bun_paths.keys().map(String::as_str).collect();
  assert_eq!(rust_order, bun_order, "schedule path order must match Bun capture");
}

#[tokio::test]
async fn ai_manifest_schedule_group_matches_phase0_capture() {
  let fx = make_fixture();
  fx.worker
    .submit(|conn| {
      conn.execute(
        "INSERT INTO settings (key, value) VALUES ('ai.tools', ?1) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![
          r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":true,"import":true}}"#
        ],
      )?;
      Ok(())
    })
    .await
    .expect("seed ai.tools");
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let body = json_body(&res);
  let rust_tools: Vec<Value> = body["tools"]
    .as_array()
    .expect("tools")
    .iter()
    .filter(|tool| {
      tool["path"]
        .as_str()
        .is_some_and(|path| path.starts_with("/api/schedule"))
    })
    .cloned()
    .collect();

  let fixture: Value = serde_json::from_str(SCHEDULE_TOOLS_FIXTURE).expect("fixture parses");
  let bun_tools = fixture["tools"].as_array().expect("fixture tools").clone();
  assert_eq!(bun_tools.len(), 4, "ai-safe schedule reads");
  // Order-sensitive: derivation follows spec path order, which
  // follows the Phase 0 capture order for this group.
  assert_eq!(rust_tools, bun_tools);
  // Only GET reads are exposed: no schedule write is a tool.
  assert!(rust_tools.iter().all(|tool| tool["method"] == json!("GET")));
}

#[tokio::test]
async fn statement_cache_keeps_schedule_reads_correct_under_churn() {
  let fx = make_fixture();
  let entry = create_entry_ok(&fx.router, weekly_entry()).await;
  let reminder =
    create_reminder_ok(&fx.router, json!({"title": "R", "dueDatetime": "2026-10-01T09:00"})).await;
  let entry_id = entry["id"].as_str().expect("entry id").to_string();
  let reminder_id = reminder["id"].as_str().expect("reminder id").to_string();
  for _ in 0..20 {
    let res = get(&fx.router, &format!("/api/schedule/entries/{entry_id}")).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert_eq!(json_body(&res)["entry"], entry);
    let res = get(&fx.router, "/api/schedule/entries").await;
    assert_eq!(json_body(&res)["entries"], json!([entry]));
    let res = get(&fx.router, &format!("/api/schedule/reminders/{reminder_id}")).await;
    assert_eq!(json_body(&res)["reminder"], reminder);
    let res = get(&fx.router, "/api/schedule/reminders").await;
    assert_eq!(json_body(&res)["reminders"], json!([reminder]));
    let res = get(&fx.router, "/api/schedule/presets").await;
    assert_eq!(json_body(&res)["presets"].as_array().expect("presets").len(), 3);
  }
}
