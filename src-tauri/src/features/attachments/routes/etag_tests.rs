use super::super::read::serve_bytes;
use super::*;
use crate::core::db::DbWorker;
use crate::core::logging::{create_console_logger, LogContext, Logger, SharedLogger};
use crate::features::attachments::models::DOCUMENT_CONTENT_SECURITY_POLICY;
use crate::features::attachments::{repo, service};
use axum::http::{HeaderValue, Method, StatusCode};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
struct CapturingLogger(Arc<Mutex<Vec<String>>>);

impl CapturingLogger {
  fn events(&self) -> Vec<String> {
    self.0.lock().expect("lock").clone()
  }
  fn shared(&self) -> SharedLogger {
    Arc::new(self.clone())
  }
}

impl Logger for CapturingLogger {
  fn info(&self, _m: &str, _c: LogContext<'_>) {}
  fn warn(&self, _m: &str, _c: LogContext<'_>) {}
  fn error(&self, message: &str, _c: LogContext<'_>) {
    self.0.lock().expect("lock").push(message.to_string());
  }
}

fn headers_with(values: &[&[u8]]) -> HeaderMap {
  let mut map = HeaderMap::new();
  for raw in values {
    map.append(
      header::IF_NONE_MATCH,
      HeaderValue::from_bytes(raw).expect("valid http header bytes"),
    );
  }
  map
}

#[test]
fn if_none_match_rfc9110_byte_oriented_rules() {
  let tag = b"att-123";

  // Strong, weak, wildcard, OWS, multiple headers, embedded commas, empty members.
  assert!(if_none_match_matches(&headers_with(&[b"\"att-123\""]), tag));
  assert!(if_none_match_matches(
    &headers_with(&[b"W/\"att-123\""]),
    tag
  ));
  assert!(if_none_match_matches(&headers_with(&[b"*"]), tag));
  assert!(if_none_match_matches(&headers_with(&[b" \t * \t "]), tag));
  assert!(if_none_match_matches(
    &headers_with(&[b"\"other\", W/\"att-123\""]),
    tag
  ));
  assert!(if_none_match_matches(
    &headers_with(&[b"\"other\"", b"\"att-123\""]),
    tag
  ));
  assert!(if_none_match_matches(
    &headers_with(&[b"\"a,b\", \"att-123\""]),
    tag
  ));
  assert!(if_none_match_matches(&headers_with(&[b"\"a,b\""]), b"a,b"));
  assert!(if_none_match_matches(
    &headers_with(&[b" , , \"other\" , , W/\"att-123\" , "]),
    tag
  ));
  assert!(if_none_match_matches(
    &headers_with(&[b"", b"\"att-123\""]),
    tag
  ));
  assert!(if_none_match_matches(
    &headers_with(&[b"\"att-123\"", b""]),
    tag
  ));

  // Valid non-UTF-8 obs-text bytes (0x80..=0xFF) in opaque-tag.
  assert!(if_none_match_matches(
    &headers_with(&[b"\"\xff\xfe\", \"att-123\""]),
    tag
  ));
  assert!(if_none_match_matches(
    &headers_with(&[b"W/\"\x80\xff\""]),
    b"\x80\xff"
  ));

  // Non-matching valid headers.
  assert!(!if_none_match_matches(&HeaderMap::new(), tag));
  assert!(!if_none_match_matches(&headers_with(&[b"\"other\""]), tag));
  assert!(!if_none_match_matches(&headers_with(&[b"\"\""]), tag));
  assert!(!if_none_match_matches(
    &headers_with(&[b"\"a,att-123\""]),
    tag
  ));
  assert!(!if_none_match_matches(&headers_with(&[b"   "]), tag));

  // Mixed wildcard/tag lists MUST be rejected (even when tag precedes '*').
  assert!(!if_none_match_matches(
    &headers_with(&[b"*, \"att-123\""]),
    tag
  ));
  assert!(!if_none_match_matches(
    &headers_with(&[b"\"att-123\", *"]),
    tag
  ));
  assert!(!if_none_match_matches(
    &headers_with(&[b"*", b"\"att-123\""]),
    tag
  ));
  assert!(!if_none_match_matches(
    &headers_with(&[b"\"att-123\"", b"*"]),
    tag
  ));
  assert!(!if_none_match_matches(&headers_with(&[b"*, *"]), tag));
  assert!(!if_none_match_matches(&headers_with(&[b"*", b"*"]), tag));
  assert!(!if_none_match_matches(&headers_with(&[b"*", b""]), tag));
  assert!(!if_none_match_matches(&headers_with(&[b"", b"*"]), tag));
  assert!(!if_none_match_matches(&headers_with(&[b"*", b"   "]), tag));
  assert!(!if_none_match_matches(&headers_with(&[b"\t", b"*"]), tag));
  assert!(!if_none_match_matches(&headers_with(&[b"*, "]), tag));
  assert!(!if_none_match_matches(&headers_with(&[b", *"]), tag));

  // Malformed headers fail closed (never match).
  assert!(!if_none_match_matches(
    &headers_with(&[b"w/\"att-123\""]),
    tag
  ));
  assert!(!if_none_match_matches(&headers_with(&[b"\"att-123"]), tag));
  assert!(!if_none_match_matches(&headers_with(&[b"att-123"]), tag));
  assert!(!if_none_match_matches(
    &headers_with(&[b"\"att-123\" trailing"]),
    tag
  ));
  assert!(!if_none_match_matches(
    &headers_with(&[b"\"att 123\""]),
    b"att 123"
  ));
  assert!(!if_none_match_matches(
    &headers_with(&[b"\"att-123\", broken"]),
    tag
  ));
  assert!(!if_none_match_matches(
    &headers_with(&[b"\"att-123\"", b"broken"]),
    tag
  ));
  assert!(!if_none_match_matches(&headers_with(&[b"*extra"]), tag));
}

#[tokio::test]
async fn serve_bytes_304_and_head_never_spawn_blob_stream() {
  let dir = std::env::temp_dir().join(format!("rtwiki-etag-test-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&dir).expect("temp dir");
  let worker = Arc::new(
    DbWorker::start(dir.join("test.sqlite"), create_console_logger())
      .await
      .expect("start worker"),
  );

  repo::run(&worker, |conn| {
    conn.execute(
      "INSERT INTO attachments (id, mime_type, byte_size, original_name, checksum, created_at, bytes_stored, data, kind, extracted_text, deleted_at)
       VALUES ('etag-1', 'application/pdf', 4096, 'spec.pdf', 'deadbeef', '2026-01-01T00:00:00.000Z', 1, zeroblob(4096), 'document', '', NULL)",
      [],
    )?;
    Ok(())
  })
  .await
  .expect("seed attachment");

  let download = service::get_download(&worker, "etag-1")
    .await
    .expect("download read")
    .expect("row");

  // Drop the table after metadata lookup: any spawned blob_stream would
  // hit SQLite and log `attachment_stream_failed`.
  repo::run(&worker, |conn| {
    conn.execute_batch("DROP TABLE attachments")?;
    Ok(())
  })
  .await
  .expect("drop attachments");

  let logger = CapturingLogger::default();
  let res_304 = serve_bytes(
    worker.clone(),
    download.clone(),
    "attachment",
    DOCUMENT_CONTENT_SECURITY_POLICY,
    &logger.shared(),
    &Method::GET,
    &headers_with(&[b"W/\"etag-1\""]),
  );
  assert_eq!(res_304.status(), StatusCode::NOT_MODIFIED);
  assert_eq!(res_304.headers()[header::ETAG], "\"etag-1\"");
  assert_eq!(
    res_304.headers()[header::CACHE_CONTROL],
    "private, no-cache"
  );
  assert!(res_304.headers().get(header::CONTENT_LENGTH).is_none());
  let body_304 = axum::body::to_bytes(res_304.into_body(), usize::MAX)
    .await
    .expect("304 body");
  assert!(body_304.is_empty());

  let res_head = serve_bytes(
    worker.clone(),
    download,
    "attachment",
    DOCUMENT_CONTENT_SECURITY_POLICY,
    &logger.shared(),
    &Method::HEAD,
    &HeaderMap::new(),
  );
  assert_eq!(res_head.status(), StatusCode::OK);
  assert_eq!(res_head.headers()[header::CONTENT_LENGTH], "4096");
  assert_eq!(res_head.headers()[header::ETAG], "\"etag-1\"");
  let body_head = axum::body::to_bytes(res_head.into_body(), usize::MAX)
    .await
    .expect("head body");
  assert!(body_head.is_empty());

  tokio::task::yield_now().await;
  assert!(
    logger.events().is_empty(),
    "neither 304 nor HEAD may spawn blob_stream: {:?}",
    logger.events()
  );

  worker.close(Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&dir);
}
