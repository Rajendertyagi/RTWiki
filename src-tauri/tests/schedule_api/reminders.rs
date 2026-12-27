use super::*;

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
  assert_eq!(
    updated["notifications"],
    json!({"enabled": false, "customOffsets": [-15]})
  );
  assert_eq!(updated["createdAt"], reminder["createdAt"]);

  let cases: Vec<(Value, &str)> = vec![
    (
      json!({}),
      "Invalid input: expected string, received undefined",
    ),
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
    assert_eq!(
      json_body(&res),
      json!({"error": message, "code": "invalid_request"}),
      "{body}"
    );
  }

  let res = delete(&fx.router, &format!("/api/schedule/reminders/{id}")).await;
  assert_eq!(json_body(&res), json!({"ok": true}));
  let res = get(&fx.router, &format!("/api/schedule/reminders/{id}")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Reminder not found", "code": "not_found"})
  );
  let res = delete(&fx.router, &format!("/api/schedule/reminders/{id}")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Reminder not found", "code": "not_found"})
  );
}
