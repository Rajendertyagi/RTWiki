use super::super::connection::open_control_connection;
use super::super::*;
use super::helpers::*;
use crate::core::db::pragmas::read_pragma;
use crate::features::backup::restore_service::types::is_valid_pre_restore_filename;
use rusqlite::Connection;

const CREATE_V3_TABLE: &str = "\
  CREATE TABLE restore_operations (\n\
    operation_id TEXT PRIMARY KEY,\n\
    stage TEXT NOT NULL,\n\
    original_generation TEXT NOT NULL,\n\
    restored_generation TEXT NOT NULL,\n\
    candidate_filename TEXT,\n\
    preserved_filename TEXT,\n\
    preserved_sha256 TEXT,\n\
    preserved_size INTEGER,\n\
    quarantine_filename TEXT,\n\
    manifest TEXT,\n\
    detail TEXT,\n\
    created_at TEXT NOT NULL,\n\
    updated_at TEXT NOT NULL,\n\
    phase TEXT NOT NULL,\n\
    recovery_manifest TEXT,\n\
    planned_preserved_filename TEXT\n\
  )";

#[test]
fn unsupported_v2_ledger_is_refused_without_mutation_or_initialization() {
  let dir = TempDir::new("v2-unsupported");
  {
    let conn = Connection::open(control_ledger_path(dir.path())).expect("create v2");
    conn
      .query_row("PRAGMA journal_mode = WAL", [], |row| {
        row.get::<_, String>(0)
      })
      .expect("wal");
    conn
      .execute_batch(
        "CREATE TABLE restore_operations (operation_id TEXT PRIMARY KEY, stage TEXT NOT NULL); \
         PRAGMA user_version = 2;",
      )
      .expect("v2 table");
  }

  assert!(matches!(
    inspect_control_ledger(dir.path()),
    ControlLedgerRead::Uninitialized(_)
  ));
  assert!(matches!(
    inspect_control_ledger_offline(dir.path()),
    ControlLedgerRead::Uninitialized(_)
  ));
  let err =
    ControlLedger::open_existing(dir.path()).expect_err("unsupported v2 ledger must refuse open");
  assert!(
    err.contains("schema version 2"),
    "expected version 2 refusal detail, got: {err}"
  );

  // Confirm user_version was never mutated or overwritten.
  let conn = open_control_connection(&control_ledger_path(dir.path()), false).expect("ro");
  assert_eq!(read_pragma(&conn, "user_version"), Some(2));
}

