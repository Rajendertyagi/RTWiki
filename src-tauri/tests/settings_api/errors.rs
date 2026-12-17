use super::*;

// ---------------------------------------------------------------------------
// Routing edges + OpenAPI/manifest parity
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unknown_settings_paths_and_methods_are_json_not_found() {
  let fx = make_fixture();
  let res = get(&fx.router, "/api/settings/unknown").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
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
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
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
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
}
