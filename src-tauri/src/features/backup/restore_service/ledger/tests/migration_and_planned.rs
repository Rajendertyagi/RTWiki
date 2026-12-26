use super::super::connection::{open_control_connection, V3_COLUMNS};
use super::super::*;
use super::helpers::*;
use crate::core::config::{RESTORE_CONTROL_SCHEMA_VERSION, RESTORE_CONTROL_SCHEMA_VERSION_V2};
use crate::core::db::pragmas::read_pragma;
use crate::features::backup::restore_service::types::is_valid_pre_restore_filename;
use rusqlite::Connection;

const CREATE_V2_TABLE: &str = "\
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
    recovery_manifest TEXT\n\
  )";

fn create_v2_ledger(dir: &std::path::Path) -> Connection {
  let conn = Connection::open(control_ledger_path(dir)).expect("create v2");
  conn
    .query_row("PRAGMA journal_mode = WAL", [], |row| {
      row.get::<_, String>(0)
    })
    .expect("wal");
  conn
    .execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON")
    .expect("pragmas");
  conn.execute_batch(CREATE_V2_TABLE).expect("v2 table");
  conn
    .pragma_update(None, "user_version", RESTORE_CONTROL_SCHEMA_VERSION_V2)
    .expect("v2 user_version");
  conn
}

#[test]
fn v2_ledger_inspect_is_read_only_and_open_upgrades_transactionally_preserving_history() {
  let dir = TempDir::new("v2-upgrade");
  {
    let conn = create_v2_ledger(dir.path());
    let sha = "a".repeat(64);
    conn
      .execute(
        "INSERT INTO restore_operations (operation_id, stage, original_generation, \
           restored_generation, candidate_filename, preserved_filename, preserved_sha256, \
           preserved_size, quarantine_filename, manifest, detail, created_at, updated_at, \
           phase, recovery_manifest) \
         VALUES ('hist-ok', 'succeeded', 'gen-0', 'gen-1', 'rtwiki-backup-daily', \
           'rtwiki.pre-restore-legacy.sqlite', ?1, 4096, NULL, NULL, NULL, \
           '2026-01-01T00:00:00.000Z', '2026-01-01T00:01:00.000Z', 'verifying', NULL)",
        rusqlite::params![sha],
      )
      .expect("insert v2 ok");
    conn
      .execute(
        "INSERT INTO restore_operations (operation_id, stage, original_generation, \
           restored_generation, candidate_filename, preserved_filename, preserved_sha256, \
           preserved_size, quarantine_filename, manifest, detail, created_at, updated_at, \
           phase, recovery_manifest) \
         VALUES ('hist-fail', 'failed', 'gen-1', 'gen-2', 'rtwiki-backup-daily', \
           NULL, NULL, NULL, NULL, NULL, 'pre-close refusal', \
           '2026-01-02T00:00:00.000Z', '2026-01-02T00:01:00.000Z', 'staged', NULL)",
        [],
      )
      .expect("insert v2 fail");
  }

  // Read-only inspection succeeds on v2 and never mutates user_version.
  let read = inspect_control_ledger(dir.path());
  match read {
    ControlLedgerRead::Ready(snapshot) => {
      assert_eq!(snapshot.operations.len(), 2);
      assert_eq!(snapshot.operations[0].operation_id, "hist-fail");
      assert_eq!(snapshot.operations[1].operation_id, "hist-ok");
      assert_eq!(snapshot.operations[1].planned_preserved_filename, None);
    }
    other => panic!("expected read-only v2 ledger to be Ready, got {other:?}"),
  }
  {
    let conn = open_control_connection(&control_ledger_path(dir.path()), false).expect("ro");
    assert_eq!(
      read_pragma(&conn, "user_version"),
      Some(RESTORE_CONTROL_SCHEMA_VERSION_V2),
      "inspect_control_ledger must never mutate v2 ledger"
    );
  }

  // Writable open upgrades v2 -> v3 transactionally while preserving all history.
  let ledger = ControlLedger::open_existing(dir.path()).expect("v2 -> v3 upgrade");
  {
    let conn = open_control_connection(&control_ledger_path(dir.path()), false).expect("ro");
    assert_eq!(
      read_pragma(&conn, "user_version"),
      Some(RESTORE_CONTROL_SCHEMA_VERSION)
    );
    let mut stmt = conn
      .prepare("PRAGMA table_info(restore_operations)")
      .expect("table_info");
    let cols: Vec<String> = stmt
      .query_map([], |row| row.get::<_, String>(1))
      .expect("cols")
      .map(|r| r.expect("col"))
      .collect();
    assert_eq!(cols.len(), V3_COLUMNS.len());
    assert!(cols.iter().any(|c| c == "planned_preserved_filename"));
  }

  let hist_ok = ledger.find("hist-ok").expect("read").expect("present");
  assert_eq!(
    hist_ok.preserved_filename.as_deref(),
    Some("rtwiki.pre-restore-legacy.sqlite")
  );
  assert_eq!(hist_ok.planned_preserved_filename, None);

  // New v3 accepted operation persists planned_preserved_filename alongside history.
  let new_op = record("op-v3", LedgerStage::Accepted);
  ledger.record_accepted(&new_op).expect("accept v3");
  let loaded = ledger.find("op-v3").expect("read").expect("present");
  assert_eq!(
    loaded.planned_preserved_filename.as_deref(),
    Some(FIXTURE_PRESERVED)
  );
  assert_eq!(loaded.preserved_filename, None);
}

