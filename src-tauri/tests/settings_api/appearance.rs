use super::*;

// ---------------------------------------------------------------------------
// Appearance
// ---------------------------------------------------------------------------

#[tokio::test]
async fn appearance_listing_merge_and_validation() {
  let fx = make_fixture();
  let res = get(&fx.router, "/api/settings/appearance").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({
      "themeId": "default",
      "colorScheme": "auto",
      "themes": [
        {"id": "classic-indigo", "name": "Classic Indigo"},
        {"id": "default", "name": "Default"},
        {"id": "mono-zinc", "name": "Mono Zinc"},
      ]
    })
  );

  // Partial updates merge.
  let res = put_json(
    &fx.router,
    "/api/settings/appearance",
    &json!({"colorScheme": "dark"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"themeId": "default", "colorScheme": "dark"})
  );
  let res = put_json(
    &fx.router,
    "/api/settings/appearance",
    &json!({"themeId": "mono-zinc"}),
  )
  .await;
  assert_eq!(
    json_body(&res),
    json!({"themeId": "mono-zinc", "colorScheme": "dark"})
  );
  assert_eq!(
    stored_setting(&fx.worker, "appearance.themeId")
      .await
      .as_deref(),
    Some("\"mono-zinc\"")
  );

  for (body, message) in [
    (json!({"themeId": "Bad Theme"}), "Invalid theme id"),
    (json!({"themeId": ""}), "Invalid theme id"),
    (json!({"themeId": null}), "Invalid theme id"),
    (json!({"themeId": 5}), "Invalid theme id"),
    (
      json!({"colorScheme": "neon"}),
      "colorScheme must be one of: auto, light, dark",
    ),
    (
      json!({"colorScheme": null}),
      "colorScheme must be one of: auto, light, dark",
    ),
    (json!({"themeId": "no-such-theme"}), "Unknown theme"),
    // The filesystem-backed theme check runs before the write, so the
    // otherwise-valid scheme in the same body is not stored either.
    (
      json!({"themeId": "no-such-theme", "colorScheme": "light"}),
      "Unknown theme",
    ),
  ] {
    let res = put_json(&fx.router, "/api/settings/appearance", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
      json_body(&res),
      json!({"error": message, "code": "invalid_request"}),
      "{body}"
    );
  }
  // Every refusal happened before any write: the stored pair is still the
  // last successful update.
  assert_eq!(
    stored_setting(&fx.worker, "appearance.themeId")
      .await
      .as_deref(),
    Some("\"mono-zinc\"")
  );
  assert_eq!(
    stored_setting(&fx.worker, "appearance.colorScheme")
      .await
      .as_deref(),
    Some("\"dark\"")
  );

  // A saved theme whose file is gone falls back on read (the
  // available-set read), without touching the stored row.
  seed_setting(&fx.worker, "appearance.themeId", "\"ghost\"").await;
  let res = get(&fx.router, "/api/settings/appearance").await;
  assert_eq!(json_body(&res)["themeId"], json!("default"));
  assert_eq!(
    stored_setting(&fx.worker, "appearance.themeId")
      .await
      .as_deref(),
    Some("\"ghost\"")
  );
}
