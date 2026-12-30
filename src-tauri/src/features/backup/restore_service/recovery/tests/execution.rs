use super::super::*;
use super::helpers::{
  console, live_title, make_database, make_preserved, unresolved_record, TempDir, OPERATION_ID,
};
use crate::features::backup::restore_service::generation::GenerationState;
use crate::features::backup::restore_service::ledger::ControlLedger;
use crate::features::backup::restore_service::native::live_generation;
use crate::features::backup::restore_service::types::with_suffix;

/// H2: an unexpected extra file inside an already-complete quarantine
/// directory is refused even on resume.
#[tokio::test]
async fn h2_recovery_rejects_unexpected_extra_file_in_completed_quarantine() {
  let dir = TempDir::new("h2-extra");
  let preserved = dir
    .path()
    .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
  make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

  let worker = make_database(dir.path(), "Current").await;
  assert!(
    worker
      .close(std::time::Duration::from_secs(10))
      .await
      .closed
  );
  let live = dir.path().join(DATABASE_FILENAME);
  let (size, sha256) =
    super::super::super::file_ops::file_size_and_sha256(&live).expect("identity");

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  ledger
    .record_accepted(&unresolved_record(
      &preserved,
      "generation-recorded",
      "generation-restored",
    ))
    .expect("record");
  let quarantine_name = "rtwiki.restore-quarantine-extra";
  ledger
    .record_quarantine(
      OPERATION_ID,
      quarantine_name,
      &[ManifestEntry {
        name: DATABASE_FILENAME.to_string(),
        size,
        sha256,
      }],
      "t",
    )
    .expect("plan");

  let quarantine = dir.path().join(quarantine_name);
  std::fs::create_dir_all(&quarantine).expect("quarantine");
  std::fs::rename(&live, quarantine.join(DATABASE_FILENAME)).expect("moved");
  std::fs::write(quarantine.join("unexpected-extra.bin"), b"rogue").expect("extra file");

  let err = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
    .expect_err("unexpected file in completed quarantine must fail closed");
  assert!(
    err.contains("unexpected file"),
    "expected unexpected-file refusal, got: {err}"
  );
}

/// H2: a half-recorded quarantine state (`quarantine_filename` set with
/// `manifest` NULL) fails closed instead of overwriting the prior record.
#[tokio::test]
async fn h2_recovery_rejects_half_recorded_quarantine_plan() {
  let dir = TempDir::new("h2-half");
  let preserved = dir
    .path()
    .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
  make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  let rec = unresolved_record(&preserved, "generation-recorded", "generation-restored");
  ledger.record_accepted(&rec).expect("record");
  // A half-recorded quarantine state (`quarantine_filename` set with
  // `manifest` NULL) is refused at read. `record_accepted` refuses such a
  // record, so the illegal row is injected directly.
  {
    let conn = super::super::super::ledger::open_control_connection(
      &super::super::super::ledger::control_ledger_path(dir.path()),
      true,
    )
    .expect("connection");
    conn
      .execute(
        "UPDATE restore_operations SET quarantine_filename = ?1 WHERE operation_id = ?2",
        rusqlite::params!["rtwiki.restore-quarantine-partial", rec.operation_id],
      )
      .expect("half-recorded plan");
  }

  let err = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
    .expect_err("half-recorded quarantine must fail closed");
  assert!(
    err.contains("quarantine"),
    "expected a quarantine refusal, got: {err}"
  );
}

