//! Phase 3 Round A exit-gate tests: page repository + search
//! extraction behaviour mirrored from the Bun suites
//! (`tests/pages.test.ts`, `page-hierarchy.test.ts`, `page-links.test.ts`,
//! `page-write-concurrency.test.ts`, `search-extraction*.test.ts`,
//! `attachment-search.test.ts`). Headless: temp DBs via the shared
//! worker, no GUI, no port 8080.

#[path = "../common/mod.rs"]
mod common;

mod crud;
mod hierarchy;
mod links;
mod recovery;
mod search;
mod trash;
mod validation;
mod versioning;

use common::{test_logger, TempDir};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::error::CoreError;
use rtwiki_lib::features::pages::models::{
  ChildSnapshot, CreatePageInput, ListPagesOptions, NoteColor, NoteIcon, OperationKind,
  OperationRecord, OperationStatus, Page, PageError, PageType, RecoveryActor, RevisionCaptureKind,
  RevisionSnapshot,
};
use rtwiki_lib::features::pages::repo::{
  self, CreatePageCoreArgs, RestoreLivingPageCoreOptions, RestorePageCoreOptions,
  UpdatePageCoreFields,
};
use rtwiki_lib::features::pages::search::extract_searchable_content;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::PathBuf;
use std::time::Duration;

/// Serializes tests that run migrations (process-global required set),
/// as in `db_phase2.rs`.
static MIGRATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn pid(n: u32) -> String {
  format!("00000000-0000-4000-8000-{n:012}")
}

fn rich_doc(text: &str) -> String {
  serde_json::json!([{"type":"paragraph","content":[{"type":"text","text":text}]}]).to_string()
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

/// Runs a repo core on the worker (test-local mirror of repo's `run`).
async fn submit_page<T, F>(worker: &DbWorker, f: F) -> Result<T, PageError>
where
  F: FnOnce(&mut Connection) -> Result<T, PageError> + Send + 'static,
  T: Send + 'static,
{
  let inner = worker
    .submit(move |conn| Ok::<Result<T, PageError>, CoreError>(f(conn)))
    .await
    .expect("worker submit");
  inner
}

// Test helper: the arguments mirror `CreatePageCoreArgs` and keeping them
// explicit makes each test read as the page it builds.
#[allow(clippy::too_many_arguments)]
async fn create(
  worker: &DbWorker,
  id: &str,
  title: &str,
  page_type: PageType,
  content: &str,
  search: &str,
  parent: Option<&str>,
  position: i64,
) -> Page {
  repo::create_page(
    worker,
    CreatePageCoreArgs {
      id: id.to_string(),
      title: title.to_string(),
      page_type,
      content: content.to_string(),
      search_content: search.to_string(),
      parent_id: parent.map(str::to_string),
      position,
      icon: None,
      color: None,
      is_template: false,
      is_snippet: false,
    },
  )
  .await
  .expect("create page")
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

async fn exec_sql(worker: &DbWorker, sql: &str) {
  let sql = sql.to_string();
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

fn titles(pages: &[Page]) -> Vec<&str> {
  pages.iter().map(|p| p.title.as_str()).collect()
}

// (1) Create/get/list round-trip with exact field fidelity.
