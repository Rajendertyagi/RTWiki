//! Phase 2 exit-gate tests (plan Phase 2 tasks 1–12): fresh/reopen
//! migrations, schema shape, BLOB round-trip, the 007/008 backfill path
//! (complete and incomplete), contention, bounded shutdown/checkpoint,
//! and integrity failure reporting. Headless: no GUI, no port 8080.
//!
//! Audit amendments (SubQ Savant, APPROVED WITH AMENDMENTS) add:
//! - a schema+data snapshot parity test against a Bun golden fixture
//!   (`fixtures/bun_schema_snapshot.json`, generated from the real Bun
//!   migrations — see that test for how),
//! - a VACUUM-branch test for `ensure_auto_vacuum` on a pre-ADR-014 DB,
//! - a direct `wal_checkpoint(TRUNCATE)` assertion (WAL emptied while
//!   the connection is still open), and
//! - incomplete-backfill assertions (nullable `stored_name`, insert
//!   omitting it succeeds).

mod common;

use common::{test_logger, TempDir};
use rusqlite::{params, Connection};
use rtwiki_lib::core::db::checkpoint::full_save_to_main_file;
use rtwiki_lib::core::db::migrations::required_migration_names;
use rtwiki_lib::core::db::pragmas::{apply_pragmas, check_integrity};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::error::CoreError;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The exact 17 migration names, in application order. This is the
/// test's expectation; the production required set is derived from the
/// migration calls themselves (no hand-written second list in `src/`).
const EXPECTED_MIGRATIONS: [&str; 17] = [
  "001_create_pages",
  "002_add_page_type",
  "003_page_hierarchy",
  "004_page_links",
  "005_schedule",
  "006_attachments",
  "007_attachment_blobs",
  "008_drop_stored_name",
  "009_document_attachments",
  "010_mindmap_pages_to_diagram",
  "011_signatureless_attachment_bytes",
  "012_create_settings",
  "013_create_import_sources",
  "014_soft_delete_attachments",
  "015_recovery_data",
  "016_note_identity",
  "017_template_snippet_flags",
];

/// Serializes tests that run migrations: the required-migration set is
/// process-global (as in the TypeScript original, cleared per run), so
/// parallel migration runs would race its assertions.
static MIGRATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn db_and_attachments(temp: &TempDir) -> (PathBuf, PathBuf) {
  let db_path = temp.join("data/rtwiki.sqlite");
  let attachments_dir = temp.join("data/attachments");
  std::fs::create_dir_all(&attachments_dir).expect("create attachments dir");
  (db_path, attachments_dir)
}

