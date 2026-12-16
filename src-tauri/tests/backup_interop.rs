//! Phase 8 cross-version backup/restore interoperability (plan §4.7,
//! Phase 8 task 4): the old Bun implementation and the new Rust one exchange
//! real backups in both directions.
//!
//! - Bun creates a backup with the production `createBackup` on the Rust-made
//!   database; Rust validates and restores it; the restored database holds
//!   every row (pages, revisions, operation log, links, settings, schedule,
//!   attachment BLOBs, import provenance).
//! - Rust creates a backup; Bun validates and restores it with the production
//!   `validateBackupFile`/`performRestore`; the restored database holds every
//!   row.
//!
//! The Bun half is `scripts/verification/backup-interop.ts`, run with
//! `bun run` (Bun must be on PATH, as the shell's existing cross-build test
//! already requires). Each direction also asserts that Bun recognises the
//! Rust schema: required and present migration sets agree in both directions,
//! so no spurious migration is applied.

mod common;

use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::logging::{LogContext, Logger, SharedLogger};
use rtwiki_lib::features::backup::{create_backup, perform_restore, BackupOutcome, BackupSlot};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The tables the fingerprint compares. Kept in step with
/// `scripts/verification/backup-interop.ts`.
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

fn test_guard() -> std::sync::MutexGuard<'static, ()> {
  static GUARD: Mutex<()> = Mutex::new(());
  GUARD.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// Logger / fixture
// ---------------------------------------------------------------------------

struct SilentLogger;

impl Logger for SilentLogger {
  fn info(&self, _message: &str, _context: LogContext<'_>) {}
  fn warn(&self, _message: &str, _context: LogContext<'_>) {}
  fn error(&self, _message: &str, _context: LogContext<'_>) {}
}

fn logger() -> SharedLogger {
  Arc::new(SilentLogger)
}

struct Fixture {
  base: PathBuf,
  worker: Arc<DbWorker>,
  _temp: common::TempDir,
}

fn make_fixture() -> Fixture {
  let temp = common::TempDir::new();
  let base = temp.join("app");
  std::fs::create_dir_all(&base).expect("app base");
  let worker = Arc::new(
    DbWorker::start_blocking(
      base.join("data").join("rtwiki.sqlite"),
      base.join("data").join("attachments"),
      logger(),
    )
    .expect("db worker starts"),
  );
  Fixture {
    base,
    worker,
    _temp: temp,
  }
}

impl Fixture {
  fn data_dir(&self) -> PathBuf {
    self.base.join("data")
  }

  fn database_path(&self) -> PathBuf {
    self.data_dir().join("rtwiki.sqlite")
  }

  fn backup_path(&self) -> PathBuf {
    self.data_dir().join("backups").join("rtwiki-backup-daily")
  }
}

async fn exec(worker: &DbWorker, sql: &'static str) {
  worker
    .submit(move |conn| {
      conn.execute_batch(sql)?;
      Ok(())
    })
    .await
    .expect("seed sql");
}

/// One row in every user-data family the plan names, so a restore that loses
/// any of them is caught by the fingerprint.
async fn seed_workspace(worker: &DbWorker) {
  exec(
    worker,
    "INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version, structure_version, icon, color, is_template, is_snippet)
     VALUES ('p1', 'Alpha', '<p>alpha</p>', 'rich', NULL, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 3, 1, 'star', 'red', 0, 0);
     INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version)
     VALUES ('p2', 'Beta', '<p>beta</p>', 'rich', 'p1', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 1);
     INSERT INTO search_index (page_id, title, content) VALUES ('p1', 'Alpha', 'alpha'), ('p2', 'Beta', 'beta');
     INSERT INTO page_links (source_id, target_id) VALUES ('p1', 'p2');
     INSERT INTO page_revisions (id, page_id, version, title, content, page_type, parent_id, position, search_content, children_snapshot, links_snapshot, capture_kind, actor, captured_at, created_at, icon, color, is_template, is_snippet)
     VALUES ('r1', 'p1', 1, 'Alpha', '<p>alpha</p>', 'rich', NULL, 0, 'alpha', NULL, NULL, 'update', 'user', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, NULL, 0, 0);
     INSERT INTO operation_log (id, operation_kind, target_page_id, target_attachment_id, before_revision_id, after_revision_id, actor, status, created_at)
     VALUES ('op1', 'page.update', 'p1', NULL, NULL, 'r1', 'user', 'applied', '2026-01-01T00:00:00.000Z');
     INSERT INTO settings (key, value) VALUES ('server.port', '8123') ON CONFLICT(key) DO UPDATE SET value = excluded.value;
     INSERT INTO settings (key, value) VALUES ('test.interop', '\"kept\"');
     INSERT INTO schedule_entries (id, recurrence_kind, title, weekdays, date, start_time, end_time, linked_page_id, category, color, notes, enabled)
     VALUES ('e1', 'weekly', 'Standup', '[\"monday\"]', NULL, '09:00', '09:15', 'p1', 'Work', '#ff0000', 'note', 1);
     INSERT INTO reminders (id, title, due_datetime, linked_page_id, message, enabled)
     VALUES ('rm1', 'Reminder', '2026-02-01T09:00:00.000Z', 'p1', 'msg', 1);
     INSERT INTO schedule_presets (id, name, data) VALUES ('pre1', 'Preset', '{\"entries\":[]}');
     INSERT INTO attachments (id, mime_type, byte_size, original_name, checksum, created_at, data, bytes_stored, kind, extracted_text, deleted_at)
     VALUES ('a1', 'image/png', 4, 'pixel.png', 'abc', '2026-01-01T00:00:00.000Z', x'89504E47', 1, 'image', NULL, NULL);
     INSERT INTO import_sources (id, page_id, attachment_id, source_kind, original_name, byte_size, checksum, mime_type)
     VALUES ('src1', 'p1', 'a1', 'file', 'note.md', 4, 'abc', 'text/markdown');",
  )
  .await;
}

// ---------------------------------------------------------------------------
// Fingerprint
// ---------------------------------------------------------------------------

/// The same shape the Bun helper emits: per-table counts plus the rows that
/// would be silently lost (titles, attachment BLOB lengths, provenance,
/// port).
fn fingerprint(path: &Path) -> Value {
  let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
    .unwrap_or_else(|err| panic!("open {path:?}: {err}"));
  let mut counts = Map::new();
  for table in TABLES {
    let count: i64 = conn
      .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0))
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
  // Content-bearing rows: a restore that keeps the counts but loses or
  // rewrites the content is caught here, not by the counts above.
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

// ---------------------------------------------------------------------------
// Bun helper
// ---------------------------------------------------------------------------

fn repo_root() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR"))
    .parent()
    .expect("src-tauri has a parent")
    .to_path_buf()
}

fn run_bun(mode: &str, data_dir: &Path) -> (i32, Value) {
  let script = repo_root()
    .join("scripts")
    .join("verification")
    .join("backup-interop.ts");
  assert!(script.exists(), "missing helper {script:?}");
  let output = Command::new("bun")
    .arg("run")
    .arg(&script)
    .arg(mode)
    .arg(data_dir)
    .current_dir(repo_root())
    .output()
    .expect("bun must be on PATH for the cross-version test");
  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);
  let line = stdout
    .lines()
    .rev()
    .find(|line| line.starts_with("INTEROP:"))
    .unwrap_or_else(|| {
      panic!("no INTEROP line from {mode}.\nstdout: {stdout}\nstderr: {stderr}")
    });
  let payload = serde_json::from_str(&line["INTEROP:".len()..]).expect("INTEROP JSON");
  (output.status.code().unwrap_or(-1), payload)
}