/// H2: if Step 5 crashed leaving corrupt bytes and a stale `-wal` at the
/// live path after quarantine completed, retry clears them idempotently and
/// restores the verified preserved snapshot.
#[tokio::test]
async fn h2_recovery_resumes_idempotently_over_corrupt_step5_leftover() {
  let dir = TempDir::new("h2-step5");
  let preserved = dir
    .path()
    .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
  make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

  let worker = make_database(dir.path(), "Current").await;
  assert!(
    worker
      .close(std::time::Duration::from_secs(10))
      .await
      .closed
  );
  let live = dir.path().join(DATABASE_FILENAME);
  let (size, sha256) =
    super::super::super::file_ops::file_size_and_sha256(&live).expect("identity");

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  ledger
    .record_accepted(&unresolved_record(
      &preserved,
      "generation-recorded",
      "generation-restored",
    ))
    .expect("record");
  let quarantine_name = "rtwiki.restore-quarantine-step5";
  ledger
    .record_quarantine(
      OPERATION_ID,
      quarantine_name,
      &[ManifestEntry {
        name: DATABASE_FILENAME.to_string(),
        size,
        sha256,
      }],
      "t",
    )
    .expect("plan");

  let quarantine = dir.path().join(quarantine_name);
  std::fs::create_dir_all(&quarantine).expect("quarantine");
  std::fs::rename(&live, quarantine.join(DATABASE_FILENAME)).expect("moved");
  // Simulate a crashed Step 5 leaving corrupt garbage + stale WAL sidecar.
  std::fs::write(&live, b"truncated corrupt partial").expect("corrupt live");
  std::fs::write(with_suffix(&live, "-wal"), b"stale wal").expect("stale wal");

  let recovered = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
    .expect("Step 5 retry clears corrupt leftover");
  assert_eq!(recovered, preserved);
  assert_eq!(live_title(dir.path()).await, "Recorded");
  assert_eq!(
    ledger
      .find(OPERATION_ID)
      .expect("read")
      .expect("present")
      .stage,
    LedgerStage::Failed
  );
}

/// A rollback journal present when the quarantine is planned is part of the
/// same associated file set as its database: it moves into the quarantine
/// with it, never into a separate directory. SQLite needs the pair together
/// for automatic crash recovery, so the preserved database would be
/// incomplete with its hot journal left behind.
#[tokio::test]
async fn a_hot_journal_at_quarantine_time_moves_with_its_database() {
  let dir = TempDir::new("journal-together");
  let preserved = dir
    .path()
    .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
  make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

  let worker = make_database(dir.path(), "Current").await;
  assert!(
    worker
      .close(std::time::Duration::from_secs(10))
      .await
      .closed
  );
  let live = dir.path().join(DATABASE_FILENAME);
  // A hot rollback journal beside the database: SQLite must recover the pair
  // together, so it may never be separated from its database.
  let journal = with_suffix(&live, "-journal");
  let journal_bytes = b"hot rollback journal".to_vec();
  std::fs::write(&journal, &journal_bytes).expect("hot journal");

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  ledger
    .record_accepted(&unresolved_record(
      &preserved,
      "generation-recorded",
      "generation-restored",
    ))
    .expect("record");
  let manifest = current_live_manifest(dir.path()).expect("live manifest");
  assert!(
    manifest
      .iter()
      .any(|entry| entry.name == format!("{DATABASE_FILENAME}-journal")),
    "the quarantine plan includes the journal"
  );
  let quarantine_name = "rtwiki.restore-quarantine-journal-together";
  ledger
    .record_quarantine(OPERATION_ID, quarantine_name, &manifest, "t")
    .expect("plan");

  let recovered =
    recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref()).expect("recovery runs");
  assert_eq!(recovered, preserved);

  let quarantine = dir.path().join(quarantine_name);
  assert_eq!(
    std::fs::read(quarantine.join(format!("{DATABASE_FILENAME}-journal")))
      .expect("the journal is quarantined with its database"),
    journal_bytes
  );
  assert!(quarantine.join(DATABASE_FILENAME).is_file());
  assert!(!journal.exists(), "the journal left the live path");
  // It was part of the first quarantine plan, not the later live-path pass.
  assert!(
    !quarantine
      .join(LIVE_PATH_QUARANTINE_SUBDIR)
      .join(format!("{DATABASE_FILENAME}-journal"))
      .exists(),
    "the journal moved with its database, not separately"
  );
  assert_eq!(
    live_generation(&live),
    GenerationState::Value("generation-recorded".to_string())
  );
}