async fn start_worker(db_path: &Path, attachments_dir: &Path) -> DbWorker {
  DbWorker::start(db_path.to_path_buf(), attachments_dir.to_path_buf(), test_logger())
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

// (1) Fresh DB: exactly the 17 migrations, required set, tables,
//     settings defaults, PRAGMA readbacks.
#[tokio::test]
async fn fresh_db_applies_exactly_17_migrations_with_exact_defaults_and_pragmas() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = start_worker(&db_path, &attachments_dir).await;

  let names = migration_names(&worker).await;
  assert_eq!(names, EXPECTED_MIGRATIONS.to_vec());
  assert_eq!(
    required_migration_names(),
    EXPECTED_MIGRATIONS.to_vec(),
    "required set is derived from the migration calls, in order"
  );

  let tables: Vec<String> = worker
    .submit(|conn| {
      let mut stmt = conn.prepare(
        "SELECT name FROM sqlite_master WHERE type IN ('table', 'view') OR type = 'table'",
      )?;
      // sqlite_master rows for tables (virtual FTS5 shadow tables included).
      let mapped = stmt.query_map([], |row| row.get::<_, String>(0))?;
      let mut out = Vec::new();
      for name in mapped {
        out.push(name?);
      }
      Ok(out)
    })
    .await
    .expect("table list query");
  for expected in [
    "pages",
    "search_index",
    "search_index_fts",
    "page_links",
    "schedule_entries",
    "reminders",
    "schedule_presets",
    "attachments",
    "settings",
    "import_sources",
    "page_revisions",
    "operation_log",
    "_migrations",
  ] {
    assert!(
      tables.iter().any(|t| t == expected),
      "table {expected} must exist (have: {tables:?})"
    );
  }

  let settings: Vec<(String, String)> = worker
    .submit(|conn| {
      let mut stmt = conn.prepare("SELECT key, value FROM settings ORDER BY key")?;
      let mapped = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
      })?;
      let mut out = Vec::new();
      for row in mapped {
        out.push(row?);
      }
      Ok(out)
    })
    .await
    .expect("settings query");
  let expected_settings: Vec<(String, String)> = vec![
    (
      "backup.slots".to_string(),
      "{\"slots\":{\"daily\":{\"enabled\":true,\"intervalHours\":24,\"lastRunAt\":null},\"weekly\":{\"enabled\":true,\"intervalHours\":168,\"lastRunAt\":null},\"monthly\":{\"enabled\":true,\"intervalHours\":720,\"lastRunAt\":null}}}".to_string(),
    ),
    ("desktop.closeBehavior".to_string(), "\"ask\"".to_string()),
    (
      "desktop.rememberCloseChoice".to_string(),
      "false".to_string(),
    ),
    ("server.port".to_string(), "8080".to_string()),
  ];
  assert_eq!(settings, expected_settings);

  let pragmas = worker
    .submit(|conn| {
      let page_size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
      let auto_vacuum: i64 = conn.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))?;
      let journal_mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
      let foreign_keys: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
      let synchronous: i64 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
      let busy_timeout: i64 = conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
      Ok((page_size, auto_vacuum, journal_mode, foreign_keys, synchronous, busy_timeout))
    })
    .await
    .expect("pragma readbacks");
  assert_eq!(pragmas.0, 8192, "page_size");
  assert_eq!(pragmas.1, 2, "auto_vacuum = INCREMENTAL");
  assert_eq!(pragmas.2.to_lowercase(), "wal", "journal_mode");
  assert_eq!(pragmas.3, 1, "foreign_keys ON");
  assert_eq!(pragmas.4, 2, "synchronous = FULL");
  assert_eq!(pragmas.5, 5000, "busy_timeout");

  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "clean shutdown checkpoint: {result:?}");
}

