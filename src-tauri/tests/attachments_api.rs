//! Phase 5 Round B attachment-route tests: oneshot against
//! `build_router` with a temp DB (full migration chain via the real
//! `DbWorker`). Rows are seeded directly in SQL, as Bun's repository
//! tests do — no upload path exists yet (Phase 7). Mirrors
//! `tests/{attachments,attachment-ai-routes,attachment-text-contract,
//! signatureless-attachment-storage,document-attachments,
//! attachment-retention}.test.ts` at the read/operation layer.
//! OpenAPI/manifest parity compares against the committed Phase 0
//! capture slices in `tests/fixtures/`. No listener is bound.

mod common;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::features::attachments::models::{
  DEFAULT_UNREFERENCED_MIN_AGE_MS, TRASHED_ATTACHMENT_RETENTION_DAYS,
};
use rtwiki_lib::features::attachments::service::{
  find_unreferenced_attachments, get_import_source, get_import_source_by_page,
  purge_expired_trashed_attachments, reclaim_unreferenced_attachments, TrashedRetentionReason,
};
use rtwiki_lib::http::build_router;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const TIMEOUT: Duration = Duration::from_secs(10);
const ORIGIN: &str = "http://127.0.0.1:8080";
const HOST: &str = "127.0.0.1:8080";
const PAGINATION_MESSAGE: &str =
  "Invalid pagination: limit must be an integer from 1 to 100 and offset a non-negative integer";
const DOCUMENT_CSP: &str = "default-src 'none'; sandbox";
const NOW_ISO: &str = "2026-09-29T12:00:00.000Z";

struct Fixture {
  _temp: common::TempDir,
  worker: Arc<DbWorker>,
  _state: Arc<AppState>,
  router: axum::Router,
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
  let state = Arc::new(AppState::new(
    config,
    web_dir,
    worker.clone(),
    common::test_logger(),
  ));
  let router = build_router(state.clone());
  Fixture {
    _temp: temp,
    worker,
    _state: state,
    router,
  }
}

struct Response {
  status: StatusCode,
  headers: HeaderMap,
  body: Vec<u8>,
}

async fn send(router: &axum::Router, method: Method, path: &str) -> Response {
  let request = Request::builder()
    .method(method)
    .uri(format!("{ORIGIN}{path}"))
    .header("host", HOST)
    .body(Body::empty())
    .expect("build request");
  let response = timeout(TIMEOUT, router.clone().oneshot(request))
    .await
    .expect("oneshot must not time out")
    .expect("oneshot must succeed");
  let status = response.status();
  let headers = response.headers().clone();
  let bytes = timeout(TIMEOUT, axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024))
    .await
    .expect("collect must not time out")
    .expect("collect body");
  Response {
    status,
    headers,
    body: bytes.to_vec(),
  }
}

async fn get(router: &axum::Router, path: &str) -> Response {
  send(router, Method::GET, path).await
}

fn json_body(response: &Response) -> Value {
  serde_json::from_slice(&response.body)
    .unwrap_or_else(|err| panic!("body must be JSON: {err}; body: {}", String::from_utf8_lossy(&response.body)))
}

fn header_str<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
  response.headers.get(name).and_then(|v| v.to_str().ok())
}

fn now_ms() -> i64 {
  chrono::DateTime::parse_from_rfc3339(NOW_ISO)
    .expect("fixed instant parses")
    .timestamp_millis()
}

fn iso_ms(ms: i64) -> String {
  chrono::DateTime::from_timestamp_millis(ms)
    .expect("valid instant")
    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
    .to_string()
}

/// Seeds one attachment row directly (Bun tests seed via
/// `insertAttachment`; the Rust insert is Phase 7).
#[allow(clippy::too_many_arguments)]
async fn seed_attachment(
  worker: &DbWorker,
  id: &str,
  mime_type: &str,
  kind: &str,
  extracted_text: Option<&str>,
  original_name: Option<&str>,
  data: Option<&[u8]>,
  bytes_stored: i64,
  deleted_at: Option<&str>,
  created_at: &str,
) {
  let byte_size = data.map(|d| d.len() as i64).unwrap_or(0);
  let id = id.to_string();
  let mime_type = mime_type.to_string();
  let kind = kind.to_string();
  let extracted_text = extracted_text.map(str::to_string);
  let original_name = original_name.map(str::to_string);
  let data = data.map(|d| d.to_vec());
  let deleted_at = deleted_at.map(str::to_string);
  let created_at = created_at.to_string();
  worker
    .submit(move |conn| {
      conn.execute(
        "INSERT INTO attachments (id, mime_type, byte_size, kind, extracted_text, original_name, checksum, data, bytes_stored, deleted_at, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?9, ?10)",
        rusqlite::params![
          id, mime_type, byte_size, kind, extracted_text, original_name, data, bytes_stored,
          deleted_at, created_at
        ],
      )?;
      Ok(())
    })
    .await
    .expect("seed attachment");
}