#[test]
fn corrupt_or_malformed_v2_schema_refuses_migration_and_rolls_back() {
  // Case A: v2 schema missing a required column.
  let dir_schema = TempDir::new("v2-bad-schema");
  {
    let conn = Connection::open(control_ledger_path(dir_schema.path())).expect("create");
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
      .expect("bad v2 table");
  }
  assert!(matches!(
    inspect_control_ledger(dir_schema.path()),
    ControlLedgerRead::Unusable(_)
  ));
  assert!(ControlLedger::open_existing(dir_schema.path()).is_err());
  {
    let conn = open_control_connection(&control_ledger_path(dir_schema.path()), false).expect("ro");
    assert_eq!(
      read_pragma(&conn, "user_version"),
      Some(RESTORE_CONTROL_SCHEMA_VERSION_V2)
    );
  }

  // Case B: v2 schema valid, but historical row violates contract (Succeeded without preserved identity).
  let dir_row = TempDir::new("v2-bad-row");
  {
    let conn = create_v2_ledger(dir_row.path());
    conn
      .execute(
        "INSERT INTO restore_operations (operation_id, stage, original_generation, \
           restored_generation, candidate_filename, preserved_filename, preserved_sha256, \
           preserved_size, quarantine_filename, manifest, detail, created_at, updated_at, \
           phase, recovery_manifest) \
         VALUES ('bad-ok', 'succeeded', 'gen-0', 'gen-1', 'rtwiki-backup-daily', \
           NULL, NULL, NULL, NULL, NULL, NULL, \
           '2026-01-01T00:00:00.000Z', '2026-01-01T00:01:00.000Z', 'verifying', NULL)",
        [],
      )
      .expect("insert corrupt v2 row");
  }
  assert!(matches!(
    inspect_control_ledger(dir_row.path()),
    ControlLedgerRead::Unusable(_)
  ));
  assert!(ControlLedger::open_existing(dir_row.path()).is_err());
  {
    let conn = open_control_connection(&control_ledger_path(dir_row.path()), false).expect("ro");
    assert_eq!(
      read_pragma(&conn, "user_version"),
      Some(RESTORE_CONTROL_SCHEMA_VERSION_V2),
      "failed migration must roll back user_version"
    );
  }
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
  let cases = [
    (
      "wrong-type",
      CREATE_V2_TABLE.replace("preserved_size INTEGER", "preserved_size TEXT"),
      "type",
    ),
    (
      "wrong-notnull",
      CREATE_V2_TABLE.replace("stage TEXT NOT NULL", "stage TEXT"),
      "notnull=",
    ),
    (
      "missing-pk",
      CREATE_V2_TABLE.replace("operation_id TEXT PRIMARY KEY", "operation_id TEXT"),
      "pk=",
    ),
  ];

  for (label, ddl, expected_fragment) in cases {
    let dir = TempDir::new(&format!("v2-meta-{label}"));
    {
      let conn = Connection::open(control_ledger_path(dir.path())).expect("create");
      conn
        .query_row("PRAGMA journal_mode = WAL", [], |row| {
          row.get::<_, String>(0)
        })
        .expect("wal");
      conn.execute_batch(&ddl).expect("malformed table");
      conn
        .pragma_update(None, "user_version", RESTORE_CONTROL_SCHEMA_VERSION_V2)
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
