use super::super::*;
use super::helpers::{dir, operation, snapshot, TempDir};
use crate::features::backup::restore_service::ledger::ManifestEntry;
use crate::features::settings::repo::new_generation;

/// Row 1.
#[test]
fn row_1_fresh_install_proceeds() {
  let dir = dir();
  assert_eq!(
    decide_startup(
      dir.path(),
      &GenerationState::Absent,
      &ControlLedgerRead::Absent
    ),
    StartupDecision::Proceed {
      restore_disabled: None
    }
  );
}

/// Row 2.
#[test]
fn row_2_absent_database_with_corrupt_ledger_fails_closed() {
  let dir = dir();
  assert!(matches!(
    decide_startup(
      dir.path(),
      &GenerationState::Absent,
      &ControlLedgerRead::Unusable("corrupt".to_string())
    ),
    StartupDecision::FailClosed { .. }
  ));
}

/// Row 3.
#[test]
fn row_3_absent_database_with_active_operation_requires_recovery() {
  let dir = dir();
  let decision = decide_startup(
    dir.path(),
    &GenerationState::Absent,
    &snapshot(vec![operation(
      "op-1",
      LedgerStage::Restoring,
      "baseline",
      "r1",
    )]),
  );
  assert!(matches!(
    decision,
    StartupDecision::RecoveryRequired {
      operation_id: Some(ref id),
      ..
    } if id == "op-1"
  ));
}

/// Row 4.
#[test]
fn row_4_absent_database_with_settled_history_fails_closed() {
  let dir = dir();
  assert!(matches!(
    decide_startup(
      dir.path(),
      &GenerationState::Absent,
      &snapshot(vec![operation(
        "op-1",
        LedgerStage::Succeeded,
        "baseline",
        "r1"
      )])
    ),
    StartupDecision::FailClosed { .. }
  ));
  // An empty ledger is not history: a first start that created it and then
  // failed before the database opened still starts fresh.
  assert_eq!(
    decide_startup(dir.path(), &GenerationState::Absent, &snapshot(Vec::new())),
    StartupDecision::Proceed {
      restore_disabled: None
    }
  );
}

/// Row 5, both halves: no evidence is first initialization; any evidence is
/// lost history and refuses.
#[test]
fn row_5_first_initialization_only_without_restore_evidence() {
  let dir = dir();
  {
    let conn = rusqlite::Connection::open(dir.path().join(DATABASE_FILENAME)).expect("db");
    conn
      .execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
      .expect("settings");
  }
  assert_eq!(
    decide_startup(
      dir.path(),
      &GenerationState::Baseline,
      &ControlLedgerRead::Absent
    ),
    StartupDecision::Proceed {
      restore_disabled: None
    }
  );

  // A generation beyond the baseline is restore evidence.
  let generation = GenerationState::Value(new_generation());
  assert!(matches!(
    decide_startup(dir.path(), &generation, &ControlLedgerRead::Absent),
    StartupDecision::FailClosed { .. }
  ));
  // A preserved pre-restore file with a missing control ledger IS restore
  // evidence (C4): startup must fail closed instead of silently recreating an
  // empty history.
  std::fs::write(
    dir
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
    b"preserved",
  )
  .expect("preserved");
  assert!(matches!(
    decide_startup(
      dir.path(),
      &GenerationState::Baseline,
      &ControlLedgerRead::Absent
    ),
    StartupDecision::FailClosed { .. }
  ));
  // A refusing leftover (no live DB, preserved copy present) is still caught
  // by the file scan; an absent ledger with an absent DB follows row 1, so the
  // leftover/startup refusal remains the file-scan's job.
  let dir2 = TempDir::new("matrix-leftover");
  std::fs::write(
    dir2
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
    b"preserved",
  )
  .expect("preserved");
  assert!(
    super::super::super::leftovers::assess_restore_leftovers(dir2.path())
      .is_some_and(|leftover| leftover.refuses_startup())
  );
}

/// Row 6: the database may serve, restores may not.
#[test]
fn row_6_corrupt_ledger_serves_with_restore_disabled() {
  let dir = dir();
  match decide_startup(
    dir.path(),
    &GenerationState::Value("g".to_string()),
    &ControlLedgerRead::Unusable("corrupt".to_string()),
  ) {
    StartupDecision::Proceed {
      restore_disabled: Some(detail),
    } => assert!(detail.contains("disabled")),
    other => panic!("{other:?}"),
  }
}