/// Whitespace normalization applied identically to both sides of the
/// snapshot comparison: collapse every whitespace run to one space and
/// trim. This absorbs SQL formatting differences only (line breaks and
/// indentation in the migration strings); it cannot hide a missing
/// table, column, index or constraint, which is the point of the test.
fn normalize_sql(sql: &str) -> String {
  sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

// (1b) Amendment 1 — schema+data snapshot parity vs the Bun golden
// fixture (exit-gate bullet 3: "Schema and stored data snapshots
// match"). The fixture was generated 2026-12-16 by a temp Bun script
// outside the repo (`D:\Coding\OpenCode\user\tmp\opencode\gen-bun-snapshot.ts`,
// run with `bun run` from the repo root): it created a fresh temp DB
// through the production Bun path (`initDatabase` + `runMigrations`
// from `src/server/database/`), then dumped normalized `sqlite_master`
// rows (type, name, tbl_name, sql), all `settings` rows ordered by
// key, and row counts for pages/attachments/settings/_migrations.
// The fixture's `_generated` field records the same. Do not hand-edit
// the fixture to hide a diff: if this test fails on a genuine schema
// difference, fix the Rust port (or report the difference) instead.
#[tokio::test]
async fn fresh_db_matches_bun_golden_snapshot() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = start_worker(&db_path, &attachments_dir).await;

  let (master, settings, counts): (
    Vec<(String, String, String, Option<String>)>,
    Vec<(String, String)>,
    BTreeMap<String, i64>,
  ) = worker
    .submit(|conn| {
      let mut stmt = conn.prepare(
        "SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name, tbl_name",
      )?;
      let mapped = stmt.query_map([], |row| {
        Ok((
          row.get::<_, String>(0)?,
          row.get::<_, String>(1)?,
          row.get::<_, String>(2)?,
          row.get::<_, Option<String>>(3)?,
        ))
      })?;
      let mut master = Vec::new();
      for row in mapped {
        master.push(row?);
      }
      let mut stmt = conn.prepare("SELECT key, value FROM settings ORDER BY key")?;
      let mapped = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
      })?;
      let mut settings = Vec::new();
      for row in mapped {
        settings.push(row?);
      }
      let mut counts = BTreeMap::new();
      for table in ["pages", "attachments", "settings", "_migrations"] {
        let n: i64 = conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
        counts.insert(table.to_string(), n);
      }
      Ok((master, settings, counts))
    })
    .await
    .expect("snapshot dump");

  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "shutdown: {result:?}");

  let fixture: serde_json::Value =
    serde_json::from_str(include_str!("fixtures/bun_schema_snapshot.json"))
      .expect("golden fixture parses as JSON");

  let mut fixture_master: Vec<(String, String, String, Option<String>)> = fixture["sqlite_master"]
    .as_array()
    .expect("fixture sqlite_master is an array")
    .iter()
    .map(|row| {
      (
        row["type"].as_str().expect("fixture type").to_string(),
        row["name"].as_str().expect("fixture name").to_string(),
        row["tbl_name"].as_str().expect("fixture tbl_name").to_string(),
        row["sql"].as_str().map(normalize_sql),
      )
    })
    .collect();
  let mut rust_master: Vec<(String, String, String, Option<String>)> = master
    .into_iter()
    .map(|(ty, name, tbl_name, sql)| (ty, name, tbl_name, sql.as_deref().map(normalize_sql)))
    .collect();
  fixture_master.sort();
  rust_master.sort();
  let fixture_set: BTreeSet<_> = fixture_master.into_iter().collect();
  let rust_set: BTreeSet<_> = rust_master.into_iter().collect();
  if rust_set != fixture_set {
    let only_rust: Vec<_> = rust_set.difference(&fixture_set).collect();
    let only_fixture: Vec<_> = fixture_set.difference(&rust_set).collect();
    panic!(
      "fresh Rust DB schema differs from the Bun golden snapshot \
       (genuine difference — do not normalize it away)\n\
       only in Rust ({}):\n{only_rust:#?}\n\
       only in Bun fixture ({}):\n{only_fixture:#?}",
      only_rust.len(),
      only_fixture.len()
    );
  }

  let fixture_settings: Vec<(String, String)> = fixture["settings"]
    .as_array()
    .expect("fixture settings is an array")
    .iter()
    .map(|row| {
      (
        row["key"].as_str().expect("fixture settings key").to_string(),
        row["value"].as_str().expect("fixture settings value").to_string(),
      )
    })
    .collect();
  assert_eq!(
    settings, fixture_settings,
    "settings rows match the Bun golden snapshot exactly"
  );

  let mut fixture_counts = BTreeMap::new();
  for (key, value) in fixture["counts"].as_object().expect("fixture counts object") {
    fixture_counts.insert(key.clone(), value.as_i64().expect("fixture count is an integer"));
  }
  assert_eq!(
    counts, fixture_counts,
    "row counts match the Bun golden snapshot"
  );
}

// (2) Reopen: migrations recognised already-applied, data survives.
#[tokio::test]
async fn reopen_recognises_migrations_and_preserves_rows() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);

  let worker = start_worker(&db_path, &attachments_dir).await;
  insert_page(&worker, "page-1", "Survivor").await;
  let before = migration_names(&worker).await;
  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "first shutdown: {result:?}");

  let worker = start_worker(&db_path, &attachments_dir).await;
  let after = migration_names(&worker).await;
  assert_eq!(after, before, "_migrations unchanged on reopen");
  assert_eq!(after, EXPECTED_MIGRATIONS.to_vec());
  let title: String = worker
    .submit(|conn| {
      Ok(conn.query_row("SELECT title FROM pages WHERE id = 'page-1'", [], |r| {
        r.get::<_, String>(0)
      })?)
    })
    .await
    .expect("read surviving page");
  assert_eq!(title, "Survivor");
  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "second shutdown: {result:?}");
}