async fn seed_page(worker: &DbWorker, id: &str, content: &str, deleted_at: Option<&str>) {
  let id = id.to_string();
  let content = content.to_string();
  let deleted_at = deleted_at.map(str::to_string);
  worker
    .submit(move |conn| {
      conn.execute(
        "INSERT INTO pages (id, title, content, page_type, parent_id, position, deleted_at) \
         VALUES (?1, 'seeded', ?2, 'rich', NULL, 0, ?3)",
        rusqlite::params![id, content, deleted_at],
      )?;
      Ok(())
    })
    .await
    .expect("seed page");
}

async fn seed_revision(
  worker: &DbWorker,
  id: &str,
  page_id: &str,
  content: &str,
  search_content: Option<&str>,
) {
  let id = id.to_string();
  let page_id = page_id.to_string();
  let content = content.to_string();
  let search_content = search_content.map(str::to_string);
  worker
    .submit(move |conn| {
      conn.execute(
        "INSERT INTO page_revisions (id, page_id, version, title, content, page_type, parent_id, position, search_content, capture_kind, captured_at, created_at) \
         VALUES (?1, ?2, 1, 'seeded', ?3, 'rich', NULL, 0, ?4, 'before_update', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
        rusqlite::params![id, page_id, content, search_content],
      )?;
      Ok(())
    })
    .await
    .expect("seed revision");
}

async fn seed_setting(worker: &DbWorker, key: &str, value: &str) {
  let key = key.to_string();
  let value = value.to_string();
  worker
    .submit(move |conn| {
      conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![key, value],
      )?;
      Ok(())
    })
    .await
    .expect("seed setting");
}

