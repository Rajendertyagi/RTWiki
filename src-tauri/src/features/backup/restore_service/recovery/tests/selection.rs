use super::super::*;
use super::helpers::{
  console, live_title, make_database, make_preserved, unresolved_record, TempDir, OPERATION_ID,
};
use crate::features::backup::restore_service::generation::GenerationState;
use crate::features::backup::restore_service::ledger::ControlLedger;
use crate::features::backup::restore_service::native::live_generation;
use crate::features::backup::restore_service::types::with_suffix;

/// E6: the exact recorded artifact is restored even when a lexicographically
/// newer preserved file exists.
#[tokio::test]
async fn e6_recovery_uses_the_recorded_artifact_not_a_newer_preserved_file() {
  let dir = TempDir::new("e6");
  let recorded = dir
    .path()
    .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
  let newer = dir
    .path()
    .join("rtwiki.pre-restore-2026-06-01T00-00-00-000Zrtwiki.sqlite");
  make_preserved(dir.path(), "Recorded", "generation-recorded", &recorded).await;
  make_preserved(dir.path(), "Newer", "generation-newer", &newer).await;
  assert!(newer > recorded, "the decoy is the newest by name");

  let ledger = ControlLedger::open(dir.path()).expect("ledger");
  ledger
    .record_accepted(&unresolved_record(
      &recorded,
      "generation-recorded",
      "generation-restored",
    ))
    .expect("record");

  let recovered =
    recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref()).expect("recovery runs");
  assert_eq!(recovered, recorded);
  assert_eq!(
    live_generation(&dir.path().join(DATABASE_FILENAME)),
    GenerationState::Value("generation-recorded".to_string())
  );
  assert_eq!(live_title(dir.path()).await, "Recorded");
  // The decoy is untouched and the operation is terminal.
  assert!(newer.exists());
  let operation = ledger.find(OPERATION_ID).expect("read").expect("present");
  assert_eq!(operation.stage, LedgerStage::Failed);
}

/// A quarantine interrupted after it moved the live database (and after a
/// replacement destination was created) resumes from its manifest instead of
/// failing its own comparison, then restores the recorded snapshot.
#[tokio::test]
async fn a_quarantine_resumes_after_the_destination_was_created() {
  let dir = TempDir::new("resume");
  let preserved = dir
    .path()
    .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
  make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

  // The current live database, a valid different one.
  let worker = make_database(dir.path(), "Current").await;
  let close = worker.close(std::time::Duration::from_secs(10)).await;
  assert!(close.closed, "{close:?}");
  let live = dir.path().join(DATABASE_FILENAME);
  let partial_source = dir.path().join("partial-source.sqlite");
  std::fs::copy(&live, &partial_source).expect("keep a partial source");

  let ledger = ControlLedger::open(dir.path()).expect("ledger");
  ledger
    .record_accepted(&unresolved_record(
      &preserved,
      "generation-recorded",
      "generation-restored",
    ))
    .expect("record");
  let (size, sha256) =
    super::super::super::file_ops::file_size_and_sha256(&live).expect("identity");
  let manifest = vec![ManifestEntry {
    name: DATABASE_FILENAME.to_string(),
    size,
    sha256,
  }];
  let quarantine_name = "rtwiki.restore-quarantine-resume";
  ledger
    .record_quarantine(OPERATION_ID, quarantine_name, &manifest, "t")
    .expect("plan");

  // The interrupted attempt: the live file is already quarantined and a
  // replacement destination exists at the live path.
  let quarantine = dir.path().join(quarantine_name);
  std::fs::create_dir_all(&quarantine).expect("quarantine");
  std::fs::rename(&live, quarantine.join(DATABASE_FILENAME)).expect("moved");
  std::fs::copy(&partial_source, &live).expect("partial destination");

  let recovered = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
    .expect("the manifest comparison resumes");
  assert_eq!(recovered, preserved);
  // The quarantined database is kept, and the destination is the recorded one.
  assert!(quarantine.join(DATABASE_FILENAME).is_file());
  assert_eq!(
    live_generation(&live),
    GenerationState::Value("generation-recorded".to_string())
  );
  assert_eq!(live_title(dir.path()).await, "Recorded");
  // R6: the interrupted attempt's destination was preserved with its exact
  // bytes instead of being deleted.
  assert_eq!(
    std::fs::read(
      quarantine
        .join(LIVE_PATH_QUARANTINE_SUBDIR)
        .join(DATABASE_FILENAME)
    )
    .expect("the partial destination is preserved"),
    std::fs::read(&partial_source).expect("partial bytes")
  );
}

