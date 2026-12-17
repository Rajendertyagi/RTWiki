//! Phase 7 import / ingest route tests: oneshot against `build_router`
//! with a temp DB (the full migration chain through the real `DbWorker`)
//! and the real parser worker pool spawning `CARGO_BIN_EXE_rtwiki`.
//! Mirrors Bun's `tests/{import-api,import-preview-confirm,import-phase2,
//! file-note-revision-atomic,attachments,document-attachments,
//! signatureless-attachment-storage}.test.ts` at the HTTP boundary.
//! Multipart bodies are built in the test; no listener is bound.

mod common;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::documents::worker::ParserWorkerPool;
use rtwiki_lib::http::build_router;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const TIMEOUT: Duration = Duration::from_secs(120);
const HOST: &str = "127.0.0.1:8080";
const ORIGIN: &str = "http://127.0.0.1:8080";
const MISSING_UUID: &str = "00000000-0000-4000-8000-000000000000";

/// A real, valid 1x1 PNG.
const REAL_PNG: &[u8] = &[
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
  0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
  0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x64, 0xf8, 0xcf, 0x50,
  0x0f, 0x00, 0x03, 0x86, 0x01, 0x80, 0x5a, 0x34, 0x7d, 0x6b, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
  0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn corpus(name: &str) -> Vec<u8> {
  let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    .join("tests/fixtures/parser-corpus")
    .join(name);
  std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

struct Fixture {
  worker: Arc<DbWorker>,
  _state: Arc<AppState>,
  router: axum::Router,
  _temp: common::TempDir,
}

fn make_fixture() -> Fixture {
  let temp = common::TempDir::new();
  let web_dir = temp.join("web");
  std::fs::create_dir_all(&web_dir).expect("web dir");
  std::fs::write(
    web_dir.join("index.html"),
    "<!DOCTYPE html><html><head><title>RTWiki</title></head><body></body></html>",
  )
  .expect("index");
  let db_path = temp.join("data").join("rtwiki.sqlite");
  let attachments_dir = temp.join("data").join("attachments");
  let worker = Arc::new(
    DbWorker::start_blocking(db_path, attachments_dir, common::test_logger())
      .expect("db worker starts"),
  );
  let config = create_config(
    &temp.join("base"),
    CreateConfigOverrides {
      host: Some("127.0.0.1".to_string()),
      port: Some(8080),
    },
  );
  let pool = Arc::new(ParserWorkerPool::with_exe(
    PathBuf::from(env!("CARGO_BIN_EXE_rtwiki")),
    2,
  ));
  let state = Arc::new(
    AppState::new(config, web_dir, worker.clone(), common::test_logger())
      .with_parser_pool(pool),
  );
  let router = build_router(state.clone());
  Fixture {
    worker,
    _state: state,
    router,
    _temp: temp,
  }
}

// ---------------------------------------------------------------------------
// Multipart builder + request helpers
// ---------------------------------------------------------------------------

enum Part {
  File {
    name: &'static str,
    filename: String,
    content_type: Option<String>,
    bytes: Vec<u8>,
  },
  Text {
    name: &'static str,
    value: String,
  },
}

fn file_part(name: &'static str, filename: &str, content_type: &str, bytes: &[u8]) -> Part {
  Part::File {
    name,
    filename: filename.to_string(),
    content_type: Some(content_type.to_string()),
    bytes: bytes.to_vec(),
  }
}

fn text_part(name: &'static str, value: impl Into<String>) -> Part {
  Part::Text {
    name,
    value: value.into(),
  }
}

const BOUNDARY: &str = "rtwiki-test-boundary-7d3a";

fn multipart_body(parts: &[Part]) -> Vec<u8> {
  let mut body: Vec<u8> = Vec::new();
  for part in parts {
    body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
    match part {
      Part::File {
        name,
        filename,
        content_type,
        bytes,
      } => {
        body.extend_from_slice(
          format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\n")
            .as_bytes(),
        );
        if let Some(content_type) = content_type {
          body.extend_from_slice(format!("Content-Type: {content_type}\r\n").as_bytes());
        }
        body.extend_from_slice(b"\r\n");
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
      }
      Part::Text { name, value } => {
        body.extend_from_slice(
          format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(value.as_bytes());
        body.extend_from_slice(b"\r\n");
      }
    }
  }
  body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
  body
}

fn multipart_content_type() -> String {
  format!("multipart/form-data; boundary={BOUNDARY}")
}

struct Response {
  status: StatusCode,
  headers: HeaderMap,
  body: Vec<u8>,
}

impl Response {
  fn json(&self) -> Value {
    serde_json::from_slice(&self.body).unwrap_or_else(|err| {
      panic!(
        "body must be JSON: {err}; body: {}",
        String::from_utf8_lossy(&self.body)
      )
    })
  }

  fn header(&self, name: &str) -> Option<&str> {
    self.headers.get(name).and_then(|value| value.to_str().ok())
  }
}

async fn send(
  router: &axum::Router,
  method: Method,
  path: &str,
  content_type: Option<&str>,
  body: Vec<u8>,
) -> Response {
  let mut builder = Request::builder()
    .method(method)
    .uri(format!("{ORIGIN}{path}"))
    .header("host", HOST);
  if let Some(content_type) = content_type {
    builder = builder.header("content-type", content_type);
  }
  let request = builder.body(Body::from(body)).expect("build request");
  let response = timeout(TIMEOUT, router.clone().oneshot(request))
    .await
    .expect("oneshot must not time out")
    .expect("oneshot must succeed");
  let status = response.status();
  let headers = response.headers().clone();
  let bytes = timeout(
    TIMEOUT,
    axum::body::to_bytes(response.into_body(), 512 * 1024 * 1024),
  )
  .await
  .expect("collect must not time out")
  .expect("collect body");
  Response {
    status,
    headers,
    body: bytes.to_vec(),
  }
}

async fn post_multipart(router: &axum::Router, path: &str, parts: &[Part]) -> Response {
  send(
    router,
    Method::POST,
    path,
    Some(&multipart_content_type()),
    multipart_body(parts),
  )
  .await
}

async fn post_json(router: &axum::Router, path: &str, body: Value) -> Response {
  send(
    router,
    Method::POST,
    path,
    Some("application/json"),
    body.to_string().into_bytes(),
  )
  .await
}

async fn get(router: &axum::Router, path: &str) -> Response {
  send(router, Method::GET, path, None, Vec::new()).await
}

async fn delete(router: &axum::Router, path: &str) -> Response {
  send(router, Method::DELETE, path, None, Vec::new()).await
}

// ---------------------------------------------------------------------------
// Database helpers
// ---------------------------------------------------------------------------

async fn scalar(worker: &DbWorker, sql: &'static str) -> i64 {
  worker
    .submit(move |conn| {
      Ok(conn.query_row(sql, [], |row| row.get::<_, i64>(0))?)
    })
    .await
    .expect("scalar query")
}

async fn attachment_snapshot(
  worker: &DbWorker,
  id: &str,
) -> Option<(String, String, Option<String>, Option<String>, Option<String>, Option<i64>)> {
  let id = id.to_string();
  worker
    .submit(move |conn| {
      let row = conn
        .query_row(
          "SELECT mime_type, kind, extracted_text, original_name, checksum, length(data) FROM attachments WHERE id = ?",
          rusqlite::params![id],
          |row| {
            Ok((
              row.get::<_, String>(0)?,
              row.get::<_, String>(1)?,
              row.get::<_, Option<String>>(2)?,
              row.get::<_, Option<String>>(3)?,
              row.get::<_, Option<String>>(4)?,
              row.get::<_, Option<i64>>(5)?,
            ))
          },
        )
        .ok();
      Ok(row)
    })
    .await
    .expect("attachment snapshot")
}

async fn page_row(
  worker: &DbWorker,
  id: &str,
) -> Option<(String, String, Option<String>, i64)> {
  let id = id.to_string();
  worker
    .submit(move |conn| {
      let row = conn
        .query_row(
          "SELECT page_type, content, parent_id, version FROM pages WHERE id = ?",
          rusqlite::params![id],
          |row| {
            Ok((
              row.get::<_, String>(0)?,
              row.get::<_, String>(1)?,
              row.get::<_, Option<String>>(2)?,
              row.get::<_, i64>(3)?,
            ))
          },
        )
        .ok();
      Ok(row)
    })
    .await
    .expect("page row")
}

async fn last_preview_id(response: &Response) -> String {
  response.json()["previewId"]
    .as_str()
    .expect("preview id")
    .to_string()
}

// ---------------------------------------------------------------------------
// Upload (POST /api/attachments)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_docx_stores_bytes_text_and_metadata() {
  let fx = make_fixture();
  let bytes = corpus("sample.docx");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "notes.docx",
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      &bytes,
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  let attachment = &body["attachment"];
  assert_eq!(attachment["kind"], json!("document"));
  assert_eq!(attachment["signatureless"], json!(false));
  assert_eq!(attachment["byteSize"], json!(bytes.len()));
  assert_eq!(attachment["originalName"], json!("notes.docx"));
  let id = attachment["id"].as_str().expect("id").to_string();

  let (mime, kind, extracted, name, checksum, data_len) =
    attachment_snapshot(&fx.worker, &id).await.expect("stored row");
  assert!(mime.contains("wordprocessingml"));
  assert_eq!(kind, "document");
  assert!(extracted.as_deref().is_some_and(|text| !text.is_empty()));
  assert_eq!(name.as_deref(), Some("notes.docx"));
  assert_eq!(checksum.as_deref().map(str::len), Some(32));
  assert_eq!(data_len, Some(bytes.len() as i64));

  // The stored bytes are served back verbatim as a forced download.
  let served = get(&fx.router, &format!("/api/attachments/{id}")).await;
  assert_eq!(served.status, StatusCode::OK);
  assert_eq!(served.body, bytes);
  assert!(served.header("content-disposition").is_some_and(|value| value.starts_with("attachment;")));
}

#[tokio::test]
async fn upload_pdf_stores_bytes_and_text() {
  let fx = make_fixture();
  let bytes = corpus("sample.pdf");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "report.pdf", "application/pdf", &bytes)],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["attachment"]["mimeType"], json!("application/pdf"));
  let id = body["attachment"]["id"].as_str().expect("id").to_string();
  let (_, _, extracted, _, _, _) = attachment_snapshot(&fx.worker, &id).await.expect("row");
  assert!(extracted.as_deref().is_some_and(|text| text.contains("SPIKE_TOKEN_PDF")));
}

