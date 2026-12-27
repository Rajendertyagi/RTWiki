use super::*;

// ---------------------------------------------------------------------------
// /health
// ---------------------------------------------------------------------------

#[tokio::test]
async fn health_exact_shape() {
  let fx = make_fixture(true);
  let res = get(&fx.router, "/health").await;
  assert_eq!(res.status, StatusCode::OK);
  let body = json_body(&res);
  assert_eq!(body.get("status").and_then(Value::as_str), Some("ok"));
  assert_eq!(body.get("app").and_then(Value::as_str), Some("RTWiki"));
  assert_eq!(body.get("version").and_then(Value::as_str), Some("0.1.0"));
  assert_eq!(body["db"].get("ready").and_then(Value::as_bool), Some(true));
  let time = body
    .get("time")
    .and_then(Value::as_str)
    .expect("time string");
  assert!(
    chrono::DateTime::parse_from_rfc3339(time).is_ok(),
    "time must be ISO-8601: {time}"
  );
  // Key order as Bun's literal: status, app, version, db, time.
  let keys: Vec<&str> = body
    .as_object()
    .unwrap()
    .keys()
    .map(String::as_str)
    .collect();
  assert_eq!(keys, ["status", "app", "version", "db", "time"]);

  // Non-GET falls through to notFound, as Bun; HEAD answers like GET.
  let res = send(
    &fx.router,
    Method::POST,
    &format!("{ORIGIN}/health"),
    &[("host", HOST)],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
  let res = send(
    &fx.router,
    Method::HEAD,
    &format!("{ORIGIN}/health"),
    &[("host", HOST)],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::OK);
}
