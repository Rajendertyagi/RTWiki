use super::*;

// ---------------------------------------------------------------------------
// JSON body reader (direct unit tests of the shared reader fn;
// no migrated POST route exists this round)
// ---------------------------------------------------------------------------

fn json_request(content_type: Option<&str>, body: &str, extra: &[(&str, &str)]) -> Request<Body> {
  let mut builder = Request::builder().method(Method::POST).uri("/echo");
  if let Some(ct) = content_type {
    builder = builder.header(header::CONTENT_TYPE, ct);
  }
  for (name, value) in extra {
    builder = builder.header(*name, *value);
  }
  builder
    .body(Body::from(body.to_string()))
    .expect("build request")
}

async fn reader_status(
  result: rtwiki_lib::http::middleware::JsonBodyResult,
) -> (StatusCode, String) {
  match result {
    Ok(_) => (StatusCode::OK, String::new()),
    Err(response) => {
      let status = response.status();
      let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .expect("collect refusal");
      (status, String::from_utf8_lossy(&bytes).into_owned())
    }
  }
}

#[tokio::test]
async fn json_reader_media_type_and_errors() {
  // Mirrors tests/json-body-media-type.test.ts.
  let (status, _) = reader_status(
    read_json_with_limit(json_request(Some("application/json"), "{}", &[]), 1024).await,
  )
  .await;
  assert_eq!(status, StatusCode::OK);

  let (status, _) = reader_status(
    read_json_with_limit(
      json_request(Some("application/json;charset=utf-8"), "{}", &[]),
      1024,
    )
    .await,
  )
  .await;
  assert_eq!(status, StatusCode::OK);

  let (status, _) = reader_status(
    read_json_with_limit(
      json_request(Some("application/vnd.api+json"), "{}", &[]),
      1024,
    )
    .await,
  )
  .await;
  assert_eq!(status, StatusCode::OK);

  let (status, body) =
    reader_status(read_json_with_limit(json_request(Some("text/plain"), "{}", &[]), 1024).await)
      .await;
  assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(
    serde_json::from_str::<Value>(&body).unwrap(),
    json!({"error": "Content-Type must be application/json", "code": "unsupported_media_type"})
  );

  let (status, _) =
    reader_status(read_json_with_limit(json_request(None, "{}", &[]), 1024).await).await;
  assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

  // Media type reported before size.
  let (status, _) = reader_status(
    read_json_with_limit(
      json_request(Some("text/plain"), "x", &[("content-length", "99999")]),
      1024,
    )
    .await,
  )
  .await;
  assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

  // Empty and malformed bodies.
  let (status, body) = reader_status(
    read_json_with_limit(json_request(Some("application/json"), "", &[]), 1024).await,
  )
  .await;
  assert_eq!(status, StatusCode::BAD_REQUEST);
  assert_eq!(
    serde_json::from_str::<Value>(&body).unwrap(),
    json!({"error": "Empty request body", "code": "invalid_request"})
  );

  let (status, body) = reader_status(
    read_json_with_limit(
      json_request(Some("application/json"), "{not json", &[]),
      1024,
    )
    .await,
  )
  .await;
  assert_eq!(status, StatusCode::BAD_REQUEST);
  assert_eq!(
    serde_json::from_str::<Value>(&body).unwrap(),
    json!({"error": "Invalid JSON", "code": "invalid_request"})
  );
}

#[tokio::test]
async fn json_reader_byte_ceiling() {
  // Streamed ceiling with a tiny test limit.
  let big = "{\"a\":\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"}";
  let (status, body) =
    reader_status(read_json_with_limit(json_request(Some("application/json"), big, &[]), 16).await)
      .await;
  assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
  assert_eq!(
    serde_json::from_str::<Value>(&body).unwrap(),
    json!({"error": "Request body too large", "code": "payload_too_large"})
  );

  // Declared Content-Length over the ceiling refuses before reading.
  let (status, _) = reader_status(
    read_json_with_limit(
      json_request(
        Some("application/json"),
        "{}",
        &[("content-length", "99999")],
      ),
      1024,
    )
    .await,
  )
  .await;
  assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}