#[tokio::test]
async fn upload_signatureless_formats_store_text_and_mark_document() {
  let fx = make_fixture();
  let cases: [(&str, &str, &[u8], &str); 4] = [
    ("notes.txt", "text/plain", b"plain words", "plain words"),
    ("notes.md", "text/markdown", b"# heading", "# heading"),
    ("page.html", "text/html", b"<p>hi</p>", "<p>hi</p>"),
    ("data.csv", "text/csv", b"a,b\n1,2\n", "a,b"),
  ];
  for (filename, mime, bytes, needle) in cases {
    let res = post_multipart(
      &fx.router,
      "/api/attachments",
      &[file_part("file", filename, mime, bytes)],
    )
    .await;
    assert_eq!(res.status, StatusCode::CREATED, "{filename}: {:?}", res.json());
    let body = res.json();
    assert_eq!(body["attachment"]["signatureless"], json!(true), "{filename}");
    assert_eq!(body["attachment"]["kind"], json!("document"), "{filename}");
    let id = body["attachment"]["id"].as_str().expect("id").to_string();
    let (_, _, extracted, _, _, data_len) = attachment_snapshot(&fx.worker, &id).await.expect("row");
    assert!(
      extracted.as_deref().is_some_and(|text| text.contains(needle)),
      "{filename}: {extracted:?}"
    );
    // ADR-023: new signature-less imports store their original bytes.
    assert_eq!(data_len, Some(bytes.len() as i64), "{filename}");
  }
}

