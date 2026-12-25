use super::*;
use rtwiki_lib::core::logging::{LogContext, Logger, SharedLogger};

/// Records every log line (message + stringified context) so a test can
/// assert which per-row failure the backfill reported.
#[derive(Default)]
struct CapturingLogger {
  lines: std::sync::Mutex<Vec<String>>,
}

impl CapturingLogger {
  fn record(&self, message: &str, context: LogContext<'_>) {
    let context = context
      .iter()
      .map(|(key, value)| format!("{key}={value}"))
      .collect::<Vec<_>>()
      .join(" ");
    self
      .lines
      .lock()
      .expect("captured lines")
      .push(format!("{message} {context}"));
  }

  fn joined(&self) -> String {
    self.lines.lock().expect("captured lines").join("\n")
  }
}

impl Logger for CapturingLogger {
  fn info(&self, message: &str, context: LogContext<'_>) {
    self.record(message, context);
  }
  fn warn(&self, message: &str, context: LogContext<'_>) {
    self.record(message, context);
  }
  fn error(&self, message: &str, context: LogContext<'_>) {
    self.record(message, context);
  }
}

/// Makes new handles to `path` unreadable while `metadata` still works.
/// The returned value must stay alive while the read would happen.
#[cfg(windows)]
fn deny_read(path: &Path) -> std::fs::File {
  use std::os::windows::fs::OpenOptionsExt;
  std::fs::OpenOptions::new()
    .read(true)
    .share_mode(0)
    .open(path)
    .expect("open deny-read handle")
}

#[cfg(unix)]
fn deny_read(path: &Path) -> std::fs::File {
  use std::os::unix::fs::PermissionsExt;
  let handle = std::fs::File::open(path).expect("open before denying reads");
  let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
  permissions.set_mode(0o000);
  std::fs::set_permissions(path, permissions).expect("deny reads");
  handle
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
      Ok(
        conn.query_row("SELECT data FROM attachments WHERE id = 'att1'", [], |r| {
          r.get::<_, Vec<u8>>(0)
        })?,
      )
    })
    .await
    .expect("read backfilled blob");
  assert_eq!(data, file_bytes);
  let names = migration_names(&worker).await;
  assert_eq!(names, EXPECTED_MIGRATIONS.to_vec());
  assert!(names.iter().any(|n| n == "007_attachment_blobs"));
  assert!(names.iter().any(|n| n == "008_drop_stored_name"));

  let result = worker.close(Duration::from_secs(5)).await.full_save;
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
    !names
      .iter()
      .any(|n| n == "011_signatureless_attachment_bytes"),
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

  let result = worker.close(Duration::from_secs(5)).await.full_save;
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
      Ok(
        conn.query_row("SELECT data FROM attachments WHERE id = 'att1'", [], |r| {
          r.get::<_, Vec<u8>>(0)
        })?,
      )
    })
    .await
    .expect("read backfilled blob");
  assert_eq!(data, file_bytes, "bytes copied by 007");
  let names = migration_names(&worker).await;
  assert_eq!(names, EXPECTED_MIGRATIONS.to_vec());
  assert!(names.iter().any(|n| n == "007_attachment_blobs"));
  assert!(names.iter().any(|n| n == "008_drop_stored_name"));

  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "shutdown: {result:?}");
}

// (5d) Group D finding 10: the metadata size is checked before the file is
// read. The file is held unreadable, so a read would fail with "att1:
// Error"; the size-mismatch message proves no read was attempted.
#[tokio::test]
async fn pre007_size_mismatch_is_reported_without_reading_the_file() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  build_pre007_db(&db_path, &attachments_dir, true, true);

  // The row records 5 bytes; grow the file to 8, then deny new reads.
  let path = attachments_dir.join("img1.png");
  std::fs::write(&path, [1u8, 2, 3, 4, 5, 6, 7, 8]).expect("grow legacy file");
  let deny_read = deny_read(&path);

  let captured = Arc::new(CapturingLogger::default());
  let logger: SharedLogger = captured.clone();
  let worker = DbWorker::start(db_path, attachments_dir, logger)
    .await
    .expect("startup must succeed despite the unreadable file");

  drop(deny_read);

  let cols = table_columns(&worker, "attachments").await;
  assert!(
    cols.iter().any(|c| c == "stored_name"),
    "stored_name retained while the backfill is incomplete: {cols:?}"
  );
  let data: Option<Vec<u8>> = worker
    .submit(|conn| {
      Ok(
        conn.query_row("SELECT data FROM attachments WHERE id = 'att1'", [], |r| {
          r.get(0)
        })?,
      )
    })
    .await
    .expect("read pending row");
  assert_eq!(data, None, "no bytes copied on a size mismatch");

  let lines = captured.joined();
  assert!(
    lines.contains("att1: 8 bytes on disk, 5 recorded"),
    "the mismatch is reported from metadata: {lines}"
  );
  assert!(
    !lines.contains("att1: Error"),
    "the file was never read (a read would have failed): {lines}"
  );

  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "shutdown: {result:?}");
}
