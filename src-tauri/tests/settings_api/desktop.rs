use super::*;

// ---------------------------------------------------------------------------
// Desktop (close behaviour) — the shell-consumed keys
// ---------------------------------------------------------------------------

#[tokio::test]
async fn desktop_defaults_merge_and_validation() {
  let fx = make_fixture();
  let res = get(&fx.router, "/api/settings/desktop").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(
    json_body(&res),
    json!({"closeBehavior": "ask", "rememberCloseChoice": false})
  );

  // Partial updates merge with the stored values.
  let res = put_json(
    &fx.router,
    "/api/settings/desktop",
    &json!({"closeBehavior": "quit"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"closeBehavior": "quit", "rememberCloseChoice": false})
  );
  let res = put_json(
    &fx.router,
    "/api/settings/desktop",
    &json!({"rememberCloseChoice": true}),
  )
  .await;
  assert_eq!(
    json_body(&res),
    json!({"closeBehavior": "quit", "rememberCloseChoice": true})
  );
  // The shell reads these exact stored JSON scalars.
  assert_eq!(
    stored_setting(&fx.worker, "desktop.closeBehavior")
      .await
      .as_deref(),
    Some("\"quit\"")
  );
  assert_eq!(
    stored_setting(&fx.worker, "desktop.rememberCloseChoice")
      .await
      .as_deref(),
    Some("true")
  );

  for (body, message) in [
    (
      json!({"closeBehavior": "tray"}),
      "closeBehavior must be one of: ask, minimize, quit",
    ),
    (
      json!({"closeBehavior": null}),
      "closeBehavior must be one of: ask, minimize, quit",
    ),
    (
      json!({"closeBehavior": 5}),
      "closeBehavior must be one of: ask, minimize, quit",
    ),
    (
      json!({"rememberCloseChoice": "yes"}),
      "rememberCloseChoice must be a boolean",
    ),
    (
      json!({"rememberCloseChoice": null}),
      "rememberCloseChoice must be a boolean",
    ),
  ] {
    let res = put_json(&fx.router, "/api/settings/desktop", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
      json_body(&res),
      json!({"error": message, "code": "invalid_request"}),
      "{body}"
    );
  }
  // Refusals stored nothing.
  let res = get(&fx.router, "/api/settings/desktop").await;
  assert_eq!(
    json_body(&res),
    json!({"closeBehavior": "quit", "rememberCloseChoice": true})
  );
}

#[tokio::test]
async fn corrupt_stored_values_reset_on_read_only() {
  let fx = make_fixture();
  seed_setting(&fx.worker, "server.port", "\"nope\"").await;
  seed_setting(&fx.worker, "desktop.closeBehavior", "\"bogus\"").await;
  seed_setting(&fx.worker, "desktop.rememberCloseChoice", "\"yes\"").await;
  seed_setting(&fx.worker, "appearance.themeId", "\"Bad Theme!\"").await;
  seed_setting(&fx.worker, "appearance.colorScheme", "\"neon\"").await;
  seed_setting(&fx.worker, "ai.tools", "not json").await;

  let res = get(&fx.router, "/api/settings/server").await;
  assert_eq!(json_body(&res)["configuredPort"], json!(8080));
  let res = get(&fx.router, "/api/settings/desktop").await;
  assert_eq!(
    json_body(&res),
    json!({"closeBehavior": "ask", "rememberCloseChoice": false})
  );
  let res = get(&fx.router, "/api/settings/appearance").await;
  let body = json_body(&res);
  assert_eq!(body["themeId"], json!("default"));
  assert_eq!(body["colorScheme"], json!("auto"));
  let res = get(&fx.router, "/api/settings/ai-tools").await;
  assert_eq!(
    json_body(&res),
    json!({
      "enabled": false,
      "groups": {"pages": true, "attachments": true, "schedule": true, "settings": true, "import": true}
    })
  );

  // Reset is in-memory only: the corrupt rows are untouched.
  assert_eq!(
    stored_setting(&fx.worker, "server.port").await.as_deref(),
    Some("\"nope\"")
  );
  assert_eq!(
    stored_setting(&fx.worker, "desktop.closeBehavior")
      .await
      .as_deref(),
    Some("\"bogus\"")
  );
}

// ---------------------------------------------------------------------------
// Shell observer (P1.3): the close-behaviour cache follows a stored write
// ---------------------------------------------------------------------------

/// A successful PUT notifies the shell's observer exactly once with the
/// stored value, and the worker read the shell refresh uses returns it.
#[tokio::test]
async fn a_successful_desktop_put_notifies_the_shell_observer() {
  let fx = make_fixture();
  let res = put_json(
    &fx.router,
    "/api/settings/desktop",
    &json!({"closeBehavior": "minimize"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);

  assert_eq!(
    fx.observed.values(),
    vec![("minimize".to_string(), false)],
    "the observer sees the stored value once"
  );
  let refreshed = settings_service::read_desktop_settings(&fx.worker)
    .await
    .expect("the worker still serves");
  assert_eq!(refreshed.close_behavior, "minimize");
}

/// A refused PUT (validation, before any DB write) must leave the shell's
/// remembered value alone.
#[tokio::test]
async fn a_refused_desktop_put_does_not_notify_the_shell_observer() {
  let fx = make_fixture();
  let res = put_json(
    &fx.router,
    "/api/settings/desktop",
    &json!({"closeBehavior": "tray"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert!(
    fx.observed.values().is_empty(),
    "a refused write must not update the shell cache"
  );
}