async fn attachment_row(worker: &DbWorker, id: &str) -> Option<(Option<Vec<u8>>, Option<String>)> {
  let id = id.to_string();
  worker
    .submit(move |conn| {
      let row = conn
        .query_row(
          "SELECT data, deleted_at FROM attachments WHERE id = ?1",
          rusqlite::params![id],
          |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
      Ok(row)
    })
    .await
    .expect("read attachment row")
}

use rusqlite::OptionalExtension;

fn page_content_referencing(ids: &[&str]) -> String {
  let blocks: Vec<Value> = ids
    .iter()
    .map(|id| {
      json!({
        "id": format!("b-{id}"),
        "type": "image",
        "props": {"url": format!("/api/attachments/{id}")},
        "content": [{"type": "text", "text": ""}],
        "children": []
      })
    })
    .collect();
  Value::Array(blocks).to_string()
}

// ---------------------------------------------------------------------------
// Living list (pagination, order, AI summary shape)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn living_list_paginates_newest_first_and_refuses_bad_windows() {
  let fx = make_fixture();
  for (id, created) in [
    ("att-old", "2026-01-01T00:00:00.000Z"),
    ("att-mid", "2026-02-01T00:00:00.000Z"),
    ("att-new", "2026-03-01T00:00:00.000Z"),
  ] {
    seed_attachment(
      &fx.worker, id, "image/png", "image", None, Some("p.png"), Some(b"png"), 1, None, created,
    )
    .await;
  }
  seed_attachment(
    &fx.worker,
    "att-trashed",
    "image/png",
    "image",
    None,
    Some("t.png"),
    Some(b"png"),
    1,
    Some("2026-04-01T00:00:00.000Z"),
    "2026-04-01T00:00:00.000Z",
  )
  .await;

  let res = get(&fx.router, "/api/attachments").await;
  assert_eq!(res.status, StatusCode::OK, "{}", String::from_utf8_lossy(&res.body));
  let body = json_body(&res);
  assert_eq!(body["total"], json!(3), "trashed excluded from total: {body}");
  let ids: Vec<&str> = body["attachments"]
    .as_array()
    .expect("attachments")
    .iter()
    .map(|a| a["id"].as_str().expect("id"))
    .collect();
  assert_eq!(ids, ["att-new", "att-mid", "att-old"], "created_at DESC: {body}");
  // AI summary shape: exactly the six metadata fields, no text leak.
  let first = &body["attachments"][0];
  let mut keys: Vec<&str> = first.as_object().expect("summary").keys().map(String::as_str).collect();
  keys.sort();
  assert_eq!(
    keys,
    ["byteSize", "hasExtractedText", "id", "kind", "mimeType", "originalName"]
  );
  assert_eq!(first["hasExtractedText"], json!(false));

  let res = get(&fx.router, "/api/attachments?limit=1&offset=0").await;
  let first_page = json_body(&res);
  assert_eq!(first_page["attachments"].as_array().expect("page").len(), 1);
  assert_eq!(first_page["attachments"][0]["id"], json!("att-new"));
  assert_eq!(first_page["total"], json!(3));
  let res = get(&fx.router, "/api/attachments?limit=1&offset=1").await;
  let second_page = json_body(&res);
  assert_eq!(second_page["attachments"][0]["id"], json!("att-mid"));

  for query in ["limit=0", "limit=101", "limit=abc", "offset=-1", "offset=1.5"] {
    let res = get(&fx.router, &format!("/api/attachments?{query}")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{query}");
    assert_eq!(json_body(&res), json!({"error": PAGINATION_MESSAGE}), "{query}");
  }
}

#[tokio::test]
async fn trash_list_contains_only_trashed_with_response_shape() {
  let fx = make_fixture();
  seed_attachment(
    &fx.worker, "att-live", "image/png", "image", None, Some("live.png"), Some(b"x"), 1, None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker,
    "att-dead",
    "text/plain",
    "document",
    Some("extracted words"),
    Some("notes.txt"),
    Some(b"hello"),
    1,
    Some("2026-02-01T00:00:00.000Z"),
    "2026-01-15T00:00:00.000Z",
  )
  .await;

  let res = get(&fx.router, "/api/attachments/trash").await;
  assert_eq!(res.status, StatusCode::OK);
  let body = json_body(&res);
  assert_eq!(body["total"], json!(1));
  let entry = &body["attachments"][0];
  assert_eq!(entry["id"], json!("att-dead"));
  assert_eq!(entry["url"], json!("/api/attachments/att-dead"));
  assert_eq!(entry["mimeType"], json!("text/plain"));
  assert_eq!(entry["kind"], json!("document"));
  assert_eq!(entry["signatureless"], json!(true));
  assert_eq!(entry["originalName"], json!("notes.txt"));
  assert_eq!(entry["deletedAt"], json!("2026-02-01T00:00:00.000Z"));
  let mut keys: Vec<&str> = entry.as_object().expect("entry").keys().map(String::as_str).collect();
  keys.sort();
  assert_eq!(
    keys,
    ["byteSize", "deletedAt", "id", "kind", "mimeType", "originalName", "signatureless", "url"]
  );
}

// ---------------------------------------------------------------------------
// Download / view serving
// ---------------------------------------------------------------------------

#[tokio::test]
async fn download_image_serves_bytes_inline_without_disposition() {
  let fx = make_fixture();
  let png: &[u8] = b"\x89PNG\r\n\x1a\nfake-png-bytes";
  seed_attachment(
    &fx.worker, "img1", "image/png", "image", None, Some("d.png"), Some(png), 1, None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;

  let res = get(&fx.router, "/api/attachments/img1").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(res.body, png, "bytes exact");
  assert_eq!(header_str(&res, "content-type"), Some("image/png"));
  assert_eq!(header_str(&res, "x-content-type-options"), Some("nosniff"));
  assert_eq!(header_str(&res, "cache-control"), Some("private, no-cache"));
  assert_eq!(header_str(&res, "etag"), Some("\"img1\""));
  assert_eq!(
    header_str(&res, "content-length"),
    Some(png.len().to_string().as_str())
  );
  assert_eq!(header_str(&res, "content-disposition"), None, "images are not downloads");
  assert_eq!(
    header_str(&res, "content-security-policy"),
    None,
    "no document CSP on an image (main app sends none, ADR-046)"
  );
}

#[tokio::test]
async fn download_document_is_forced_with_blocking_csp() {
  let fx = make_fixture();
  let pdf: &[u8] = b"%PDF-1.4 fake lecture bytes";
  seed_attachment(
    &fx.worker, "doc1", "application/pdf", "document", Some("lecture text"), Some("lecture.pdf"),
    Some(pdf), 1, None, "2026-01-01T00:00:00.000Z",
  )
  .await;

  let res = get(&fx.router, "/api/attachments/doc1").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(res.body, pdf);
  assert_eq!(header_str(&res, "content-type"), Some("application/pdf"));
  let disposition = header_str(&res, "content-disposition").expect("disposition");
  assert!(disposition.starts_with("attachment;"), "{disposition}");
  assert!(disposition.contains("filename*=UTF-8''lecture.pdf"), "{disposition}");
  assert_eq!(header_str(&res, "content-security-policy"), Some(DOCUMENT_CSP));
  assert_eq!(header_str(&res, "cache-control"), Some("private, no-cache"));
  assert_eq!(header_str(&res, "etag"), Some("\"doc1\""));
}

#[tokio::test]
async fn view_document_is_inline_with_same_csp() {
  let fx = make_fixture();
  let pdf: &[u8] = b"%PDF-1.4 viewable";
  seed_attachment(
    &fx.worker, "doc2", "application/pdf", "document", None, Some("lecture.pdf"), Some(pdf), 1,
    None, "2026-01-01T00:00:00.000Z",
  )
  .await;

  let res = get(&fx.router, "/api/attachments/doc2/view").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(res.body, pdf);
  let disposition = header_str(&res, "content-disposition").expect("disposition");
  assert!(disposition.starts_with("inline;"), "{disposition}");
  assert!(disposition.contains("filename*=UTF-8''lecture.pdf"), "{disposition}");
  assert_eq!(header_str(&res, "content-security-policy"), Some(DOCUMENT_CSP));
  assert_eq!(header_str(&res, "cache-control"), Some("private, no-cache"));
}

#[tokio::test]
async fn view_refuses_images_signatureless_and_legacy_office() {
  let fx = make_fixture();
  seed_attachment(
    &fx.worker, "img1", "image/png", "image", None, Some("p.png"), Some(b"png"), 1, None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker, "txt1", "text/plain", "document", Some("notes"), Some("n.txt"), Some(b"notes"), 1,
    None, "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker, "doc1", "application/msword", "document", None, Some("old.doc"), Some(b"ole"), 1,
    None, "2026-01-01T00:00:00.000Z",
  )
  .await;

  // Image: 400 Not a document.
  let res = get(&fx.router, "/api/attachments/img1/view").await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Not a document"}));

  // Signature-less: bytes download as forced attachment, view refuses 404.
  let res = get(&fx.router, "/api/attachments/txt1").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(res.body, b"notes");
  let disposition = header_str(&res, "content-disposition").expect("disposition");
  assert!(disposition.starts_with("attachment;"), "{disposition}");
  assert_eq!(header_str(&res, "content-security-policy"), Some(DOCUMENT_CSP));
  let res = get(&fx.router, "/api/attachments/txt1/view").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));

  // Legacy Office: download 200, view 404.
  let res = get(&fx.router, "/api/attachments/doc1").await;
  assert_eq!(res.status, StatusCode::OK);
  let res = get(&fx.router, "/api/attachments/doc1/view").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn legacy_null_data_rows_404_on_bytes_but_text_survives() {
  let fx = make_fixture();
  // Legacy signature-less row (ADR-023): bytes discarded, bytes_stored 0.
  seed_attachment(
    &fx.worker, "legacy1", "text/plain", "document", Some("old extracted text"), Some("old.txt"),
    None, 0, None, "2026-01-01T00:00:00.000Z",
  )
  .await;
  // Never-migrated row: claims bytes (bytes_stored 1) but data is NULL.
  seed_attachment(
    &fx.worker, "legacy2", "application/pdf", "document", Some("pdf text"), Some("p.pdf"), None,
    1, None, "2026-01-01T00:00:00.000Z",
  )
  .await;

  for id in ["legacy1", "legacy2"] {
    let res = get(&fx.router, &format!("/api/attachments/{id}")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "download {id}");
    assert_eq!(json_body(&res), json!({"error": "Not found"}));
    let res = get(&fx.router, &format!("/api/attachments/{id}/view")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "view {id}");
  }

  // /text never consults the bytes in Bun: extracted text still answers.
  let res = get(&fx.router, "/api/attachments/legacy1/text").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res)["text"], json!("old extracted text"));
}