fn assert_migrations_recognised(payload: &Value) {
  assert_eq!(
    payload["migrations"]["onlyRequired"],
    json!(true),
    "the Bun build saw a migration it does not require: {payload}"
  );
  assert_eq!(
    payload["migrations"]["allRequired"],
    json!(true),
    "the Bun build missed a required migration: {payload}"
  );
}

// ---------------------------------------------------------------------------
// Directions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bun_backup_is_validated_and_restored_by_rust() {
  let _guard = test_guard();
  let fx = make_fixture();
  seed_workspace(&fx.worker).await;

  // The production Bun backup service on the Rust-made database.
  let (code, payload) = run_bun("backup", &fx.data_dir());
  assert_eq!(code, 0, "{payload}");
  assert_eq!(payload["backup"]["ok"], json!(true), "{payload}");
  assert_migrations_recognised(&payload);
  let backup = fx.backup_path();
  assert!(backup.exists());

  // The expected content is the backup itself (a clean single file).
  let expected = fingerprint(&backup);

  // The production Rust restore path validates, closes, swaps and keeps the
  // slot.
  let outcome = perform_restore(
    &fx.worker,
    &fx.data_dir(),
    "rtwiki-backup-daily",
    logger().as_ref(),
    chrono::Utc::now(),
  )
  .await;
  assert!(outcome.is_ok(), "{outcome:?}");
  assert!(backup.exists(), "the backup is copied, never consumed");

  let actual = fingerprint(&fx.database_path());
  assert_eq!(actual, expected, "every row survived the restore");
}

#[tokio::test]
async fn rust_backup_is_validated_and_restored_by_bun() {
  let _guard = test_guard();
  let fx = make_fixture();
  seed_workspace(&fx.worker).await;

  // The production Rust backup service.
  let backup = match create_backup(
    &fx.worker,
    &fx.data_dir(),
    BackupSlot::Daily,
    logger().as_ref(),
  )
  .await
  {
    Ok(BackupOutcome::Ok { path, .. }) => path,
    other => panic!("backup failed: {other:?}"),
  };
  let expected = fingerprint(&backup);

  // Change the wiki after the backup, so the Bun restore is visibly a
  // rollback rather than a no-op.
  exec(
    &fx.worker,
    "UPDATE pages SET title = 'Changed' WHERE id = 'p1';
     UPDATE settings SET value = '\"minimize\"' WHERE key = 'desktop.closeBehavior';",
  )
  .await;
  let close = fx.worker.close(Duration::from_secs(5)).await;
  assert!(close.closed, "{close:?}");

  // The production Bun validation and restore on the same data directory.
  let (code, payload) = run_bun("restore", &fx.data_dir());
  assert_eq!(code, 0, "{payload}");
  assert_eq!(payload["validation"]["ok"], json!(true), "{payload}");
  assert_eq!(payload["restore"]["ok"], json!(true), "{payload}");
  assert_migrations_recognised(&payload);
  assert_eq!(
    payload["fingerprint"], expected,
    "every row survived the Bun restore"
  );
}