#[tokio::test]
async fn signatureless_bytes_stay_downloadable_as_forced_download() {
  let fx = make_fixture();
  let bytes = b"downloadable text bytes";
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "note.txt", "text/plain", bytes)],
  )
  .await;
  let id = res.json()["attachment"]["id"].as_str().expect("id").to_string();
  let served = get(&fx.router, &format!("/api/attachments/{id}")).await;
  assert_eq!(served.status, StatusCode::OK);
  assert_eq!(served.body, bytes.to_vec());
  assert!(served
    .header("content-disposition")
    .is_some_and(|value| value.starts_with("attachment;")));
  // The inline view route deliberately refuses signature-less bytes.
  let view = get(&fx.router, &format!("/api/attachments/{id}/view")).await;
  assert_eq!(view.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn upload_image_stores_detected_type() {
  let fx = make_fixture();
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "diagram.png", "image/png", REAL_PNG)],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["attachment"]["kind"], json!("image"));
  assert_eq!(body["attachment"]["mimeType"], json!("image/png"));
  let id = body["attachment"]["id"].as_str().expect("id").to_string();
  let served = get(&fx.router, &format!("/api/attachments/{id}")).await;
  assert_eq!(served.status, StatusCode::OK);
  assert_eq!(served.body, REAL_PNG.to_vec());
  // Images are served inline from the download route: no disposition.
  assert!(served.header("content-disposition").is_none());
}

#[tokio::test]
async fn upload_oversized_image_is_refused_from_the_header() {
  let fx = make_fixture();
  // A structurally valid PNG whose IHDR declares 20,000 x 20,000 (400 MP):
  // refused from the header alone, no decode.
  let mut oversized = REAL_PNG.to_vec();
  oversized[16..20].copy_from_slice(&20_000u32.to_be_bytes());
  oversized[20..24].copy_from_slice(&20_000u32.to_be_bytes());
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "huge.png", "image/png", &oversized)],
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(res.json()["code"], json!("too_many_pixels"));
  assert_eq!(res.json()["error"], json!("Image is larger than the 50 megapixel limit."));
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM attachments").await, 0);
}

#[tokio::test]
async fn upload_over_long_text_is_accepted_with_capped_search_text() {
  let fx = make_fixture();
  // The attachment path stores every byte and caps only search text; the page
  // path refuses instead (import_text_too_long_and_parent_missing).
  let long = "x".repeat(100_001);
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "long.txt", "text/plain", long.as_bytes())],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let id = res.json()["attachment"]["id"].as_str().expect("id").to_string();
  let (_, _, extracted, _, _, data_len) = attachment_snapshot(&fx.worker, &id).await.expect("row");
  let extracted = extracted.expect("text");
  assert_eq!(extracted.encode_utf16().count(), 100_000);
  assert_eq!(data_len, Some(100_001), "every byte is stored");
}

#[tokio::test]
async fn upload_over_limit_is_413_before_buffering() {
  let fx = make_fixture();
  // An honest oversized Content-Length is refused without reading 100 MB:
  // the multipart body itself is tiny.
  let request = Request::builder()
    .method(Method::POST)
    .uri(format!("{ORIGIN}/api/attachments"))
    .header("host", HOST)
    .header("content-type", multipart_content_type())
    .header(
      "content-length",
      (100 * 1024 * 1024i64 + 1).to_string(),
    )
    .body(Body::from(multipart_body(&[file_part(
      "file",
      "small.png",
      "image/png",
      REAL_PNG,
    )])))
    .expect("build request");
  let response = timeout(TIMEOUT, fx.router.clone().oneshot(request))
    .await
    .expect("oneshot")
    .expect("response");
  assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
  let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
    .await
    .expect("body");
  assert_eq!(
    serde_json::from_slice::<Value>(&bytes).expect("json"),
    json!({"error": "That file is too large"})
  );
}

#[tokio::test]
async fn upload_unsupported_and_encrypted_refusals() {
  let fx = make_fixture();
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "thing.bin",
      "application/octet-stream",
      &[1, 2, 3, 4, 5],
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  let body = res.json();
  assert_eq!(body["code"], json!("unsupported_type"));
  assert!(body["error"]
    .as_str()
    .is_some_and(|text| text.contains("not supported")));

  let encrypted = corpus("encrypted.docx");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "locked.docx",
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      &encrypted,
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(res.json()["code"], json!("password_protected"));
  assert_eq!(
    res.json()["error"],
    json!("This file is password-protected. Remove the password and try again.")
  );
}

#[tokio::test]
async fn upload_legacy_office_is_accepted_view_only() {
  let fx = make_fixture();
  let bytes = corpus("legacy.doc");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "old.doc", "application/msword", &bytes)],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["attachment"]["kind"], json!("document"));
  assert_eq!(body["attachment"]["mimeType"], json!("application/msword"));
  let id = body["attachment"]["id"].as_str().expect("id").to_string();
  let (_, _, extracted, _, _, _) = attachment_snapshot(&fx.worker, &id).await.expect("row");
  assert_eq!(extracted.as_deref(), Some(""), "view-only, no extracted text");
}

#[tokio::test]
async fn upload_odg_stores_bytes_with_empty_text() {
  // Bun parity: ODG detection succeeds (empty search text, no Markdown), so
  // the attachment route stores it; conversion refuses it elsewhere.
  let fx = make_fixture();
  let bytes = corpus("sample.odg");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "drawing.odg",
      "application/vnd.oasis.opendocument.graphics",
      &bytes,
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["attachment"]["kind"], json!("document"));
  assert_eq!(
    body["attachment"]["mimeType"],
    json!("application/vnd.oasis.opendocument.graphics")
  );
  let id = body["attachment"]["id"].as_str().expect("id").to_string();
  let (_, _, extracted, _, _, data_len) = attachment_snapshot(&fx.worker, &id).await.expect("row");
  assert_eq!(extracted.as_deref(), Some(""), "Bun stores empty search text");
  assert_eq!(data_len, Some(bytes.len() as i64), "bytes are kept");
}

#[tokio::test]
async fn upload_empty_file_is_400_empty() {
  let fx = make_fixture();
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "empty.png", "image/png", b"")],
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    res.json(),
    json!({"error": "That file is empty", "code": "empty"})
  );
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM attachments").await, 0);
}

