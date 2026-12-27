use super::*;
use crate::core::db::pragmas::{apply_pragmas, check_integrity};
use crate::core::logging::NullLogger;

/// G1 / H05: atomic baseline transaction rollback leaves no `_migrations`
/// row and no partial tables when an error occurs inside the transaction.
#[test]
fn atomic_baseline_transaction_rolls_back_completely_on_error() {
  let mut conn = Connection::open_in_memory().expect("in-memory db");
  let mut required = Vec::new();
  let err = apply_migration(&mut conn, "001_initial", &mut required, &NullLogger, |db| {
    db.execute_batch(BASELINE_SQL)?;
    seed_default_settings(db)?;
    Err(crate::core::error::CoreError::Migration(
      "simulated mid-baseline failure".to_string(),
    ))
  })
  .expect_err("simulated failure must propagate");
  assert!(err.to_string().contains("simulated mid-baseline failure"));

  // Transaction rolled back: neither `_migrations` nor any baseline table exists.
  let object_count: i64 = conn
    .query_row(
      "SELECT count(*) FROM sqlite_master WHERE substr(name, 1, 7) != 'sqlite_'",
      [],
      |r| r.get(0),
    )
    .expect("query sqlite_master");
  assert_eq!(
    object_count, 0,
    "rollback must leave zero tables/indexes/migrations behind"
  );
}

/// G1 / H05: fresh and repeated `run_migrations` preserves existing data,
/// and on-disk `apply_pragmas()` + `run_migrations()` preserves storage
/// configuration (`page_size = 8192`, `auto_vacuum = 2`, `WAL`).
#[test]
fn fresh_and_repeated_startup_preserves_data_and_storage_pragmas() {
  let tmp = std::env::temp_dir().join(format!("rtwiki-baseline-storage-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&tmp).expect("create temp dir");
  let db_path = tmp.join("rtwiki.sqlite");

  {
    let mut conn = Connection::open(&db_path).expect("open db");
    let report = apply_pragmas(&conn).expect("apply pragmas");
    assert!(report.storage_stale.is_empty());
    assert!(report.connection_mismatches.is_empty());
    let applied = run_migrations(&mut conn, &NullLogger).expect("first migration");
    assert_eq!(applied, vec!["001_initial"]);
    conn
      .execute(
        "INSERT INTO pages (id, title, content) VALUES ('p1', 'Keep Me', 'body')",
        [],
      )
      .expect("insert page");
    conn
      .execute(
        "UPDATE settings SET value = '9123' WHERE key = 'server.port'",
        [],
      )
      .expect("update setting");
  }

  {
    let mut conn = Connection::open(&db_path).expect("reopen db");
    let report = apply_pragmas(&conn).expect("reapply pragmas");
    assert!(report.storage_stale.is_empty());
    let applied = run_migrations(&mut conn, &NullLogger).expect("second migration");
    assert_eq!(applied, vec!["001_initial"]);

    let page_size: i64 = conn
      .query_row("PRAGMA page_size", [], |r| r.get(0))
      .expect("page_size");
    let auto_vacuum: i64 = conn
      .query_row("PRAGMA auto_vacuum", [], |r| r.get(0))
      .expect("auto_vacuum");
    let journal_mode: String = conn
      .query_row("PRAGMA journal_mode", [], |r| r.get(0))
      .expect("journal_mode");
    assert_eq!(page_size, 8192);
    assert_eq!(auto_vacuum, 2);
    assert_eq!(journal_mode.to_lowercase(), "wal");
    assert!(check_integrity(&conn));

    let title: String = conn
      .query_row("SELECT title FROM pages WHERE id = 'p1'", [], |r| r.get(0))
      .expect("page preserved");
    let port: String = conn
      .query_row(
        "SELECT value FROM settings WHERE key = 'server.port'",
        [],
        |r| r.get(0),
      )
      .expect("setting preserved");
    assert_eq!(title, "Keep Me");
    assert_eq!(port, "9123");
  }

  let _ = std::fs::remove_dir_all(&tmp);
}