// (3) Final schema shape for attachments and pages.
#[tokio::test]
async fn final_schema_shape_matches_bun_end_state() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = start_worker(&db_path, &attachments_dir).await;

  let attachment_cols = table_columns(&worker, "attachments").await;
  assert!(
    !attachment_cols.iter().any(|c| c == "stored_name"),
    "stored_name dropped by 008: {attachment_cols:?}"
  );
  for expected in ["data", "kind", "extracted_text", "bytes_stored", "deleted_at"] {
    assert!(
      attachment_cols.iter().any(|c| c == expected),
      "attachments.{expected} present: {attachment_cols:?}"
    );
  }

  let page_cols = table_columns(&worker, "pages").await;
  for expected in [
    "structure_version",
    "icon",
    "color",
    "is_template",
    "is_snippet",
  ] {
    assert!(
      page_cols.iter().any(|c| c == expected),
      "pages.{expected} present: {page_cols:?}"
    );
  }

  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "shutdown: {result:?}");
}

// (4) BLOB round-trip + signature-less NULL-data row.
#[tokio::test]
async fn blob_round_trip_and_signatureless_null_row() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = start_worker(&db_path, &attachments_dir).await;

  worker
    .submit(|conn| {
      conn.execute(
        "INSERT INTO attachments (id, mime_type, byte_size, data, kind, bytes_stored) \
         VALUES ('att-blob', 'image/png', 4, X'DEADBEEF', 'image', 1)",
        [],
      )?;
      conn.execute(
        "INSERT INTO attachments (id, mime_type, byte_size, data, kind, bytes_stored, extracted_text) \
         VALUES ('att-text', 'text/plain', 5, NULL, 'document', 0, 'hello')",
        [],
      )?;
      Ok(())
    })
    .await
    .expect("insert attachments");

  let (blob, text_data, text_bytes_stored): (Vec<u8>, Option<Vec<u8>>, i64) = worker
    .submit(|conn| {
      let blob: Vec<u8> = conn.query_row(
        "SELECT data FROM attachments WHERE id = 'att-blob'",
        [],
        |r| r.get(0),
      )?;
      let text_data: Option<Vec<u8>> = conn.query_row(
        "SELECT data FROM attachments WHERE id = 'att-text'",
        [],
        |r| r.get(0),
      )?;
      let text_bytes_stored: i64 = conn.query_row(
        "SELECT bytes_stored FROM attachments WHERE id = 'att-text'",
        [],
        |r| r.get(0),
      )?;
      Ok((blob, text_data, text_bytes_stored))
    })
    .await
    .expect("read attachments back");
  assert_eq!(blob, vec![0xDE, 0xAD, 0xBE, 0xEF]);
  assert_eq!(text_data, None, "signature-less row keeps NULL data");
  assert_eq!(text_bytes_stored, 0);

  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "shutdown: {result:?}");
}