#[tokio::test]
async fn upload_traversal_filename_is_cleaned_data() {
  let fx = make_fixture();
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "../../../etc/passwd", "image/png", REAL_PNG)],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  let name = body["attachment"]["originalName"].as_str().expect("name");
  assert!(!name.contains('/'), "{name}");
  assert!(!name.contains('\\'), "{name}");
  let id = body["attachment"]["id"].as_str().expect("id").to_string();
  let served = get(&fx.router, &format!("/api/attachments/{id}")).await;
  assert_eq!(served.status, StatusCode::OK);
  assert_eq!(served.body, REAL_PNG.to_vec());
}

// ---------------------------------------------------------------------------
// Import (POST /api/import) happy paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn import_single_markdown_creates_page_attachment_provenance_and_search() {
  let fx = make_fixture();
  let source = "# Photosynthesis\n\nLight becomes sugar.";
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part("file", "note.md", "text/markdown", source.as_bytes())],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"]["title"], json!("note"));
  assert_eq!(body["page"]["pageType"], json!("markdown"));
  assert_eq!(body["provenance"]["sourceKind"], json!("file"));
  assert_eq!(body["provenance"]["originalName"], json!("note.md"));
  assert_eq!(body["provenance"]["pageId"], body["page"]["id"]);
  assert_eq!(body["attachment"]["mimeType"], json!("text/markdown"));
  assert_eq!(body["warnings"], json!([]));

  let page_id = body["page"]["id"].as_str().expect("page id");
  let (page_type, content, _, _) = page_row(&fx.worker, page_id).await.expect("page");
  assert_eq!(page_type, "markdown");
  let parsed: Value = serde_json::from_str(&content).expect("canonical content");
  assert_eq!(parsed["version"], json!(1));
  assert_eq!(parsed["markdown"], json!(source));
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM search_index WHERE page_id = (SELECT id FROM pages LIMIT 1)").await,
    1
  );
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM import_sources").await, 1);
}

#[tokio::test]
async fn import_multi_file_preview_then_confirm() {
  let fx = make_fixture();
  let before_pages = scalar(&fx.worker, "SELECT count(*) FROM pages").await;
  let before_attachments = scalar(&fx.worker, "SELECT count(*) FROM attachments").await;

  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "one.md", "text/markdown", b"# One\n\nFirst note."),
      file_part("file", "two.md", "text/markdown", b"# Two\n\nSecond note."),
    ],
  )
  .await;
  assert_eq!(preview.status, StatusCode::OK, "{:?}", preview.json());
  let preview_body = preview.json();
  assert_eq!(preview_body["pages"].as_array().map(Vec::len), Some(2));
  assert_eq!(preview_body["pages"][0]["title"], json!("one"));
  assert_eq!(preview_body["pages"][1]["title"], json!("two"));
  assert_eq!(preview_body["pages"][0]["pageType"], json!("markdown"));
  assert_eq!(preview_body["pages"][0]["intent"], json!("convert"));
  assert_eq!(preview_body["pages"][0]["targetType"], json!("markdown"));
  // Preview writes nothing.
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, before_pages);
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    before_attachments
  );

  let preview_id = preview_body["previewId"].as_str().expect("preview id");
  let confirm = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(confirm.status, StatusCode::CREATED, "{:?}", confirm.json());
  let confirmed = confirm.json();
  assert_eq!(confirmed["pages"].as_array().map(Vec::len), Some(2));
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, before_pages + 2);
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    before_attachments + 2
  );
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM import_sources").await, 2);
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM search_index").await, 2);
}

#[tokio::test]
async fn discard_preview_releases_it_and_confirm_then_fails() {
  let fx = make_fixture();
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[file_part("file", "discard.md", "text/markdown", b"# Discard")],
  )
  .await;
  let preview_id = last_preview_id(&preview).await;

  let discard = delete(&fx.router, &format!("/api/import/preview/{preview_id}")).await;
  assert_eq!(discard.status, StatusCode::OK);
  assert_eq!(discard.json(), json!({"ok": true}));
  // Idempotent.
  let again = delete(&fx.router, &format!("/api/import/preview/{preview_id}")).await;
  assert_eq!(again.status, StatusCode::OK);

  let confirm = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(confirm.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    confirm.json(),
    json!({"error": "This preview has expired. Preview the file again.", "code": "invalid_field"})
  );
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, 0);
}

#[tokio::test]
async fn confirm_with_unknown_preview_is_400() {
  let fx = make_fixture();
  let confirm = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": MISSING_UUID}),
  )
  .await;
  assert_eq!(confirm.status, StatusCode::BAD_REQUEST);
  assert_eq!(confirm.json()["code"], json!("invalid_field"));
}

#[tokio::test]
async fn multi_file_confirm_rolls_back_everything_on_one_failure() {
  let fx = make_fixture();
  // A rich target page the second item attaches to with a stale version.
  let target = post_json(
    &fx.router,
    "/api/pages",
    json!({"title": "Atomic target", "content": "[]"}),
  )
  .await;
  assert_eq!(target.status, StatusCode::CREATED);
  let target_id = target.json()["page"]["id"].as_str().expect("id").to_string();

  let before_pages = scalar(&fx.worker, "SELECT count(*) FROM pages").await;
  let before_attachments = scalar(&fx.worker, "SELECT count(*) FROM attachments").await;
  let before_sources = scalar(&fx.worker, "SELECT count(*) FROM import_sources").await;
  let before_revisions = scalar(&fx.worker, "SELECT count(*) FROM page_revisions").await;
  let before_operations = scalar(&fx.worker, "SELECT count(*) FROM operation_log").await;

  let items = json!([
    {},
    {"intent": "attach", "targetPageId": target_id, "expectedVersion": 999}
  ]);
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "a.md", "text/markdown", b"# A"),
      file_part("file", "b.txt", "text/plain", b"attached text"),
      text_part("items", items.to_string()),
    ],
  )
  .await;
  assert_eq!(preview.status, StatusCode::OK, "{:?}", preview.json());
  let preview_id = last_preview_id(&preview).await;

  let confirm = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(confirm.status, StatusCode::CONFLICT, "{:?}", confirm.json());
  assert_eq!(confirm.json()["code"], json!("version_conflict"));

  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, before_pages);
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    before_attachments
  );
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM import_sources").await, before_sources);
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM page_revisions").await,
    before_revisions
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM operation_log").await,
    before_operations
  );
}

