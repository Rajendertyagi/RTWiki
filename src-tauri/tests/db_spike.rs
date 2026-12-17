//! Phase 1 DB spike (plan Phase 1 task 11, ADR-060).
//!
//! Opens a COPY of `data/rtwiki.sqlite` (never the live file) with rusqlite,
//! applies the production pragmas, proves FTS5 is compiled into the bundled
//! SQLite, reads one attachment BLOB when present, and proves `VACUUM INTO`
//! backup works — asserting the `_migrations` count is unchanged throughout.
//! When no live database exists (fresh CI checkout), a synthetic database
//! with the same shape is created so the FTS5/VACUUM proofs still run.

use rusqlite::{Connection, OptionalExtension};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
  path: PathBuf,
}

impl TempDir {
  fn new() -> Self {
    let nanos = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .map(|d| d.as_nanos())
      .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
      "rtwiki-db-spike-{}-{}-{}",
      std::process::id(),
      nanos,
      COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&path).expect("create spike temp dir");
    Self { path }
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.path);
  }
}

fn source_db() -> PathBuf {
  PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    .join("..")
    .join("data")
    .join("rtwiki.sqlite")
}

/// Create a synthetic database with the production shape (migrations table,
/// FTS5 virtual table, attachments with one BLOB) for checkouts without a
/// live `data/rtwiki.sqlite`. Storage pragmas are set before WAL, exactly as
/// production does for new databases.
fn create_synthetic_db(path: &Path) {
  let conn = Connection::open(path).expect("open synthetic db");
  conn
    .execute_batch(
      "PRAGMA page_size = 8192;\
       PRAGMA auto_vacuum = INCREMENTAL;\
       PRAGMA journal_mode = WAL;\
       PRAGMA foreign_keys = ON;\
       PRAGMA busy_timeout = 5000;\
       PRAGMA synchronous = FULL;\
       CREATE TABLE _migrations (name TEXT PRIMARY KEY, applied_at TEXT NOT NULL DEFAULT '');\
       INSERT INTO _migrations (name) VALUES ('001_init'), ('002_pages'), ('003_attachments');\
       CREATE VIRTUAL TABLE search_index_fts USING fts5(content);\
       INSERT INTO search_index_fts (content) VALUES ('rtwiki spike search text');\
       CREATE TABLE attachments (id INTEGER PRIMARY KEY, data BLOB);\
       INSERT INTO attachments (id, data) VALUES (1, X'DEADBEEF');",
    )
    .expect("create synthetic schema");
}

fn migration_count(conn: &Connection) -> Option<i64> {
  conn
    .query_row("SELECT count(*) FROM _migrations", [], |row| row.get(0))
    .optional()
    .ok()
    .flatten()
}

#[test]
fn spike_opens_copy_applies_pragmas_queries_fts5_and_vacuums() {
  let tmp = TempDir::new();
  let copy_path = tmp.path.join("copy.sqlite");
  let vacuum_path = tmp.path.join("vacuum.sqlite");

  let source = source_db();
  let is_new_db = !source.exists();
  if is_new_db {
    create_synthetic_db(&copy_path);
  } else {
    // A live database can have committed pages still in its WAL, so a plain
    // file copy may capture an inconsistent snapshot. VACUUM INTO from a
    // read-only connection reads through the WAL and writes one consistent
    // database.
    let source_conn =
      Connection::open_with_flags(&source, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open live db read-only");
    let vacuum_sql = format!(
      "VACUUM INTO '{}'",
      copy_path.to_string_lossy().replace('\'', "''")
    );
    source_conn
      .execute(&vacuum_sql, [])
      .expect("consistent copy of the live db");
  }

  let conn = Connection::open(&copy_path).expect("open db copy");
  let page_count: i64 = conn
    .query_row("PRAGMA page_count", [], |row| row.get(0))
    .expect("read page count of the copy");
  assert!(
    page_count > 0,
    "the copied database has pages ({page_count})"
  );

  // Production pragmas on the copy (plan §1.6/§3.2). page_size/auto_vacuum are
  // storage pragmas for NEW databases only and were set at creation above.
  let journal_mode: String = conn
    .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
    .expect("set journal_mode=WAL");
  assert_eq!(journal_mode.to_lowercase(), "wal");

  conn
    .execute_batch(
      "PRAGMA foreign_keys = ON;\
       PRAGMA busy_timeout = 5000;\
       PRAGMA synchronous = FULL;",
    )
    .expect("apply connection pragmas");

  let foreign_keys: i64 = conn
    .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
    .expect("read foreign_keys");
  assert_eq!(foreign_keys, 1, "foreign_keys must be ON");

  let busy_timeout: i64 = conn
    .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
    .expect("read busy_timeout");
  assert_eq!(busy_timeout, 5000);

  let synchronous: i64 = conn
    .query_row("PRAGMA synchronous", [], |row| row.get(0))
    .expect("read synchronous");
  assert_eq!(synchronous, 2, "synchronous=FULL is 2");

  let migrations_before = migration_count(&conn);
  assert!(
    migrations_before.is_some_and(|count| count > 0),
    "_migrations must exist and be non-empty on the copy"
  );

  // FTS5 proof: the bundled SQLite must have the fts5 module compiled in.
  // A MATCH query executes (zero hits is fine) only when FTS5 exists.
  let fts_hits: i64 = conn
    .query_row(
      "SELECT count(*) FROM search_index_fts WHERE search_index_fts MATCH 'rtwiki'",
      [],
      |row| row.get(0),
    )
    .expect("FTS5 MATCH query must execute (fts5 compiled into bundled SQLite)");
  let _ = fts_hits;

  // Attachment BLOB read when present (legacy rows may have data = NULL).
  let has_data_column: bool = conn
    .query_row(
      "SELECT count(*) FROM pragma_table_info('attachments') WHERE name = 'data'",
      [],
      |row| row.get::<_, i64>(0),
    )
    .map(|count| count > 0)
    .unwrap_or(false);
  if has_data_column {
    let blob: Option<Vec<u8>> = conn
      .query_row(
        "SELECT data FROM attachments WHERE data IS NOT NULL LIMIT 1",
        [],
        |row| row.get(0),
      )
      .optional()
      .expect("attachment BLOB query must execute");
    if let Some(bytes) = blob {
      assert!(!bytes.is_empty(), "attachment BLOB must be non-empty");
    }
  }

  // VACUUM INTO a second temp file (the production backup mechanism).
  let vacuum_sql = format!(
    "VACUUM INTO '{}'",
    vacuum_path.to_string_lossy().replace('\'', "''")
  );
  conn
    .execute(&vacuum_sql, [])
    .expect("VACUUM INTO must succeed");
  assert!(vacuum_path.exists(), "vacuum output must exist");

  let vacuum_conn = Connection::open(&vacuum_path).expect("open vacuumed db");
  let migrations_after = migration_count(&vacuum_conn);
  assert_eq!(
    migrations_after, migrations_before,
    "_migrations count must be unchanged by pragmas/queries/VACUUM INTO"
  );

  // The copy itself must also be unchanged after all read operations.
  assert_eq!(migration_count(&conn), migrations_before);
}