#[tokio::test]
async fn missing_and_trashed_ids_404_everywhere() {
  let fx = make_fixture();
  seed_attachment(
    &fx.worker, "gone1", "image/png", "image", None, Some("g.png"), Some(b"png"), 1,
    Some("2026-02-01T00:00:00.000Z"), "2026-01-01T00:00:00.000Z",
  )
  .await;
  for path in [
    "/api/attachments/nope",
    "/api/attachments/nope/view",
    "/api/attachments/nope/text",
    "/api/attachments/gone1",
    "/api/attachments/gone1/view",
    "/api/attachments/gone1/text",
  ] {
    let res = get(&fx.router, path).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "{path}");
    assert_eq!(json_body(&res), json!({"error": "Not found"}), "{path}");
  }
}

// ---------------------------------------------------------------------------
// Text endpoint
// ---------------------------------------------------------------------------

#[tokio::test]
async fn text_endpoint_contract() {
  let fx = make_fixture();
  seed_attachment(
    &fx.worker, "doc1", "application/pdf", "document", Some("cell biology notes"),
    Some("secret-name.pdf"), Some(b"%PDF"), 1, None, "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker, "img1", "image/png", "image", None, Some("a.png"), Some(b"png"), 1, None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker, "leg1", "application/msword", "document", None, Some("old.doc"), Some(b"ole"), 1,
    None, "2026-01-01T00:00:00.000Z",
  )
  .await;

  let res = get(&fx.router, "/api/attachments/doc1/text").await;
  assert_eq!(res.status, StatusCode::OK);
  let body = json_body(&res);
  let mut keys: Vec<&str> = body.as_object().expect("body").keys().map(String::as_str).collect();
  keys.sort();
  assert_eq!(keys, ["extracted", "format", "kind", "text"]);
  assert_eq!(body["text"], json!("cell biology notes"));
  assert_eq!(body["kind"], json!("document"));
  assert_eq!(body["format"], json!("pdf"));
  assert_eq!(body["extracted"], json!(true));
  assert!(body.get("originalName").is_none(), "no filename leak: {body}");

  let res = get(&fx.router, "/api/attachments/img1/text").await;
  let body = json_body(&res);
  assert_eq!(body["kind"], json!("image"));
  assert_eq!(body["text"], json!(""));
  assert_eq!(body["format"], Value::Null);
  assert_eq!(body["extracted"], json!(false));

  let res = get(&fx.router, "/api/attachments/leg1/text").await;
  let body = json_body(&res);
  assert_eq!(body["format"], json!("doc"));
  assert_eq!(body["extracted"], json!(false));
}

// ---------------------------------------------------------------------------
// Page-attachments list
// ---------------------------------------------------------------------------

