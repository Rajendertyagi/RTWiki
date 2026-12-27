use super::*;

// ---------------------------------------------------------------------------
// /health, /openapi.json, /api/ai/tools envelope
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sweep_health_openapi_ai_tools() {
  let fx = make_fixture();
  let r = &fx.router;

  // /health: outside /api/*, so no no-store filler; body shape exact.
  let res = get(r, "/health").await;
  assert_ok(&res, StatusCode::OK, false, "GET /health");
  let health = json_body(&res);
  assert_eq!(health["status"], json!("ok"));
  assert_eq!(health["db"]["ready"], json!(true));
  assert!(health["time"].is_string());

  // Non-GET /health falls through to notFound, still enveloped.
  let res = send(r, Method::POST, &url("/health"), None, "").await;
  assert_error(&res, StatusCode::NOT_FOUND, false, "POST /health");
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );

  // /openapi.json: byte-stable, no /health path, diagram paths present.
  let first = get(r, "/openapi.json").await;
  assert_ok(&first, StatusCode::OK, false, "GET /openapi.json");
  let second = get(r, "/openapi.json").await;
  assert_eq!(first.body, second.body, "repeated reads byte-identical");
  let spec = json_body(&first);
  let paths = spec["paths"].as_object().expect("paths");
  assert!(
    !paths.contains_key("/health"),
    "Bun spec has no /health path"
  );
  assert!(paths.contains_key("/api/pages/{id}/diagrams"));
  assert!(paths.contains_key("/api/pages/{id}/diagrams/{index}"));
  assert!(paths.contains_key("/api/pages/{id}/attachments"));

  // /api/ai/tools: default disabled envelope, then enabled manifest.
  let res = get(r, "/api/ai/tools").await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/ai/tools (default)");
  let body = json_body(&res);
  assert_eq!(body["enabled"], json!(false));
  assert_eq!(body["tools"], json!([]));
  assert_eq!(body["groups"]["pages"], json!(true));

  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":true,"import":true}}"#,
  )
  .await;
  let res = get(r, "/api/ai/tools").await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/ai/tools (enabled)");
  let tools = json_body(&res)["tools"].as_array().expect("tools").clone();
  assert_eq!(tools.len(), 31, "ai-safe tools: pages incl. diagrams + page-attachments, import, schedule, attachments, settings");
  assert!(tools
    .iter()
    .all(|tool| tool["path"].as_str().is_some_and(|path| {
      path.starts_with("/api/pages")
        || path.starts_with("/api/import")
        || path.starts_with("/api/schedule")
        || path.starts_with("/api/attachments")
        || path.starts_with("/api/settings")
    })));
}

// ---------------------------------------------------------------------------
// Phase 5 Round C: diagnostics/shutdown envelope + deferred-route 404s
// (route reconciliation, tasks 9-10: every Bun-registered route is
// either ported or an approved exclusion answering Bun's notFound)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sweep_diagnostics_shutdown_envelope() {
  let fx = make_fixture();
  let r = &fx.router;

  // Shutdown token issuance: 200 envelope, UUID-shaped token.
  let res = get(r, "/api/shutdown/token").await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/shutdown/token");
  let token = json_body(&res)["token"]
    .as_str()
    .expect("token string")
    .to_string();
  assert_eq!(token.len(), 36, "per-process UUID token: {token}");

  // Wrong token: 403 with Bun's exact body, still enveloped.
  let res = send(
    r,
    Method::POST,
    &url("/api/shutdown"),
    Some("application/json"),
    "{}",
  )
  .await;
  assert_error(
    &res,
    StatusCode::FORBIDDEN,
    true,
    "POST /api/shutdown no token",
  );
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid shutdown token", "code": "forbidden"})
  );

  // Diagnostics roots: GET answers Bun's 405, enveloped.
  let res = get(r, "/api/client-errors").await;
  assert_error(
    &res,
    StatusCode::METHOD_NOT_ALLOWED,
    true,
    "GET /api/client-errors",
  );
  assert_eq!(
    json_body(&res),
    json!({"error": "Method not allowed", "code": "method_not_allowed"})
  );
  let res = get(r, "/api/client-debug-events").await;
  assert_error(
    &res,
    StatusCode::METHOD_NOT_ALLOWED,
    true,
    "GET /api/client-debug-events",
  );

  // Valid diagnostics posts: 200 envelopes with Bun's success bodies.
  let res = post_json(
    r,
    "/api/client-errors",
    &json!({"event": "window_error", "correlationId": "sweep1234"}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "POST /api/client-errors");
  assert_eq!(json_body(&res), json!({"ok": true, "id": "sweep1234"}));

  let res = post_json(
    r,
    "/api/client-debug-events",
    &json!({
      "session": "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d",
      "events": [{"ts": 1700000000000u64, "cat": "ui", "evt": "ui_tab_select"}]
    }),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "POST /api/client-debug-events");
  assert_eq!(json_body(&res), json!({"ok": true, "accepted": 1}));
}
