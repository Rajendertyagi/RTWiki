use super::*;
use rtwiki_lib::core::error::ApiErrorCode;
use std::path::PathBuf;

fn fixture_path() -> PathBuf {
  PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    .join("tests")
    .join("fixtures")
    .join("error-catalog.json")
}

#[test]
fn api_error_code_catalog_matches_golden_fixture() {
  let codes: Vec<&str> = ApiErrorCode::ALL.iter().map(|code| code.as_str()).collect();
  let path = fixture_path();

  if std::env::var("UPDATE_ERROR_CATALOG").as_deref() == Ok("1") {
    let serialized = serde_json::to_string_pretty(&codes).expect("serialize error catalog");
    std::fs::write(&path, format!("{serialized}\n")).expect("write error catalog fixture");
    return;
  }

  let raw = std::fs::read_to_string(&path).expect("read error-catalog.json fixture");
  let expected: Vec<String> = serde_json::from_str(&raw).expect("parse error-catalog.json");
  let actual: Vec<String> = codes.iter().map(|s| (*s).to_string()).collect();
  assert_eq!(
    actual, expected,
    "ApiErrorCode::ALL drifted from tests/fixtures/error-catalog.json; regenerate deliberately with UPDATE_ERROR_CATALOG=1"
  );

  for code in ApiErrorCode::ALL {
    let encoded = serde_json::to_value(code).expect("serialize ApiErrorCode");
    assert_eq!(
      encoded.as_str(),
      Some(code.as_str()),
      "serde mismatch for {code:?}"
    );
    let decoded: ApiErrorCode = serde_json::from_value(encoded).expect("deserialize ApiErrorCode");
    assert_eq!(decoded, *code, "round-trip mismatch for {code:?}");
  }
}

#[tokio::test]
async fn real_route_error_responses_carry_typed_api_error_codes() {
  let fx = make_fixture();
  let r = &fx.router;

  // 404 not_found
  let res = get(r, &format!("/api/pages/{MISSING}")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res)["code"], json!("not_found"));

  // 405 method_not_allowed on diagnostics root
  let res = get(r, "/api/client-errors").await;
  assert_eq!(res.status, StatusCode::METHOD_NOT_ALLOWED);
  assert_eq!(json_body(&res)["code"], json!("method_not_allowed"));

  // 415 unsupported_media_type on JSON route
  let res = send(
    r,
    Method::POST,
    &url("/api/pages"),
    Some("text/plain"),
    "hi",
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(json_body(&res)["code"], json!("unsupported_media_type"));

  // 415 wrong_media_type on import multipart route
  let res = send(
    r,
    Method::POST,
    &url("/api/import"),
    Some("application/json"),
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(json_body(&res)["code"], json!("wrong_media_type"));

  // 409 version_conflict on stale PATCH
  let page = create_ok(r, json!({"title": "CAS Probe"})).await;
  let id = page["id"].as_str().expect("id");
  let res = patch_json(
    r,
    &format!("/api/pages/{id}"),
    &json!({"title": "V2", "version": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK);
  let res = patch_json(
    r,
    &format!("/api/pages/{id}"),
    &json!({"title": "Stale", "version": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::CONFLICT);
  assert_eq!(json_body(&res)["code"], json!("version_conflict"));

  // 400 confirmation_required on permanent delete
  let res = delete(r, &format!("/api/pages/{id}/permanent")).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res)["code"], json!("confirmation_required"));

  // 500 internal_error envelope
  let internal = rtwiki_lib::core::error::internal_error_response();
  assert_eq!(internal.status(), StatusCode::INTERNAL_SERVER_ERROR);
  let bytes = axum::body::to_bytes(internal.into_body(), 4096)
    .await
    .expect("bytes");
  let body: Value = serde_json::from_slice(&bytes).expect("json");
  assert_eq!(body["code"], json!("internal_error"));
}