#[tokio::test]
async fn page_attachments_list_in_reference_order() {
  let fx = make_fixture();
  seed_attachment(
    &fx.worker, "att1", "image/png", "image", None, Some("one.png"), Some(b"1"), 1, None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker, "att2", "application/pdf", "document", Some("two text"), Some("two.pdf"),
    Some(b"22"), 1, None, "2026-01-02T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker, "att3", "image/png", "image", None, Some("three.png"), Some(b"333"), 1,
    Some("2026-02-01T00:00:00.000Z"), "2026-01-03T00:00:00.000Z",
  )
  .await;
  // Reference order att2, att1, att2 (dup), att3 (trashed), missing.
  seed_page(
    &fx.worker,
    "page1",
    &page_content_referencing(&["att2", "att1", "att2", "att3", "att-missing"]),
    None,
  )
  .await;
  seed_page(&fx.worker, "page-empty", "[]", None).await;
  seed_page(
    &fx.worker,
    "page-trashed",
    &page_content_referencing(&["att1"]),
    Some("2026-03-01T00:00:00.000Z"),
  )
  .await;

  let res = get(&fx.router, "/api/pages/page1/attachments").await;
  assert_eq!(res.status, StatusCode::OK, "{}", String::from_utf8_lossy(&res.body));
  let body = json_body(&res);
  assert_eq!(body["total"], json!(2));
  let ids: Vec<&str> = body["attachments"]
    .as_array()
    .expect("attachments")
    .iter()
    .map(|a| a["id"].as_str().expect("id"))
    .collect();
  assert_eq!(ids, ["att2", "att1"], "reference order, trashed/missing skipped: {body}");
  assert_eq!(body["attachments"][0]["hasExtractedText"], json!(true));
  assert_eq!(body["attachments"][1]["hasExtractedText"], json!(false));

  let res = get(&fx.router, "/api/pages/page-empty/attachments").await;
  assert_eq!(json_body(&res), json!({"attachments": [], "total": 0}));

  for page in ["page-missing", "page-trashed"] {
    let res = get(&fx.router, &format!("/api/pages/{page}/attachments")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "{page}");
    assert_eq!(json_body(&res), json!({"error": "Page not found"}), "{page}");
  }
}

// ---------------------------------------------------------------------------
// Soft delete / restore / permanent delete
// ---------------------------------------------------------------------------

#[tokio::test]
async fn soft_delete_hides_but_preserves_bytes_then_restore() {
  let fx = make_fixture();
  let png: &[u8] = b"png-bytes-to-keep";
  seed_attachment(
    &fx.worker, "att1", "image/png", "image", None, Some("keep.png"), Some(png), 1, None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;

  let res = send(&fx.router, Method::DELETE, "/api/attachments/att1").await;
  assert_eq!(res.status, StatusCode::OK, "{}", String::from_utf8_lossy(&res.body));
  assert_eq!(json_body(&res), json!({"ok": true}));

  // Bytes preserved, deleted_at set.
  let (data, deleted_at) = attachment_row(&fx.worker, "att1").await.expect("row kept");
  assert_eq!(data.as_deref(), Some(png));
  assert!(deleted_at.is_some());

  // Invisible to ordinary reads; visible in trash.
  let res = get(&fx.router, "/api/attachments/att1").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  let res = get(&fx.router, "/api/attachments/trash").await;
  let trash = json_body(&res);
  assert_eq!(trash["attachments"][0]["id"], json!("att1"));
  assert!(trash["attachments"][0]["deletedAt"].is_string());

  // Operation logged.
  let ops = count_ops(&fx.worker, "attachment.trash", "att1").await;
  assert_eq!(ops, 1);

  // Restore brings it back with the same bytes.
  let res = send(&fx.router, Method::POST, "/api/attachments/att1/restore").await;
  assert_eq!(res.status, StatusCode::OK, "{}", String::from_utf8_lossy(&res.body));
  let body = json_body(&res);
  assert_eq!(body["attachment"]["id"], json!("att1"));
  assert_eq!(body["attachment"]["deletedAt"], Value::Null);
  let res = get(&fx.router, "/api/attachments/att1").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(res.body, png);
  assert_eq!(count_ops(&fx.worker, "attachment.restore", "att1").await, 1);

  // Second soft delete of a missing id, and restore of a living id: 404.
  let res = send(&fx.router, Method::DELETE, "/api/attachments/nope").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
  let res = send(&fx.router, Method::POST, "/api/attachments/att1/restore").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
}

async fn count_ops(worker: &DbWorker, kind: &str, attachment_id: &str) -> i64 {
  let kind = kind.to_string();
  let attachment_id = attachment_id.to_string();
  worker
    .submit(move |conn| {
      let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM operation_log WHERE operation_kind = ?1 AND target_attachment_id = ?2",
        rusqlite::params![kind, attachment_id],
        |row| row.get(0),
      )?;
      Ok(count)
    })
    .await
    .expect("count ops")
}

#[tokio::test]
async fn permanent_delete_requires_confirm_and_purges() {
  let fx = make_fixture();
  seed_attachment(
    &fx.worker, "att1", "image/png", "image", None, Some("x.png"), Some(b"x"), 1,
    Some("2026-02-01T00:00:00.000Z"), "2026-01-01T00:00:00.000Z",
  )
  .await;

  // No confirm: 400 with code, row untouched.
  let res = send(&fx.router, Method::DELETE, "/api/attachments/att1/permanent").await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Confirmation required", "code": "confirmation_required"})
  );
  assert!(attachment_row(&fx.worker, "att1").await.is_some());

  // Confirm on a missing id: 404 (confirm check passes first).
  let res = send(
    &fx.router,
    Method::DELETE,
    "/api/attachments/nope/permanent?confirm=permanent",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);

  // Confirm purges row + bytes and logs.
  let res = send(
    &fx.router,
    Method::DELETE,
    "/api/attachments/att1/permanent?confirm=permanent",
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", String::from_utf8_lossy(&res.body));
  assert_eq!(json_body(&res), json!({"ok": true}));
  assert!(attachment_row(&fx.worker, "att1").await.is_none());
  assert_eq!(
    count_ops(&fx.worker, "attachment.permanent_delete", "att1").await,
    1
  );
}