#[tokio::test]
async fn paste_and_api_sources_are_refused() {
  let fx = make_fixture();
  for kind in ["paste", "api"] {
    let res = post_multipart(
      &fx.router,
      "/api/import",
      &[
        file_part("file", "x.md", "text/markdown", b"# x"),
        text_part("source", json!({"kind": kind}).to_string()),
      ],
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{kind}");
    assert_eq!(
      res.json(),
      json!({"error": "This import source is not supported.", "code": "unsupported_source"}),
      "{kind}"
    );

    let preview = post_multipart(
      &fx.router,
      "/api/import/preview",
      &[
        file_part("file", "x.md", "text/markdown", b"# x"),
        text_part("source", json!({"kind": kind}).to_string()),
      ],
    )
    .await;
    assert_eq!(preview.status, StatusCode::BAD_REQUEST, "{kind}");
    assert_eq!(preview.json()["code"], json!("unsupported_source"));
  }
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, 0);
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM attachments").await, 0);
}

#[tokio::test]
async fn rtwiki_zip_is_not_a_package_import() {
  let fx = make_fixture();
  // A plain zip (the `.rtwiki.zip` note-package form is not implemented):
  // the shared pipeline refuses it as an unreadable container and creates
  // no page or attachment.
  let zip = {
    let mut bytes: Vec<u8> = Vec::new();
    // Minimal stored ZIP with one entry.
    let name = b"note.json";
    let data = b"{}";
    let local_offset = 0u32;
    bytes.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    bytes.extend_from_slice(&20u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(name);
    bytes.extend_from_slice(data);
    let cd_offset = bytes.len() as u32;
    bytes.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    bytes.extend_from_slice(&20u16.to_le_bytes());
    bytes.extend_from_slice(&20u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&local_offset.to_le_bytes());
    bytes.extend_from_slice(name);
    let cd_size = bytes.len() as u32 - cd_offset;
    bytes.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&cd_size.to_le_bytes());
    bytes.extend_from_slice(&cd_offset.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
  };
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part("file", "backup.rtwiki.zip", "application/zip", &zip)],
  )
  .await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{:?}", res.json());
  assert_eq!(
    res.json(),
    json!({"error": "That document could not be opened.", "code": "extract_failed"})
  );
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, 0);
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM attachments").await, 0);
}

// ---------------------------------------------------------------------------
// Intent matrix
// ---------------------------------------------------------------------------

#[tokio::test]
async fn import_docx_conversion_stores_extracted_images() {
  let fx = make_fixture();
  let bytes = corpus("sample.docx");
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part(
        "file",
        "notes.docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        &bytes,
      ),
      text_part("intent", "convert"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  // Primary attachment plus the one embedded image, both committed.
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM attachments").await, 2);
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments WHERE kind = 'image'").await,
    1
  );
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, 1);
}

#[tokio::test]
async fn attachment_only_docx_stores_text_without_extracted_images() {
  // The attachment-only route discards Markdown and images, so the parser is
  // told not to produce them: one stored attachment (the file itself), no
  // image attachments, search text still extracted.
  let fx = make_fixture();
  let bytes = corpus("sample.docx");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "notes.docx",
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      &bytes,
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM attachments").await, 1);
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments WHERE kind = 'image'").await,
    0
  );
  let id = res.json()["attachment"]["id"].as_str().expect("id").to_string();
  let (_, _, extracted, _, _, _) = attachment_snapshot(&fx.worker, &id).await.expect("row");
  assert!(extracted
    .as_deref()
    .is_some_and(|text| text.contains("SPIKE_TOKEN_DOCX")));
}

#[tokio::test]
async fn preview_with_more_than_fifty_files_is_refused() {
  let fx = make_fixture();
  let parts: Vec<Part> = (0..51)
    .map(|index| {
      file_part(
        "file",
        &format!("f{index}.md"),
        "text/markdown",
        format!("# {index}").as_bytes(),
      )
    })
    .collect();
  let res = post_multipart(&fx.router, "/api/import/preview", &parts).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  let body = res.json();
  assert_eq!(body["code"], json!("invalid_field"));
  assert!(body["error"].as_str().is_some_and(|text| text.contains("50")));
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, 0);
}

