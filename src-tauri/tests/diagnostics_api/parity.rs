use super::*;

fn load_parity_fixture() -> Value {
  let raw = include_str!("../fixtures/diagnostics-parity.json");
  serde_json::from_str(raw).expect("diagnostics parity fixture must be valid JSON")
}

#[tokio::test]
async fn client_errors_route_matches_zod_parity_vectors() {
  let fx = make_fixture();
  let fixture = load_parity_fixture();
  let vectors = fixture["clientErrorVectors"]
    .as_array()
    .expect("clientErrorVectors array");

  for vector in vectors {
    let name = vector["name"].as_str().expect("vector name");
    let expect_accept = vector["accept"].as_bool().expect("vector accept");
    let res = post_json(&fx.router, "/api/client-errors", &vector["payload"]).await;
    if expect_accept {
      assert_eq!(res.status, StatusCode::OK, "{name}: {}", res.body);
      assert_eq!(json_body(&res)["ok"], json!(true), "{name}");
    } else {
      assert_eq!(res.status, StatusCode::BAD_REQUEST, "{name}: {}", res.body);
      assert_eq!(
        json_body(&res),
        json!({"error": "Invalid report", "code": "invalid_request"}),
        "{name}"
      );
    }
  }
}

#[tokio::test]
async fn debug_events_route_matches_zod_parity_vectors() {
  let fx = make_fixture();
  let fixture = load_parity_fixture();
  let vectors = fixture["debugEventBatchVectors"]
    .as_array()
    .expect("debugEventBatchVectors array");

  for vector in vectors {
    let name = vector["name"].as_str().expect("vector name");
    let expect_accept = vector["accept"].as_bool().expect("vector accept");
    let res = post_json(&fx.router, "/api/client-debug-events", &vector["payload"]).await;
    if expect_accept {
      assert_eq!(res.status, StatusCode::OK, "{name}: {}", res.body);
      assert_eq!(
        json_body(&res),
        json!({"ok": true, "accepted": 1}),
        "{name}"
      );
    } else {
      assert_eq!(res.status, StatusCode::BAD_REQUEST, "{name}: {}", res.body);
      assert_eq!(
        json_body(&res),
        json!({"error": "Invalid batch", "code": "invalid_request"}),
        "{name}"
      );
    }
  }
}

#[tokio::test]
async fn allowlist_entries_in_fixture_are_accepted_by_routes() {
  let fx = make_fixture();
  let fixture = load_parity_fixture();

  // Every client error event name is accepted by /api/client-errors.
  for event in fixture["clientErrorEvents"]
    .as_array()
    .expect("clientErrorEvents array")
  {
    let event = event.as_str().expect("event string");
    let res = post_json(
      &fx.router,
      "/api/client-errors",
      &json!({"event": event, "correlationId": "abcd1234"}),
    )
    .await;
    assert_eq!(res.status, StatusCode::OK, "event {event}: {}", res.body);
  }

  // Every client error pageType is accepted by /api/client-errors.
  for page_type in fixture["clientErrorPageTypes"]
    .as_array()
    .expect("clientErrorPageTypes array")
  {
    let page_type = page_type.as_str().expect("pageType string");
    let res = post_json(
      &fx.router,
      "/api/client-errors",
      &json!({"event": "window_error", "pageType": page_type, "correlationId": "abcd1234"}),
    )
    .await;
    assert_eq!(
      res.status,
      StatusCode::OK,
      "pageType {page_type}: {}",
      res.body
    );
  }

  // Every debug event category and event name is accepted in a single batch.
  let categories = fixture["debugEventCategories"]
    .as_array()
    .expect("debugEventCategories array");
  let names_map = fixture["debugEventNames"]
    .as_object()
    .expect("debugEventNames object");
  assert_eq!(
    categories.len(),
    names_map.len(),
    "category count matches debugEventNames keys"
  );
  let mut events = Vec::new();
  for cat in categories {
    let cat = cat.as_str().expect("category string");
    let names = names_map[cat].as_array().expect("event names array");
    for evt in names {
      let evt = evt.as_str().expect("event name string");
      events.push(json!({"ts": 1_700_000_000_000_i64, "cat": cat, "evt": evt}));
    }
  }
  let res = post_json(
    &fx.router,
    "/api/client-debug-events",
    &json!({"session": "sess-12345678", "events": events}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "all debug events: {}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"ok": true, "accepted": events.len()})
  );

  // Every debug source field is accepted on /api/client-debug-events.
  let fields = fixture["debugSourceFields"]
    .as_array()
    .expect("debugSourceFields array");
  let field_events: Vec<Value> = fields
    .iter()
    .map(|f| {
      let field = f.as_str().expect("field string");
      json!({"ts": 1_700_000_000_000_i64, "cat": "editor", "evt": "editor_field_selected", "field": field})
    })
    .collect();
  let res = post_json(
    &fx.router,
    "/api/client-debug-events",
    &json!({"session": "sess-12345678", "events": field_events}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "source fields: {}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"ok": true, "accepted": fields.len()})
  );
}
