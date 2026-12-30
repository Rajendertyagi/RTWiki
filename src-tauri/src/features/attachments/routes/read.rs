//! Read handlers: the living list, byte serving for download, and extracted
//! text.

use super::helpers::{
  attachment_error_response, not_found, DEFAULT_ATTACHMENT_LIMIT, MAX_ATTACHMENT_LIMIT,
  MIN_ATTACHMENT_LIMIT, MIN_ATTACHMENT_OFFSET,
};
use crate::core::db::DbWorker;
use crate::core::error::{json_error, ApiErrorCode};
use crate::core::logging::SharedLogger;
use crate::core::state::AppState;
use crate::features::attachments::models::{
  accepted_document_format_for, has_extracted_text, AttachmentVisibility,
  DOCUMENT_CONTENT_SECURITY_POLICY,
};
use crate::features::attachments::repo;
use crate::features::attachments::service::{self, AttachmentDownload};
use crate::http::query::{is_integer, js_number, query_first};
use axum::{
  body::Body,
  extract::{Path, Request, State},
  http::{header, HeaderMap, HeaderValue, Method, StatusCode},
  response::{IntoResponse, Response},
  Json,
};
use bytes::Bytes;
use futures_util::Stream;
use serde_json::json;
use std::sync::Arc;

/// `GET /api/attachments` (`attachment-routes.ts:309-347`): the living
/// list, metadata only, invalid windows refused rather than clamped.
#[utoipa::path(
  get,
  path = "/api/attachments",
  operation_id = "getApiAttachments",
  tags = ["ai-safe"],
  summary = "List living attachments",
  description = "Returns a bounded attachment list with metadata only. limit and offset control the window.",
  params(
    ("limit" = Option<i64>, Query),
    ("offset" = Option<i64>, Query),
  ),
  responses(
    (status = 200, description = "Attachment list"),
    (status = 400, description = "Invalid query"),
  )
)]
pub(crate) async fn list_attachments(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let query = req.uri().query().map(str::to_string);
  let limit = match query_first(query.as_deref(), "limit") {
    None => DEFAULT_ATTACHMENT_LIMIT,
    Some(raw) => js_number(&raw),
  };
  let offset = match query_first(query.as_deref(), "offset") {
    None => MIN_ATTACHMENT_OFFSET,
    Some(raw) => js_number(&raw),
  };
  if !is_integer(limit)
    || limit < MIN_ATTACHMENT_LIMIT
    || limit > MAX_ATTACHMENT_LIMIT
    || !is_integer(offset)
    || offset < MIN_ATTACHMENT_OFFSET
  {
    return json_error(StatusCode::BAD_REQUEST, ApiErrorCode::InvalidRequest, "Invalid pagination: limit must be an integer from 1 to 100 and offset a non-negative integer");
  }
  match service::list_living_page(&state.db, limit as i64, offset as i64).await {
    Ok((attachments, total)) => {
      Json(json!({"attachments": attachments, "total": total})).into_response()
    }
    Err(err) => attachment_error_response(&err, &state.logger),
  }
}

/// Streams a stored BLOB as [`repo::BLOB_STREAM_CHUNK_BYTES`] slices, one DB
/// job per slice, so the worker is free between slices and a 100 MB download
/// never holds it. The channel is bounded to one slice: a slow client
/// applies backpressure instead of buffering the file. A mid-stream read
/// failure is logged with its detail through `logger`; the client only ever
/// sees the opaque stream error.
fn blob_stream(
  worker: Arc<DbWorker>,
  id: String,
  blob_len: i64,
  logger: SharedLogger,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
  let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
  tokio::spawn(async move {
    let mut offset: i64 = 1; // substr is 1-based
    while offset <= blob_len {
      let chunk_id = id.clone();
      let chunk = repo::run(&worker, move |conn| {
        repo::read_attachment_chunk_core(conn, &chunk_id, offset, AttachmentVisibility::Living)
      })
      .await;
      let chunk = match chunk {
        Ok(Some(chunk)) if !chunk.is_empty() => chunk,
        // Row gone, NULL data or an empty slice: Bun closes the stream.
        Ok(_) => return,
        Err(err) => {
          // The 200 and its headers are already committed; the only honest
          // signal left is a failed body, without SQLite internals. The
          // detail goes to the log.
          logger.error(
            "attachment stream failed mid-transfer",
            &[
              ("event", json!("attachment_stream_failed")),
              ("detail", json!(err.to_string())),
            ],
          );
          let _ = sender
            .send(Err(std::io::Error::other("attachment read failed")))
            .await;
          return;
        }
      };
      offset += chunk.len() as i64;
      if sender.send(Ok(Bytes::from(chunk))).await.is_err() {
        // The client dropped the response.
        return;
      }
    }
  });
  futures_util::stream::poll_fn(move |cx| receiver.poll_recv(cx))
}