#[tokio::test]
async fn import_intent_matrix() {
  let fx = make_fixture();

  // HTML -> html page, scripts disabled, warning present.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part("file", "page.html", "text/html", b"<html><script>x</script></html>")],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"]["pageType"], json!("html"));
  assert!(body["warnings"]
    .as_array()
    .is_some_and(|warnings| warnings.iter().any(|w| w["code"] == json!("html_scripts_disabled"))));
  let page_id = body["page"]["id"].as_str().expect("id");
  let (_, content, _, _) = page_row(&fx.worker, page_id).await.expect("page");
  let parsed: Value = serde_json::from_str(&content).expect("content");
  assert_eq!(parsed["jsEnabled"], json!(false));

  // Source code -> inert code note with the extension's language.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part("file", "solver.py", "text/plain", b"print(1)\n")],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"]["pageType"], json!("code"));
  let (_, content, _, _) = page_row(&fx.worker, body["page"]["id"].as_str().expect("id"))
    .await
    .expect("page");
  let parsed: Value = serde_json::from_str(&content).expect("content");
  assert_eq!(parsed["language"], json!("python"));
  assert_eq!(parsed["source"], json!("print(1)\n"));

  // CSV -> bounded Markdown table.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part("file", "data.csv", "text/csv", b"a,b\n1,2\n")],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let (_, content, _, _) = page_row(&fx.worker, res.json()["page"]["id"].as_str().expect("id"))
    .await
    .expect("page");
  let parsed: Value = serde_json::from_str(&content).expect("content");
  assert_eq!(parsed["markdown"], json!("| a | b |\n| --- | --- |\n| 1 | 2 |"));

  // File Note intent -> file page referencing the stored attachment.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "source.md", "text/markdown", b"body"),
      text_part("intent", "file-note"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"]["pageType"], json!("file"));
  let (_, content, _, _) = page_row(&fx.worker, body["page"]["id"].as_str().expect("id"))
    .await
    .expect("page");
  let parsed: Value = serde_json::from_str(&content).expect("content");
  assert!(parsed["attachmentUrl"]
    .as_str()
    .is_some_and(|url| url.starts_with("/api/attachments/")));

  // PDF with omitted intent defaults to attachment-only.
  let pdf = corpus("sample.pdf");
  let pages_before = scalar(&fx.worker, "SELECT count(*) FROM pages").await;
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part("file", "report.pdf", "application/pdf", &pdf)],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"], Value::Null);
  assert_eq!(body["provenance"], Value::Null);
  assert_eq!(body["attachment"]["mimeType"], json!("application/pdf"));
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, pages_before);

  // PDF with explicit convert -> markdown page plus the lossy warning.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "report.pdf", "application/pdf", &pdf),
      text_part("intent", "convert"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"]["pageType"], json!("markdown"));
  assert!(body["warnings"]
    .as_array()
    .is_some_and(|warnings| warnings.iter().any(|w| w["code"] == json!("lossy_conversion"))));
  // An image cannot become a note: explicit convert is refused with an
  // actionable message, while the default routes it to an attachment.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "photo.png", "image/png", REAL_PNG),
      text_part("intent", "convert"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{:?}", res.json());
  assert_eq!(res.json()["code"], json!("conversion_failed"));
  assert_eq!(
    res.json()["error"],
    json!("Images and media cannot become a note. Choose Document or attachment instead.")
  );

  // Legacy binary Office has no convertible content: convert is refused,
  // the default attachment route accepts it (upload_legacy_office...).
  let legacy = corpus("legacy.doc");
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "old.doc", "application/msword", &legacy),
      text_part("intent", "convert"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{:?}", res.json());
  assert_eq!(res.json()["code"], json!("conversion_failed"));
  assert_eq!(
    res.json()["error"],
    json!("This document could not be converted into editable content.")
  );

  // ODG: Bun parses the package but yields no Markdown. The default route
  // stores it as an attachment (page null); an explicit convert refuses.
  let odg = corpus("sample.odg");
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part(
      "file",
      "drawing.odg",
      "application/vnd.oasis.opendocument.graphics",
      &odg,
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"], Value::Null);
  assert_eq!(
    body["attachment"]["mimeType"],
    json!("application/vnd.oasis.opendocument.graphics")
  );
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part(
        "file",
        "drawing.odg",
        "application/vnd.oasis.opendocument.graphics",
        &odg,
      ),
      text_part("intent", "convert"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{:?}", res.json());
  assert_eq!(res.json()["code"], json!("conversion_failed"));
}

#[tokio::test]
async fn attach_to_existing_page_uses_versioned_save() {
  let fx = make_fixture();
  let target = post_json(
    &fx.router,
    "/api/pages",
    json!({"title": "Target", "content": "[]"}),
  )
  .await;
  let target_body = target.json();
  let target_id = target_body["page"]["id"].as_str().expect("id").to_string();
  let version = target_body["page"]["version"].as_i64().expect("version");

  // Stale version -> 409 and no attachment left behind.
  let before_attachments = scalar(&fx.worker, "SELECT count(*) FROM attachments").await;
  let items = json!([{"intent": "attach", "targetPageId": target_id, "expectedVersion": 999}]);
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "note.txt", "text/plain", b"attached text"),
      text_part("items", items.to_string()),
    ],
  )
  .await;
  let preview_id = last_preview_id(&preview).await;
  let stale = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(stale.status, StatusCode::CONFLICT);
  assert_eq!(stale.json()["code"], json!("version_conflict"));
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    before_attachments
  );

  // Correct version -> content gains a canonical reference, revision and
  // operation captured, no provenance row.
  let sources_before = scalar(&fx.worker, "SELECT count(*) FROM import_sources").await;
  let items = json!([{"intent": "attach", "targetPageId": target_id, "expectedVersion": version}]);
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "note.txt", "text/plain", b"attached text"),
      text_part("items", items.to_string()),
    ],
  )
  .await;
  let preview_id = last_preview_id(&preview).await;
  let good = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(good.status, StatusCode::CREATED, "{:?}", good.json());
  assert_eq!(good.json()["pages"], json!([]));
  let (_, content, _, after_version) = page_row(&fx.worker, &target_id).await.expect("page");
  assert!(content.contains("/api/attachments/"));
  assert_eq!(after_version, version + 1);
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM import_sources").await,
    sources_before
  );
  assert_eq!(
    scalar(
      &fx.worker,
      "SELECT count(*) FROM page_revisions WHERE capture_kind = 'before_update'"
    )
    .await,
    1
  );

  // Attaching to an HTML page is a 400 validation error, not a 500, and
  // rolls the attachment write back.
  let html = post_json(
    &fx.router,
    "/api/pages",
    json!({
      "title": "HTML target",
      "pageType": "html",
      "content": json!({"version": 3, "html": "<!DOCTYPE html><html><body>hi</body></html>", "jsEnabled": true}).to_string()
    }),
  )
  .await;
  let html_body = html.json();
  let html_id = html_body["page"]["id"].as_str().expect("id").to_string();
  let html_version = html_body["page"]["version"].as_i64().expect("version");
  let attachments_before = scalar(&fx.worker, "SELECT count(*) FROM attachments").await;
  let items = json!([{
    "intent": "attach",
    "targetPageId": html_id,
    "expectedVersion": html_version
  }]);
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "note.txt", "text/plain", b"attached text"),
      text_part("items", items.to_string()),
    ],
  )
  .await;
  let preview_id = last_preview_id(&preview).await;
  let refused = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{:?}", refused.json());
  assert_eq!(refused.json()["code"], json!("invalid_field"));
  assert!(refused.json()["error"]
    .as_str()
    .is_some_and(|text| text.contains("notes and Markdown pages")));
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    attachments_before,
    "attachment write rolled back with the failed attach"
  );
}

// ---------------------------------------------------------------------------
// File Note revision
// ---------------------------------------------------------------------------