#[test]
fn planned_preservation_filename_validation_and_mismatch_rejection() {
  assert!(is_valid_pre_restore_filename(
    "rtwiki.pre-restore-2026-12-22T00-00-00-000Zrtwiki.sqlite"
  ));
  assert!(is_valid_pre_restore_filename(
    "rtwiki.pre-restore-2026-12-22T00-00-00-000Z-deadbeefrtwiki.sqlite"
  ));
  assert!(!is_valid_pre_restore_filename(
    "rtwiki.pre-restore-fixture.sqlite"
  ));
  assert!(!is_valid_pre_restore_filename(
    "rtwiki.pre-restore-2026-13-45T00-00-00-000Zrtwiki.sqlite"
  ));
  assert!(!is_valid_pre_restore_filename(
    "rtwiki.pre-restore-2026-12-22T00-00-00-000Z-DEADBEEFrtwiki.sqlite"
  ));
  assert!(!is_valid_pre_restore_filename(
    "../rtwiki.pre-restore-2026-12-22T00-00-00-000Zrtwiki.sqlite"
  ));

  let dir = TempDir::new("planned-validation");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");

  // Missing planned_preserved_filename is rejected for Accepted rows.
  let mut missing_plan = record("op-no-plan", LedgerStage::Accepted);
  missing_plan.planned_preserved_filename = None;
  assert!(ledger.record_accepted(&missing_plan).is_err());

  // Invalid planned_preserved_filename is rejected.
  let mut bad_plan = record("op-bad-plan", LedgerStage::Accepted);
  bad_plan.planned_preserved_filename = Some("rtwiki.pre-restore-bad.sqlite".to_string());
  assert!(ledger.record_accepted(&bad_plan).is_err());

  // Valid accepted row rejects invalid naming convention and accepts matching preservation.
  let valid = record("op-valid", LedgerStage::Accepted);
  ledger.record_accepted(&valid).expect("accepted");
  assert!(ledger
    .record_preservation(
      "op-valid",
      "rtwiki.pre-restore-bad.sqlite",
      &"b".repeat(64),
      12,
      "t1",
    )
    .is_err());
  ledger
    .record_preservation("op-valid", FIXTURE_PRESERVED, &"a".repeat(64), 12, "t2")
    .expect("matching preservation succeeds");

  // Mismatched valid preservation filename is rejected in SQL (on a fresh ledger
  // because a failed SQL write latches write failures per ledger path).
  let mismatch_dir = TempDir::new("planned-mismatch");
  let mismatch_ledger = ControlLedger::init_new(mismatch_dir.path()).expect("init");
  mismatch_ledger
    .record_accepted(&record("op-mismatch", LedgerStage::Accepted))
    .expect("accepted");
  let mismatched = "rtwiki.pre-restore-2026-12-22T00-00-01-000Zrtwiki.sqlite";
  assert!(
    mismatch_ledger
      .record_preservation("op-mismatch", mismatched, &"b".repeat(64), 12, "t1")
      .is_err(),
    "record_preservation must reject a filename that differs from planned_preserved_filename"
  );
}

#[test]
fn schema_metadata_rejects_wrong_type_nullability_or_primary_key() {
  use crate::core::config::RESTORE_CONTROL_SCHEMA_VERSION;
  let cases = [
    (
      "wrong-type",
      CREATE_V3_TABLE.replace("preserved_size INTEGER", "preserved_size TEXT"),
      "type",
    ),
    (
      "wrong-notnull",
      CREATE_V3_TABLE.replace("stage TEXT NOT NULL", "stage TEXT"),
      "notnull=",
    ),
    (
      "missing-pk",
      CREATE_V3_TABLE.replace("operation_id TEXT PRIMARY KEY", "operation_id TEXT"),
      "pk=",
    ),
  ];

  for (label, ddl, expected_fragment) in cases {
    let dir = TempDir::new(&format!("v3-meta-{label}"));
    {
      let conn = Connection::open(control_ledger_path(dir.path())).expect("create");
      conn
        .query_row("PRAGMA journal_mode = WAL", [], |row| {
          row.get::<_, String>(0)
        })
        .expect("wal");
      conn.execute_batch(&ddl).expect("malformed table");
      conn
        .pragma_update(None, "user_version", RESTORE_CONTROL_SCHEMA_VERSION)
        .expect("user_version");
    }

    match inspect_control_ledger(dir.path()) {
      ControlLedgerRead::Unusable(detail) => {
        assert!(
          detail.contains(expected_fragment),
          "{label}: expected '{expected_fragment}' in '{detail}'"
        );
      }
      other => panic!("{label}: expected Unusable, got {other:?}"),
    }
    let err =
      ControlLedger::open_existing(dir.path()).expect_err("malformed schema must refuse open");
    assert!(
      err.contains(expected_fragment),
      "{label}: expected '{expected_fragment}' in '{err}'"
    );
  }
}

#[test]
fn duplicate_operation_ids_in_history_are_rejected() {
  use super::super::validation::validate_history;

  let mut first = record("dup-op", LedgerStage::Failed);
  first.planned_preserved_filename = None;
  let mut second = record("dup-op", LedgerStage::Failed);
  second.planned_preserved_filename = None;

  let err = validate_history(&super::super::types::ControlLedgerSnapshot {
    operations: vec![first, second],
  })
  .expect_err("duplicate operation_id must be rejected by validate_history");
  assert!(
    err.contains("duplicate operation id 'dup-op'"),
    "unexpected error: {err}"
  );
}
