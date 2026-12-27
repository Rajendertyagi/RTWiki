use super::*;

// ---------------------------------------------------------------------------
// Server port
// ---------------------------------------------------------------------------

#[tokio::test]
async fn server_port_defaults_round_trip_and_restart_flag() {
  let fx = make_fixture();
  // Fresh DB: migration 012 seeds server.port=8080.
  let res = get(&fx.router, "/api/settings/server").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"port": 8080, "configuredPort": 8080, "defaultPort": 8080, "restartRequired": false})
  );

  let res = put_json(&fx.router, "/api/settings/server", &json!({"port": 8090})).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"port": 8090, "restartRequired": true})
  );
  assert_eq!(
    stored_setting(&fx.worker, "server.port").await.as_deref(),
    Some("8090")
  );

  let res = get(&fx.router, "/api/settings/server").await;
  assert_eq!(json_body(&res)["configuredPort"], json!(8090));
  assert_eq!(
    json_body(&res)["port"],
    json!(8080),
    "the running port is unchanged"
  );

  // Writing the running port reports no restart needed.
  let res = put_json(&fx.router, "/api/settings/server", &json!({"port": 8080})).await;
  assert_eq!(
    json_body(&res),
    json!({"port": 8080, "restartRequired": false})
  );
}

#[tokio::test]
async fn server_port_validation_and_body_reader() {
  let fx = make_fixture();
  for body in [
    json!({"port": 80}),
    json!({"port": 0}),
    json!({"port": 1023}),
    json!({"port": 65536}),
    json!({"port": 8080.5}),
    json!({"port": "8090"}),
    json!({"port": null}),
    json!({}),
  ] {
    let res = put_json(&fx.router, "/api/settings/server", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
      json_body(&res),
      json!({"error": PORT_MESSAGE, "code": "invalid_request"}),
      "{body}"
    );
  }
  // Boundary values pass.
  for port in [1024, 65535] {
    let res = put_json(&fx.router, "/api/settings/server", &json!({"port": port})).await;
    assert_eq!(res.status, StatusCode::OK, "{port}: {}", res.body);
  }
  // Nothing invalid was stored along the way (last valid write wins).
  assert_eq!(
    stored_setting(&fx.worker, "server.port").await.as_deref(),
    Some("65535")
  );

  // Non-object bodies answer Bun's Invalid JSON.
  for raw in ["null", "[]", "\"x\"", "5"] {
    let res = send(
      &fx.router,
      Method::PUT,
      &url("/api/settings/server"),
      Some("application/json"),
      raw,
      None,
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{raw}");
    assert_eq!(
      json_body(&res),
      json!({"error": "Invalid JSON", "code": "invalid_request"}),
      "{raw}"
    );
  }

  // Malformed JSON and wrong media type come from the shared reader.
  let res = send(
    &fx.router,
    Method::PUT,
    &url("/api/settings/server"),
    Some("application/json"),
    "{not-json",
    None,
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid JSON", "code": "invalid_request"})
  );
  let res = send(
    &fx.router,
    Method::PUT,
    &url("/api/settings/server"),
    Some("text/plain"),
    "{\"port\":8090}",
    None,
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(
    json_body(&res),
    json!({"error": "Content-Type must be application/json", "code": "unsupported_media_type"})
  );

  // The settings family's private 4 KiB ceiling: over refuses 413
  // before parsing; exactly at the ceiling parses (and then fails
  // port validation, proving the body was read).
  let oversized = format!("{{\"port\":8090,\"pad\":\"{}\"}}", "x".repeat(4096));
  let res = send(
    &fx.router,
    Method::PUT,
    &url("/api/settings/server"),
    Some("application/json"),
    &oversized,
    None,
  )
  .await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Request body too large", "code": "payload_too_large"})
  );

  // Cross-origin writes are refused by the app guard (403 with code).
  let res = send(
    &fx.router,
    Method::PUT,
    &url("/api/settings/server"),
    Some("application/json"),
    "{\"port\":8091}",
    Some("http://evil.example"),
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  assert_eq!(
    json_body(&res),
    json!({"error": "Forbidden", "code": "forbidden"})
  );
  assert_eq!(
    stored_setting(&fx.worker, "server.port").await.as_deref(),
    Some("65535")
  );
}
