use super::*;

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
  let res = patch_json(
    &fx.router,
    &format!("/api/schedule/entries/{id}"),
    &replacement,
  )
  .await;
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
  assert_eq!(
    json_body(&res),
    json!({"error": "Entry not found", "code": "not_found"})
  );
  let res = delete(&fx.router, &format!("/api/schedule/entries/{id}")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Entry not found", "code": "not_found"})
  );
  let res = patch_json(
    &fx.router,
    "/api/schedule/entries/00000000-0000-4000-8000-000000000000",
    &weekly_entry(),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Entry not found", "code": "not_found"})
  );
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
    assert_eq!(
      json_body(&res),
      json!({"error": message, "code": "invalid_request"}),
      "{body}"
    );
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
    assert_eq!(
      json_body(&res),
      json!({"error": message, "code": "invalid_request"}),
      "{raw}"
    );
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

#[tokio::test]
async fn statement_cache_keeps_schedule_reads_correct_under_churn() {
  let fx = make_fixture();
  let entry = create_entry_ok(&fx.router, weekly_entry()).await;
  let reminder = create_reminder_ok(
    &fx.router,
    json!({"title": "R", "dueDatetime": "2026-10-01T09:00"}),
  )
  .await;
  let entry_id = entry["id"].as_str().expect("entry id").to_string();
  let reminder_id = reminder["id"].as_str().expect("reminder id").to_string();
  for _ in 0..20 {
    let res = get(&fx.router, &format!("/api/schedule/entries/{entry_id}")).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert_eq!(json_body(&res)["entry"], entry);
    let res = get(&fx.router, "/api/schedule/entries").await;
    assert_eq!(json_body(&res)["entries"], json!([entry]));
    let res = get(
      &fx.router,
      &format!("/api/schedule/reminders/{reminder_id}"),
    )
    .await;
    assert_eq!(json_body(&res)["reminder"], reminder);
    let res = get(&fx.router, "/api/schedule/reminders").await;
    assert_eq!(json_body(&res)["reminders"], json!([reminder]));
    let res = get(&fx.router, "/api/schedule/presets").await;
    assert_eq!(
      json_body(&res)["presets"]
        .as_array()
        .expect("presets")
        .len(),
      3
    );
  }
}