#[tokio::test]
async fn recovery_refuses_unrecorded_sidecar_beside_preserved_snapshot() {
  for suffix in ["-wal", "-shm", "-journal"] {
    let dir = TempDir::new(&format!(
      "preserved-sidecar{}",
      suffix.trim_start_matches('-')
    ));
    let preserved = dir.path().join("rtwiki.pre-restore-recorded.sqlite");
    make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    ledger
      .record_accepted(&unresolved_record(
        &preserved,
        "generation-recorded",
        "generation-restored",
      ))
      .expect("record");

    let sidecar = with_suffix(&preserved, suffix);
    let sentinel = b"unrecorded sidecar bytes";
    std::fs::write(&sidecar, sentinel).expect("write sidecar");
    let preserved_before = std::fs::read(&preserved).expect("read preserved before");

    let err = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
      .expect_err("unrecorded sidecar beside preserved snapshot must be refused");
    assert!(
      err.contains(suffix),
      "expected suffix {suffix} in refusal error, got: {err}"
    );
    assert_eq!(
      std::fs::read(&preserved).expect("read preserved after"),
      preserved_before,
      "preserved snapshot must stay untouched"
    );
    assert_eq!(
      std::fs::read(&sidecar).expect("read sidecar after"),
      sentinel,
      "unrecorded sidecar must stay untouched"
    );
  }
}

#[tokio::test]
async fn recovery_manifest_refuses_non_file_entry_at_live_path() {
  let dir = TempDir::new("non-file-live");
  let live = dir.path().join(DATABASE_FILENAME);
  std::fs::create_dir(&live).expect("create directory at live path");

  let err = current_live_manifest(dir.path())
    .expect_err("directory at live database path must be refused, not treated as absent");
  assert!(
    err.contains("not a regular file"),
    "expected non-regular-file refusal, got: {err}"
  );
}

/// Two unresolved operations with recovery evidence are ambiguous: the
/// selection refuses instead of ordering them, and the dialog therefore has
/// no operation to offer. An exact operation id (which only startup can
/// name) is still read by id rather than reselected.
#[tokio::test]
async fn several_operations_with_recovery_evidence_are_refused_as_ambiguous() {
  let dir = TempDir::new("ambiguous");
  let first = dir.path().join("rtwiki.pre-restore-first.sqlite");
  let second = dir.path().join("rtwiki.pre-restore-second.sqlite");
  make_preserved(dir.path(), "First", "generation-first", &first).await;
  make_preserved(dir.path(), "Second", "generation-second", &second).await;

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  let mut first_record = unresolved_record(&first, "generation-first", "generation-a");
  first_record.operation_id = OPERATION_ID.to_string();
  ledger.record_accepted(&first_record).expect("first record");
  ledger
    .record_quarantine(OPERATION_ID, "rtwiki.restore-quarantine-first", &[], "t")
    .expect("first quarantine");
  let mut second_record = unresolved_record(&second, "generation-second", "generation-b");
  second_record.operation_id = "22222222-2222-4222-8222-222222222222".to_string();
  ledger
    .record_accepted(&second_record)
    .expect("second record");
  ledger
    .record_quarantine(
      &second_record.operation_id,
      "rtwiki.restore-quarantine-second",
      &[],
      "t",
    )
    .expect("second quarantine");

  let error = recorded_recovery(dir.path()).expect_err("the selection is ambiguous");
  assert!(error.contains(OPERATION_ID), "{error}");
  assert!(error.contains(&second_record.operation_id), "{error}");

  // The exact id is authoritative: execution reads that operation, it never
  // re-runs the selection.
  let exact = recorded_recovery_for(dir.path(), OPERATION_ID).expect("exact id");
  assert_eq!(exact.operation_id, OPERATION_ID);
  assert_eq!(exact.preserved_filename, "rtwiki.pre-restore-first.sqlite");
}

