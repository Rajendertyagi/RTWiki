use super::*;

// ---------------------------------------------------------------------------
// AI tools settings + manifest cross-check
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ai_tools_merge_validation_and_manifest_effect() {
  let fx = make_fixture();
  let all_true = json!({
    "pages": true, "attachments": true, "schedule": true, "settings": true, "import": true
  });
  let res = get(&fx.router, "/api/settings/ai-tools").await;
  assert_eq!(
    json_body(&res),
    json!({"enabled": false, "groups": all_true})
  );

  // Partial merges: enabled first, then one group.
  let res = put_json(
    &fx.router,
    "/api/settings/ai-tools",
    &json!({"enabled": true}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"enabled": true, "groups": all_true})
  );
  let res = put_json(
    &fx.router,
    "/api/settings/ai-tools",
    &json!({"groups": {"schedule": false}}),
  )
  .await;
  let mut expected_groups = all_true.clone();
  expected_groups["schedule"] = json!(false);
  assert_eq!(
    json_body(&res),
    json!({"enabled": true, "groups": expected_groups})
  );

  // `enabled: null` coalesces to the stored value (Bun `??`).
  let res = put_json(
    &fx.router,
    "/api/settings/ai-tools",
    &json!({"enabled": null}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res)["enabled"], json!(true));

  for (body, message) in [
    (json!({"enabled": "yes"}), "enabled must be a boolean"),
    (json!({"enabled": 1}), "enabled must be a boolean"),
    (json!({"groups": 5}), "groups must be an object"),
    (json!({"groups": null}), "groups must be an object"),
    (
      json!({"groups": {"bogus": true}}),
      "Unknown AI tool group: bogus",
    ),
    (
      json!({"groups": {"pages": "yes"}}),
      "AI tool group pages must be a boolean",
    ),
    // Arrays pass Bun's typeof-object check; index keys then fail.
    (json!({"groups": [true]}), "Unknown AI tool group: 0"),
  ] {
    let res = put_json(&fx.router, "/api/settings/ai-tools", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
      json_body(&res),
      json!({"error": message, "code": "invalid_request"}),
      "{body}"
    );
  }

  // The Phase 4 manifest endpoint reflects the write: schedule
  // tools gone, settings + pages tools present.
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let body = json_body(&res);
  assert_eq!(body["enabled"], json!(true));
  assert_eq!(body["groups"]["schedule"], json!(false));
  let tools = body["tools"].as_array().expect("tools");
  assert!(tools.iter().all(|tool| {
    !tool["path"]
      .as_str()
      .is_some_and(|p| p.starts_with("/api/schedule"))
  }));
  assert!(tools
    .iter()
    .any(|tool| tool["name"] == json!("getApiSettingsServer")));
  assert!(tools
    .iter()
    .any(|tool| tool["name"] == json!("getApiPages")));
}

/// The manifest is derived once at router construction but filtered by the
/// live DB settings on every request: a PUT is visible to the very next
/// GET (no restart or rebuild), and re-enabling restores the tools.
#[tokio::test]
async fn ai_tools_manifest_reflects_put_immediately_and_restores() {
  let fx = make_fixture();

  // Enabled with every group on: the full manifest is the baseline.
  let res = put_json(
    &fx.router,
    "/api/settings/ai-tools",
    &json!({"enabled": true}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let baseline = json_body(&res);
  assert_eq!(baseline["enabled"], json!(true));
  let baseline_tools = baseline["tools"].as_array().expect("tools").len();
  assert!(baseline_tools > 0, "there are tools to filter: {baseline}");

  // Disable one group: its tools vanish on the next GET.
  let res = put_json(
    &fx.router,
    "/api/settings/ai-tools",
    &json!({"groups": {"schedule": false}}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = get(&fx.router, "/api/ai/tools").await;
  let filtered = json_body(&res);
  assert_eq!(filtered["enabled"], json!(true));
  assert_eq!(filtered["groups"]["schedule"], json!(false));
  let tools = filtered["tools"].as_array().expect("tools");
  assert!(
    tools.len() < baseline_tools,
    "schedule tools removed: {tools:?}"
  );
  assert!(tools.iter().all(|tool| !tool["path"]
    .as_str()
    .is_some_and(|p| p.starts_with("/api/schedule"))));

  // Disable the feature: `enabled` false and no tools at all, while the
  // stored group map is still echoed.
  let res = put_json(
    &fx.router,
    "/api/settings/ai-tools",
    &json!({"enabled": false}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = get(&fx.router, "/api/ai/tools").await;
  let disabled = json_body(&res);
  assert_eq!(disabled["enabled"], json!(false));
  assert_eq!(disabled["tools"], json!([]));
  assert_eq!(disabled["groups"]["schedule"], json!(false));

  // Re-enable and turn the group back on: the exact baseline returns.
  let res = put_json(
    &fx.router,
    "/api/settings/ai-tools",
    &json!({"enabled": true, "groups": {"schedule": true}}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = get(&fx.router, "/api/ai/tools").await;
  let restored = json_body(&res);
  assert_eq!(restored["enabled"], json!(true));
  assert_eq!(
    restored["tools"], baseline["tools"],
    "re-enabling restores the manifest"
  );
}
