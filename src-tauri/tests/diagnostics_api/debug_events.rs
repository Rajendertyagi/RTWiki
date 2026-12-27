use super::*;

// ---------------------------------------------------------------------------
// Client debug events
// ---------------------------------------------------------------------------

#[tokio::test]
async fn debug_events_accept_valid_batch_with_session_merged() {
  let fx = make_fixture();
  let res = post_json(&fx.router, "/api/client-debug-events", &valid_batch()).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"ok": true, "accepted": 1}));

  let records = fx.sink.records();
  assert_eq!(records.len(), 1);
  let record = &records[0];
  assert_eq!(record["evt"], json!("editor_transaction"));
  assert_eq!(
    record["session"],
    json!("a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d")
  );
  assert_eq!(record["cat"], json!("editor"));
  assert_eq!(
    record["pageId"],
    json!("0f0a7c1e-8d21-4c9a-b2e3-5f6a7b8c9d01")
  );
  assert_eq!(record["rev"], json!(4));
  // Session is merged last, after the event fields (Bun spread order).
  let keys: Vec<&str> = record
    .as_object()
    .expect("record object")
    .keys()
    .map(String::as_str)
    .collect();
  assert_eq!(keys.last(), Some(&"session"));
}

#[tokio::test]
async fn debug_events_refusals_match_bun_bodies() {
  let fx = make_fixture();
  // Cross-origin: refused by the app guard, nothing persisted.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/client-debug-events"),
    &[
      (header::CONTENT_TYPE.as_str(), "application/json"),
      (header::ORIGIN.as_str(), "https://evil.example"),
    ],
    &valid_batch().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN, "{}", res.body);
  assert!(fx.sink.records().is_empty());

  // Non-JSON content type and malformed body.
  let res = post_raw(
    &fx.router,
    "/api/client-debug-events",
    "text/plain",
    &valid_batch().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Expected application/json", "code": "invalid_request"})
  );

  let res = post_raw(
    &fx.router,
    "/api/client-debug-events",
    "application/json",
    "{ not json",
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid JSON", "code": "invalid_request"})
  );

  // Strict schema: unknown event fields reject and never persist.
  let mut batch = valid_batch();
  batch["events"][0]["pageTitle"] = json!("SECRET PAGE TITLE");
  batch["events"][0]["domText"] = json!("SECRET DOM TEXT");
  let res = post_json(&fx.router, "/api/client-debug-events", &batch).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid batch", "code": "invalid_request"})
  );
  assert!(fx.sink.records().is_empty());

  // Unknown batch-level fields reject too (strictObject envelope).
  let mut batch = valid_batch();
  batch["evil"] = json!(1);
  let res = post_json(&fx.router, "/api/client-debug-events", &batch).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert!(fx.sink.records().is_empty());
}

