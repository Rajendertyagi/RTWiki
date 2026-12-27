//! Phase 2 exit-gate tests (plan Phase 2 tasks 1–12): fresh/reopen
//! baseline migration (`001_initial`), schema shape, BLOB round-trip,
//! contention, bounded shutdown/checkpoint, and integrity failure reporting.
//! Headless: no GUI, no port 8080.
//!
//! Audit amendments add:
//! - a schema+data snapshot parity test against a Bun golden fixture
//!   (`fixtures/bun_schema_snapshot.json`), and
//! - a direct `wal_checkpoint(TRUNCATE)` assertion (WAL emptied while
//!   the connection is still open).

#[path = "../common/mod.rs"]
mod common;

mod migrations;
mod worker;

use common::{test_logger, TempDir};
use rtwiki_lib::core::db::checkpoint::full_save_to_main_file;
use rtwiki_lib::core::db::migrations::required_migration_names;
use rtwiki_lib::core::db::pragmas::{apply_pragmas, check_integrity};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::error::CoreError;
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The single consolidated baseline migration name. The production required
/// set is derived from the migration registry itself (no hand-written second
/// list in `src/`).
const EXPECTED_MIGRATIONS: [&str; 1] = ["001_initial"];

/// Serializes tests that run migrations: the required-migration list is
/// published once into a process-wide `OnceLock`, so parallel runs are safe,
/// but serializing keeps assertions about that published state deterministic.
static MIGRATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn db_and_attachments(temp: &TempDir) -> (PathBuf, PathBuf) {
  let db_path = temp.join("data/rtwiki.sqlite");
  let attachments_dir = temp.join("data/attachments");
  std::fs::create_dir_all(&attachments_dir).expect("create attachments dir");
  (db_path, attachments_dir)
}

async fn start_worker(db_path: &Path, _attachments_dir: &Path) -> DbWorker {
  DbWorker::start(db_path.to_path_buf(), test_logger())
    .await
    .expect("worker startup must succeed")
}

async fn migration_names(worker: &DbWorker) -> Vec<String> {
  worker
    .submit(|conn| {
      let mut stmt = conn.prepare("SELECT name FROM _migrations ORDER BY id")?;
      let mapped = stmt.query_map([], |row| row.get::<_, String>(0))?;
      let mut out = Vec::new();
      for name in mapped {
        out.push(name?);
      }
      Ok(out)
    })
    .await
    .expect("migration names query")
}

async fn table_columns(worker: &DbWorker, table: &str) -> Vec<String> {
  let table = table.to_string();
  worker
    .submit(move |conn| {
      let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
      let mapped = stmt.query_map([], |row| row.get::<_, String>(1))?;
      let mut out = Vec::new();
      for name in mapped {
        out.push(name?);
      }
      Ok(out)
    })
    .await
    .expect("table_info query")
}

async fn insert_page(worker: &DbWorker, id: &str, title: &str) {
  let id = id.to_string();
  let title = title.to_string();
  worker
    .submit(move |conn| {
      conn.execute(
        "INSERT INTO pages (id, title, content) VALUES (?1, ?2, '')",
        params![id, title],
      )?;
      Ok(())
    })
    .await
    .expect("insert page");
}

/// Whitespace normalization applied identically to both sides of the
/// snapshot comparison: collapse every whitespace run to one space and
/// trim. This absorbs SQL formatting differences only (line breaks and
/// indentation in the migration strings); it cannot hide a missing
/// table, column, index or constraint, which is the point of the test.
fn normalize_sql(sql: &str) -> String {
  sql.split_whitespace().collect::<Vec<_>>().join(" ")
}
