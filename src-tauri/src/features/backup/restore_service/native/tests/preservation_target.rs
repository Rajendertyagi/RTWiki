use super::super::backup_io::{backup_to_exclusive_new_file, restore_into_destination_file};
use super::super::*;
use super::helpers::*;
use crate::core::config::DATABASE_FILENAME;
use crate::core::logging::create_console_logger;
use crate::features::backup::restore_service::file_ops::RealRestoreFileOps;
use crate::features::backup::restore_service::types::pre_restore_path;
use rusqlite::{Connection, OpenFlags};
use std::time::Duration;

#[tokio::test]
async fn planned_preservation_target_persisted_before_202_and_used_by_step_13() {
  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("f5-planned-target").await;
  let fixed_now = chrono::DateTime::parse_from_rfc3339("2026-12-25T12:00:00.123Z")
    .expect("timestamp")
    .with_timezone(&chrono::Utc);
  let expected_path = pre_restore_path(dir.path(), fixed_now);
  let expected_name = expected_path
    .file_name()
    .expect("filename")
    .to_string_lossy()
    .into_owned();

  // Check acceptance directly: planned_preserved_filename is persisted in the
  // ledger BEFORE the pipeline runs, while verified preservation fields stay None.
  let op_id = operation_id();
  let operation = RestoreOperation::with_id(dir.path().to_path_buf(), op_id.clone());
  let mut lease = Some(
    backup_gate()
      .lock_after_interrupt(Duration::from_secs(5))
      .await
      .expect("lease"),
  );
  let record = accept_restore_operation_with_lease(
    restore_gate(),
    &worker,
    dir.path().to_path_buf(),
    &operation,
    Some("rtwiki-backup-daily".to_string()),
    expected_name.clone(),
    &mut lease,
  )
  .await
  .expect("accepted");
  assert_eq!(
    record.planned_preserved_filename.as_deref(),
    Some(expected_name.as_str())
  );
  assert_eq!(record.preserved_filename, None);
  assert_eq!(record.preserved_sha256, None);
  assert_eq!(record.preserved_size, None);

  let ledger = ControlLedger::open_existing(dir.path()).expect("ledger");
  let persisted = ledger.find(&op_id).expect("read").expect("present");
  assert_eq!(
    persisted.planned_preserved_filename.as_deref(),
    Some(expected_name.as_str())
  );
  assert_eq!(persisted.preserved_filename, None);

  // Run the pipeline using only the persisted record (no separate preserved arg).
  let outcome = perform_native_restore_pipeline(
    Arc::clone(&worker),
    dir.path().to_path_buf(),
    record,
    lease.expect("lease"),
    create_console_logger(),
    Arc::new(RealRestoreFileOps),
    Duration::from_secs(10),
    Duration::from_secs(5),
    Some(Arc::clone(&operation)),
  )
  .await;
  let (effective, lease, view, settled) =
    settle_native_outcome(&worker, &operation, outcome, Duration::from_secs(10)).await;
  drop(lease);
  operation.complete(effective);
  assert!(settled);
  match view {
    NativeRestoreOutcome::Restored { preserved, .. } => {
      assert_eq!(preserved, expected_path);
      assert!(preserved.is_file());
    }
    other => panic!("expected Restored outcome, got {other:?}"),
  }
  let final_row = ledger.find(&op_id).expect("read").expect("present");
  assert_eq!(
    final_row.planned_preserved_filename.as_deref(),
    Some(expected_name.as_str())
  );
  assert_eq!(
    final_row.preserved_filename.as_deref(),
    Some(expected_name.as_str())
  );
  assert!(final_row.preserved_sha256.is_some());
  assert!(final_row.preserved_size.is_some());
}

