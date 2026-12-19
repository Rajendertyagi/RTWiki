//! The legacy Bun-created backup fixture (Phase 0b): a backup taken by the
//! retired Bun backend with its production `createBackup` service must keep
//! validating and restoring through the Rust path **without Bun installed**.
//!
//! `tests/fixtures/legacy-bun-backup.sqlite` was generated from a seeded
//! database (two pages, a revision, the operation log, a link, settings, a
//! schedule entry, a reminder, a schedule preset, one attachment BLOB and an
//! import provenance row) on the pre-retirement tree, and its expected content
//! is `tests/fixtures/legacy-bun-backup.fingerprint.json` (see the README next
//! to the fixtures for provenance). This test is the only proof that
//! old Bun-created backups restore, so it is kept after `src/server` is
//! deleted.

#[path = "common/mod.rs"]
mod common;

use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::logging::{LogContext, Logger, SharedLogger};
use rtwiki_lib::features::backup::{perform_restore, validate_backup_file, ValidationOutcome};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The tables the fingerprint compares.
const TABLES: [&str; 11] = [
  "pages",
  "page_revisions",
  "operation_log",
  "page_links",
  "settings",
  "schedule_entries",
  "schedule_presets",
  "reminders",
  "attachments",
  "import_sources",
  "search_index",
];

const FIXTURE_SQLITE: &str = "legacy-bun-backup.sqlite";
const FIXTURE_FINGERPRINT: &str = "legacy-bun-backup.fingerprint.json";
const SLOT_FILENAME: &str = "rtwiki-backup-daily";

struct SilentLogger;

impl Logger for SilentLogger {
  fn info(&self, _message: &str, _context: LogContext<'_>) {}
  fn warn(&self, _message: &str, _context: LogContext<'_>) {}
  fn error(&self, _message: &str, _context: LogContext<'_>) {}
}

fn logger() -> SharedLogger {
  Arc::new(SilentLogger)
}

fn fixtures_dir() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("tests")
    .join("fixtures")
}

/// Per-table counts plus the rows that would be silently lost: titles,
/// attachment BLOB lengths, provenance, revision content, the operation log,
/// links, schedule, settings, the search index and the persisted port. A
/// restore that keeps the counts but rewrites content is caught here.
fn fingerprint(path: &Path) -> Value {
  let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
    .unwrap_or_else(|err| panic!("open {path:?}: {err}"));
  let mut counts = Map::new();
  for table in TABLES {
    let count: i64 = conn
      .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
        row.get(0)
      })
      .unwrap_or_else(|err| panic!("count {table}: {err}"));
    counts.insert(table.to_string(), json!(count));
  }

