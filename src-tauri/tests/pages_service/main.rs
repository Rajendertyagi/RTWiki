//! Phase 3 Round B exit-gate tests: page service, batch operations,
//! revisions/operation-log service logic, diagram extraction + targeted
//! edit. Mirrors the Bun suites (`tests/pages.test.ts`,
//! `pages-batch*.test.ts`, `page-conversion.test.ts`,
//! `page-templates.test.ts`, `recovery-page-restore.test.ts`,
//! `diagram-extraction.test.ts`, `attachment-search.test.ts`,
//! `page-backlink-counts.test.ts`). Headless: temp DBs via the shared
//! worker, no GUI, no port 8080.

#[path = "../common/mod.rs"]
mod common;

mod attachments;
mod batch;
mod conversion;
mod crud;
mod diagram_update;
mod diagrams;
mod golden;
mod hierarchy;
mod identity;
mod queries;
mod restore;
mod restore_edges;

use common::{test_logger, TempDir};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::features::pages::diagrams::{
  extract_diagrams, parse_diagram_index, update_diagram_source, VisualPageDiagramLanguage,
};
use rtwiki_lib::features::pages::models::{
  BatchMovePageInput, ConvertPageInput, CreatePageInput, ListPagesOptions, NoteColor, NoteIcon,
  OperationKind, Page, PageError, PageResult, PageType, RecoveryActor, RevisionCaptureKind,
  UpdatePageInput,
};
use rtwiki_lib::features::pages::repo;
use rtwiki_lib::features::pages::service::{
  self, BacklinkEntry, RestorePageInput as ServiceRestorePageInput,
};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

/// Serializes tests that run migrations (process-global required set),
/// as in `pages_repo.rs`.
static MIGRATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn pid(n: u32) -> String {
  format!("00000000-0000-4000-8000-{n:012}")
}

fn rich_doc(text: &str) -> String {
  json!([{"type":"paragraph","content":[{"type":"text","text":text}]}]).to_string()
}

fn rich_link_doc(target_id: &str, before: &str, link_text: &str) -> String {
  json!([{
    "type":"paragraph",
    "content":[
      {"type":"text","text":before},
      {"type":"link","href":format!("#/page/{target_id}"),"content":[{"type":"text","text":link_text}]}
    ]
  }])
  .to_string()
}

fn create_input(title: &str, page_type: PageType, content: &str) -> CreatePageInput {
  CreatePageInput {
    title: title.to_string(),
    page_type,
    content: content.to_string(),
    parent_id: None,
    icon: None,
    color: None,
    template_id: None,
    is_template: None,
    is_snippet: None,
  }
}

fn update_input(content: &str, version: i64) -> UpdatePageInput {
  UpdatePageInput {
    title: None,
    content: Some(content.to_string()),
    version,
    icon: None,
    color: None,
    is_template: None,
    is_snippet: None,
  }
}

async fn start_worker(temp: &TempDir) -> DbWorker {
  let db_path: PathBuf = temp.join("data/rtwiki.sqlite");
  let attachments_dir: PathBuf = temp.join("data/attachments");
  std::fs::create_dir_all(&attachments_dir).expect("create attachments dir");
  DbWorker::start(db_path, attachments_dir, test_logger())
    .await
    .expect("worker startup must succeed")
}

async fn shutdown(worker: DbWorker) {
  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "clean shutdown: {result:?}");
}

async fn search_row(worker: &DbWorker, id: &str) -> Option<(String, String)> {
  let id = id.to_string();
  worker
    .submit(move |conn| {
      Ok(
        conn
          .query_row(
            "SELECT title, content FROM search_index WHERE page_id = ?1",
            params![id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
          )
          .optional(),
      )
    })
    .await
    .expect("search row query")
    .expect("search row query result")
}

async fn exec_sql(worker: &DbWorker, sql: String) {
  worker
    .submit(move |conn| {
      conn.execute_batch(&sql)?;
      Ok(())
    })
    .await
    .expect("exec sql");
}

async fn count_sql(worker: &DbWorker, sql: &str) -> i64 {
  let sql = sql.to_string();
  worker
    .submit(move |conn| Ok(conn.query_row(&sql, [], |row| row.get::<_, i64>(0))?))
    .await
    .expect("count query")
}

async fn seed_attachment(worker: &DbWorker, id: &str, extracted_text: &str, original_name: &str) {
  let (id, extracted_text, original_name) = (
    id.to_string(),
    extracted_text.to_string(),
    original_name.to_string(),
  );
  worker
    .submit(move |conn| {
      conn.execute(
        "INSERT INTO attachments (id, mime_type, byte_size, kind, extracted_text, original_name, checksum, data, bytes_stored)
         VALUES (?1, 'application/pdf', 6, 'document', ?2, ?3, NULL, x'255044462d31', 6)",
        params![id, extracted_text, original_name],
      )?;
      Ok(())
    })
    .await
    .expect("seed attachment");
}

fn titles(pages: &[Page]) -> Vec<&str> {
  pages.iter().map(|p| p.title.as_str()).collect()
}

// (1) Create -> update: revision + operation_log contents, chain rule,
// actor values, no-op and missing-page behaviour.
