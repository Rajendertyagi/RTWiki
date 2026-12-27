use super::*;

#[tokio::test]
async fn sweep_deferred_routes_answer_bun_not_found() {
  let fx = make_fixture();
  let r = &fx.router;

  // Phase 7 routes are mounted now: their shared envelope and Bun's
  // pre-parse refusals are exercised here; exact bodies live in
  // `attachments_api.rs` / `import_api.rs`.
  let res = post_json(r, "/api/attachments", &json!({})).await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "POST /api/attachments");
  assert_eq!(
    json_body(&res),
    json!({"error": "No file provided", "code": "invalid_request"})
  );

  let res = get(r, &format!("/api/attachments/{MISSING}/markdown")).await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "GET attachment markdown");
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );

  for path in [
    "/api/import",
    "/api/import/preview",
    "/api/import/file-note-revision",
  ] {
    let res = post_json(r, path, &json!({})).await;
    assert_error(
      &res,
      StatusCode::UNSUPPORTED_MEDIA_TYPE,
      true,
      &format!("POST {path}"),
    );
    assert_eq!(
      json_body(&res),
      json!({"error": "This endpoint accepts a multipart file upload.", "code": "wrong_media_type"})
    );
  }
  let res = post_json(r, "/api/import/confirm", &json!({})).await;
  assert_error(
    &res,
    StatusCode::BAD_REQUEST,
    true,
    "POST /api/import/confirm",
  );
  assert_eq!(json_body(&res)["code"], json!("invalid_field"));
  // Discard is idempotent: an unknown preview id is a successful no-op.
  let res = delete(r, &format!("/api/import/preview/{MISSING}")).await;
  assert_ok(&res, StatusCode::OK, true, "DELETE import preview");
  assert_eq!(json_body(&res), json!({"ok": true}));

  // Phase 8 (backup/restore lifecycle): all five routes are mounted after
  // Round B (covered by `backup_api.rs` and `backup_restore.rs`). Restore is
  // token-gated before anything else, so the unauthenticated sweep request
  // is a 403 -- never a 404 and never a destructive action.
  let res = post_json(r, "/api/backup/restore", &json!({})).await;
  // Exempt specialized restore preflight envelope (no top-level ApiErrorCode).
  assert_eq!(
    res.status,
    StatusCode::FORBIDDEN,
    "POST /api/backup/restore (Phase 8): {}",
    res.body
  );
  assert_eq!(header_str(&res, "cache-control"), Some("no-store"));
  assert_eq!(
    json_body(&res),
    json!({
      "ok": false,
      "error": "Invalid shutdown token",
      "reason": { "kind": "invalid-shutdown-token", "message": "Invalid shutdown token" }
    })
  );
}