#[tokio::test]
async fn file_note_revision_is_atomic() {
  let fx = make_fixture();
  // Create a File Note through the import pipeline.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "first.txt", "text/plain", b"first words"),
      text_part("intent", "file-note"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  let page_id = body["page"]["id"].as_str().expect("id").to_string();
  let version = body["page"]["version"].as_i64().expect("version");

  let revision_parts = |expected_version: i64| {
    vec![
      file_part("file", "second.txt", "text/plain", b"second words"),
      text_part("pageId", page_id.clone()),
      text_part("expectedVersion", expected_version.to_string()),
      text_part("displayName", "second.txt"),
      text_part("detectedFormat", "text/plain"),
    ]
  };

  // Stale version -> 409, nothing written.
  let before_attachments = scalar(&fx.worker, "SELECT count(*) FROM attachments").await;
  let before_revisions = scalar(&fx.worker, "SELECT count(*) FROM page_revisions").await;
  let stale = post_multipart(
    &fx.router,
    "/api/import/file-note-revision",
    &revision_parts(version + 99),
  )
  .await;
  assert_eq!(stale.status, StatusCode::CONFLICT, "{:?}", stale.json());
  assert_eq!(stale.json()["code"], json!("version_conflict"));
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    before_attachments
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM page_revisions").await,
    before_revisions
  );

  // Success -> one attachment, one revision, one operation, version bump.
  let good = post_multipart(
    &fx.router,
    "/api/import/file-note-revision",
    &revision_parts(version),
  )
  .await;
  assert_eq!(good.status, StatusCode::OK, "{:?}", good.json());
  let good_body = good.json();
  assert!(good_body["attachmentId"].is_string());
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    before_attachments + 1
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM page_revisions").await,
    before_revisions + 1
  );
  let (_, _, _, new_version) = page_row(&fx.worker, &page_id).await.expect("page");
  assert_eq!(new_version, version + 1);

  // A revision on a non-Document page is a 400 validation error.
  let markdown = post_json(
    &fx.router,
    "/api/pages",
    json!({"title": "Not a document", "pageType": "markdown", "content": json!({"version": 1, "markdown": "# hi"}).to_string()}),
  )
  .await;
  let markdown_id = markdown.json()["page"]["id"].as_str().expect("id").to_string();
  let markdown_version = markdown.json()["page"]["version"].as_i64().expect("version");
  let res = post_multipart(
    &fx.router,
    "/api/import/file-note-revision",
    &[
      file_part("file", "second.txt", "text/plain", b"second words"),
      text_part("pageId", markdown_id),
      text_part("expectedVersion", markdown_version.to_string()),
      text_part("displayName", "second.txt"),
      text_part("detectedFormat", "text/plain"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{:?}", res.json());
  assert_eq!(res.json()["code"], json!("invalid_field"));
  assert!(res.json()["error"]
    .as_str()
    .is_some_and(|text| text.contains("Document")));
}

// ---------------------------------------------------------------------------
// Refusals and limits
// ---------------------------------------------------------------------------

#[tokio::test]
async fn import_text_too_long_and_parent_missing() {
  let fx = make_fixture();
  let over_limit = format!("# Long\n\n{}", "x".repeat(100_001));
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part("file", "huge.md", "text/markdown", over_limit.as_bytes())],
  )
  .await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
  let body = res.json();
  assert_eq!(body["code"], json!("text_too_long"));
  assert!(body["error"].as_str().is_some_and(|text| text.contains("100,000")));
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, 0);

  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "note.md", "text/markdown", b"# Note"),
      text_part("parentId", MISSING_UUID),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{:?}", res.json());
  assert_eq!(
    res.json(),
    json!({"error": "Parent page not found", "code": "parent_not_found"})
  );
}

#[tokio::test]
async fn import_envelope_refusals() {
  let fx = make_fixture();

  // Wrong media type.
  let res = post_json(&fx.router, "/api/import", json!({})).await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(
    res.json(),
    json!({"error": "This endpoint accepts a multipart file upload.", "code": "wrong_media_type"})
  );

  // No file part.
  let res = post_multipart(&fx.router, "/api/import", &[text_part("title", "x")]).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    res.json(),
    json!({"error": "No file was provided.", "code": "no_file"})
  );

  // Invalid field (empty title).
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "note.md", "text/markdown", b"# Note"),
      text_part("title", ""),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(res.json()["code"], json!("invalid_field"));

  // Oversized declared body is refused before reading.
  let request = Request::builder()
    .method(Method::POST)
    .uri(format!("{ORIGIN}/api/import"))
    .header("host", HOST)
    .header("content-type", multipart_content_type())
    .header("content-length", (100 * 1024 * 1024i64 + 1).to_string())
    .body(Body::from(multipart_body(&[file_part(
      "file",
      "note.md",
      "text/markdown",
      b"# Note",
    )])))
    .expect("request");
  let response = timeout(TIMEOUT, fx.router.clone().oneshot(request))
    .await
    .expect("oneshot")
    .expect("response");
  assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
  let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
    .await
    .expect("body");
  assert_eq!(
    serde_json::from_slice::<Value>(&bytes).expect("json"),
    json!({"error": "That file is too large", "code": "too_large"})
  );
}