#[test]
fn exclusive_preservation_snapshot_refuses_existing_file_without_overwriting() {
  let dir = TempDir::new("f5-exclusive-new");
  let source_path = dir.path().join("source.sqlite");
  let source = Connection::open(&source_path).expect("source");
  source
    .execute_batch("CREATE TABLE items (v TEXT); INSERT INTO items VALUES ('live');")
    .expect("seed source");

  // Existing destination file is refused and never overwritten.
  let target = dir
    .path()
    .join("rtwiki.pre-restore-2026-12-25T12-00-00-000Zrtwiki.sqlite");
  std::fs::write(&target, b"existing-sentinel").expect("sentinel");
  let err = backup_to_exclusive_new_file(
    &source,
    &target,
    Duration::from_secs(2),
    "the preserved snapshot",
  )
  .expect_err("existing target must be refused");
  assert!(err.contains("exclusively"), "{err}");
  assert_eq!(
    std::fs::read(&target).expect("sentinel kept"),
    b"existing-sentinel"
  );

  // Pre-existing -wal sidecar is also refused without overwriting.
  let sidecar_target = dir
    .path()
    .join("rtwiki.pre-restore-2026-12-25T12-00-01-000Zrtwiki.sqlite");
  let wal_path = dir
    .path()
    .join("rtwiki.pre-restore-2026-12-25T12-00-01-000Zrtwiki.sqlite-wal");
  std::fs::write(&wal_path, b"wal-sentinel").expect("wal sentinel");
  let wal_err = backup_to_exclusive_new_file(
    &source,
    &sidecar_target,
    Duration::from_secs(2),
    "the preserved snapshot",
  )
  .expect_err("existing -wal sidecar must be refused");
  assert!(wal_err.contains("-wal"), "{wal_err}");
  assert!(!sidecar_target.exists());
  assert_eq!(std::fs::read(&wal_path).expect("wal kept"), b"wal-sentinel");
}

#[test]
fn recovery_restore_into_destination_overwrites_existing_target_transactionally() {
  let dir = TempDir::new("f5-recovery-overwrite");
  let source_path = dir.path().join("preserved.sqlite");
  let dest_path = dir.path().join(DATABASE_FILENAME);

  {
    let source = Connection::open(&source_path).expect("source");
    source
      .execute_batch(
        "CREATE TABLE pages (title TEXT); INSERT INTO pages VALUES ('Recovered Title');",
      )
      .expect("seed source");
  }
  {
    let dest = Connection::open(&dest_path).expect("dest");
    dest
      .execute_batch("CREATE TABLE pages (title TEXT); INSERT INTO pages VALUES ('Stale Title');")
      .expect("seed dest");
  }

  let source_ro =
    Connection::open_with_flags(&source_path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open ro");
  restore_into_destination_file(
    &source_ro,
    &dest_path,
    Duration::from_secs(2),
    "the recovery destination",
  )
  .expect("transactional recovery into existing destination succeeds");

  let verify =
    Connection::open_with_flags(&dest_path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("verify dest");
  let title: String = verify
    .query_row("SELECT title FROM pages", [], |row| row.get(0))
    .expect("query title");
  assert_eq!(title, "Recovered Title");
}

#[test]
fn backup_to_exclusive_new_file_refuses_preexisting_journal_sidecar() {
  let dir = TempDir::new("exclusive-journal-collision");
  let source_path = dir.path().join("source.sqlite");
  let dest_path = dir.path().join("preserved.sqlite");
  let journal_path = dir.path().join("preserved.sqlite-journal");

  let source = Connection::open(&source_path).expect("source");
  source
    .execute_batch("CREATE TABLE pages (title TEXT); INSERT INTO pages VALUES ('Source');")
    .expect("seed source");
  let sentinel = b"pre-existing rollback journal";
  std::fs::write(&journal_path, sentinel).expect("seed journal");

  let err = backup_to_exclusive_new_file(
    &source,
    &dest_path,
    Duration::from_secs(2),
    "the preserved snapshot",
  )
  .expect_err("pre-existing -journal must be refused");
  assert!(err.contains("-journal"), "unexpected error: {err}");
  assert!(!dest_path.exists(), "destination must not be created");
  assert_eq!(
    std::fs::read(&journal_path).expect("read journal"),
    sentinel,
    "pre-existing -journal must not be deleted or modified"
  );
}