#[tokio::test]
async fn permanent_delete_percent_decoded_confirm() {
  // Hono `c.req.query('confirm')` percent-decodes the key (and the
  // value), so `con%66irm=permanent` must pass the permanent-delete
  // gate exactly as the plain form does; a wrong value still refuses.
  let fx = make_fixture();
  seed_attachment(
    &fx.worker, "att-enc", "image/png", "image", None, Some("x.png"), Some(b"x"), 1,
    Some("2026-02-01T00:00:00.000Z"), "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker, "att-plain", "image/png", "image", None, Some("y.png"), Some(b"y"), 1,
    Some("2026-02-01T00:00:00.000Z"), "2026-01-01T00:00:00.000Z",
  )
  .await;

  // Wrong value: refused, row untouched.
  let res = send(
    &fx.router,
    Method::DELETE,
    "/api/attachments/att-enc/permanent?confirm=wrong",
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Confirmation required", "code": "confirmation_required"})
  );
  assert!(attachment_row(&fx.worker, "att-enc").await.is_some());

  // Percent-decoded key: accepted, row purged.
  let res = send(
    &fx.router,
    Method::DELETE,
    "/api/attachments/att-enc/permanent?con%66irm=permanent",
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", String::from_utf8_lossy(&res.body));
  assert_eq!(json_body(&res), json!({"ok": true}));
  assert!(attachment_row(&fx.worker, "att-enc").await.is_none());

  // Plain form still works.
  let res = send(
    &fx.router,
    Method::DELETE,
    "/api/attachments/att-plain/permanent?confirm=permanent",
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", String::from_utf8_lossy(&res.body));
  assert_eq!(json_body(&res), json!({"ok": true}));
  assert!(attachment_row(&fx.worker, "att-plain").await.is_none());
}

// ---------------------------------------------------------------------------
// Retention sweeps (service-level; Bun exposes no route)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn retention_reclaim_only_old_unreferenced_living() {
  let fx = make_fixture();
  let now = now_ms();
  let day = 24 * 60 * 60 * 1000;
  let old = iso_ms(now - 60 * day);
  let young = iso_ms(now - day);
  seed_attachment(&fx.worker, "orphan-old", "image/png", "image", None, Some("o.png"), Some(b"1234"), 1, None, &old).await;
  seed_attachment(&fx.worker, "orphan-young", "image/png", "image", None, Some("y.png"), Some(b"12"), 1, None, &young).await;
  seed_attachment(&fx.worker, "used-live", "image/png", "image", None, Some("u.png"), Some(b"u"), 1, None, &old).await;
  seed_attachment(&fx.worker, "used-binned", "image/png", "image", None, Some("b.png"), Some(b"b"), 1, None, &old).await;
  seed_attachment(&fx.worker, "used-revision", "image/png", "image", None, Some("r.png"), Some(b"r"), 1, None, &old).await;
  seed_attachment(&fx.worker, "orphan-unknown-age", "image/png", "image", None, Some("n.png"), Some(b"n"), 1, None, "not-a-date").await;
  seed_page(&fx.worker, "p-live", &page_content_referencing(&["used-live"]), None).await;
  seed_page(
    &fx.worker,
    "p-binned",
    &page_content_referencing(&["used-binned"]),
    Some("2026-09-01T00:00:00.000Z"),
  )
  .await;
  seed_revision(
    &fx.worker,
    "rev1",
    "p-live",
    &page_content_referencing(&["used-revision"]),
    None,
  )
  .await;

  let found = find_unreferenced_attachments(&fx.worker, now).await.expect("find");
  let mut found_ids: Vec<&str> = found.iter().map(|o| o.id.as_str()).collect();
  found_ids.sort();
  assert_eq!(found_ids, ["orphan-old", "orphan-unknown-age", "orphan-young"]);

  let result = reclaim_unreferenced_attachments(
    &fx.worker,
    DEFAULT_UNREFERENCED_MIN_AGE_MS,
    now,
  )
  .await
  .expect("reclaim");
  assert_eq!(result.reclaimed, ["orphan-old"]);
  assert_eq!(result.bytes, 4);
  let mut too_young: Vec<&str> = result.too_young.iter().map(|o| o.id.as_str()).collect();
  too_young.sort();
  assert_eq!(too_young, ["orphan-unknown-age", "orphan-young"]);
  assert!(result.failed.is_empty());

  assert!(attachment_row(&fx.worker, "orphan-old").await.is_none());
  for kept in ["orphan-young", "used-live", "used-binned", "used-revision", "orphan-unknown-age"] {
    assert!(attachment_row(&fx.worker, kept).await.is_some(), "{kept} kept");
  }

  // Unknown age is never reclaimable, even at a zero threshold.
  let result = reclaim_unreferenced_attachments(&fx.worker, 0, now).await.expect("reclaim 0");
  assert_eq!(result.reclaimed, ["orphan-young"]);
  assert_eq!(result.too_young.len(), 1);
  assert_eq!(result.too_young[0].id, "orphan-unknown-age");
  assert_eq!(result.too_young[0].age_since_upload_ms, None);
}

#[tokio::test]
async fn retention_purge_expired_trashed_respects_references_and_boundary() {
  let fx = make_fixture();
  let now = now_ms();
  let day = 24 * 60 * 60 * 1000;
  let cutoff = now - TRASHED_ATTACHMENT_RETENTION_DAYS * day;
  let expired = iso_ms(cutoff - 1);
  let at_cutoff = iso_ms(cutoff);
  let recent = iso_ms(now - day);
  let created = "2026-01-01T00:00:00.000Z";

  seed_attachment(&fx.worker, "purge-me", "image/png", "image", None, Some("p.png"), Some(b"12345"), 1, Some(&expired), created).await;
  seed_attachment(&fx.worker, "at-boundary", "image/png", "image", None, Some("b.png"), Some(b"b"), 1, Some(&at_cutoff), created).await;
  seed_attachment(&fx.worker, "too-young", "image/png", "image", None, Some("y.png"), Some(b"y"), 1, Some(&recent), created).await;
  seed_attachment(&fx.worker, "bad-date", "image/png", "image", None, Some("d.png"), Some(b"d"), 1, Some("garbage"), created).await;
  seed_attachment(&fx.worker, "page-ref", "image/png", "image", None, Some("pr.png"), Some(b"p"), 1, Some(&expired), created).await;
  seed_attachment(&fx.worker, "rev-ref", "image/png", "image", None, Some("rr.png"), Some(b"r"), 1, Some(&expired), created).await;
  seed_attachment(&fx.worker, "still-living", "image/png", "image", None, Some("l.png"), Some(b"l"), 1, None, created).await;
  seed_page(&fx.worker, "p1", &page_content_referencing(&["page-ref"]), None).await;
  seed_revision(&fx.worker, "rev1", "p1", &page_content_referencing(&["rev-ref"]), None).await;

  let result = purge_expired_trashed_attachments(
    &fx.worker,
    now,
    TRASHED_ATTACHMENT_RETENTION_DAYS,
  )
  .await
  .expect("purge");
  assert_eq!(result.purged, ["purge-me"]);
  assert_eq!(result.bytes, 5);
  let retained: Vec<(&str, TrashedRetentionReason)> =
    result.retained.iter().map(|r| (r.id.as_str(), r.reason)).collect();
  assert!(retained.contains(&("at-boundary", TrashedRetentionReason::Young)), "{retained:?}");
  assert!(retained.contains(&("too-young", TrashedRetentionReason::Young)), "{retained:?}");
  assert!(retained.contains(&("bad-date", TrashedRetentionReason::Young)), "{retained:?}");
  assert!(
    retained.contains(&("page-ref", TrashedRetentionReason::PageReference)),
    "{retained:?}"
  );
  assert!(
    retained.contains(&("rev-ref", TrashedRetentionReason::RevisionReference)),
    "{retained:?}"
  );

  assert!(attachment_row(&fx.worker, "purge-me").await.is_none());
  for kept in ["at-boundary", "too-young", "bad-date", "page-ref", "rev-ref", "still-living"] {
    assert!(attachment_row(&fx.worker, kept).await.is_some(), "{kept} kept");
  }
  // The purge logs its permanent_delete inside the same transaction.
  assert_eq!(
    count_ops(&fx.worker, "attachment.permanent_delete", "purge-me").await,
    1
  );
}

// ---------------------------------------------------------------------------
// Import provenance reads (no endpoint in Bun — service reads only)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn provenance_reads_by_id_and_page() {
  let fx = make_fixture();
  fx.worker
    .submit(|conn| {
      conn.execute(
        "INSERT INTO import_sources (id, page_id, attachment_id, source_kind, original_name, byte_size, checksum, mime_type) \
         VALUES ('src1', 'page1', 'att1', 'file', 'notes.txt', 42, 'abc123', 'text/plain')",
        [],
      )?;
      Ok(())
    })
    .await
    .expect("seed provenance");

  let by_page = get_import_source_by_page(&fx.worker, "page1")
    .await
    .expect("read by page")
    .expect("row exists");
  assert_eq!(by_page.id, "src1");
  assert_eq!(by_page.attachment_id, "att1");
  assert_eq!(by_page.source_kind, "file");
  assert_eq!(by_page.original_name, "notes.txt");
  assert_eq!(by_page.byte_size, 42);
  assert_eq!(by_page.checksum, "abc123");
  assert_eq!(by_page.mime_type, "text/plain");

  let by_id = get_import_source(&fx.worker, "src1")
    .await
    .expect("read by id")
    .expect("row exists");
  assert_eq!(by_id.page_id, "page1");

  assert!(get_import_source_by_page(&fx.worker, "nope").await.expect("read").is_none());
  assert!(get_import_source(&fx.worker, "nope").await.expect("read").is_none());
}