/// Hand-builds a pre-007 database: post-006 schema, `_migrations`
/// 001–006 recorded, one legacy attachment row pointing at a file.
/// Returns the file bytes the row claims (`byte_size` = 5).
///
/// With `with_storage_pragmas` the database is created through the
/// normal startup pragmas (page_size 8192, auto_vacuum INCREMENTAL,
/// before any table). Without it the database keeps the pre-ADR-014
/// shape — WAL mode only, default `auto_vacuum` (0), 4096-byte pages —
/// so only the `VACUUM` branch in `ensure_auto_vacuum` can enable
/// INCREMENTAL auto-vacuum on it (Amendment 2).
fn build_pre007_db(
  db_path: &Path,
  attachments_dir: &Path,
  with_file: bool,
  with_storage_pragmas: bool,
) -> Vec<u8> {
  let file_bytes = vec![1u8, 2, 3, 4, 5];
  if let Some(parent) = db_path.parent() {
    std::fs::create_dir_all(parent).expect("create db parent");
  }
  std::fs::create_dir_all(attachments_dir).expect("create attachments dir");
  if with_file {
    std::fs::write(attachments_dir.join("img1.png"), &file_bytes).expect("write legacy file");
  }
  let conn = Connection::open(db_path).expect("open hand-built db");
  if with_storage_pragmas {
    apply_pragmas(&conn).expect("apply pragmas to hand-built db");
  } else {
    conn
      .execute_batch("PRAGMA journal_mode = WAL")
      .expect("set WAL on hand-built pre-014 db");
  }
  conn
    .execute_batch(
      "CREATE TABLE _migrations (\n\
         id INTEGER PRIMARY KEY AUTOINCREMENT,\n\
         name TEXT NOT NULL UNIQUE,\n\
         applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))\n\
       );\n\
       INSERT INTO _migrations (name) VALUES\n\
         ('001_create_pages'), ('002_add_page_type'), ('003_page_hierarchy'),\n\
         ('004_page_links'), ('005_schedule'), ('006_attachments');\n\
       CREATE TABLE pages (\n\
         id TEXT PRIMARY KEY,\n\
         title TEXT NOT NULL DEFAULT '',\n\
         content TEXT NOT NULL DEFAULT '',\n\
         created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),\n\
         updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),\n\
         deleted_at TEXT,\n\
         version INTEGER NOT NULL DEFAULT 0,\n\
         page_type TEXT NOT NULL DEFAULT 'rich',\n\
         parent_id TEXT REFERENCES pages(id) ON DELETE SET NULL,\n\
         position INTEGER NOT NULL DEFAULT 0\n\
       );\n\
       CREATE INDEX idx_pages_parent_position ON pages(parent_id, position) WHERE deleted_at IS NULL;\n\
       CREATE TABLE search_index (\n\
         page_id TEXT PRIMARY KEY,\n\
         title TEXT NOT NULL DEFAULT '',\n\
         content TEXT NOT NULL DEFAULT '',\n\
         FOREIGN KEY (page_id) REFERENCES pages(id) ON DELETE CASCADE\n\
       );\n\
       CREATE TABLE attachments (\n\
         id TEXT PRIMARY KEY,\n\
         stored_name TEXT NOT NULL UNIQUE,\n\
         mime_type TEXT NOT NULL,\n\
         byte_size INTEGER NOT NULL,\n\
         original_name TEXT,\n\
         checksum TEXT,\n\
         created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))\n\
       );\n\
       CREATE INDEX idx_attachments_created_at ON attachments(created_at);\n\
       INSERT INTO attachments (id, stored_name, mime_type, byte_size)\n\
         VALUES ('att1', 'img1.png', 'image/png', 5);",
    )
    .expect("build pre-007 schema");
  if !with_storage_pragmas {
    let auto_vacuum: i64 = conn
      .query_row("PRAGMA auto_vacuum", [], |r| r.get(0))
      .expect("read auto_vacuum of hand-built db");
    assert_eq!(
      auto_vacuum, 0,
      "hand-built pre-014 db starts with the default auto_vacuum (0)"
    );
  }
  drop(conn);
  file_bytes
}

// (5a) 007 path, complete: bytes copied, stored_name dropped, recorded.
#[tokio::test]
async fn pre007_backfill_copies_bytes_drops_stored_name_and_records() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let file_bytes = build_pre007_db(&db_path, &attachments_dir, true, true);

  let worker = start_worker(&db_path, &attachments_dir).await;
  let cols = table_columns(&worker, "attachments").await;
  assert!(
    !cols.iter().any(|c| c == "stored_name"),
    "stored_name dropped after complete backfill: {cols:?}"
  );
  let data: Vec<u8> = worker
    .submit(|conn| {
      Ok(conn.query_row("SELECT data FROM attachments WHERE id = 'att1'", [], |r| {
        r.get::<_, Vec<u8>>(0)
      })?)
    })
    .await
    .expect("read backfilled blob");
  assert_eq!(data, file_bytes);
  let names = migration_names(&worker).await;
  assert_eq!(names, EXPECTED_MIGRATIONS.to_vec());
  assert!(names.iter().any(|n| n == "007_attachment_blobs"));
  assert!(names.iter().any(|n| n == "008_drop_stored_name"));

  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "shutdown: {result:?}");
}