#[tokio::test]
async fn interrupted_recovery_adopts_unrecorded_live_path_file_and_restores_ledger_source() {
  let dir = TempDir::new("adopt-unrecorded-live-path");
  let preserved = dir.path().join("rtwiki.pre-restore-authoritative.sqlite");
  make_preserved(dir.path(), "Authoritative", "generation-orig", &preserved).await;

  let quarantine_name = "rtwiki.restore-quarantine-adopt";
  let quarantine_dir = dir.path().join(quarantine_name);
  let live_path_dir = quarantine_dir.join("live-path");
  std::fs::create_dir_all(&live_path_dir).expect("live-path dir");

  // Simulate a crash after moving a live-path file into quarantine/live-path
  // but before `record_recovery` persisted it.
  let unrecorded_name = "rtwiki.sqlite.moved-before-crash";
  let unrecorded_path = live_path_dir.join(unrecorded_name);
  let unrecorded_bytes = b"preserved-bytes-moved-before-crash";
  std::fs::write(&unrecorded_path, unrecorded_bytes).expect("write unrecorded file");
  let (expected_size, expected_sha256) =
    crate::features::backup::restore_service::file_size_and_sha256(&unrecorded_path)
      .expect("hash unrecorded file");

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  let mut rec = unresolved_record(&preserved, "generation-orig", "generation-target");
  rec.operation_id = OPERATION_ID.to_string();
  ledger.record_accepted(&rec).expect("record accepted");
  ledger
    .record_quarantine(OPERATION_ID, quarantine_name, &[], "t")
    .expect("record quarantine");

  let log = crate::core::logging::create_console_logger();
  let restored_from =
    recover_recorded_database(dir.path(), OPERATION_ID, log.as_ref()).expect("recovery succeeds");
  assert_eq!(restored_from, preserved);

  // The unrecorded file was adopted into recovery_manifest with its exact
  // identity and left untouched on disk.
  let stored = ledger
    .find(OPERATION_ID)
    .expect("find")
    .expect("record exists");
  let manifest = stored
    .recovery_manifest
    .expect("recovery manifest recorded");
  assert!(
    manifest.iter().any(|entry| {
      entry.name == unrecorded_name
        && entry.size == expected_size
        && entry.sha256 == expected_sha256
    }),
    "unrecorded live-path file must be adopted into recovery_manifest: {manifest:?}"
  );
  assert_eq!(
    std::fs::read(&unrecorded_path).expect("read preserved"),
    unrecorded_bytes
  );
}

#[tokio::test]
async fn resumable_recovery_refuses_tampered_recorded_live_path_evidence_by_identity_mismatch() {
  let dir = TempDir::new("tampered-live-path-evidence");
  let preserved = dir.path().join("rtwiki.pre-restore-orig.sqlite");
  make_preserved(dir.path(), "Original", "generation-orig", &preserved).await;

  let quarantine_name = "rtwiki.restore-quarantine-tamper";
  let quarantine_dir = dir.path().join(quarantine_name);
  let live_path_dir = quarantine_dir.join("live-path");
  std::fs::create_dir_all(&live_path_dir).expect("live-path dir");

  let evidence_name = "rtwiki.sqlite";
  let evidence_path = live_path_dir.join(evidence_name);
  std::fs::write(&evidence_path, b"original-recorded-evidence").expect("write evidence");
  let (recorded_size, recorded_sha256) =
    crate::features::backup::restore_service::file_size_and_sha256(&evidence_path)
      .expect("hash evidence");

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  let mut rec = unresolved_record(&preserved, "generation-orig", "generation-target");
  rec.operation_id = OPERATION_ID.to_string();
  ledger.record_accepted(&rec).expect("record accepted");
  ledger
    .record_quarantine(OPERATION_ID, quarantine_name, &[], "t")
    .expect("record quarantine");
  ledger
    .record_recovery(
      OPERATION_ID,
      &[ManifestEntry {
        name: evidence_name.to_string(),
        size: recorded_size,
        sha256: recorded_sha256,
      }],
      "t1",
    )
    .expect("record recovery");

  // Tamper with the already-recorded evidence on disk (same byte size).
  std::fs::write(&evidence_path, b"TAMPERED-recorded-evidence").expect("tamper evidence");

  let log = crate::core::logging::create_console_logger();
  let err = recover_recorded_database(dir.path(), OPERATION_ID, log.as_ref())
    .expect_err("tampered recorded evidence must be refused");
  assert!(
    err.contains("different identity"),
    "expected identity mismatch refusal, got: {err}"
  );
}

fn recovery_test_mig_002(db: &mut rusqlite::Connection) -> crate::core::error::Result<()> {
  db.execute_batch("ALTER TABLE pages ADD COLUMN test_preview TEXT NOT NULL DEFAULT '';")?;
  Ok(())
}

fn recovery_two_migration_registry() -> Vec<crate::core::db::migrations::MigrationDef> {
  use crate::core::db::migrations::{MigrationDef, MIGRATIONS};
  vec![
    MIGRATIONS[0],
    MigrationDef {
      name: "002_test_preview",
      up: recovery_test_mig_002,
    },
  ]
}

