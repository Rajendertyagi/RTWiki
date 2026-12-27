use super::*;

// ---------------------------------------------------------------------------
// Client errors
// ---------------------------------------------------------------------------

#[tokio::test]
async fn client_error_accepts_valid_report_and_logs_it() {
  let fx = make_fixture();
  let res = post_json(&fx.router, "/api/client-errors", &valid_report()).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"ok": true, "id": "abcd1234"}));

  let contexts = fx.logger.client_error_contexts();
  assert_eq!(contexts.len(), 1);
  let ctx = &contexts[0];
  assert_eq!(context_value(ctx, "event"), Some(json!("client_error")));
  assert_eq!(context_value(ctx, "correlationId"), Some(json!("abcd1234")));
  assert_eq!(context_value(ctx, "report"), Some(json!("window_error")));
  assert_eq!(context_value(ctx, "pageType"), Some(json!("rich")));
  assert_eq!(
    context_value(ctx, "component"),
    Some(json!("TestComponent"))
  );
}

#[tokio::test]
async fn client_error_refusals_match_bun_bodies() {
  let fx = make_fixture();
  // Non-JSON content type: Bun's diagnostics-specific 400.
  let res = post_raw(
    &fx.router,
    "/api/client-errors",
    "text/plain",
    &valid_report().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Expected application/json", "code": "invalid_request"})
  );

  // Malformed JSON.
  let res = post_raw(
    &fx.router,
    "/api/client-errors",
    "application/json",
    "{ definitely not json",
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid JSON", "code": "invalid_request"})
  );

  // Empty body: JSON.parse('') throws in Bun → Invalid JSON (not the
  // shared reader's "Empty request body").
  let res = post_raw(&fx.router, "/api/client-errors", "application/json", "").await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid JSON", "code": "invalid_request"})
  );

  // Schema violations answer the one generic body.
  let mut bad_event = valid_report();
  bad_event["event"] = json!("not_a_real_event");
  let res = post_json(&fx.router, "/api/client-errors", &bad_event).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid report", "code": "invalid_request"})
  );

  let mut bad_id = valid_report();
  bad_id["correlationId"] = json!("bad id!!");
  let res = post_json(&fx.router, "/api/client-errors", &bad_id).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid report", "code": "invalid_request"})
  );

  assert!(
    fx.logger.client_error_contexts().is_empty(),
    "nothing logged"
  );
}

#[tokio::test]
async fn client_error_body_cap_boundary() {
  let fx = make_fixture();
  let base = valid_report().to_string();
  // Exactly at the 8 KiB cap: accepted.
  let at_cap = padded_to(&base, 8 * 1024);
  assert_eq!(at_cap.len(), 8 * 1024);
  let res = post_raw(
    &fx.router,
    "/api/client-errors",
    "application/json",
    &at_cap,
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  // One byte over: refused before parsing.
  let over = padded_to(&base, 8 * 1024 + 1);
  let res = post_raw(&fx.router, "/api/client-errors", "application/json", &over).await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Payload too large", "code": "payload_too_large"})
  );

  // Bun's oversized-schema case: valid JSON, schema-invalid, but the
  // size gate fires first (413, not 400).
  let mut oversized = valid_report();
  oversized["stackLocation"] = json!("x".repeat(9000));
  let res = post_json(&fx.router, "/api/client-errors", &oversized).await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);

  // Declared Content-Length over the cap refuses before reading,
  // even with a tiny actual body.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/client-errors"),
    &[
      (header::CONTENT_TYPE.as_str(), "application/json"),
      (header::CONTENT_LENGTH.as_str(), "99999"),
    ],
    &base,
  )
  .await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Payload too large", "code": "payload_too_large"})
  );
}

#[tokio::test]
async fn client_error_strips_unknown_fields_and_scrubs() {
  let fx = make_fixture();
  let mut report = valid_report();
  report["evil"] = json!("arbitrary-context");
  report["pageTitle"] = json!("SECRET PAGE TITLE");
  report["component"] = json!(format!("Comp {TOKEN} tail\u{1}  spaced"));
  let res = post_json(&fx.router, "/api/client-errors", &report).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let logged = fx.logger.serialized();
  assert!(!logged.contains("evil"), "{logged}");
  assert!(!logged.contains("arbitrary-context"), "{logged}");
  assert!(!logged.contains("SECRET PAGE TITLE"), "{logged}");
  assert!(!logged.contains(TOKEN), "{logged}");
  assert!(logged.contains("[redacted]"), "{logged}");
  // Control characters and excess whitespace collapse (scrubField).
  let contexts = fx.logger.client_error_contexts();
  assert_eq!(
    context_value(&contexts[0], "component"),
    Some(json!("Comp [redacted] tail spaced"))
  );
}

