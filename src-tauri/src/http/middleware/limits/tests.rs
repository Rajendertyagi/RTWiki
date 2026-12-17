//! Tests for the shared JSON reader.

use super::*;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, Request as HttpRequest, StatusCode};

fn request(content_type: Option<&str>, body: &'static str) -> Request<Body> {
  let mut builder = HttpRequest::builder().method("POST").uri("/echo");
  if let Some(ct) = content_type {
    builder = builder.header(header::CONTENT_TYPE, ct);
  }
  builder.body(Body::from(body)).expect("build request")
}

async fn status_of(result: JsonBodyResult) -> StatusCode {
  match result {
    Ok(_) => StatusCode::OK,
    Err(response) => response.status(),
  }
}

#[tokio::test]
async fn media_type_gate() {
  assert_eq!(
    status_of(read_json_with_limit(request(Some("application/json"), "{}"), 1024).await).await,
    StatusCode::OK
  );
  assert_eq!(
    status_of(
      read_json_with_limit(request(Some("application/json;charset=utf-8"), "{}"), 1024).await
    )
    .await,
    StatusCode::OK
  );
  assert_eq!(
    status_of(
      read_json_with_limit(request(Some("application/vnd.api+json"), "{}"), 1024).await
    )
    .await,
    StatusCode::OK
  );
  assert_eq!(
    status_of(
      read_json_with_limit(request(Some("APPLICATION/JSON; Charset=UTF-8"), "{}"), 1024).await
    )
    .await,
    StatusCode::OK
  );
  for ct in ["text/plain", "application/x-www-form-urlencoded"] {
    assert_eq!(
      status_of(read_json_with_limit(request(Some(ct), "{}"), 1024).await).await,
      StatusCode::UNSUPPORTED_MEDIA_TYPE,
      "{ct}"
    );
  }
  assert_eq!(
    status_of(read_json_with_limit(request(None, "{}"), 1024).await).await,
    StatusCode::UNSUPPORTED_MEDIA_TYPE
  );
}

#[tokio::test]
async fn media_type_reported_before_size() {
  let req = HttpRequest::builder()
    .method("POST")
    .uri("/echo")
    .header(header::CONTENT_TYPE, "text/plain")
    .header(header::CONTENT_LENGTH, "99999")
    .body(Body::from("x"))
    .expect("build request");
  assert_eq!(
    status_of(read_json_with_limit(req, 1024).await).await,
    StatusCode::UNSUPPORTED_MEDIA_TYPE
  );
}

#[tokio::test]
async fn empty_and_invalid_bodies() {
  assert_eq!(
    status_of(read_json_with_limit(request(Some("application/json"), ""), 1024).await).await,
    StatusCode::BAD_REQUEST
  );
  assert_eq!(
    status_of(read_json_with_limit(request(Some("application/json"), "{not json"), 1024).await)
      .await,
    StatusCode::BAD_REQUEST
  );
}

#[tokio::test]
async fn byte_ceiling_enforced() {
  let big = "{\"a\":\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"}";
  assert_eq!(
    status_of(read_json_with_limit(request(Some("application/json"), big), 16).await).await,
    StatusCode::PAYLOAD_TOO_LARGE
  );
  // Declared length over the ceiling refuses before reading.
  let req = HttpRequest::builder()
    .method("POST")
    .uri("/echo")
    .header(header::CONTENT_TYPE, "application/json")
    .header(header::CONTENT_LENGTH, "99999")
    .body(Body::from("{}"))
    .expect("build request");
  assert_eq!(
    status_of(read_json_with_limit(req, 1024).await).await,
    StatusCode::PAYLOAD_TOO_LARGE
  );
}

#[tokio::test]
async fn content_length_number_forms() {
  // JS `Number()` forms: `2e3` = 2000 and `0x10000` = 65536 both
  // exceed a 1024 ceiling and refuse before reading, even though
  // the actual body is tiny; `0x10` = 16 and `1e3` = 1000 pass
  // the precheck and the body parses.
  for (declared, expected) in [
    ("2e3", StatusCode::PAYLOAD_TOO_LARGE),
    ("0x10000", StatusCode::PAYLOAD_TOO_LARGE),
    ("0x10", StatusCode::OK),
    ("1e3", StatusCode::OK),
  ] {
    let req = HttpRequest::builder()
      .method("POST")
      .uri("/echo")
      .header(header::CONTENT_TYPE, "application/json")
      .header(header::CONTENT_LENGTH, declared)
      .body(Body::from("{}"))
      .expect("build request");
    assert_eq!(
      status_of(read_json_with_limit(req, 1024).await).await,
      expected,
      "Content-Length: {declared}"
    );
  }
}

#[tokio::test]
async fn valid_multibyte_utf8_parses_in_place() {
  // The common path parses straight from the collected Bytes; valid
  // multi-byte UTF-8 must round-trip unchanged.
  let req = HttpRequest::builder()
    .method("POST")
    .uri("/echo")
    .header(header::CONTENT_TYPE, "application/json")
    .body(Body::from("{\"a\":\"héllo \u{2713}\"}"))
    .expect("build request");
  let value = read_json_with_limit(req, 1024)
    .await
    .expect("valid UTF-8 must parse");
  assert_eq!(value, serde_json::json!({"a": "héllo \u{2713}"}));
}

#[tokio::test]
async fn invalid_utf8_inside_string_parses_with_replacement() {
  // Bun's `c.req.text()` TextDecoder replaces invalid bytes with
  // U+FFFD; inside a JSON string that still parses. Structurally
  // invalid bytes still answer 400 Invalid JSON.
  let mut body = b"{\"a\":\"".to_vec();
  body.push(0xFF);
  body.extend_from_slice(b"\"}");
  let req = HttpRequest::builder()
    .method("POST")
    .uri("/echo")
    .header(header::CONTENT_TYPE, "application/json")
    .body(Body::from(body))
    .expect("build request");
  let value = read_json_with_limit(req, 1024)
    .await
    .expect("in-string invalid UTF-8 must parse with replacement");
  assert_eq!(value, serde_json::json!({"a": "\u{FFFD}"}));

  let req = HttpRequest::builder()
    .method("POST")
    .uri("/echo")
    .header(header::CONTENT_TYPE, "application/json")
    .body(Body::from(vec![0xFFu8, 0xFE]))
    .expect("build request");
  assert_eq!(
    status_of(read_json_with_limit(req, 1024).await).await,
    StatusCode::BAD_REQUEST
  );
}