// ---------------------------------------------------------------------------
// Phase 7 upload + markdown routes are mounted
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_markdown_and_import_routes_are_mounted() {
  let fx = make_fixture();

  // Upload: a non-multipart body has no file field, exactly as Hono's
  // parseBody returns {} for it (no content-type check on this route).
  let res = send(&fx.router, Method::POST, "/api/attachments").await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "No file provided"}));

  // Markdown: unknown id is 404.
  let res = get(&fx.router, "/api/attachments/missing/markdown").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));

  // Markdown: a legacy binary Office row is view-only (no parser needed).
  seed_attachment(
    &fx.worker, "legacy1", "application/msword", "document", Some(""), Some("old.doc"),
    Some(b"legacy-bytes"), 1, None, "2026-01-01T00:00:00.000Z",
  )
  .await;
  let res = get(&fx.router, "/api/attachments/legacy1/markdown").await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(
    json_body(&res),
    json!({
      "error": "Legacy Office files are view-only; save as a modern format to convert them.",
      "code": "legacy_view_only",
      "format": "doc"
    })
  );

  // Markdown: signature-less text converts in-process (no worker needed).
  seed_attachment(
    &fx.worker, "txt1", "text/markdown", "document", Some("hi"), Some("n.md"),
    Some(b"# hello"), 1, None, "2026-01-01T00:00:00.000Z",
  )
  .await;
  let res = get(&fx.router, "/api/attachments/txt1/markdown").await;
  assert_eq!(res.status, StatusCode::OK);
  let body = json_body(&res);
  assert_eq!(body["markdown"], json!("# hello"));
  assert_eq!(body["truncated"], json!(false));
  assert_eq!(body["images"], json!([]));
  assert_eq!(body["warnings"], json!([]));

  // Import: the multipart media-type check runs before parsing.
  let res = send(&fx.router, Method::POST, "/api/import").await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(
    json_body(&res),
    json!({"error": "This endpoint accepts a multipart file upload.", "code": "wrong_media_type"})
  );
}