#[tokio::test]
async fn client_error_cross_origin_refused() {
  let fx = make_fixture();
  // Fetch-metadata refusal: the app-wide origin guard answers in
  // production shape (403 with code), before the handler runs.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/client-errors"),
    &[
      (header::CONTENT_TYPE.as_str(), "application/json"),
      ("sec-fetch-site", "cross-site"),
    ],
    &valid_report().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN, "{}", res.body);
  assert_eq!(json_body(&res)["code"], json!("forbidden"));

  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/client-errors"),
    &[
      (header::CONTENT_TYPE.as_str(), "application/json"),
      (header::ORIGIN.as_str(), "https://evil.example"),
    ],
    &valid_report().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  assert!(fx.logger.client_error_contexts().is_empty());
}

#[tokio::test]
async fn client_error_same_origin_on_non_loopback_host() {
  // Bun's isSameOrigin derives the origin from the request URL (no
  // hardcoded loopback): with the configured host set accordingly,
  // a matching Origin on a non-loopback host is accepted.
  let fx = make_fixture_with_host("192.168.0.22");
  let res = send(
    &fx.router,
    Method::POST,
    "http://192.168.0.22:8080/api/client-errors",
    &[
      ("host", "192.168.0.22:8080"),
      (header::CONTENT_TYPE.as_str(), "application/json"),
      (header::ORIGIN.as_str(), "http://192.168.0.22:8080"),
    ],
    &valid_report().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
}

#[tokio::test]
async fn client_error_rate_limit() {
  let fx = make_fixture();
  for i in 0..20 {
    let mut report = valid_report();
    report["correlationId"] = json!(format!("rate{i:02}"));
    let res = post_json(&fx.router, "/api/client-errors", &report).await;
    assert_eq!(res.status, StatusCode::OK, "report {i}: {}", res.body);
  }
  let res = post_json(&fx.router, "/api/client-errors", &valid_report()).await;
  assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Too many reports", "code": "rate_limited"})
  );
}

#[tokio::test]
async fn client_error_method_and_path_refusals() {
  let fx = make_fixture();
  let res = send(&fx.router, Method::GET, &url("/api/client-errors"), &[], "").await;
  assert_eq!(res.status, StatusCode::METHOD_NOT_ALLOWED, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Method not allowed", "code": "method_not_allowed"})
  );

  let res = send(&fx.router, Method::PUT, &url("/api/client-errors"), &[], "").await;
  assert_eq!(res.status, StatusCode::METHOD_NOT_ALLOWED);

  // No endpoint can read logs over HTTP.
  let res = post_json(&fx.router, "/api/client-errors/logs", &valid_report()).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );

  let res = send(&fx.router, Method::GET, &url("/logs/rtwiki.log"), &[], "").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn client_error_validation_edges() {
  let fx = make_fixture();
  // pageType defaults to 'unknown' in the log line.
  let mut report = valid_report();
  report.as_object_mut().expect("object").remove("pageType");
  let res = post_json(&fx.router, "/api/client-errors", &report).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let contexts = fx.logger.client_error_contexts();
  assert_eq!(
    context_value(&contexts[0], "pageType"),
    Some(json!("unknown"))
  );

  // Present-but-null optional fields refuse (probed Zod behaviour).
  for key in ["pageType", "component", "clientTimestamp"] {
    let mut bad = valid_report();
    bad[key] = Value::Null;
    let res = post_json(&fx.router, "/api/client-errors", &bad).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{key}: {}", res.body);
    assert_eq!(
      json_body(&res),
      json!({"error": "Invalid report", "code": "invalid_request"})
    );
  }

  // Datetime: Z-suffixed valid passes; offset and impossible dates refuse.
  for (ts, ok) in [
    ("2024-01-01T00:00:00Z", true),
    ("2024-01-01T00:00:00+02:00", false),
    ("2024-02-30T00:00:00Z", false),
    ("2024-01-01", false),
  ] {
    let mut report = valid_report();
    report["clientTimestamp"] = json!(ts);
    let res = post_json(&fx.router, "/api/client-errors", &report).await;
    assert_eq!(res.status == StatusCode::OK, ok, "{ts}: {}", res.body);
  }

  // Code-point lengths: 100 astral characters pass, 101 refuse.
  let mut report = valid_report();
  report["component"] = json!("\u{1F600}".repeat(100));
  let res = post_json(&fx.router, "/api/client-errors", &report).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let mut report = valid_report();
  report["component"] = json!("\u{1F600}".repeat(101));
  let res = post_json(&fx.router, "/api/client-errors", &report).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn client_error_written_to_log_file_shape() {
  // The production wiring: FileLogger → logs/rtwiki.log, one JSONL
  // line per report with the token scrubbed before it lands.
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
  let log_path = temp.join("logs/rtwiki.log");
  let file_logger: SharedLogger = Arc::new(FileLogger::new(
    log_path.clone(),
    LoggerOptions {
      max_bytes: 1_000_000,
      max_rotated_files: 3,
    },
  ));
  let state =
    Arc::new(AppState::new(config, web_dir, worker, file_logger).with_shutdown_token(TOKEN));
  let router = build_router(state).expect("build router");
  let mut report = valid_report();
  report["component"] = json!(format!("Comp {TOKEN}"));
  let res = post_json(&router, "/api/client-errors", &report).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);

  let text = std::fs::read_to_string(&log_path).expect("log file exists");
  assert!(
    !text.contains(TOKEN),
    "token must never reach the log file: {text}"
  );
  let line = text
    .lines()
    .find(|l| l.contains("\"client_error\""))
    .expect("client_error line in log file");
  let parsed: Value = serde_json::from_str(line).expect("log line is JSON");
  assert_eq!(parsed["level"], json!("warn"));
  assert_eq!(parsed["message"], json!("Client error report"));
  assert_eq!(parsed["event"], json!("client_error"));
  assert_eq!(parsed["correlationId"], json!("abcd1234"));
  assert_eq!(parsed["component"], json!("Comp [redacted]"));
  assert!(parsed["timestamp"].is_string());
}