/// Row 7.
#[test]
fn row_7_terminal_history_only_proceeds() {
  let dir = dir();
  assert_eq!(
    decide_startup(
      dir.path(),
      &GenerationState::Value("r1".to_string()),
      &snapshot(vec![operation(
        "op-1",
        LedgerStage::Succeeded,
        "baseline",
        "r1"
      )])
    ),
    StartupDecision::Proceed {
      restore_disabled: None
    }
  );
  // An empty but valid ledger is terminal history too.
  assert_eq!(
    decide_startup(
      dir.path(),
      &GenerationState::Baseline,
      &snapshot(Vec::new())
    ),
    StartupDecision::Proceed {
      restore_disabled: None
    }
  );
}

/// Row 8.
#[test]
fn row_8_restored_generation_records_success() {
  let dir = dir();
  assert_eq!(
    decide_startup(
      dir.path(),
      &GenerationState::Value("r1".to_string()),
      &snapshot(vec![operation("op-1", LedgerStage::Verifying, "o1", "r1")])
    ),
    StartupDecision::RecordSuccess {
      operation_id: "op-1".to_string()
    }
  );
}

/// Row 8, guarded: a stage that cannot have committed the copy never
/// explains a live database already carrying its restored generation.
#[test]
fn row_8_pre_copy_stage_with_restored_generation_requires_recovery() {
  let dir = dir();
  for stage in [
    LedgerStage::Accepted,
    LedgerStage::Staged,
    LedgerStage::Preserving,
  ] {
    assert!(
      matches!(
        decide_startup(
          dir.path(),
          &GenerationState::Value("r1".to_string()),
          &snapshot(vec![operation("op-1", stage, "o1", "r1")])
        ),
        StartupDecision::RecoveryRequired { .. }
      ),
      "stage {stage} must not be promoted to success"
    );
  }
}

/// Row 9.
#[test]
fn row_9_original_generation_records_unsuccessful() {
  let dir = dir();
  assert_eq!(
    decide_startup(
      dir.path(),
      &GenerationState::Value("o1".to_string()),
      &snapshot(vec![operation("op-1", LedgerStage::Restoring, "o1", "r1")])
    ),
    StartupDecision::RecordUnsuccessful {
      operation_id: "op-1".to_string()
    }
  );
}

/// Row 10.
#[test]
fn row_10_neither_generation_requires_recovery() {
  let dir = dir();
  assert!(matches!(
    decide_startup(
      dir.path(),
      &GenerationState::Value("other".to_string()),
      &snapshot(vec![operation("op-1", LedgerStage::Restoring, "o1", "r1")])
    ),
    StartupDecision::RecoveryRequired { .. }
  ));
}

/// Row 11.
#[test]
fn row_11_unreadable_database_with_operation_requires_recovery() {
  let dir = dir();
  assert!(matches!(
    decide_startup(
      dir.path(),
      &GenerationState::Unreadable("corrupt".to_string()),
      &snapshot(vec![operation(
        "op-1",
        LedgerStage::NeedsRecovery,
        "o1",
        "r1"
      )])
    ),
    StartupDecision::RecoveryRequired { .. }
  ));
}

/// Row 12: terminal success never overrides a contradicting database.
#[test]
fn row_12_terminal_success_contradicted_by_the_database_fails_closed() {
  let dir = dir();
  assert!(matches!(
    decide_startup(
      dir.path(),
      &GenerationState::Value("different".to_string()),
      &snapshot(vec![operation("op-1", LedgerStage::Succeeded, "o1", "r1")])
    ),
    StartupDecision::FailClosed { .. }
  ));
}

/// Row 13: matching an older restore's generation is an unsuccessful
/// restore of the newest operation, never a success.
#[test]
fn row_13_older_restored_generation_is_unsuccessful_for_the_newest() {
  let dir = dir();
  let decision = decide_startup(
    dir.path(),
    &GenerationState::Value("r1".to_string()),
    &snapshot(vec![
      operation("op-2", LedgerStage::Accepted, "r1", "r2"),
      operation("op-1", LedgerStage::Succeeded, "o1", "r1"),
    ]),
  );
  assert_eq!(
    decision,
    StartupDecision::RecordUnsuccessful {
      operation_id: "op-2".to_string()
    }
  );
}

