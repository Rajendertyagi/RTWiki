//! Phase 7 import / ingest route tests: oneshot against `build_router`
//! with a temp DB (the full migration chain through the real `DbWorker`)
//! and the real parser worker pool spawning `CARGO_BIN_EXE_rtwiki`.
//! Mirrors Bun's `tests/{import-api,import-preview-confirm,import-phase2,
//! file-note-revision-atomic,attachments,document-attachments,
//! signatureless-attachment-storage}.test.ts` at the HTTP boundary.
//! Multipart bodies are built in the test; no listener is bound.

#[path = "../common/mod.rs"]
mod common;

mod errors;
mod file_notes;
mod import_routes;
mod intent;
mod manifest;
mod refusals_markdown;
mod upload;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::documents::worker::ParserWorkerPool;
use rtwiki_lib::http::build_router;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::time::timeout;
use tower::ServiceExt;

use common::{
  delete, file_part, get, multipart_body, multipart_content_type, post_json, post_multipart,
  text_part, Part, Response, HOST, ORIGIN, TIMEOUT,
};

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
  logger: common::CapturingLogger,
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
  // The DB worker keeps the console logger; AppState's is captured so the
  // 500 tests can assert the typed detail reached the server log.
  let logger = common::CapturingLogger::default();
  let state = Arc::new(
    AppState::new(config, web_dir, worker.clone(), logger.shared()).with_parser_pool(pool),
  );
  let router = build_router(state.clone()).expect("build router");
  Fixture {
    worker,
    logger,
    _state: state,
    router,
    _temp: temp,
  }
}

// ---------------------------------------------------------------------------
// Database helpers
// ---------------------------------------------------------------------------

async fn scalar(worker: &DbWorker, sql: &'static str) -> i64 {
  worker
    .submit(move |conn| Ok(conn.query_row(sql, [], |row| row.get::<_, i64>(0))?))
    .await
    .expect("scalar query")
}

async fn attachment_snapshot(
  worker: &DbWorker,
  id: &str,
) -> Option<(
  String,
  String,
  Option<String>,
  Option<String>,
  Option<String>,
  Option<i64>,
)> {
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

async fn page_row(worker: &DbWorker, id: &str) -> Option<(String, String, Option<String>, i64)> {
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