// (5b) 007 path, incomplete: no throw, 008 unrecorded, stored_name kept.
#[tokio::test]
async fn pre007_incomplete_backfill_stands_down_without_throwing() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  build_pre007_db(&db_path, &attachments_dir, false, true);

  // Startup must succeed (the incomplete backfill logs, never throws).
  let worker = start_worker(&db_path, &attachments_dir).await;
  let cols = table_columns(&worker, "attachments").await;
  assert!(
    cols.iter().any(|c| c == "stored_name"),
    "stored_name retained while backfill incomplete: {cols:?}"
  );
  let names = migration_names(&worker).await;
  assert!(
    names.iter().any(|n| n == "007_attachment_blobs"),
    "007 recorded (data column exists): {names:?}"
  );
  assert!(
    !names.iter().any(|n| n == "008_drop_stored_name"),
    "008 unrecorded while incomplete: {names:?}"
  );
  assert!(
    !names.iter().any(|n| n == "011_signatureless_attachment_bytes"),
    "011 stands down while stored_name exists: {names:?}"
  );
  let (stored_name, data): (String, Option<Vec<u8>>) = worker
    .submit(|conn| {
      Ok(conn.query_row(
        "SELECT stored_name, data FROM attachments WHERE id = 'att1'",
        [],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<Vec<u8>>>(1)?)),
      )?)
    })
    .await
    .expect("read pending row");
  assert_eq!(stored_name, "img1.png");
  assert_eq!(data, None);

  // Amendment 4: while the backfill is pending, `stored_name` is
  // nullable (values preserved) and an insert omitting it succeeds —
  // uploads must work on a half-migrated database.
  let stored_name_notnull: i64 = worker
    .submit(|conn| {
      let mut stmt = conn.prepare("PRAGMA table_info(attachments)")?;
      let mapped = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(1)?, row.get::<_, i64>(3)?))
      })?;
      for row in mapped {
        let (name, notnull) = row?;
        if name == "stored_name" {
          return Ok(notnull);
        }
      }
      Err(CoreError::Migration(
        "stored_name column missing".to_string(),
      ))
    })
    .await
    .expect("stored_name nullability");
  assert_eq!(
    stored_name_notnull, 0,
    "stored_name is nullable while the backfill is pending"
  );
  worker
    .submit(|conn| {
      conn.execute(
        "INSERT INTO attachments (id, mime_type, byte_size) \
         VALUES ('att-new', 'text/plain', 3)",
        [],
      )?;
      Ok(())
    })
    .await
    .expect("insert omitting stored_name succeeds while backfill is pending");
  let new_stored_name: Option<String> = worker
    .submit(|conn| {
      Ok(conn.query_row(
        "SELECT stored_name FROM attachments WHERE id = 'att-new'",
        [],
        |r| r.get(0),
      )?)
    })
    .await
    .expect("read row inserted without stored_name");
  assert_eq!(new_stored_name, None);

  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "shutdown: {result:?}");
}

// (5c) Amendment 2 — VACUUM branch of ensure_auto_vacuum: a
// pre-ADR-014 database (WAL, default auto_vacuum 0, 4096-byte pages,
// 006-shaped attachments) gains INCREMENTAL auto-vacuum only through
// the VACUUM that `ensure_auto_vacuum` runs when the pragma alone is
// a no-op on a populated database. Page size deliberately stays 4096:
// in WAL mode it cannot be changed, not even by VACUUM (documented in
// `src/server/database/index.ts`), so 8192 is not asserted here.
#[tokio::test]
async fn pre014_vacuum_branch_enables_auto_vacuum_and_backfills() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let file_bytes = build_pre007_db(&db_path, &attachments_dir, true, false);

  // Startup must succeed and take the VACUUM branch.
  let worker = start_worker(&db_path, &attachments_dir).await;

  let (auto_vacuum, page_size): (i64, i64) = worker
    .submit(|conn| {
      let auto_vacuum: i64 = conn.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))?;
      let page_size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
      Ok((auto_vacuum, page_size))
    })
    .await
    .expect("storage pragma readbacks");
  assert_eq!(
    auto_vacuum, 2,
    "VACUUM branch enabled INCREMENTAL auto_vacuum on the pre-014 db"
  );
  assert_eq!(
    page_size, 4096,
    "page_size stays 4096 in WAL mode (expected; not chased by VACUUM)"
  );

  let cols = table_columns(&worker, "attachments").await;
  assert!(
    !cols.iter().any(|c| c == "stored_name"),
    "stored_name dropped after the backfill: {cols:?}"
  );
  let data: Vec<u8> = worker
    .submit(|conn| {
      Ok(conn.query_row("SELECT data FROM attachments WHERE id = 'att1'", [], |r| {
        r.get::<_, Vec<u8>>(0)
      })?)
    })
    .await
    .expect("read backfilled blob");
  assert_eq!(data, file_bytes, "bytes copied by 007");
  let names = migration_names(&worker).await;
  assert_eq!(names, EXPECTED_MIGRATIONS.to_vec());
  assert!(names.iter().any(|n| n == "007_attachment_blobs"));
  assert!(names.iter().any(|n| n == "008_drop_stored_name"));

  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "shutdown: {result:?}");
}

