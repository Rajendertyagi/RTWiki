use super::*;

// ---------------------------------------------------------------------------
// Soft delete / restore / permanent delete
// ---------------------------------------------------------------------------

#[tokio::test]
async fn soft_delete_hides_but_preserves_bytes_then_restore() {
  let fx = make_fixture();
  let png: &[u8] = b"png-bytes-to-keep";
  seed_attachment(
    &fx.worker,
    "att1",
    "image/png",
    "image",
    None,
    Some("keep.png"),
    Some(png),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;

  let res = send(&fx.router, Method::DELETE, "/api/attachments/att1").await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  assert_eq!(json_body(&res), json!({"ok": true}));

  // Bytes preserved, deleted_at set.
  let (data, deleted_at) = attachment_row(&fx.worker, "att1").await.expect("row kept");
  assert_eq!(data.as_deref(), Some(png));
  assert!(deleted_at.is_some());

  // Invisible to ordinary reads; visible in trash.
  let res = get(&fx.router, "/api/attachments/att1").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  let res = get(&fx.router, "/api/attachments/trash").await;
  let trash = json_body(&res);
  assert_eq!(trash["attachments"][0]["id"], json!("att1"));
  assert!(trash["attachments"][0]["deletedAt"].is_string());

  // Operation logged.
  let ops = count_ops(&fx.worker, "attachment.trash", "att1").await;
  assert_eq!(ops, 1);

  // Restore brings it back with the same bytes.
  let res = send(&fx.router, Method::POST, "/api/attachments/att1/restore").await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  let body = json_body(&res);
  assert_eq!(body["attachment"]["id"], json!("att1"));
  assert_eq!(body["attachment"]["deletedAt"], Value::Null);
  let res = get(&fx.router, "/api/attachments/att1").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(res.body, png);
  assert_eq!(count_ops(&fx.worker, "attachment.restore", "att1").await, 1);

  // Second soft delete of a missing id, and restore of a living id: 404.
  let res = send(&fx.router, Method::DELETE, "/api/attachments/nope").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
  let res = send(&fx.router, Method::POST, "/api/attachments/att1/restore").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn permanent_delete_requires_confirm_and_purges() {
  let fx = make_fixture();
  seed_attachment(
    &fx.worker,
    "att1",
    "image/png",
    "image",
    None,
    Some("x.png"),
    Some(b"x"),
    1,
    Some("2026-02-01T00:00:00.000Z"),
    "2026-01-01T00:00:00.000Z",
  )
  .await;

  // No confirm: 400 with code, row untouched.
  let res = send(
    &fx.router,
    Method::DELETE,
    "/api/attachments/att1/permanent",
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Confirmation required", "code": "confirmation_required"})
  );
  assert!(attachment_row(&fx.worker, "att1").await.is_some());

  // Confirm on a missing id: 404 (confirm check passes first).
  let res = send(
    &fx.router,
    Method::DELETE,
    "/api/attachments/nope/permanent?confirm=permanent",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);

  // Confirm purges row + bytes and logs.
  let res = send(
    &fx.router,
    Method::DELETE,
    "/api/attachments/att1/permanent?confirm=permanent",
  )
  .await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  assert_eq!(json_body(&res), json!({"ok": true}));
  assert!(attachment_row(&fx.worker, "att1").await.is_none());
  assert_eq!(
    count_ops(&fx.worker, "attachment.permanent_delete", "att1").await,
    1
  );
}

#[tokio::test]
async fn permanent_delete_percent_decoded_confirm() {
  // Hono `c.req.query('confirm')` percent-decodes the key (and the
  // value), so `con%66irm=permanent` must pass the permanent-delete
  // gate exactly as the plain form does; a wrong value still refuses.
  let fx = make_fixture();
  seed_attachment(
    &fx.worker,
    "att-enc",
    "image/png",
    "image",
    None,
    Some("x.png"),
    Some(b"x"),
    1,
    Some("2026-02-01T00:00:00.000Z"),
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker,
    "att-plain",
    "image/png",
    "image",
    None,
    Some("y.png"),
    Some(b"y"),
    1,
    Some("2026-02-01T00:00:00.000Z"),
    "2026-01-01T00:00:00.000Z",
  )
  .await;

  // Wrong value: refused, row untouched.
  let res = send(
    &fx.router,
    Method::DELETE,
    "/api/attachments/att-enc/permanent?confirm=wrong",
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Confirmation required", "code": "confirmation_required"})
  );
  assert!(attachment_row(&fx.worker, "att-enc").await.is_some());

  // Percent-decoded key: accepted, row purged.
  let res = send(
    &fx.router,
    Method::DELETE,
    "/api/attachments/att-enc/permanent?con%66irm=permanent",
  )
  .await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  assert_eq!(json_body(&res), json!({"ok": true}));
  assert!(attachment_row(&fx.worker, "att-enc").await.is_none());

  // Plain form still works.
  let res = send(
    &fx.router,
    Method::DELETE,
    "/api/attachments/att-plain/permanent?confirm=permanent",
  )
  .await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  assert_eq!(json_body(&res), json!({"ok": true}));
  assert!(attachment_row(&fx.worker, "att-plain").await.is_none());
}