  let titles = {
    let mut stmt = conn
      .prepare("SELECT id, title FROM pages ORDER BY id")
      .expect("prepare titles");
    let rows = stmt
      .query_map([], |row| {
        Ok(json!({"id": row.get::<_, String>(0)?, "title": row.get::<_, String>(1)?}))
      })
      .expect("titles")
      .collect::<Result<Vec<_>, _>>()
      .expect("title rows");
    rows
  };
  let attachments = {
    let mut stmt = conn
      .prepare("SELECT id, byte_size, length(data) AS stored FROM attachments ORDER BY id")
      .expect("prepare attachments");
    let rows = stmt
      .query_map([], |row| {
        Ok(json!({
          "id": row.get::<_, String>(0)?,
          "byte_size": row.get::<_, i64>(1)?,
          "stored": row.get::<_, Option<i64>>(2)?,
        }))
      })
      .expect("attachments")
      .collect::<Result<Vec<_>, _>>()
      .expect("attachment rows");
    rows
  };
  let provenance = {
    let mut stmt = conn
      .prepare("SELECT id, original_name FROM import_sources ORDER BY id")
      .expect("prepare provenance");
    let rows = stmt
      .query_map([], |row| {
        Ok(json!({"id": row.get::<_, String>(0)?, "original_name": row.get::<_, String>(1)?}))
      })
      .expect("provenance")
      .collect::<Result<Vec<_>, _>>()
      .expect("provenance rows");
    rows
  };
  let revisions = {
    let mut stmt = conn
      .prepare("SELECT id, page_id, version, title, content FROM page_revisions ORDER BY id")
      .expect("prepare revisions");
    let rows = stmt
      .query_map([], |row| {
        Ok(json!({
          "id": row.get::<_, String>(0)?,
          "page_id": row.get::<_, String>(1)?,
          "version": row.get::<_, i64>(2)?,
          "title": row.get::<_, String>(3)?,
          "content": row.get::<_, String>(4)?,
        }))
      })
      .expect("revisions")
      .collect::<Result<Vec<_>, _>>()
      .expect("revision rows");
    rows
  };
  let operation_log = {
    let mut stmt = conn
      .prepare(
        "SELECT id, operation_kind, status, target_page_id, target_attachment_id
         FROM operation_log ORDER BY id",
      )
      .expect("prepare operation log");
    let rows = stmt
      .query_map([], |row| {
        Ok(json!({
          "id": row.get::<_, String>(0)?,
          "operation_kind": row.get::<_, String>(1)?,
          "status": row.get::<_, String>(2)?,
          "target_page_id": row.get::<_, Option<String>>(3)?,
          "target_attachment_id": row.get::<_, Option<String>>(4)?,
        }))
      })
      .expect("operation log")
      .collect::<Result<Vec<_>, _>>()
      .expect("operation log rows");
    rows
  };
  let links = {
    let mut stmt = conn
      .prepare("SELECT source_id, target_id FROM page_links ORDER BY source_id, target_id")
      .expect("prepare links");
    let rows = stmt
      .query_map([], |row| {
        Ok(json!({"source_id": row.get::<_, String>(0)?, "target_id": row.get::<_, String>(1)?}))
      })
      .expect("links")
      .collect::<Result<Vec<_>, _>>()
      .expect("link rows");
    rows
  };
  let schedule = {
    let mut stmt = conn
      .prepare("SELECT id, title, start_time FROM schedule_entries ORDER BY id")
      .expect("prepare schedule");
    let rows = stmt
      .query_map([], |row| {
        Ok(json!({
          "id": row.get::<_, String>(0)?,
          "title": row.get::<_, String>(1)?,
          "start_time": row.get::<_, String>(2)?,
        }))
      })
      .expect("schedule")
      .collect::<Result<Vec<_>, _>>()
      .expect("schedule rows");
    rows
  };
  let settings = {
    let mut stmt = conn
      .prepare("SELECT key, value FROM settings ORDER BY key")
      .expect("prepare settings");
    let rows = stmt
      .query_map([], |row| {
        Ok(json!({"key": row.get::<_, String>(0)?, "value": row.get::<_, String>(1)?}))
      })
      .expect("settings")
      .collect::<Result<Vec<_>, _>>()
      .expect("setting rows");
    rows
  };
  let search = {
    let mut stmt = conn
      .prepare("SELECT page_id, title, content FROM search_index ORDER BY page_id")
      .expect("prepare search index");
    let rows = stmt
      .query_map([], |row| {
        Ok(json!({
          "page_id": row.get::<_, String>(0)?,
          "title": row.get::<_, String>(1)?,
          "content": row.get::<_, String>(2)?,
        }))
      })
      .expect("search index")
      .collect::<Result<Vec<_>, _>>()
      .expect("search rows");
    rows
  };
  let port: Value = conn
    .query_row(
      "SELECT value FROM settings WHERE key = 'server.port'",
      [],
      |row| row.get::<_, String>(0),
    )
    .map(|value| json!({"value": value}))
    .unwrap_or(Value::Null);

  json!({
    "counts": Value::Object(counts),
    "titles": titles,
    "attachments": attachments,
    "provenance": provenance,
    "revisions": revisions,
    "operation_log": operation_log,
    "links": links,
    "schedule": schedule,
    "settings": settings,
    "search": search,
    "port": port,
  })
}

fn expected() -> Value {
  let raw = std::fs::read_to_string(fixtures_dir().join(FIXTURE_FINGERPRINT))
    .expect("the companion fingerprint is checked in beside the fixture");
  serde_json::from_str(&raw).expect("the companion fingerprint is valid JSON")
}

#[tokio::test]
async fn the_legacy_bun_backup_is_validated_and_restored_by_rust() {
  let fixture = fixtures_dir().join(FIXTURE_SQLITE);
  let expected = expected();
  assert_eq!(
    fingerprint(&fixture),
    expected["fingerprint"],
    "the checked-in fixture no longer matches its recorded fingerprint"
  );

  let temp = common::TempDir::new();
  let base = temp.join("app");
  let data_dir = base.join("data");
  std::fs::create_dir_all(data_dir.join("backups")).expect("backups dir");
  // The restore path resolves only a bare filename inside data/backups/.
  let slot = data_dir.join("backups").join(SLOT_FILENAME);
  std::fs::copy(&fixture, &slot).expect("stage the fixture as the daily slot");

  // A fresh worker runs the full migration chain, which publishes the
  // required-migration set the validation compares the fixture against.
  let worker = Arc::new(
    DbWorker::start_blocking(
      data_dir.join("rtwiki.sqlite"),
      data_dir.join("attachments"),
      logger(),
    )
    .expect("db worker starts"),
  );

  // The Rust validation path accepts the legacy schema as its own.
  let validation = validate_backup_file(&slot, logger().as_ref());
  assert!(
    matches!(validation, ValidationOutcome::Ok(_)),
    "the legacy Bun backup must validate: {validation:?}"
  );

  // The Rust restore path validates, closes, swaps and keeps the slot.
  let outcome = perform_restore(
    worker,
    data_dir.clone(),
    SLOT_FILENAME.to_string(),
    logger(),
    chrono::Utc::now(),
  )
  .await;
  assert!(outcome.is_ok(), "{outcome:?}");
  assert!(slot.exists(), "the backup is copied, never consumed");

  assert_eq!(
    fingerprint(&data_dir.join("rtwiki.sqlite")),
    expected["fingerprint"],
    "every row survived the Rust restore of the Bun backup"
  );
}