// (6) Contention: many concurrent submits all succeed, exact count.
#[tokio::test]
async fn concurrent_submits_all_succeed_with_exact_count() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = Arc::new(start_worker(&db_path, &attachments_dir).await);

  const TASKS: usize = 16;
  const PER_TASK: usize = 5;
  let mut handles = Vec::new();
  for task in 0..TASKS {
    let worker = Arc::clone(&worker);
    handles.push(tokio::spawn(async move {
      for i in 0..PER_TASK {
        let id = format!("page-{task}-{i}");
        worker
          .submit(move |conn| {
            conn.execute(
              "INSERT INTO pages (id, title, content) VALUES (?1, 't', '')",
              params![id],
            )?;
            Ok(())
          })
          .await
          .expect("concurrent insert must succeed");
      }
    }));
  }
  for handle in handles {
    handle.await.expect("spawned task");
  }

  let count: i64 = worker
    .submit(|conn| {
      Ok(conn.query_row("SELECT count(*) FROM pages", [], |r| r.get::<_, i64>(0))?)
    })
    .await
    .expect("count pages");
  assert_eq!(count, (TASKS * PER_TASK) as i64);

  let worker = Arc::try_unwrap(worker).expect("all task clones dropped");
  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "shutdown: {result:?}");
}

// (7a) Shutdown checkpoints into the main file; direct reopen sees rows.
#[tokio::test]
async fn shutdown_checkpoints_rows_into_main_file() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = start_worker(&db_path, &attachments_dir).await;
  for i in 0..3 {
    insert_page(&worker, &format!("page-{i}"), "checkpointed").await;
  }
  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "checkpoint busy=0: {result:?}");

  // Open the file directly (no worker): rows are in the main DB file.
  let conn = Connection::open(&db_path).expect("open main db file directly");
  let count: i64 = conn
    .query_row("SELECT count(*) FROM pages", [], |r| r.get(0))
    .expect("count in main file");
  assert_eq!(count, 3);
}

// (7b) Checkpoint busy: reported failure within deadline, not a hang.
#[tokio::test]
async fn checkpoint_busy_is_reported_within_deadline() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = start_worker(&db_path, &attachments_dir).await;
  insert_page(&worker, "page-1", "held").await;

  // Second connection holds BEGIN IMMEDIATE (a write transaction), so
  // wal_checkpoint(TRUNCATE) on the worker must report busy=1 at once.
  let holder = Connection::open(&db_path).expect("open holder connection");
  holder
    .execute_batch(
      "BEGIN IMMEDIATE; INSERT INTO pages (id, title, content) VALUES ('holder', 'x', '')",
    )
    .expect("holder begins immediate write");

  let started = Instant::now();
  let result = worker.shutdown(Duration::from_secs(5)).await;
  let elapsed = started.elapsed();
  assert!(
    elapsed < Duration::from_secs(5),
    "busy checkpoint must not hang (took {elapsed:?})"
  );
  assert!(!result.ok, "busy checkpoint is a reported failure: {result:?}");
  let detail = result.detail.clone().unwrap_or_default();
  assert!(
    detail.contains("busy"),
    "failure detail names busy: {detail}"
  );
  drop(holder);
}