/// Builds the byte-serving response shared by download and view
/// (`attachment-routes.ts:384-414,460-481`): stored mime, nosniff,
/// `private, no-cache`, quoted-id ETag, and a content length declared
/// from the blob's actual length. Evaluates RFC 9110 `If-None-Match` and
/// `HEAD` before spawning `blob_stream` so `304 Not Modified` and `HEAD`
/// perform zero BLOB chunk reads. Documents additionally carry the
/// disposition and the per-response document CSP (promoted by the outermost
/// middleware, as Bun's `DOCUMENT_CSP_KEY` override is).
pub(super) fn serve_bytes(
  worker: Arc<DbWorker>,
  download: AttachmentDownload,
  disposition_kind: &str,
  csp: &str,
  logger: &SharedLogger,
  method: &Method,
  request_headers: &HeaderMap,
) -> Response {
  let record = &download.record;
  let blob_len = download.blob_len.expect("checked by caller");

  if super::etag::if_none_match_matches(request_headers, record.id.as_bytes()) {
    // Use an unsized empty stream rather than `Body::empty()` so Axum's router
    // does not synthesize `Content-Length: 0` on a `304 Not Modified` response
    // (RFC 9110 §8.6 forbids a `Content-Length` that disagrees with the 200 payload).
    let empty_stream = futures_util::stream::empty::<Result<Bytes, std::io::Error>>();
    let mut response = Response::new(Body::from_stream(empty_stream));
    *response.status_mut() = StatusCode::NOT_MODIFIED;
    return super::etag::finalize_byte_response(response, record, disposition_kind, csp);
  }

  let body = if *method == Method::HEAD {
    Body::empty()
  } else {
    Body::from_stream(blob_stream(
      worker,
      record.id.clone(),
      blob_len,
      logger.clone(),
    ))
  };
  let mut response = Response::new(body);
  let headers = response.headers_mut();
  let mime = HeaderValue::from_str(&record.mime_type)
    .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
  headers.insert(header::CONTENT_TYPE, mime);
  headers.insert(
    header::CONTENT_LENGTH,
    HeaderValue::from_str(&blob_len.max(0).to_string()).expect("digits are a valid header value"),
  );
  super::etag::finalize_byte_response(response, record, disposition_kind, csp)
}

/// `GET /api/attachments/{id}` (`attachment-routes.ts:362-416`): forced
/// download for documents; images serve inline with no disposition.
/// A legacy NULL-data row (or a never-migrated `bytes_stored = 1` row
/// with NULL data) has no stream and answers 404, as Bun does.
#[utoipa::path(
  get,
  path = "/api/attachments/{id}",
  operation_id = "getApiAttachmentsById",
  tags = ["ai-safe"],
  summary = "Download an attachment by id",
  description = "Returns the stored bytes. Documents are forced downloads with a blocking CSP.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Attachment bytes"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn download_attachment(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  method: Method,
  headers: HeaderMap,
) -> Response {
  match service::get_download(&state.db, &id).await {
    Ok(Some(download)) => {
      if download.blob_len.is_none() {
        return not_found();
      }
      serve_bytes(
        state.db.clone(),
        download,
        "attachment",
        DOCUMENT_CONTENT_SECURITY_POLICY,
        &state.logger,
        &method,
        &headers,
      )
    }
    Ok(None) => not_found(),
    Err(err) => attachment_error_response(&err, &state.logger),
  }
}

