use super::*;

#[tokio::test]
async fn patch_rich_diagram_preserves_form_and_props() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let before = get_page_ok(&fx.router, &page_id).await;
  let version = before["version"].as_i64().expect("version");

  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "1"),
    &json!({"version": version, "source": "graph LR\n  P --> Q", "language": "graphviz"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let updated = json_body(&res)["page"].clone();
  assert_eq!(updated["version"], json!(version + 1));

  let blocks: Value =
    serde_json::from_str(updated["content"].as_str().expect("content")).expect("content parses");
  // Untouched bare-string block keeps its form and props.
  assert_eq!(blocks[0]["content"], json!("@startuml\nA --> B"));
  assert_eq!(
    blocks[0]["props"],
    json!({"language": "plantuml", "backgroundColor": "red"})
  );
  // Edited PlainContent[] block is now one text node with the new language.
  assert_eq!(
    blocks[1]["children"][0]["content"],
    json!([{"type": "text", "text": "graph LR\n  P --> Q", "styles": {}}])
  );
  assert_eq!(
    blocks[1]["children"][0]["props"],
    json!({"language": "graphviz"})
  );

  // The pre-edit snapshot is the newest revision (shared update path).
  let res = get(&fx.router, &format!("/api/pages/{page_id}/revisions")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let revisions_body = json_body(&res);
  let revisions = revisions_body["revisions"].as_array().expect("revisions");
  assert_eq!(revisions[0]["content"], before["content"]);

  // Omitting language leaves the stored language unchanged.
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "0"),
    &json!({"version": version + 1, "source": "@startuml\nC --> D"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let blocks: Value = serde_json::from_str(
    json_body(&res)["page"]["content"]
      .as_str()
      .expect("content"),
  )
  .expect("content parses");
  assert_eq!(
    blocks[0]["props"],
    json!({"language": "plantuml", "backgroundColor": "red"})
  );
  assert_eq!(blocks[0]["content"], json!("@startuml\nC --> D"));
}

#[tokio::test]
async fn patch_diagram_page_v2_and_v1_rewrite() {
  let fx = make_fixture();

  let v2 = create_ok(
    &fx.router,
    json!({
      "title": "V2",
      "pageType": "diagram",
      "content": json!({
        "version": 2,
        "type": "diagram",
        "blocks": [
          {"id": "a", "source": "first"},
          {"id": "b", "source": "second", "language": "graphviz"}
        ]
      }).to_string()
    }),
  )
  .await;
  let v2_id = v2["id"].as_str().expect("id").to_string();
  let v2_version = v2["version"].as_i64().expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&v2_id, "1"),
    &json!({"version": v2_version, "source": "second updated", "language": "plantuml"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let content: Value = serde_json::from_str(
    json_body(&res)["page"]["content"]
      .as_str()
      .expect("content"),
  )
  .expect("content parses");
  assert_eq!(
    content,
    json!({
      "version": 2,
      "type": "diagram",
      "blocks": [
        {"id": "a", "source": "first"},
        {"id": "b", "source": "second updated", "language": "plantuml"}
      ]
    })
  );

  // A single-block v2 diagram page updates in place preserving its block id.
  let single = create_ok(
    &fx.router,
    json!({
      "title": "Single Block",
      "pageType": "diagram",
      "content": json!({
        "version": 2,
        "type": "diagram",
        "blocks": [{"id": "main", "source": "graph TD\n A --> B"}]
      }).to_string()
    }),
  )
  .await;
  let single_id = single["id"].as_str().expect("id").to_string();
  let single_version = single["version"].as_i64().expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&single_id, "0"),
    &json!({"version": single_version, "source": "graph LR\n X --> Y"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let content: Value = serde_json::from_str(
    json_body(&res)["page"]["content"]
      .as_str()
      .expect("content"),
  )
  .expect("content parses");
  assert_eq!(
    content,
    json!({
      "version": 2,
      "type": "diagram",
      "blocks": [{"id": "main", "source": "graph LR\n X --> Y"}]
    })
  );
}

#[tokio::test]
async fn patch_stale_version_answers_409_and_changes_nothing() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let before = get_page_ok(&fx.router, &page_id).await;
  let version = before["version"].as_i64().expect("version");

  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "0"),
    &json!({"version": version, "source": "updated"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let after_first = get_page_ok(&fx.router, &page_id).await;

  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "0"),
    &json!({"version": version, "source": "stale write"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::CONFLICT, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": CONFLICT_MESSAGE, "code": "version_conflict"})
  );

  // Nothing was written by the stale attempt.
  let after_stale = get_page_ok(&fx.router, &page_id).await;
  assert_eq!(after_stale["content"], after_first["content"]);
  assert_eq!(after_stale["version"], after_first["version"]);
}