// (7c) Amendment 3 — checkpoint TRUNCATE, directly on a live
// connection: after `full_save_to_main_file` succeeds, the `-wal`
// file is truncated to 0 bytes while the connection is still open.
// A PASSIVE (or no-op) checkpoint would leave the WAL non-empty, so
// the file size distinguishes TRUNCATE from PASSIVE. The existing
// worker-shutdown tests above cover the shutdown path; this one
// pins the checkpoint mode itself.
#[test]
fn checkpoint_truncate_empties_wal_while_connection_open() {
  let temp = TempDir::new();
  let db_path = temp.join("data/rtwiki.sqlite");
  std::fs::create_dir_all(db_path.parent().expect("db parent")).expect("create db parent");
  let conn = Connection::open(&db_path).expect("open db");
  apply_pragmas(&conn).expect("apply pragmas");
  // Deterministic WAL growth: no automatic checkpointing interferes
  // between the inserts and the explicit TRUNCATE under test.
  conn
    .execute_batch("PRAGMA wal_autocheckpoint = 0")
    .expect("disable autocheckpoint for deterministic WAL growth");
  conn
    .execute_batch("CREATE TABLE probe (id INTEGER PRIMARY KEY, payload TEXT NOT NULL)")
    .expect("create probe table");
  let payload = "x".repeat(2048);
  for i in 0..100 {
    conn
      .execute(
        "INSERT INTO probe (id, payload) VALUES (?1, ?2)",
        params![i, payload],
      )
      .expect("insert probe row");
  }

  let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
  let before = std::fs::metadata(&wal_path)
    .expect("wal file exists before checkpoint")
    .len();
  assert!(before > 0, "WAL grew before checkpoint ({before} bytes)");

  let result = full_save_to_main_file(&conn, 3000);
  assert!(result.ok, "TRUNCATE checkpoint succeeds: {result:?}");

  let after = std::fs::metadata(&wal_path)
    .expect("wal file still exists while connection is open")
    .len();
  assert_eq!(
    after, 0,
    "TRUNCATE emptied the WAL while the connection is still open \
     (a PASSIVE checkpoint would leave it non-empty)"
  );
}

// Jobs after shutdown begins are rejected with a typed error.
#[tokio::test]
async fn submit_after_shutdown_is_rejected_not_panic() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = Arc::new(start_worker(&db_path, &attachments_dir).await);

  worker.begin_shutdown();
  assert!(worker.is_shutdown());
  let err = worker
    .submit(|conn| {
      conn.query_row("SELECT count(*) FROM pages", [], |r| r.get::<_, i64>(0))?;
      Ok(())
    })
    .await
    .expect_err("submit after shutdown must be rejected");
  assert!(
    matches!(err, CoreError::WorkerShutdown),
    "typed WorkerShutdown, got: {err:?}"
  );

  let worker = Arc::try_unwrap(worker).expect("single owner remains");
  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "shutdown after begin_shutdown: {result:?}");
}

// (8) Integrity: garbage and truncated copies report failure, no panic.
#[tokio::test]
async fn integrity_garbage_and_truncated_report_failure_without_panic() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);

  // Garbage file: not a database at all.
  let garbage_path = temp.join("garbage.sqlite");
  std::fs::write(
    &garbage_path,
    b"this is not a database at all, definitely not sqlite bytes",
  )
  .expect("write garbage");
  let conn = Connection::open(&garbage_path).expect("open garbage (lazy)");
  assert!(!check_integrity(&conn), "garbage file fails integrity");
  drop(conn);
  let err = DbWorker::start(garbage_path.clone(), attachments_dir.clone(), test_logger())
    .await
    .expect_err("worker startup on garbage must fail, not panic");
  assert!(
    matches!(
      err,
      CoreError::Database(_) | CoreError::IntegrityFailed(_) | CoreError::Migration(_)
    ),
    "garbage startup error is typed: {err:?}"
  );

  // Truncated copy of a valid database.
  let worker = start_worker(&db_path, &attachments_dir).await;
  insert_page(&worker, "page-1", "truncation victim").await;
  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "shutdown before truncation: {result:?}");
  let valid_bytes = std::fs::read(&db_path).expect("read valid db");
  assert!(valid_bytes.len() > 100, "valid db is non-trivial");
  let truncated_path = temp.join("truncated.sqlite");
  std::fs::write(&truncated_path, &valid_bytes[..valid_bytes.len() / 3])
    .expect("write truncated copy");
  let conn = Connection::open(&truncated_path).expect("open truncated (lazy)");
  assert!(
    !check_integrity(&conn),
    "truncated database fails integrity (error or non-ok rows)"
  );
  drop(conn);
  let err = DbWorker::start(truncated_path, attachments_dir, test_logger())
    .await
    .expect_err("worker startup on truncated db must fail, not panic");
  assert!(
    matches!(
      err,
      CoreError::Database(_) | CoreError::IntegrityFailed(_) | CoreError::Migration(_)
    ),
    "truncated startup error is typed: {err:?}"
  );
}
