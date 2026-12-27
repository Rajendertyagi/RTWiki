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