#[tokio::test]
async fn content_type_check_is_case_sensitive_like_bun() {
  let fx = make_fixture();
  // Bun: `contentType?.includes('application/json')` is case-sensitive,
  // so a differently-cased media type is refused.
  let res = post_raw(
    &fx.router,
    "/api/client-errors",
    "Application/JSON",
    &valid_report().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Expected application/json", "code": "invalid_request"})
  );

  // A parameterised media type still contains the substring and passes.
  let res = post_raw(
    &fx.router,
    "/api/client-errors",
    "application/json; charset=utf-8",
    &valid_report().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
}

#[tokio::test]
async fn client_error_rate_limit_rejects_before_body_read() {
  use axum::body::Body;
  use axum::http::Request;
  use std::sync::atomic::{AtomicBool, Ordering};
  use tower::ServiceExt;

  let fx = make_fixture();
  for i in 0..20 {
    let mut report = valid_report();
    report["correlationId"] = json!(format!("preb{i:02}"));
    let res = post_json(&fx.router, "/api/client-errors", &report).await;
    assert_eq!(res.status, StatusCode::OK, "report {i}: {}", res.body);
  }

  let polled = Arc::new(AtomicBool::new(false));
  let polled_flag = Arc::clone(&polled);
  let body_stream = futures_util::stream::once(async move {
    polled_flag.store(true, Ordering::SeqCst);
    Ok::<axum::body::Bytes, std::io::Error>(axum::body::Bytes::from_static(b"{}"))
  });
  let req = Request::builder()
    .method(Method::POST)
    .uri(url("/api/client-errors"))
    .header(header::CONTENT_TYPE, "application/json")
    .body(Body::from_stream(body_stream))
    .expect("build request");

  let response = fx.router.clone().oneshot(req).await.expect("oneshot");
  assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
  assert!(
    !polled.load(Ordering::SeqCst),
    "rate limiter must reject before polling the request body"
  );
  let bytes = axum::body::to_bytes(response.into_body(), 4096)
    .await
    .expect("collect body");
  assert_eq!(
    serde_json::from_slice::<Value>(&bytes).expect("json"),
    json!({"error": "Too many reports", "code": "rate_limited"})
  );
}

#[tokio::test]
async fn client_error_rate_limit_under_concurrency() {
  let fx = make_fixture();
  let mut handles = Vec::new();
  for i in 0..30 {
    let router = fx.router.clone();
    handles.push(tokio::spawn(async move {
      let mut report = valid_report();
      report["correlationId"] = json!(format!("conc{i:02}"));
      post_json(&router, "/api/client-errors", &report)
        .await
        .status
    }));
  }

  let mut ok_count = 0usize;
  let mut limited_count = 0usize;
  for handle in handles {
    match handle.await.expect("join task") {
      StatusCode::OK => ok_count += 1,
      StatusCode::TOO_MANY_REQUESTS => limited_count += 1,
      other => panic!("unexpected status under concurrency: {other}"),
    }
  }
  assert_eq!(ok_count, 20, "exactly 20 reports permitted per minute");
  assert_eq!(limited_count, 10, "remaining 10 reports rate limited");
}