/// Row 14: the newest operation decides; older history is kept until the
/// record is terminal.
#[test]
fn row_14_newest_restored_generation_is_success() {
  let dir = dir();
  assert_eq!(
    decide_startup(
      dir.path(),
      &GenerationState::Value("r2".to_string()),
      &snapshot(vec![
        operation("op-2", LedgerStage::Verifying, "r1", "r2"),
        operation("op-1", LedgerStage::Succeeded, "o1", "r1"),
      ])
    ),
    StartupDecision::RecordSuccess {
      operation_id: "op-2".to_string()
    }
  );
}

/// Row 15.
#[test]
fn row_15_partially_initialized_ledger_fails_closed() {
  let dir = dir();
  assert!(matches!(
    decide_startup(
      dir.path(),
      &GenerationState::Baseline,
      &ControlLedgerRead::Uninitialized(
        "the restore control ledger has schema version 0".to_string()
      )
    ),
    StartupDecision::FailClosed { .. }
  ));
}

/// End to end: the matrix reads the real files and applies the proven record.
#[test]
fn the_matrix_reads_and_applies_a_successful_restore() {
  let dir = dir();
  // A real migrated database carrying generation R.
  let database = dir.path().join(DATABASE_FILENAME);
  {
    let mut conn = rusqlite::Connection::open(&database).expect("db");
    crate::core::db::migrations::run_migrations(&mut conn, &SilentLogger).expect("migrations");
    crate::features::settings::repo::write_generation_core(&conn, "r1").expect("generation");
  }
  // A ledger with an unresolved operation expecting O -> R.
  let ledger = ControlLedger::open(dir.path()).expect("ledger");
  ledger
    .record_accepted(&operation("op-1", LedgerStage::Verifying, "o1", "r1"))
    .expect("accepted");

  let decision = reconcile_startup(dir.path());
  assert_eq!(
    decision,
    StartupDecision::RecordSuccess {
      operation_id: "op-1".to_string()
    }
  );
  apply_startup_decision(dir.path(), &decision).expect("apply");
  let recorded = ledger.find("op-1").expect("read").expect("present");
  assert_eq!(recorded.stage, LedgerStage::Succeeded);
  // The next start is terminal history.
  assert_eq!(
    reconcile_startup(dir.path()),
    StartupDecision::Proceed {
      restore_disabled: None
    }
  );
  // The manifest type stays part of the ledger contract.
  let _ = ManifestEntry {
    name: "rtwiki.sqlite".to_string(),
    size: 1,
    sha256: "x".to_string(),
  };
}

/// C1: a database matching the expected restored generation `R` that fails
/// `PRAGMA foreign_key_check` must never be promoted to `RecordSuccess`.
#[test]
fn c1_startup_refuses_matching_generation_when_foreign_key_check_fails() {
  let dir = dir();
  let database = dir.path().join(DATABASE_FILENAME);
  {
    let mut conn = rusqlite::Connection::open(&database).expect("db");
    crate::core::db::migrations::run_migrations(&mut conn, &SilentLogger).expect("migrations");
    crate::features::settings::repo::write_generation_core(&conn, "r-fk").expect("generation");
    // Disable FK enforcement to inject an orphaned parent reference that
    // passes `PRAGMA integrity_check` but fails `PRAGMA foreign_key_check`.
    conn
      .execute_batch(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version)
         VALUES ('orphan', 'Orphan', 'body', 'rich', 'missing-parent', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0);",
      )
      .expect("inject fk violation");
  }
  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  ledger
    .record_accepted(&operation("op-fk", LedgerStage::Verifying, "o-fk", "r-fk"))
    .expect("accepted");

  let decision = reconcile_startup(dir.path());
  assert!(
    matches!(
      decision,
      StartupDecision::RecoveryRequired {
        operation_id: Some(ref id),
        ref detail,
      } if id == "op-fk" && detail.contains("ForeignKeyViolation")
    ),
    "expected RecoveryRequired on FK violation, got {decision:?}"
  );
}

