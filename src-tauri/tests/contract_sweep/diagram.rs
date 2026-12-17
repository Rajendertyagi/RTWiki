use super::*;

// ---------------------------------------------------------------------------
// Diagram routes envelope (exact bodies in diagram_api.rs)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sweep_diagram_routes_envelope() {
  let fx = make_fixture();
  let r = &fx.router;

  let page = create_ok(
    r,
    json!({
      "title": "Sweep Diagrams",
      "content": json!([{"type": "diagram", "content": "graph TD\n A --> B"}]).to_string()
    }),
  )
  .await;
  let id = page["id"].as_str().expect("id").to_string();
  let version = page["version"].as_i64().expect("version");

  let res = get(r, &format!("/api/pages/{id}/diagrams")).await;
  assert_ok(&res, StatusCode::OK, true, "GET diagrams");
  assert_eq!(json_body(&res)["total"], json!(1));
  let res = get(r, &format!("/api/pages/{id}/diagrams/0")).await;
  assert_ok(&res, StatusCode::OK, true, "GET diagram 0");
  let res = get(r, &format!("/api/pages/{id}/diagrams/abc")).await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "GET diagram bad index");
  let res = get(r, &format!("/api/pages/{id}/diagrams/9")).await;
  assert_error(
    &res,
    StatusCode::NOT_FOUND,
    true,
    "GET diagram out of range",
  );
  let res = get(r, &format!("/api/pages/{MISSING}/diagrams")).await;
  assert_error(
    &res,
    StatusCode::NOT_FOUND,
    true,
    "GET diagrams missing page",
  );

  let res = patch_json(
    r,
    &format!("/api/pages/{id}/diagrams/0"),
    &json!({"version": version, "source": "graph LR\n A --> B"}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "PATCH diagram");
  let res = patch_json(
    r,
    &format!("/api/pages/{id}/diagrams/0"),
    &json!({"version": version, "source": "stale"}),
  )
  .await;
  assert_error(&res, StatusCode::CONFLICT, true, "PATCH diagram stale");
  let res = patch_json(
    r,
    &format!("/api/pages/{id}/diagrams/0"),
    &json!({"source": "x"}),
  )
  .await;
  assert_error(
    &res,
    StatusCode::BAD_REQUEST,
    true,
    "PATCH diagram invalid body",
  );
}
