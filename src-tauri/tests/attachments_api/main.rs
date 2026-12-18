//! Phase 5 Round B attachment-route tests: oneshot against
//! `build_router` with a temp DB (full migration chain via the real
//! `DbWorker`). Rows are seeded directly in SQL, as Bun's repository
//! tests do — no upload path exists yet (Phase 7). Mirrors
//! `tests/{attachments,attachment-ai-routes,attachment-text-contract,
//! signatureless-attachment-storage,document-attachments,
//! attachment-retention}.test.ts` at the read/operation layer.
//! OpenAPI/manifest parity compares against the committed Phase 0
//! capture slices in `tests/fixtures/`. No listener is bound.

#[path = "../common/mod.rs"]
mod common;

mod bytes;
mod errors;
mod lists;
mod manifest;
mod markdown;
mod provenance;
mod retention;
mod trash;

use axum::http::{Method, StatusCode};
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
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use std::sync::Arc;

use common::{get, Response};

const PAGINATION_MESSAGE: &str =
  "Invalid pagination: limit must be an integer from 1 to 100 and offset a non-negative integer";

const DOCUMENT_CSP: &str = "default-src 'none'; sandbox";

const NOW_ISO: &str = "2026-09-29T12:00:00.000Z";

struct Fixture {
  _temp: common::TempDir,
  worker: Arc<DbWorker>,
  logger: common::CapturingLogger,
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
  // The DB worker keeps the console logger; AppState's is captured so the
  // 500 tests can assert the typed detail reached the server log.
  let logger = common::CapturingLogger::default();
  let state = Arc::new(AppState::new(
    config,
    web_dir,
    worker.clone(),
    logger.shared(),
  ));
  let router = build_router(state.clone()).expect("build router");
  Fixture {
    _temp: temp,
    worker,
    logger,
    _state: state,
    router,
  }
}

fn json_body(response: &Response) -> Value {
  serde_json::from_slice(&response.body).unwrap_or_else(|err| {
    panic!(
      "body must be JSON: {err}; body: {}",
      String::from_utf8_lossy(&response.body)
    )
  })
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

/// The suite's original three-argument call shape, kept so the
/// moved test bodies stay byte-identical; the request itself is
/// built by `common::send`.
async fn send(router: &axum::Router, method: Method, path: &str) -> Response {
  common::send(router, method, path, None, Vec::new()).await
}
