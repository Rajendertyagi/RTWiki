use super::*;

#[tokio::test]
async fn patch_page_and_diagram_noop_contracts_and_validation_precedence() {
  let fx = make_fixture();
  let rich_diagram = json!([{
    "type": "diagram",
    "content": [{"type": "text", "text": "graph TD\n  A --> B", "styles": {}}]
  }])
  .to_string();
  let created = create_ok(
    &fx.router,
    json!({"title": "HTTP Noop", "pageType": "rich", "content": rich_diagram}),
  )
  .await;
  let id = created["id"].as_str().expect("id");
  let created_updated_at = created["updatedAt"].as_str().expect("updatedAt");

  // 1. Current identical PATCH /api/pages/{id} -> 200 OK with unchanged version & updatedAt.
  let res_noop = patch_json(
    &fx.router,
    &format!("/api/pages/{id}"),
    &json!({"title": "HTTP Noop", "content": rich_diagram, "version": 1}),
  )
  .await;
  assert_eq!(res_noop.status, StatusCode::OK, "{}", res_noop.body);
  let noop_page = &json_body(&res_noop)["page"];
  assert_eq!(noop_page["version"], json!(1));
  assert_eq!(noop_page["updatedAt"], json!(created_updated_at));

  // 2. Identical PATCH /api/pages/{id}/diagrams/0 -> 200 OK, unchanged version & verbatim content.
  let res_diag_noop = patch_json(
    &fx.router,
    &format!("/api/pages/{id}/diagrams/0"),
    &json!({"version": 1, "source": "graph TD\n  A --> B"}),
  )
  .await;
  assert_eq!(
    res_diag_noop.status,
    StatusCode::OK,
    "{}",
    res_diag_noop.body
  );
  let diag_page = &json_body(&res_diag_noop)["page"];
  assert_eq!(diag_page["version"], json!(1));
  assert_eq!(diag_page["content"], json!(rich_diagram));

  // 3. Real update bumps version to 2, then stale empty & stale identical PATCH -> 409.
  let res_v2 = patch_json(
    &fx.router,
    &format!("/api/pages/{id}"),
    &json!({"title": "HTTP v2", "version": 1}),
  )
  .await;
  assert_eq!(res_v2.status, StatusCode::OK);
  assert_eq!(json_body(&res_v2)["page"]["version"], json!(2));

  let res_stale_empty = patch_json(
    &fx.router,
    &format!("/api/pages/{id}"),
    &json!({"version": 1}),
  )
  .await;
  assert_eq!(res_stale_empty.status, StatusCode::CONFLICT);
  assert_eq!(
    json_body(&res_stale_empty)["code"],
    json!("version_conflict")
  );

  let res_stale_diag = patch_json(
    &fx.router,
    &format!("/api/pages/{id}/diagrams/0"),
    &json!({"version": 1, "source": "graph TD\n  A --> B"}),
  )
  .await;
  assert_eq!(res_stale_diag.status, StatusCode::CONFLICT);

  // 4. Diagram validation precedence:
  //    400 invalid body -> 404 missing page -> 400 malformed index -> 422 malformed content -> 404 out-of-range index -> 409 stale version.
  let res_bad_body = patch_json(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000999/diagrams/bad",
    &json!({"source": "x"}),
  )
  .await;
  assert_eq!(res_bad_body.status, StatusCode::BAD_REQUEST);

  let res_missing_page = patch_json(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000999/diagrams/bad",
    &json!({"version": 1, "source": "x"}),
  )
  .await;
  assert_eq!(res_missing_page.status, StatusCode::NOT_FOUND);

  let res_bad_index = patch_json(
    &fx.router,
    &format!("/api/pages/{id}/diagrams/abc"),
    &json!({"version": 1, "source": "x"}),
  )
  .await;
  assert_eq!(res_bad_index.status, StatusCode::BAD_REQUEST);

  let res_oor_index = patch_json(
    &fx.router,
    &format!("/api/pages/{id}/diagrams/5"),
    &json!({"version": 1, "source": "x"}),
  )
  .await;
  assert_eq!(res_oor_index.status, StatusCode::NOT_FOUND);

  // Malformed stored content -> 422 wins over stale version 1.
  let id_owned = id.to_string();
  fx.worker
    .submit(move |conn| {
      conn.execute(
        "UPDATE pages SET content = '{broken' WHERE id = ?1",
        rusqlite::params![id_owned],
      )?;
      Ok(())
    })
    .await
    .expect("corrupt stored content");
  let res_malformed = patch_json(
    &fx.router,
    &format!("/api/pages/{id}/diagrams/0"),
    &json!({"version": 1, "source": "x"}),
  )
  .await;
  assert_eq!(res_malformed.status, StatusCode::UNPROCESSABLE_ENTITY);

  fx.worker.close(TIMEOUT).await;
}
