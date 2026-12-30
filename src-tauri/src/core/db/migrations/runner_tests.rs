use super::*;
use crate::core::db::pragmas::{apply_pragmas, check_integrity};
use crate::core::logging::NullLogger;

/// G1 / H05: atomic baseline transaction rollback leaves no `_migrations`
/// row and no partial tables when an error occurs inside the transaction.
#[test]
fn atomic_baseline_transaction_rolls_back_completely_on_error() {
  let mut conn = Connection::open_in_memory().expect("in-memory db");
  let mut required = Vec::new();
  let err = apply_migration(
    &mut conn,
    "001_initial",
    &["001_initial"],
    &mut required,
    &NullLogger,
    |db| {
      db.execute_batch(BASELINE_SQL)?;
      seed_default_settings(db)?;
      Err(crate::core::error::CoreError::Migration(
        "simulated mid-baseline failure".to_string(),
      ))
    },
  )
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
    assert_eq!(applied, vec!["001_initial", "002_page_preview"]);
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
    assert_eq!(applied, vec!["001_initial", "002_page_preview"]);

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

fn test_mig_002_add_notes(db: &mut Connection) -> Result<()> {
  db.execute_batch(
    "ALTER TABLE pages ADD COLUMN test_note TEXT NOT NULL DEFAULT '';\n\
     CREATE INDEX idx_pages_test_note ON pages(test_note);",
  )?;
  db.execute("UPDATE pages SET test_note = 'migrated:' || title", [])?;
  Ok(())
}

fn test_mig_003_add_table(db: &mut Connection) -> Result<()> {
  db.execute_batch("CREATE TABLE test_audit (id INTEGER PRIMARY KEY, label TEXT NOT NULL);")?;
  Ok(())
}

fn test_mig_003_failing(db: &mut Connection) -> Result<()> {
  db.execute_batch(
    "CREATE TABLE test_partial (id INTEGER PRIMARY KEY);\n\
     UPDATE pages SET title = 'CORRUPTED_BY_FAILED_MIGRATION';",
  )?;
  Err(CoreError::Migration(
    "simulated 003 failure after DDL and DML".to_string(),
  ))
}

const TEST_REGISTRY_3: &[MigrationDef] = &[
  MigrationDef {
    name: "001_initial",
    up: apply_001_initial,
  },
  MigrationDef {
    name: "002_test_notes",
    up: test_mig_002_add_notes,
  },
  MigrationDef {
    name: "003_test_audit",
    up: test_mig_003_add_table,
  },
];

const TEST_REGISTRY_FAILING_3: &[MigrationDef] = &[
  MigrationDef {
    name: "001_initial",
    up: apply_001_initial,
  },
  MigrationDef {
    name: "002_test_notes",
    up: test_mig_002_add_notes,
  },
  MigrationDef {
    name: "003_test_failing",
    up: test_mig_003_failing,
  },
];

#[test]
fn multi_step_forward_upgrade_preserves_data_and_matches_reference_schemas() {
  use super::super::check_against_reference_with;

  let mut conn = Connection::open_in_memory().expect("in-memory db");
  // Start at historical prefix 1 (`001_initial`).
  let applied_1 =
    run_migrations_up_to(&mut conn, TEST_REGISTRY_3, 1, &NullLogger).expect("historical prefix 1");
  assert_eq!(applied_1, vec!["001_initial"]);
  assert_eq!(
    check_against_reference_with(&conn, TEST_REGISTRY_3, 1).expect("check prefix 1"),
    None
  );

  // Insert user data at historical version 1.
  conn
    .execute(
      "INSERT INTO pages (id, title, content) VALUES ('p1', 'Alpha', 'body')",
      [],
    )
    .expect("seed page");

  // Upgrade forward through 002 and 003.
  let applied_all =
    run_migrations_with(&mut conn, TEST_REGISTRY_3, &NullLogger).expect("forward upgrade");
  assert_eq!(
    applied_all,
    vec!["001_initial", "002_test_notes", "003_test_audit"]
  );
  assert_eq!(
    check_against_reference_with(&conn, TEST_REGISTRY_3, 3).expect("check latest"),
    None
  );

  // User data preserved and backfilled by 002.
  let note: String = conn
    .query_row("SELECT test_note FROM pages WHERE id = 'p1'", [], |r| {
      r.get(0)
    })
    .expect("read backfilled note");
  assert_eq!(note, "migrated:Alpha");
}

#[test]
fn failed_forward_migration_rolls_back_ddl_dml_and_history_atomically() {
  use super::super::check_against_reference_with;

  let mut conn = Connection::open_in_memory().expect("in-memory db");
  run_migrations_up_to(&mut conn, TEST_REGISTRY_FAILING_3, 2, &NullLogger).expect("seed prefix 2");
  conn
    .execute(
      "INSERT INTO pages (id, title, content) VALUES ('p1', 'Original Title', 'body')",
      [],
    )
    .expect("seed page");

  let err = run_migrations_with(&mut conn, TEST_REGISTRY_FAILING_3, &NullLogger)
    .expect_err("failing migration 003 must return Err");
  assert!(err.to_string().contains("simulated 003 failure"));

  // History remains at prefix 2 (`003_test_failing` never recorded).
  let mut stmt = conn
    .prepare("SELECT name FROM _migrations ORDER BY id")
    .expect("prepare");
  let history: Vec<String> = stmt
    .query_map([], |r| r.get(0))
    .expect("query")
    .collect::<rusqlite::Result<_>>()
    .expect("collect");
  assert_eq!(history, vec!["001_initial", "002_test_notes"]);

  // Schema still matches historical prefix 2 (no partial `test_partial` table).
  assert_eq!(
    check_against_reference_with(&conn, TEST_REGISTRY_FAILING_3, 2)
      .expect("check prefix 2 after rollback"),
    None
  );

  // User data was NOT modified by the rolled-back migration.
  let title: String = conn
    .query_row("SELECT title FROM pages WHERE id = 'p1'", [], |r| r.get(0))
    .expect("read title");
  assert_eq!(title, "Original Title");
}

#[test]
fn registry_validation_rejects_empty_and_duplicate_migration_definitions() {
  let mut conn = Connection::open_in_memory().expect("in-memory db");
  assert!(run_migrations_with(&mut conn, &[], &NullLogger).is_err());

  let duplicate: &[MigrationDef] = &[
    MigrationDef {
      name: "001_initial",
      up: apply_001_initial,
    },
    MigrationDef {
      name: "001_initial",
      up: apply_001_initial,
    },
  ];
  assert!(run_migrations_with(&mut conn, duplicate, &NullLogger).is_err());
}
