use super::*;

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
  assert_eq!(
    res.status,
    StatusCode::CREATED,
    "at-ceiling body must pass: {}",
    res.body
  );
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
  assert_eq!(
    json_body(&res),
    json!({"error": "Request body too large", "code": "payload_too_large"})
  );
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
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid JSON", "code": "invalid_request"})
  );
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
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
  let res = get(&fx.router, "/api/schedule/unknown").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
  let res = get(&fx.router, "/api/schedule/presets/apply").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
}