fn write_historical_preserved(
  path: &std::path::Path,
  registry: &[crate::core::db::migrations::MigrationDef],
  title: &str,
  generation: &str,
) {
  let mut conn = rusqlite::Connection::open(path).expect("open historical preserved");
  crate::core::db::migrations::run_migrations_up_to(&mut conn, registry, 1, console().as_ref())
    .expect("run prefix 1");
  crate::features::settings::repo::write_generation_core(&conn, generation)
    .expect("write generation");
  conn
    .execute(
      "INSERT INTO pages (id, title, content) VALUES ('p-hist', ?1, 'body')",
      rusqlite::params![title],
    )
    .expect("seed page");
}

#[test]
fn recovery_restores_verified_historical_preserved_snapshot_and_rejects_bad_generation_or_schema() {
  let registry = recovery_two_migration_registry();

  // 1. Valid historical preserved snapshot succeeds and restores live DB without mutating schema prematurely.
  let dir = TempDir::new("hist-recovery-ok");
  let preserved = dir.path().join("rtwiki.pre-restore-hist.sqlite");
  write_historical_preserved(
    &preserved,
    &registry,
    "Historical Preserved",
    "gen-hist-orig",
  );

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  ledger
    .record_accepted(&unresolved_record(
      &preserved,
      "gen-hist-orig",
      "gen-hist-target",
    ))
    .expect("record");

  let recovered = recover_recorded_database_with_migrations(
    dir.path(),
    OPERATION_ID,
    &registry,
    console().as_ref(),
  )
  .expect("verified historical preserved snapshot must recover");
  assert_eq!(recovered, preserved);

  let live = dir.path().join(DATABASE_FILENAME);
  assert_eq!(
    live_generation(&live),
    GenerationState::Value("gen-hist-orig".to_string())
  );
  {
    let conn = rusqlite::Connection::open(&live).expect("open recovered live");
    let title: String = conn
      .query_row("SELECT title FROM pages WHERE id = 'p-hist'", [], |r| {
        r.get(0)
      })
      .expect("read page");
    assert_eq!(title, "Historical Preserved");
  }
  assert_eq!(
    ledger
      .find(OPERATION_ID)
      .expect("read")
      .expect("present")
      .stage,
    LedgerStage::Failed
  );

  // 2. Historical preserved snapshot with wrong generation fails closed.
  let dir_gen = TempDir::new("hist-recovery-wrong-gen");
  let preserved_gen = dir_gen.path().join("rtwiki.pre-restore-hist-gen.sqlite");
  write_historical_preserved(&preserved_gen, &registry, "Wrong Gen", "gen-different");
  let ledger_gen = ControlLedger::init_new(dir_gen.path()).expect("ledger");
  ledger_gen
    .record_accepted(&unresolved_record(
      &preserved_gen,
      "gen-hist-orig",
      "gen-hist-target",
    ))
    .expect("record");
  let err_gen = recover_recorded_database_with_migrations(
    dir_gen.path(),
    OPERATION_ID,
    &registry,
    console().as_ref(),
  )
  .expect_err("wrong generation on historical preserved snapshot must fail closed");
  assert!(err_gen.contains("generation"), "got: {err_gen}");
  assert!(!dir_gen.path().join(DATABASE_FILENAME).exists());

  // 3. Historical preserved snapshot with invalid schema fails closed.
  let dir_schema = TempDir::new("hist-recovery-bad-schema");
  let preserved_schema = dir_schema
    .path()
    .join("rtwiki.pre-restore-hist-schema.sqlite");
  write_historical_preserved(&preserved_schema, &registry, "Bad Schema", "gen-hist-orig");
  {
    let conn = rusqlite::Connection::open(&preserved_schema).expect("open");
    conn
      .execute_batch("DROP INDEX idx_pages_parent_position;")
      .expect("drop index");
  }
  let ledger_schema = ControlLedger::init_new(dir_schema.path()).expect("ledger");
  ledger_schema
    .record_accepted(&unresolved_record(
      &preserved_schema,
      "gen-hist-orig",
      "gen-hist-target",
    ))
    .expect("record");
  let err_schema = recover_recorded_database_with_migrations(
    dir_schema.path(),
    OPERATION_ID,
    &registry,
    console().as_ref(),
  )
  .expect_err("invalid schema on historical preserved snapshot must fail closed");
  assert!(
    err_schema.contains("SchemaMissingMigration"),
    "got: {err_schema}"
  );
  assert!(!dir_schema.path().join(DATABASE_FILENAME).exists());
}