/// C1: an operation already marked `NeedsRecovery` is never promoted to
/// `RecordSuccess` even if the live database is valid with generation `R`.
#[test]
fn c1_startup_never_promotes_needs_recovery_even_with_matching_generation() {
  let dir = dir();
  let database = dir.path().join(DATABASE_FILENAME);
  {
    let mut conn = rusqlite::Connection::open(&database).expect("db");
    crate::core::db::migrations::run_migrations(&mut conn, &SilentLogger).expect("migrations");
    crate::features::settings::repo::write_generation_core(&conn, "r-nr").expect("generation");
  }
  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  ledger
    .record_accepted(&operation(
      "op-nr",
      LedgerStage::NeedsRecovery,
      "o-nr",
      "r-nr",
    ))
    .expect("accepted");

  let decision = reconcile_startup(dir.path());
  assert!(
    matches!(
      decision,
      StartupDecision::RecoveryRequired {
        operation_id: Some(ref id),
        ..
      } if id == "op-nr"
    ),
    "NeedsRecovery must never be promoted: {decision:?}"
  );
}

/// C4: a missing ledger with preserved, staged, or quarantine artifacts
/// always fails closed â€” both when `rtwiki.sqlite` exists and when it is absent.
#[test]
fn c4_missing_ledger_with_preserved_staged_or_quarantine_fails_closed() {
  for (label, artifact, is_dir) in [
    ("preserved", "rtwiki.pre-restore-2026-01-01.sqlite", false),
    (
      "staged",
      super::super::super::staging::RESTORE_STAGING_FILENAME,
      false,
    ),
    ("quarantine", "rtwiki.restore-quarantine-abc", true),
  ] {
    let d = TempDir::new(&format!("c4-{label}"));
    let path = d.path().join(artifact);
    if is_dir {
      std::fs::create_dir_all(&path).expect("quarantine dir");
    } else {
      std::fs::write(&path, b"artifact").expect("artifact file");
    }
    // Both with live DB present (Row 5) and absent (Row 1).
    assert!(
      matches!(
        decide_startup(
          d.path(),
          &GenerationState::Baseline,
          &ControlLedgerRead::Absent
        ),
        StartupDecision::FailClosed { .. }
      ),
      "{label} with live DB must fail closed"
    );
    assert!(
      matches!(
        decide_startup(
          d.path(),
          &GenerationState::Absent,
          &ControlLedgerRead::Absent
        ),
        StartupDecision::FailClosed { .. }
      ),
      "{label} without live DB must fail closed"
    );
  }
}

fn historical_test_mig_002(db: &mut rusqlite::Connection) -> crate::core::error::Result<()> {
  db.execute_batch("ALTER TABLE pages ADD COLUMN test_preview TEXT NOT NULL DEFAULT '';")?;
  Ok(())
}

fn two_migration_registry() -> Vec<crate::core::db::migrations::MigrationDef> {
  use crate::core::db::migrations::{MigrationDef, MIGRATIONS};
  vec![
    MIGRATIONS[0],
    MigrationDef {
      name: "002_test_preview",
      up: historical_test_mig_002,
    },
  ]
}

fn seed_historical_db(
  database: &Path,
  registry: &[crate::core::db::migrations::MigrationDef],
  generation: &str,
) {
  let mut conn = rusqlite::Connection::open(database).expect("open historical db");
  crate::core::db::migrations::run_migrations_up_to(&mut conn, registry, 1, &SilentLogger)
    .expect("run prefix 1");
  crate::features::settings::repo::write_generation_core(&conn, generation)
    .expect("write generation");
}

#[test]
fn historical_db_with_unresolved_successful_restore_reconciles_without_mutating_db() {
  let dir = dir();
  let registry = two_migration_registry();
  let database = dir.path().join(DATABASE_FILENAME);
  seed_historical_db(&database, &registry, "r-hist");
  let before =
    crate::features::backup::restore_service::file_size_and_sha256(&database).expect("hash before");

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  ledger
    .record_accepted(&operation(
      "op-hist-ok",
      LedgerStage::Verifying,
      "o-hist",
      "r-hist",
    ))
    .expect("record");

  let decision = reconcile_startup_with_migrations(dir.path(), &registry);
  assert_eq!(
    decision,
    StartupDecision::RecordSuccess {
      operation_id: "op-hist-ok".to_string()
    }
  );
  let after =
    crate::features::backup::restore_service::file_size_and_sha256(&database).expect("hash after");
  assert_eq!(
    before, after,
    "read-only startup reconciliation must not mutate historical DB"
  );

  // LatestOnly proof must still refuse the unmigrated historical database (restore activation / post-migration gate).
  let latest_proof = crate::features::backup::restore_service::prove_database_with_migrations(
    &database,
    &["r-hist"],
    &registry,
    SchemaValidationPolicy::LatestOnly,
    &SilentLogger,
  );
  assert!(
    latest_proof.is_err(),
    "LatestOnly proof must still reject unmigrated historical DB"
  );
}