// ---------------------------------------------------------------------------
// Attachment Markdown route (parser-dependent)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn markdown_route_converts_documents_and_refuses_legacy_and_unknown() {
  let fx = make_fixture();

  // DOCX.
  let docx = corpus("sample.docx");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "notes.docx",
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      &docx,
    )],
  )
  .await;
  let docx_id = res.json()["attachment"]["id"].as_str().expect("id").to_string();
  let md = get(&fx.router, &format!("/api/attachments/{docx_id}/markdown")).await;
  assert_eq!(md.status, StatusCode::OK, "{:?}", md.json());
  let body = md.json();
  assert!(body["markdown"]
    .as_str()
    .is_some_and(|text| text.contains("SPIKE_TOKEN_DOCX")));
  assert_eq!(body["truncated"], json!(false));
  assert_eq!(body["images"].as_array().map(Vec::len), Some(1));

  // PDF.
  let pdf = corpus("sample.pdf");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "report.pdf", "application/pdf", &pdf)],
  )
  .await;
  let pdf_id = res.json()["attachment"]["id"].as_str().expect("id").to_string();
  let md = get(&fx.router, &format!("/api/attachments/{pdf_id}/markdown")).await;
  assert_eq!(md.status, StatusCode::OK, "{:?}", md.json());
  assert!(md.json()["markdown"]
    .as_str()
    .is_some_and(|text| text.contains("SPIKE_TOKEN_PDF")));

  // Legacy binary Office -> 422 legacy_view_only.
  let legacy = corpus("legacy.doc");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "old.doc", "application/msword", &legacy)],
  )
  .await;
  let legacy_id = res.json()["attachment"]["id"].as_str().expect("id").to_string();
  let md = get(&fx.router, &format!("/api/attachments/{legacy_id}/markdown")).await;
  assert_eq!(md.status, StatusCode::UNPROCESSABLE_ENTITY);
  let body = md.json();
  assert_eq!(body["code"], json!("legacy_view_only"));
  assert_eq!(body["format"], json!("doc"));

  // ODG stores but has no Markdown to convert -> 422 conversion_failed.
  let odg = corpus("sample.odg");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "drawing.odg",
      "application/vnd.oasis.opendocument.graphics",
      &odg,
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let odg_id = res.json()["attachment"]["id"].as_str().expect("id").to_string();
  let md = get(&fx.router, &format!("/api/attachments/{odg_id}/markdown")).await;
  assert_eq!(md.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(md.json()["code"], json!("conversion_failed"));

  // Unknown id -> 404.
  let md = get(&fx.router, &format!("/api/attachments/{MISSING_UUID}/markdown")).await;
  assert_eq!(md.status, StatusCode::NOT_FOUND);
  assert_eq!(md.json(), json!({"error": "Not found"}));

  // An image is not convertible -> 415.
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "photo.png", "image/png", REAL_PNG)],
  )
  .await;
  let image_id = res.json()["attachment"]["id"].as_str().expect("id").to_string();
  let md = get(&fx.router, &format!("/api/attachments/{image_id}/markdown")).await;
  assert_eq!(md.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(md.json(), json!({"error": "Only documents can be converted"}));
}

// ---------------------------------------------------------------------------
// Long-name title clamping, preview/confirm agreement
// ---------------------------------------------------------------------------

#[tokio::test]
async fn long_file_name_title_is_clamped_consistently() {
  let fx = make_fixture();
  let long_name = format!("{}.md", "a".repeat(250));
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part("file", &long_name, "text/markdown", b"# Long name\n\nBody")],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let title = res.json()["page"]["title"].as_str().expect("title").to_string();
  assert!(title.chars().count() <= 200);
}

// ---------------------------------------------------------------------------
// OpenAPI + AI manifest parity (import group)
// ---------------------------------------------------------------------------

const IMPORT_OPENAPI_FIXTURE: &str = include_str!("fixtures/phase0_import_openapi.json");
const IMPORT_TOOLS_FIXTURE: &str = include_str!("fixtures/phase0_import_ai_tools.json");

#[tokio::test]
async fn import_openapi_and_manifest_match_phase0_capture() {
  let fx = make_fixture();
  let res = get(&fx.router, "/openapi.json").await;
  assert_eq!(res.status, StatusCode::OK);
  let spec = res.json();
  let fixture: Value = serde_json::from_str(IMPORT_OPENAPI_FIXTURE).expect("fixture parses");
  let bun_item = &fixture["paths"]["/api/import"];
  let rust_item = spec["paths"]
    .get("/api/import")
    .unwrap_or_else(|| panic!("Rust spec must contain /api/import: {}", spec["paths"]));
  assert_eq!(rust_item, bun_item, "POST /api/import operation mismatch");

  // Manifest: the import group holds exactly postApiImport.
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK);
  let tools_fixture: Value = serde_json::from_str(IMPORT_TOOLS_FIXTURE).expect("tools fixture");
  let expected = tools_fixture["tools"].as_array().expect("tools").clone();
  assert_eq!(expected.len(), 1);
  // Default settings disable AI tools; enable every group through the DB.
  fx.worker
    .submit(|conn| {
      conn.execute(
        "INSERT INTO settings (key, value) VALUES ('ai.tools', ?1) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![
          r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":true,"import":true}}"#
        ],
      )?;
      Ok(())
    })
    .await
    .expect("seed settings");
  let res = get(&fx.router, "/api/ai/tools").await;
  let body = res.json();
  let actual: Vec<Value> = body["tools"]
    .as_array()
    .expect("tools")
    .iter()
    .filter(|tool| tool["path"] == json!("/api/import"))
    .cloned()
    .collect();
  assert_eq!(actual, expected);
}

// ---------------------------------------------------------------------------
// Round C: bytes end to end, preview order
// ---------------------------------------------------------------------------

async fn stored_blob(worker: &DbWorker, id: &str) -> Option<Vec<u8>> {
  let id = id.to_string();
  worker
    .submit(move |conn| {
      let blob = conn
        .query_row(
          "SELECT data FROM attachments WHERE id = ?",
          rusqlite::params![id],
          |row| row.get::<_, Option<Vec<u8>>>(0),
        )
        .ok()
        .flatten();
      Ok(blob)
    })
    .await
    .expect("blob read")
}

#[tokio::test]
async fn stored_blob_equals_the_uploaded_bytes_exactly() {
  let fx = make_fixture();
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "tiny.png", "image/png", REAL_PNG)],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let id = res.json()["attachment"]["id"].as_str().expect("id").to_string();
  let stored = stored_blob(&fx.worker, &id).await.expect("blob");
  // Byte for byte, NUL bytes included: the BLOB round-trips the upload.
  assert_eq!(stored, REAL_PNG);
}

#[tokio::test]
async fn preview_preserves_file_order_and_keeps_markdown_in_the_response() {
  let fx = make_fixture();
  let parts: Vec<Part> = (0..3)
    .map(|index| {
      file_part(
        "file",
        &format!("f{index}.md"),
        "text/markdown",
        format!("# {index}").as_bytes(),
      )
    })
    .collect();
  let res = post_multipart(&fx.router, "/api/import/preview", &parts).await;
  assert_eq!(res.status, StatusCode::OK, "{:?}", res.json());
  let body = res.json();
  let pages = body["pages"].as_array().expect("pages");
  let titles: Vec<&str> = pages
    .iter()
    .map(|page| page["title"].as_str().expect("title"))
    .collect();
  // Two preparations run at a time but results keep submission order.
  assert_eq!(titles, vec!["f0", "f1", "f2"]);
  // The Markdown is in the response even though the stored preview drops it.
  assert_eq!(pages[1]["markdown"], json!("# 1"));
}
