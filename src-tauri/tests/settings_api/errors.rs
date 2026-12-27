use super::*;

// ---------------------------------------------------------------------------
// Routing edges + OpenAPI/manifest parity
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unknown_settings_paths_and_methods_are_json_not_found() {
  let fx = make_fixture();
  let res = get(&fx.router, "/api/settings/unknown").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
  // POST /server/restart is not an endpoint (Bun parity).
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/settings/server/restart"),
    None,
    "",
    None,
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
  // Wrong method on a known path falls through to notFound, not 405.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/settings/server"),
    Some("application/json"),
    "{}",
    None,
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
}

#[tokio::test]
async fn database_failures_log_the_detail_and_answer_the_generic_500() {
  let fx = make_fixture();
  // No further DB jobs are accepted: every handler that touches the worker
  // now gets a typed SettingsError::Database(WorkerShutdown).
  fx.worker.begin_shutdown();

  let res = get(&fx.router, "/api/settings/server").await;
  assert_eq!(
    res.status,
    StatusCode::INTERNAL_SERVER_ERROR,
    "{}",
    res.body
  );
  assert_eq!(
    json_body(&res),
    json!({"error": "Internal server error", "code": "internal_error"})
  );

  let events = fx.logger.events();
  assert_eq!(events.len(), 1, "one logged failure: {events:?}");
  assert!(
    events[0].starts_with("error|settings request failed|"),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("event=\"settings_request_failed\""),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("database worker is shut down"),
    "the typed detail is kept for the log: {}",
    events[0]
  );
  assert!(
    !res.body.contains("database worker"),
    "the detail never reaches the client: {}",
    res.body
  );
}