#[test]
fn historical_db_with_unresolved_unsuccessful_restore_reconciles_as_unsuccessful() {
  let dir = dir();
  let registry = two_migration_registry();
  let database = dir.path().join(DATABASE_FILENAME);
  seed_historical_db(&database, &registry, "o-hist");
  let before =
    crate::features::backup::restore_service::file_size_and_sha256(&database).expect("hash before");

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  ledger
    .record_accepted(&operation(
      "op-hist-fail",
      LedgerStage::Restoring,
      "o-hist",
      "r-hist",
    ))
    .expect("record");

  let decision = reconcile_startup_with_migrations(dir.path(), &registry);
  assert_eq!(
    decision,
    StartupDecision::RecordUnsuccessful {
      operation_id: "op-hist-fail".to_string()
    }
  );
  let after =
    crate::features::backup::restore_service::file_size_and_sha256(&database).expect("hash after");
  assert_eq!(
    before, after,
    "read-only startup reconciliation must not mutate historical DB"
  );
}

#[test]
fn historical_db_with_wrong_generation_requires_recovery() {
  let dir = dir();
  let registry = two_migration_registry();
  let database = dir.path().join(DATABASE_FILENAME);
  seed_historical_db(&database, &registry, "unexpected-gen");

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  ledger
    .record_accepted(&operation(
      "op-hist-gen",
      LedgerStage::Verifying,
      "o-hist",
      "r-hist",
    ))
    .expect("record");

  let decision = reconcile_startup_with_migrations(dir.path(), &registry);
  assert!(
    matches!(
      decision,
      StartupDecision::RecoveryRequired {
        operation_id: Some(ref id),
        ..
      } if id == "op-hist-gen"
    ),
    "wrong generation on historical DB must require recovery, got {decision:?}"
  );
}

#[test]
fn historical_db_with_invalid_schema_or_fk_violation_requires_recovery() {
  let registry = two_migration_registry();

  // 1. Invalid historical schema (dropped index).
  let dir_schema = dir();
  let db_schema = dir_schema.path().join(DATABASE_FILENAME);
  seed_historical_db(&db_schema, &registry, "r-bad-schema");
  {
    let conn = rusqlite::Connection::open(&db_schema).expect("open");
    conn
      .execute_batch("DROP INDEX idx_pages_parent_position;")
      .expect("drop index");
  }
  let ledger_schema = ControlLedger::init_new(dir_schema.path()).expect("ledger");
  ledger_schema
    .record_accepted(&operation(
      "op-hist-schema",
      LedgerStage::Verifying,
      "o-bad-schema",
      "r-bad-schema",
    ))
    .expect("record");
  let decision_schema = reconcile_startup_with_migrations(dir_schema.path(), &registry);
  assert!(
    matches!(
      decision_schema,
      StartupDecision::RecoveryRequired {
        operation_id: Some(ref id),
        ref detail,
      } if id == "op-hist-schema" && detail.contains("SchemaMissingMigration")
    ),
    "invalid historical schema must require recovery, got {decision_schema:?}"
  );

  // 2. Historical DB with foreign-key violation.
  let dir_fk = dir();
  let db_fk = dir_fk.path().join(DATABASE_FILENAME);
  seed_historical_db(&db_fk, &registry, "r-bad-fk");
  {
    let conn = rusqlite::Connection::open(&db_fk).expect("open");
    conn
      .execute_batch(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version)
         VALUES ('orphan', 'Orphan', 'body', 'rich', 'missing-parent', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0);",
      )
      .expect("inject fk violation");
  }
  let ledger_fk = ControlLedger::init_new(dir_fk.path()).expect("ledger");
  ledger_fk
    .record_accepted(&operation(
      "op-hist-fk",
      LedgerStage::Verifying,
      "o-bad-fk",
      "r-bad-fk",
    ))
    .expect("record");
  let decision_fk = reconcile_startup_with_migrations(dir_fk.path(), &registry);
  assert!(
    matches!(
      decision_fk,
      StartupDecision::RecoveryRequired {
        operation_id: Some(ref id),
        ref detail,
      } if id == "op-hist-fk" && detail.contains("ForeignKeyViolation")
    ),
    "FK violation on historical DB must require recovery, got {decision_fk:?}"
  );
}
