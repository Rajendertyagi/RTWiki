use super::*;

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
  let presets = json_body(&res)["presets"]
    .as_array()
    .expect("presets")
    .clone();
  assert_eq!(presets.len(), 3);
  assert_eq!(presets[0]["id"], json!("builtin:blank"));
  assert_eq!(presets[0]["name"], json!("Blank timetable"));
  assert_eq!(presets[0]["builtin"], json!(true));
  assert_eq!(presets[0]["createdAt"], Value::Null);
  assert_eq!(presets[0]["updatedAt"], Value::Null);
  assert_eq!(presets[0]["data"], json!({"periods": [], "reminders": []}));
  assert_eq!(presets[1]["id"], json!("builtin:school"));
  assert_eq!(presets[1]["data"]["periods"].as_array().unwrap().len(), 4);
  assert_eq!(
    presets[1]["data"]["periods"][0]["title"],
    json!("Mathematics")
  );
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
  let presets = json_body(&res)["presets"]
    .as_array()
    .expect("presets")
    .clone();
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
  let res = patch_json(
    &fx.router,
    &format!("/api/schedule/presets/{preset_id}"),
    &json!({}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res)["preset"]["name"],
    json!("Autumn term (revised)")
  );

  // Validation.
  for (body, message) in [
    (
      json!({"name": "", "data": {"periods": [], "reminders": []}}),
      "Name is required",
    ),
    (
      json!({"name": "x".repeat(121), "data": {"periods": [], "reminders": []}}),
      "Too big: expected string to have <=120 characters",
    ),
    (
      json!({"name": "n"}),
      "Invalid input: expected object, received undefined",
    ),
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
  let preset_id = json_body(&res)["preset"]["id"]
    .as_str()
    .expect("id")
    .to_string();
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
  let blank_replace =
    json!({"source": {"type": "builtin", "key": "builtin:blank"}, "mode": "replace"});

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
    (
      json!({}),
      "Invalid input: expected object, received undefined",
    ),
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
  assert_eq!(
    json_body(&res),
    json!({"error": "Unknown built-in preset: builtin:nope"})
  );

  let missing = "00000000-0000-4000-8000-000000000000";
  let res = post_json(
    &fx.router,
    "/api/schedule/presets/apply",
    &json!({"source": {"type": "custom", "id": missing}, "mode": "add"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": format!("Preset not found: {missing}")})
  );
  assert_eq!(
    entry_count(&fx.router).await,
    0,
    "a refused apply stores nothing"
  );
}
