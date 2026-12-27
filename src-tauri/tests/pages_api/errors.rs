use super::*;

#[tokio::test]
async fn unknown_subpaths_and_methods_are_json_not_found() {
  let fx = make_fixture();
  // Unmatched subpath under a mounted prefix: Bun's app.notFound
  // answers the JSON body, never an empty framework 404.
  let res = get(&fx.router, "/api/pages/nope/deep/path").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
  let res = get(&fx.router, "/api/recovery/unknown").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );

  // Wrong method on a known path: Bun falls through to notFound
  // (404 JSON), not a framework 405.
  let res = send(
    &fx.router,
    Method::PUT,
    &url("/api/pages"),
    Some("application/json"),
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
}

#[tokio::test]
async fn body_reader_refusals_at_the_route() {
  let fx = make_fixture();
  // Wrong media type: 415 before any parsing.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/pages"),
    Some("text/plain"),
    "{\"title\":\"x\"}",
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(
    json_body(&res),
    json!({"error": "Content-Type must be application/json", "code": "unsupported_media_type"})
  );

  // Malformed JSON: 400 Invalid JSON.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/pages"),
    Some("application/json"),
    "{not json",
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid JSON", "code": "invalid_request"})
  );

  // Empty body: 400 Empty request body.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/pages"),
    Some("application/json"),
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Empty request body", "code": "invalid_request"})
  );

  // The batch routes share the same reader (validator guard).
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/pages/batch"),
    Some("text/plain"),
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

// ---------------------------------------------------------------------------
// OpenAPI + AI manifest parity against the Phase 0 captures
// ---------------------------------------------------------------------------