#[tokio::test]
async fn debug_events_body_cap_boundary() {
  let fx = make_fixture();
  let base = valid_batch().to_string();
  let at_cap = padded_to(&base, 32 * 1024);
  assert_eq!(at_cap.len(), 32 * 1024);
  let res = post_raw(
    &fx.router,
    "/api/client-debug-events",
    "application/json",
    &at_cap,
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let over = padded_to(&base, 32 * 1024 + 1);
  let res = post_raw(
    &fx.router,
    "/api/client-debug-events",
    "application/json",
    &over,
  )
  .await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Payload too large", "code": "payload_too_large"})
  );

  // Bun's oversized-batch case: 100 maximal events exceed 32 KiB and
  // refuse at the size gate, before parsing/validation.
  let event = json!({
    "ts": 1700000000000u64, "cat": "navigation", "evt": "nav_session_invalid_discarded",
    "pageId": "0f0a7c1e-8d21-4c9a-b2e3-5f6a7b8c9d01",
    "targetId": "0f0a7c1e-8d21-4c9a-b2e3-5f6a7b8c9d02",
    "tabId": "0f0a7c1e-8d21-4c9a-b2e3-5f6a7b8c9d03",
    "field": "javascript", "rev": 999999, "gen": 999999, "len": 999999,
    "hash": "deadbeef", "durMs": 123456.789, "result": "skipped",
    "code": "x".repeat(64)
  });
  let batch = json!({
    "session": "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d",
    "events": (0..100).map(|_| event.clone()).collect::<Vec<_>>()
  });
  assert!(batch.to_string().len() > 32 * 1024);
  let res = post_json(&fx.router, "/api/client-debug-events", &batch).await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn debug_events_validation_edges() {
  let fx = make_fixture();
  let with_event = |event: Value| json!({"session": "a1b2c3d4", "events": [event]});
  // Category/name mismatch and unknown names refuse.
  for event in [
    json!({"ts": 1, "cat": "ui", "evt": "autosave_success"}),
    json!({"ts": 1, "cat": "ui", "evt": "free_form_label"}),
    json!({"ts": 0, "cat": "ui", "evt": "ui_tab_select"}),
    json!({"ts": 1.5, "cat": "ui", "evt": "ui_tab_select"}),
    json!({"ts": 9007199254740992u64, "cat": "ui", "evt": "ui_tab_select"}),
    json!({"ts": 1, "cat": "ui", "evt": "ui_tab_select", "hash": "DEADBEEF"}),
    json!({"ts": 1, "cat": "ui", "evt": "ui_tab_select", "rev": -1}),
    json!({"ts": 1, "cat": "ui", "evt": "ui_tab_select", "durMs": -0.1}),
    json!({"ts": 1, "cat": "ui", "evt": "ui_tab_select", "pageId": null}),
    json!({"ts": 1, "cat": "ui", "evt": "ui_tab_select", "code": "a.b"}),
  ] {
    let res = post_json(
      &fx.router,
      "/api/client-debug-events",
      &with_event(event.clone()),
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{event}: {}", res.body);
    assert_eq!(
      json_body(&res),
      json!({"error": "Invalid batch", "code": "invalid_request"})
    );
  }
  // Empty batch and short session refuse.
  let res = post_json(
    &fx.router,
    "/api/client-debug-events",
    &json!({"session": "a1b2c3d4", "events": []}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  let res = post_json(
    &fx.router,
    "/api/client-debug-events",
    &json!({"session": "a1b2c3d", "events": [{"ts": 1, "cat": "ui", "evt": "ui_tab_select"}]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  // Safe-integer boundary passes.
  let res = post_json(
    &fx.router,
    "/api/client-debug-events",
    &with_event(json!({"ts": 9007199254740991u64, "cat": "ui", "evt": "ui_tab_select"})),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(fx.sink.records().len(), 1, "only the valid batch persisted");
}

#[tokio::test]
async fn debug_events_scrub_token_fields_only() {
  let fx = make_fixture();
  let batch = json!({
    "session": "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d",
    "events": [{
      "ts": 1700000000000u64,
      "cat": "ui",
      "evt": "ui_context_menu_action",
      "pageId": format!("page-{TOKEN}-tail"),
      "targetId": format!("page-{TOKEN}-tail"),
      "code": "rename"
    }]
  });
  let res = post_json(&fx.router, "/api/client-debug-events", &batch).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let records = fx.sink.records();
  assert_eq!(records.len(), 1);
  let serialized = records[0].to_string();
  assert!(serialized.contains("[redacted]"), "{serialized}");
  assert_eq!(records[0]["pageId"], json!("page-[redacted]-tail"));
  // Bun's SCRUBBED_FIELDS is pageId/tabId/code only: targetId is
  // persisted verbatim (the contract, preserved not strengthened).
  assert_eq!(records[0]["targetId"], json!(format!("page-{TOKEN}-tail")));
}

#[tokio::test]
async fn debug_events_rate_limit() {
  let fx = make_fixture();
  for i in 0..120 {
    let res = post_json(&fx.router, "/api/client-debug-events", &valid_batch()).await;
    assert_eq!(res.status, StatusCode::OK, "batch {i}: {}", res.body);
  }
  let res = post_json(&fx.router, "/api/client-debug-events", &valid_batch()).await;
  assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Too many batches", "code": "rate_limited"})
  );
}

#[tokio::test]
async fn debug_events_method_refusals() {
  let fx = make_fixture();
  let res = send(
    &fx.router,
    Method::GET,
    &url("/api/client-debug-events"),
    &[],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::METHOD_NOT_ALLOWED, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Method not allowed", "code": "method_not_allowed"})
  );

  let res = send(
    &fx.router,
    Method::GET,
    &url("/logs/rtwiki-debug.jsonl"),
    &[],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn debug_events_file_shape_and_rotation() {
  // Production wiring against a real rotating sink in a temp logs dir.
  let temp = common::TempDir::new();
  let web_dir = temp.join("web");
  std::fs::create_dir_all(&web_dir).expect("web dir");
  std::fs::write(web_dir.join("index.html"), "<html></html>").expect("index");
  let worker = Arc::new(
    DbWorker::start_blocking(temp.join("data/rtwiki.sqlite"), common::test_logger())
      .expect("db worker starts"),
  );
  let config = create_config(
    &temp.join("base"),
    CreateConfigOverrides {
      host: Some("127.0.0.1".to_string()),
      port: Some(8080),
    },
  );
  let debug_path = temp.join("logs/rtwiki-debug.jsonl");
  let sink: SharedDebugEventSink = Arc::new(RotatingDebugEventSink::new(
    debug_path.clone(),
    LoggerOptions {
      max_bytes: 1_000_000,
      max_rotated_files: 3,
    },
  ));
  let state = Arc::new(
    AppState::new(config, web_dir, worker, common::test_logger())
      .with_shutdown_token(TOKEN)
      .with_debug_event_sink(sink),
  );
  let router = build_router(state).expect("build router");

  let mut batch = valid_batch();
  batch["events"][0]["pageId"] = json!(format!("page-{TOKEN}-tail"));
  batch["events"].as_array_mut().expect("events").push(json!({
    "ts": 1700000000001u64, "cat": "ui", "evt": "ui_tab_select"
  }));
  let res = post_json(&router, "/api/client-debug-events", &batch).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"ok": true, "accepted": 2}));

  let text = std::fs::read_to_string(&debug_path).expect("debug log exists");
  assert!(
    !text.contains(TOKEN),
    "token must never reach the debug log: {text}"
  );
  let lines: Vec<Value> = text
    .lines()
    .map(|l| serde_json::from_str(l).expect("JSONL line"))
    .collect();
  assert_eq!(lines.len(), 2);
  assert_eq!(lines[0]["evt"], json!("editor_transaction"));
  assert_eq!(lines[0]["pageId"], json!("page-[redacted]-tail"));
  assert_eq!(
    lines[0]["session"],
    json!("a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d")
  );
  assert_eq!(lines[1]["evt"], json!("ui_tab_select"));
  assert_eq!(
    lines[1]["session"],
    json!("a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d")
  );
}

#[tokio::test]
async fn debug_events_rotation_is_bounded() {
  let temp = common::TempDir::new();
  let web_dir = temp.join("web");
  std::fs::create_dir_all(&web_dir).expect("web dir");
  std::fs::write(web_dir.join("index.html"), "<html></html>").expect("index");
  let worker = Arc::new(
    DbWorker::start_blocking(temp.join("data/rtwiki.sqlite"), common::test_logger())
      .expect("db worker starts"),
  );
  let config = create_config(
    &temp.join("base"),
    CreateConfigOverrides {
      host: Some("127.0.0.1".to_string()),
      port: Some(8080),
    },
  );
  let debug_path = temp.join("logs/rtwiki-debug.jsonl");
  let sink: SharedDebugEventSink = Arc::new(RotatingDebugEventSink::new(
    debug_path.clone(),
    LoggerOptions {
      max_bytes: 400,
      max_rotated_files: 2,
    },
  ));
  let state = Arc::new(
    AppState::new(config, web_dir, worker, common::test_logger())
      .with_shutdown_token(TOKEN)
      .with_debug_event_sink(sink),
  );
  let router = build_router(state).expect("build router");
  for _ in 0..30 {
    let res = post_json(&router, "/api/client-debug-events", &valid_batch()).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  }
  let logs = temp.join("logs");
  assert!(debug_path.exists(), "current debug log exists");
  assert!(
    logs.join("rtwiki-debug.1.jsonl").exists(),
    "first rotation exists"
  );
  assert!(
    logs.join("rtwiki-debug.2.jsonl").exists(),
    "second rotation exists"
  );
  assert!(
    !logs.join("rtwiki-debug.3.jsonl").exists(),
    "retention bounded at max_rotated_files=2"
  );
}