/// R6: files at the live path that no record proved are preserved with their
/// recorded identity, never deleted, and the recorded snapshot is still the
/// one restored.
#[tokio::test]
async fn r6_an_unexpected_live_path_file_is_preserved_not_deleted() {
  let dir = TempDir::new("r6-preserve");
  let preserved = dir
    .path()
    .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
  make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

  let worker = make_database(dir.path(), "Unexpected").await;
  assert!(
    worker
      .close(std::time::Duration::from_secs(10))
      .await
      .closed
  );
  let live = dir.path().join(DATABASE_FILENAME);

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  ledger
    .record_accepted(&unresolved_record(
      &preserved,
      "generation-recorded",
      "generation-restored",
    ))
    .expect("record");
  // The quarantine records the files present now; the rogue files below
  // appear afterwards, as an interrupted attempt's destination would.
  let manifest = current_live_manifest(dir.path()).expect("live manifest");
  let quarantine_name = "rtwiki.restore-quarantine-r6";
  ledger
    .record_quarantine(OPERATION_ID, quarantine_name, &manifest, "t")
    .expect("plan");
  let quarantine = dir.path().join(quarantine_name);
  std::fs::create_dir_all(&quarantine).expect("quarantine");
  for entry in &manifest {
    std::fs::rename(dir.path().join(&entry.name), quarantine.join(&entry.name))
      .expect("quarantined");
  }
  let rogue_destination = b"a destination no record proved".to_vec();
  std::fs::write(&live, &rogue_destination).expect("rogue destination");
  std::fs::write(with_suffix(&live, "-wal"), b"rogue wal").expect("rogue wal");

  let recovered =
    recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref()).expect("recovery runs");
  assert_eq!(recovered, preserved);

  // Both rogue files are preserved byte for byte - nothing was deleted.
  let live_path_quarantine = quarantine.join(LIVE_PATH_QUARANTINE_SUBDIR);
  assert_eq!(
    std::fs::read(live_path_quarantine.join(DATABASE_FILENAME)).expect("preserved destination"),
    rogue_destination
  );
  assert_eq!(
    std::fs::read(live_path_quarantine.join(format!("{DATABASE_FILENAME}-wal")))
      .expect("preserved wal"),
    b"rogue wal"
  );
  // The recorded snapshot is the live database again.
  assert_eq!(
    live_generation(&live),
    GenerationState::Value("generation-recorded".to_string())
  );
  assert_eq!(live_title(dir.path()).await, "Recorded");
  // The recovery phase is durable, and the terminal settlement never
  // overwrites it.
  let operation = ledger.find(OPERATION_ID).expect("read").expect("present");
  assert_eq!(operation.stage, LedgerStage::Failed);
  assert_eq!(
    operation.phase,
    crate::features::backup::restore_service::ExecutionPhase::Recovering
  );
}

/// R6: a rollback journal left at the live path is preserved with its
/// recorded identity like every other live-path file. Left beside the
/// freshly restored database it could be replayed over it on the next open.
#[tokio::test]
async fn r6_a_rollback_journal_at_the_live_path_is_preserved_and_recorded() {
  let dir = TempDir::new("r6-journal");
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

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  ledger
    .record_accepted(&unresolved_record(
      &preserved,
      "generation-recorded",
      "generation-restored",
    ))
    .expect("record");
  let manifest = current_live_manifest(dir.path()).expect("live manifest");
  let quarantine_name = "rtwiki.restore-quarantine-journal";
  ledger
    .record_quarantine(OPERATION_ID, quarantine_name, &manifest, "t")
    .expect("plan");
  let quarantine = dir.path().join(quarantine_name);
  std::fs::create_dir_all(&quarantine).expect("quarantine");
  for entry in &manifest {
    std::fs::rename(dir.path().join(&entry.name), quarantine.join(&entry.name))
      .expect("quarantined");
  }
  // A rollback journal appears at the live path after the quarantine plan.
  let journal = with_suffix(&live, "-journal");
  let journal_bytes = b"hot rollback journal".to_vec();
  std::fs::write(&journal, &journal_bytes).expect("rogue journal");

  let recovered =
    recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref()).expect("recovery runs");
  assert_eq!(recovered, preserved);

  // Preserved byte for byte under the live-path quarantine, and durable in
  // the recovery manifest.
  let preserved_journal = quarantine
    .join(LIVE_PATH_QUARANTINE_SUBDIR)
    .join(format!("{DATABASE_FILENAME}-journal"));
  assert_eq!(
    std::fs::read(&preserved_journal).expect("the journal is preserved"),
    journal_bytes
  );
  assert!(
    !journal.exists(),
    "the journal is moved away from the live path"
  );
  let operation = ledger.find(OPERATION_ID).expect("read").expect("present");
  let recorded = operation
    .recovery_manifest
    .expect("the preserved files are recorded");
  let entry = recorded
    .iter()
    .find(|entry| entry.name == format!("{DATABASE_FILENAME}-journal"))
    .expect("the journal is in the recovery manifest");
  let (size, sha256) =
    super::super::super::file_ops::file_size_and_sha256(&preserved_journal).expect("identity");
  assert_eq!(entry.size, size);
  assert_eq!(entry.sha256, sha256);
}

/// C2: a tampered preserved snapshot carrying the same generation `O` and
/// valid schema is rejected by exact size/SHA-256 verification before
/// moving or restoring anything.
#[tokio::test]
async fn c2_recovery_rejects_tampered_preserved_snapshot_with_same_generation() {
  let dir = TempDir::new("c2-tampered");
  let recorded = dir
    .path()
    .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
  let decoy = dir.path().join("rtwiki.pre-restore-decoy.sqlite");
  make_preserved(dir.path(), "Original", "generation-same", &recorded).await;
  make_preserved(
    dir.path(),
    "Tampered-Different-Notes",
    "generation-same",
    &decoy,
  )
  .await;

  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  ledger
    .record_accepted(&unresolved_record(
      &recorded,
      "generation-same",
      "generation-restored",
    ))
    .expect("record");

  // Replace the recorded file with the decoy carrying the exact same generation.
  std::fs::copy(&decoy, &recorded).expect("overwrite with decoy");

  let err = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
    .expect_err("tampered preserved file must be rejected");
  assert!(
    err.contains("size/SHA-256"),
    "expected size/SHA-256 mismatch error, got: {err}"
  );
  assert!(
    !dir.path().join(DATABASE_FILENAME).exists(),
    "nothing was restored on hash mismatch"
  );
}
