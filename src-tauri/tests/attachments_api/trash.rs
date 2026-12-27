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
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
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

// ---------------------------------------------------------------------------
// Outcome matrix: not-found / living / trashed for every mutation
// ---------------------------------------------------------------------------

/// The service now derives each outcome from the mutation's change count
/// instead of an existence pre-read. Responses and operation-log rows must
/// stay exactly as before in every state: success logs once, refusal logs
/// nothing.
#[tokio::test]
async fn trash_operations_keep_responses_and_log_rows_for_every_state() {
  let fx = make_fixture();
  let created = "2026-01-01T00:00:00.000Z";
  let trashed_at = "2026-02-01T00:00:00.000Z";
  for id in ["sd-living", "rs-living", "pd-living"] {
    seed_attachment(
      &fx.worker,
      id,
      "image/png",
      "image",
      None,
      Some("x.png"),
      Some(b"x"),
      1,
      None,
      created,
    )
    .await;
  }
  for id in ["sd-trashed", "rs-trashed", "pd-trashed"] {
    seed_attachment(
      &fx.worker,
      id,
      "image/png",
      "image",
      None,
      Some("x.png"),
      Some(b"x"),
      1,
      Some(trashed_at),
      created,
    )
    .await;
  }

  // Soft delete: a living row is 200 + one log row; a trashed row is
  // already gone from the living set, so 404 with no log; missing 404.
  let res = send(&fx.router, Method::DELETE, "/api/attachments/sd-living").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res), json!({"ok": true}));
  assert_eq!(
    count_ops(&fx.worker, "attachment.trash", "sd-living").await,
    1
  );
  for id in ["sd-trashed", "sd-missing"] {
    let res = send(
      &fx.router,
      Method::DELETE,
      &format!("/api/attachments/{id}"),
    )
    .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "{id}");
    assert_eq!(
      json_body(&res),
      json!({"error": "Not found", "code": "not_found"}),
      "{id}"
    );
    assert_eq!(
      count_ops(&fx.worker, "attachment.trash", id).await,
      0,
      "{id}"
    );
  }

  // Restore: only a trashed row restores (200 with the record + one log
  // row); a living row or a missing id is 404 with no log.
  let res = send(
    &fx.router,
    Method::POST,
    "/api/attachments/rs-trashed/restore",
  )
  .await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  let body = json_body(&res);
  assert_eq!(body["attachment"]["id"], json!("rs-trashed"));
  assert_eq!(body["attachment"]["deletedAt"], Value::Null);
  assert_eq!(
    count_ops(&fx.worker, "attachment.restore", "rs-trashed").await,
    1
  );
  for id in ["rs-living", "rs-missing"] {
    let res = send(
      &fx.router,
      Method::POST,
      &format!("/api/attachments/{id}/restore"),
    )
    .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "{id}");
    assert_eq!(
      json_body(&res),
      json!({"error": "Not found", "code": "not_found"}),
      "{id}"
    );
    assert_eq!(
      count_ops(&fx.worker, "attachment.restore", id).await,
      0,
      "{id}"
    );
  }

  // Permanent delete accepts any visibility: living and trashed rows both
  // purge with one log row; a missing id is 404 with no log.
  for id in ["pd-living", "pd-trashed"] {
    let res = send(
      &fx.router,
      Method::DELETE,
      &format!("/api/attachments/{id}/permanent?confirm=permanent"),
    )
    .await;
    assert_eq!(res.status, StatusCode::OK, "{id}");
    assert_eq!(json_body(&res), json!({"ok": true}), "{id}");
    assert!(attachment_row(&fx.worker, id).await.is_none(), "{id}");
    assert_eq!(
      count_ops(&fx.worker, "attachment.permanent_delete", id).await,
      1,
      "{id}"
    );
  }
  let res = send(
    &fx.router,
    Method::DELETE,
    "/api/attachments/pd-missing/permanent?confirm=permanent",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
  assert_eq!(
    count_ops(&fx.worker, "attachment.permanent_delete", "pd-missing").await,
    0
  );
}