/// `GET /api/attachments/{id}/text` (`attachment-routes.ts:484-505`):
/// extracted text as JSON, never markup. The bytes are not consulted,
/// so a legacy NULL-data row still answers its extracted text.
#[utoipa::path(
  get,
  path = "/api/attachments/{id}/text",
  operation_id = "getApiAttachmentsByIdText",
  tags = ["ai-safe"],
  summary = "Read an attachment’s extracted text",
  description = "Returns extracted text as JSON, never as markup.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Extracted text"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn get_attachment_text(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::get_living(&state.db, &id).await {
    Ok(Some(record)) => {
      let format = accepted_document_format_for(Some(&record.mime_type))
        .map(|format| serde_json::Value::String(format.ext.to_string()))
        .unwrap_or(serde_json::Value::Null);
      Json(json!({
        "text": record.extracted_text.clone().unwrap_or_default(),
        "kind": record.kind.as_str(),
        "format": format,
        "extracted": has_extracted_text(record.extracted_text.as_deref()),
      }))
      .into_response()
    }
    Ok(None) => not_found(),
    Err(err) => attachment_error_response(&err, &state.logger),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::logging::{LogContext, Logger};
  use crate::features::attachments::repo::NewAttachment;
  use crate::features::attachments::test_support::TestWorker;
  use http_body_util::BodyExt;

  /// Captures error events as `message|key=value …`.
  #[derive(Clone, Default)]
  struct CapturingLogger {
    events: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
  }

  impl CapturingLogger {
    fn events(&self) -> Vec<String> {
      self.events.lock().expect("log lock").clone()
    }

    fn shared(&self) -> SharedLogger {
      std::sync::Arc::new(self.clone())
    }
  }

  impl Logger for CapturingLogger {
    fn info(&self, _message: &str, _context: LogContext<'_>) {}
    fn warn(&self, _message: &str, _context: LogContext<'_>) {}
    fn error(&self, message: &str, context: LogContext<'_>) {
      let fields = context
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(" ");
      self
        .events
        .lock()
        .expect("log lock")
        .push(format!("error|{message}|{fields}"));
    }
  }

  fn pattern(len: usize) -> Vec<u8> {
    (0..len)
      .map(|index| ((index * 31 + 7) % 251) as u8)
      .collect()
  }

  /// Seeds one living attachment whose BLOB spans several stream slices.
  async fn seed_chunked(env: &TestWorker, id: &str, len: usize) {
    let stored = pattern(len);
    let id = id.to_string();
    let len = len as i64;
    repo::run(&env.worker, move |conn| {
      repo::insert_attachment_core(
        conn,
        &NewAttachment {
          id,
          mime_type: "image/png".to_string(),
          byte_size: len,
          kind: "image".to_string(),
          extracted_text: None,
          original_name: Some("chunked.png".to_string()),
          checksum: None,
          data: Bytes::from(stored),
          deleted_at: None,
        },
      )
    })
    .await
    .expect("seed attachment");
  }

  /// One frame of the streamed body, or `None` at a clean end. The
  /// deadline turns a stuck stream into a test failure instead of a hang.
  async fn next_frame(body: &mut Body) -> Option<Result<Bytes, axum::Error>> {
    tokio::time::timeout(std::time::Duration::from_secs(30), body.frame())
      .await
      .expect("stream must make progress")
      .map(|frame| frame.map(|frame| frame.into_data().expect("data frame")))
  }

  fn serve_get(worker: Arc<DbWorker>, dl: AttachmentDownload, logger: &SharedLogger) -> Response {
    serve_bytes(
      worker,
      dl,
      "attachment",
      DOCUMENT_CONTENT_SECURITY_POLICY,
      logger,
      &Method::GET,
      &HeaderMap::new(),
    )
  }

  #[tokio::test]
  async fn streamed_body_equals_stored_bytes_across_chunks() {
    let env = TestWorker::start("stream").await;
    let chunk = repo::BLOB_STREAM_CHUNK_BYTES as usize;
    // Three substr slices: more than one chunk each of the two full ones.
    let expected = pattern(chunk * 2 + 123);
    let stored = expected.clone();
    let len = stored.len() as i64;
    repo::run(&env.worker, move |conn| {
      repo::insert_attachment_core(
        conn,
        &NewAttachment {
          id: "stream-1".to_string(),
          mime_type: "image/png".to_string(),
          byte_size: len,
          kind: "image".to_string(),
          extracted_text: None,
          original_name: Some("big.png".to_string()),
          checksum: None,
          data: Bytes::from(stored),
          deleted_at: None,
        },
      )
    })
    .await
    .expect("seed attachment");

    let download = service::get_download(&env.worker, "stream-1")
      .await
      .expect("download read")
      .expect("row");
    assert_eq!(download.blob_len, Some(len));

    let response = serve_get(
      env.worker.clone(),
      download,
      &CapturingLogger::default().shared(),
    );
    assert_eq!(
      response.headers()[header::CONTENT_LENGTH]
        .to_str()
        .expect("ascii digits"),
      len.to_string()
    );
    assert_eq!(
      response.headers()[header::CONTENT_TYPE]
        .to_str()
        .expect("ascii mime"),
      "image/png"
    );
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
      .await
      .expect("body");
    assert_eq!(body.len(), expected.len());
    assert_eq!(&body[..], &expected[..]);

    env.finish().await;
  }

  /// The 200 and its headers are committed before the first slice is read;
  /// when the row is trashed mid-stream the remaining reads see no living
  /// row and the stream ends cleanly (Bun closes the stream the same way).
  /// The truncated body is accepted and documented: the declared
  /// `Content-Length` is then larger than the body, which the client can
  /// detect, and no SQLite detail reaches the wire.
  #[tokio::test]
  async fn streamed_body_ends_cleanly_when_row_is_trashed_mid_stream() {
    let env = TestWorker::start("mid-stream-trash").await;
    let chunk = repo::BLOB_STREAM_CHUNK_BYTES as usize;
    let total = chunk * 10 + 7;
    seed_chunked(&env, "trash-mid", total).await;

    let download = service::get_download(&env.worker, "trash-mid")
      .await
      .expect("download read")
      .expect("row");
    let mut body = serve_get(
      env.worker.clone(),
      download,
      &CapturingLogger::default().shared(),
    )
    .into_body();

    let first = next_frame(&mut body)
      .await
      .expect("first frame")
      .expect("first slice");
    assert_eq!(first.len(), chunk);

    // The row leaves the living set after the first slice was produced.
    // A hard delete removes it from the same predicate; trash is the
    // reversible case and the one a real client can cause.
    let trashed = repo::run(&env.worker, |conn| {
      repo::soft_delete_attachment_core(conn, "trash-mid")
    })
    .await
    .expect("trash the row");
    assert!(trashed);

    let mut received = first.len();
    loop {
      match next_frame(&mut body).await {
        Some(Ok(bytes)) => received += bytes.len(),
        Some(Err(err)) => panic!("the stream must end without an error, got: {err}"),
        None => break,
      }
    }
    // Only slices already buffered or in flight when the row was trashed
    // can still arrive; the rest of the BLOB never does.
    assert!(
      received < total,
      "the stream must be truncated, got {received} of {total} bytes"
    );

    // The worker served the trash write and is still usable afterwards.
    let trashed_chunk = repo::run(&env.worker, |conn| {
      repo::read_attachment_chunk_core(conn, "trash-mid", 1, AttachmentVisibility::Trashed)
    })
    .await
    .expect("worker still usable after the stream");
    assert_eq!(trashed_chunk.map(|bytes| bytes.len()), Some(chunk));

    env.finish().await;
  }

  /// The mid-stream failure path: the 200 is already committed, so the
  /// body reports one opaque error and never SQLite internals, while the
  /// detail reaches the server log through the injected logger. Dropping the
  /// table is a deterministic stand-in for a failing read, because the
  /// stream has no fault-injection hook between slices.
  #[tokio::test]
  async fn streamed_body_reports_opaque_error_when_a_read_fails_mid_stream() {
    let env = TestWorker::start("mid-stream-error").await;
    let chunk = repo::BLOB_STREAM_CHUNK_BYTES as usize;
    let total = chunk * 10 + 7;
    seed_chunked(&env, "broken-mid", total).await;

    let download = service::get_download(&env.worker, "broken-mid")
      .await
      .expect("download read")
      .expect("row");
    let logger = CapturingLogger::default();
    let mut body = serve_get(env.worker.clone(), download, &logger.shared()).into_body();

    next_frame(&mut body)
      .await
      .expect("first frame")
      .expect("first slice");

    // Make every later slice read fail at the SQL layer.
    repo::run(&env.worker, |conn| {
      conn.execute_batch("DROP TABLE attachments")?;
      Ok(())
    })
    .await
    .expect("drop the table");

    let mut error: Option<axum::Error> = None;
    loop {
      match next_frame(&mut body).await {
        Some(Ok(_)) => assert!(error.is_none(), "no slice may follow the error"),
        Some(Err(err)) => {
          assert!(error.is_none(), "exactly one error ends the stream");
          error = Some(err);
        }
        None => break,
      }
    }
    let message = error
      .expect("the failing read must surface as an error")
      .to_string();
    assert_eq!(message, "attachment read failed");
    assert!(!message.contains("no such table"), "{message}");
    assert!(!message.contains("attachments"), "{message}");
    assert!(!message.to_lowercase().contains("sqlite"), "{message}");

    // The detail went to the server log instead: the dropped table is named
    // there, with the event that marks a mid-stream failure.
    let events = logger.events();
    assert_eq!(events.len(), 1, "one logged failure: {events:?}");
    assert!(
      events[0].starts_with("error|attachment stream failed mid-transfer|"),
      "{}",
      events[0]
    );
    assert!(
      events[0].contains("event=\"attachment_stream_failed\""),
      "{}",
      events[0]
    );
    assert!(
      events[0].contains("no such table: attachments"),
      "the SQLite detail is kept for the log: {}",
      events[0]
    );

    // Still a healthy worker: the failure was in the read, not the worker.
    let one = repo::run(&env.worker, |conn| {
      let one: i64 = conn.query_row("SELECT 1", [], |row| row.get(0))?;
      Ok(one)
    })
    .await
    .expect("worker still usable after the failed stream");
    assert_eq!(one, 1);

    env.finish().await;
  }
}