// ---------------------------------------------------------------------------
// OpenAPI + AI manifest parity (attachments group)
// ---------------------------------------------------------------------------

const ATTACHMENTS_OPENAPI_FIXTURE: &str = include_str!("fixtures/phase0_attachments_openapi.json");
const ATTACHMENTS_TOOLS_FIXTURE: &str = include_str!("fixtures/phase0_attachments_ai_tools.json");

#[tokio::test]
async fn openapi_attachment_paths_match_phase0_capture() {
  let fx = make_fixture();
  let res = get(&fx.router, "/openapi.json").await;
  assert_eq!(res.status, StatusCode::OK);
  let spec = json_body(&res);
  let rust_paths = spec["paths"].as_object().expect("paths");

  let fixture: Value = serde_json::from_str(ATTACHMENTS_OPENAPI_FIXTURE).expect("fixture parses");
  let bun_paths = fixture["paths"].as_object().expect("fixture paths");
  assert_eq!(bun_paths.len(), 4, "fixture covers every documented attachment path");
  for (path, bun_item) in bun_paths {
    let rust_item = rust_paths
      .get(path)
      .unwrap_or_else(|| panic!("Rust spec must contain {path}: {rust_paths:?}"));
    assert_eq!(rust_item, bun_item, "operation mismatch for {path}");
  }
}

#[tokio::test]
async fn ai_manifest_attachments_group_matches_phase0_capture() {
  let fx = make_fixture();
  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":true,"import":true}}"#,
  )
  .await;
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK, "{}", String::from_utf8_lossy(&res.body));
  let body = json_body(&res);
  assert_eq!(body["enabled"], json!(true));

  let rust_tools: Vec<Value> = body["tools"]
    .as_array()
    .expect("tools")
    .iter()
    .filter(|tool| {
      tool["path"]
        .as_str()
        .is_some_and(|path| path.starts_with("/api/attachments"))
    })
    .cloned()
    .collect();

  let fixture: Value = serde_json::from_str(ATTACHMENTS_TOOLS_FIXTURE).expect("fixture parses");
  let bun_tools: Vec<Value> = fixture["tools"].as_array().expect("fixture tools").clone();
  assert_eq!(bun_tools.len(), 5, "every documented ai-safe attachment operation");

  // Tool equality is set-based within a path because utoipa emits
  // get before post while the capture lists post first; path order is
  // asserted separately and must match the capture.
  let key = |tool: &Value| {
    (
      tool["path"].as_str().unwrap_or("").to_string(),
      tool["method"].as_str().unwrap_or("").to_string(),
    )
  };
  let mut rust_sorted = rust_tools.clone();
  rust_sorted.sort_by_key(key);
  let mut bun_sorted = bun_tools.clone();
  bun_sorted.sort_by_key(key);
  assert_eq!(rust_sorted, bun_sorted);

  let unique_paths = |tools: &[Value]| {
    let mut paths: Vec<String> = Vec::new();
    for tool in tools {
      let path = tool["path"].as_str().unwrap_or("").to_string();
      if paths.last() != Some(&path) {
        paths.push(path);
      }
    }
    paths
  };
  assert_eq!(unique_paths(&rust_tools), unique_paths(&bun_tools));
  assert!(unique_paths(&rust_tools).contains(&"/api/attachments/{id}/markdown".to_string()));
}
