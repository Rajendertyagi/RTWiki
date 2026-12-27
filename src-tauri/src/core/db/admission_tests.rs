use super::*;
use crate::core::db::migrations::run_migrations;
use crate::core::logging::NullLogger;

#[test]
fn classifies_empty_baseline_legacy_populated_and_schema_mismatch() {
  // 1. Empty in-memory DB
  let conn = Connection::open_in_memory().unwrap();
  assert_eq!(classify_connection(&conn), AdmissionClassification::Empty);
  assert!(admit_connection(&conn, AdmissionPolicy::CreateOrOpen).is_ok());
  assert!(admit_connection(&conn, AdmissionPolicy::ExistingBaselineOnly).is_err());

  // 2. Populated without _migrations
  conn
    .execute_batch("CREATE TABLE unrelated (id INTEGER PRIMARY KEY);")
    .unwrap();
  assert!(matches!(
    classify_connection(&conn),
    AdmissionClassification::PopulatedWithoutHistory { .. }
  ));
  assert!(admit_connection(&conn, AdmissionPolicy::CreateOrOpen).is_err());

  // 3. Legacy 17-migration history
  let legacy = Connection::open_in_memory().unwrap();
  legacy
    .execute_batch(
      "CREATE TABLE _migrations (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE);\n\
       INSERT INTO _migrations (name) VALUES ('001_create_pages'), ('002_add_page_type');",
    )
    .unwrap();
  assert_eq!(
    classify_connection(&legacy),
    AdmissionClassification::LegacyOrInvalidHistory {
      found: vec![
        "001_create_pages".to_string(),
        "002_add_page_type".to_string()
      ]
    }
  );
  assert!(admit_connection(&legacy, AdmissionPolicy::CreateOrOpen).is_err());

  // 4. Valid baseline
  let mut valid = Connection::open_in_memory().unwrap();
  run_migrations(&mut valid, &NullLogger).unwrap();
  assert_eq!(
    classify_connection(&valid),
    AdmissionClassification::BaselineValid
  );
  assert!(admit_connection(&valid, AdmissionPolicy::CreateOrOpen).is_ok());
  assert!(admit_connection(&valid, AdmissionPolicy::ExistingBaselineOnly).is_ok());

  // 5. Baseline history with altered/missing/extra schema -> SchemaMismatch
  valid
    .execute_batch("CREATE VIEW rogue_view AS SELECT 1")
    .unwrap();
  assert_eq!(
    classify_connection(&valid),
    AdmissionClassification::SchemaMismatch(SchemaMismatch::UnexpectedView(
      "rogue_view".to_string()
    ))
  );
  assert!(admit_connection(&valid, AdmissionPolicy::CreateOrOpen).is_err());
}

/// A07: `substr(name, 1, 7) != 'sqlite_'` must not treat `_` as a SQL `LIKE`
/// wildcard or match case-insensitively — user tables such as `sqliteX` must
/// classify as `PopulatedWithoutHistory`, never `Empty`.
#[test]
fn sqlite_prefix_filtering_does_not_exclude_sqlitex_user_objects() {
  let conn = Connection::open_in_memory().unwrap();
  conn
    .execute_batch("CREATE TABLE sqliteX (id INTEGER PRIMARY KEY);")
    .unwrap();
  assert_eq!(
    classify_connection(&conn),
    AdmissionClassification::PopulatedWithoutHistory {
      objects: vec!["sqliteX".to_string()],
    }
  );
  assert!(admit_connection(&conn, AdmissionPolicy::CreateOrOpen).is_err());
}

/// A08: reading `_migrations` must classify missing columns / wrong column
/// types as `LegacyOrInvalidHistory`, while preserving `IoOrLockError` on
/// SQLite locking failures (`SQLITE_BUSY`).
#[test]
fn migrations_errors_distinguish_malformed_schema_from_lock_contention() {
  // 1. Malformed `_migrations` table (missing `id` / `name` columns) -> LegacyOrInvalidHistory.
  let malformed = Connection::open_in_memory().unwrap();
  malformed
    .execute_batch("CREATE TABLE _migrations (wrong_col INTEGER);")
    .unwrap();
  assert_eq!(
    classify_connection(&malformed),
    AdmissionClassification::LegacyOrInvalidHistory { found: Vec::new() }
  );

  // 2. Non-TEXT value in `_migrations.name` -> LegacyOrInvalidHistory.
  let bad_type = Connection::open_in_memory().unwrap();
  bad_type
    .execute_batch(
      "CREATE TABLE _migrations (id INTEGER PRIMARY KEY, name BLOB);\n\
       INSERT INTO _migrations VALUES (1, X'deadbeef');",
    )
    .unwrap();
  assert_eq!(
    classify_connection(&bad_type),
    AdmissionClassification::LegacyOrInvalidHistory { found: Vec::new() }
  );

  // 3. Exclusive lock contention (`SQLITE_BUSY`) -> IoOrLockError, NOT LegacyOrInvalidHistory.
  let dir = std::env::temp_dir().join(format!("rtwiki-a08-lock-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&dir).unwrap();
  let db_path = dir.join("locked.sqlite");
  {
    let mut init = Connection::open(&db_path).unwrap();
    run_migrations(&mut init, &NullLogger).unwrap();
  }
  let reader = Connection::open(&db_path).unwrap();
  reader
    .busy_timeout(std::time::Duration::from_millis(0))
    .unwrap();
  let locker = Connection::open(&db_path).unwrap();
  locker.execute_batch("BEGIN EXCLUSIVE;").unwrap();

  let classification = classify_connection(&reader);
  assert!(
    matches!(classification, AdmissionClassification::IoOrLockError(_)),
    "expected IoOrLockError on SQLITE_BUSY, got {classification:?}"
  );

  locker.execute_batch("ROLLBACK;").unwrap();
  drop(locker);
  drop(reader);
  let _ = std::fs::remove_dir_all(&dir);
}
