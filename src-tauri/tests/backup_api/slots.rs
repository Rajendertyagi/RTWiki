use super::*;

// ---------------------------------------------------------------------------
// Backup creation (tests/backup-service.test.ts)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn backup_slot_is_a_bare_sqlite_file_with_the_committed_rows() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  set_marker(&fx.worker, "test.marker", "\"alpha\"").await;

  let (path, byte_size) = take_backup(&fx, BackupSlot::Daily).await;
  assert_eq!(path, backup_of(&fx, BackupSlot::Daily));
  assert!(path.exists());
  assert!(byte_size > 0);

  // A single bare SQLite file: the header, then a normal rusqlite open.
  let bytes = std::fs::read(&path).expect("read backup");
  assert_eq!(&bytes[..16], b"SQLite format 3\0");
  let backup = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
  let marker: String = backup
    .query_row(
      "SELECT value FROM settings WHERE key = 'test.marker'",
      [],
      |row| row.get(0),
    )
    .expect("marker present in the backup");
  assert_eq!(marker, "\"alpha\"");
  let integrity: Vec<String> = {
    let mut stmt = backup.prepare("PRAGMA integrity_check").expect("prepare");
    stmt
      .query_map([], |row| row.get(0))
      .expect("query")
      .collect::<Result<_, _>>()
      .expect("rows")
  };
  assert_eq!(integrity, ["ok"]);
  drop(backup);

  assert!(
    !partial_path_for(&fx.data_dir(), BackupSlot::Daily).exists(),
    "no .partial is left behind on success"
  );
}

#[tokio::test]
async fn backup_captures_rows_still_living_in_the_wal() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  set_marker(&fx.worker, "test.wal", "\"only-in-wal\"").await;
  let wal = PathBuf::from(format!("{}-wal", fx.database_path().display()));
  assert!(
    wal.exists() && std::fs::metadata(&wal).expect("wal metadata").len() > 0,
    "the fixture must really have a non-empty -wal before the backup"
  );

  // The whole reason a copy is not the mechanism: VACUUM INTO reads through
  // the connection, so it sees committed WAL frames a file copy would miss.
  let (path, _) = take_backup(&fx, BackupSlot::Daily).await;
  let backup = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
  let value: String = backup
    .query_row(
      "SELECT value FROM settings WHERE key = 'test.wal'",
      [],
      |row| row.get(0),
    )
    .expect("row from the WAL is in the backup");
  assert_eq!(value, "\"only-in-wal\"");
}

#[tokio::test]
async fn taking_a_slot_leaves_the_other_slots_untouched() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  set_marker(&fx.worker, "test.marker", "\"one\"").await;
  take_backup(&fx, BackupSlot::Weekly).await;
  take_backup(&fx, BackupSlot::Monthly).await;

  let weekly_before = std::fs::read(backup_of(&fx, BackupSlot::Weekly)).expect("weekly bytes");
  let monthly_before = std::fs::read(backup_of(&fx, BackupSlot::Monthly)).expect("monthly bytes");

  set_marker(&fx.worker, "test.marker", "\"two\"").await;
  take_backup(&fx, BackupSlot::Daily).await;

  assert_eq!(
    std::fs::read(backup_of(&fx, BackupSlot::Weekly)).expect("weekly"),
    weekly_before,
    "the daily must not disturb the weekly"
  );
  assert_eq!(
    std::fs::read(backup_of(&fx, BackupSlot::Monthly)).expect("monthly"),
    monthly_before,
    "the daily must not disturb the monthly"
  );

  // Taking it again, with no write in between, replaces only the daily.
  let first_daily = std::fs::read(backup_of(&fx, BackupSlot::Daily)).expect("daily");
  take_backup(&fx, BackupSlot::Daily).await;
  assert_eq!(
    std::fs::read(backup_of(&fx, BackupSlot::Daily)).expect("daily again"),
    first_daily
  );
}

/// The VACUUM runs on its own read-only connection now, so an open write
/// transaction on the worker no longer blocks it -- and the backup contains
/// only committed state, never the uncommitted rows.
#[tokio::test]
async fn an_uncommitted_worker_transaction_does_not_block_the_backup() {
  use rusqlite::OptionalExtension;

  let _guard = test_guard().await;
  let fx = make_fixture();
  set_marker(&fx.worker, "test.marker", "\"committed\"").await;

  // A write transaction left open across jobs on the worker connection.
  fx.worker
    .submit(|conn| {
      conn.execute_batch(
        "BEGIN IMMEDIATE;
         INSERT INTO settings (key, value) VALUES ('test.uncommitted', '\"no\"');",
      )?;
      Ok(())
    })
    .await
    .expect("open transaction");

  let (path, _) = take_backup(&fx, BackupSlot::Daily).await;
  let backup = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
  let committed: String = backup
    .query_row(
      "SELECT value FROM settings WHERE key = 'test.marker'",
      [],
      |row| row.get(0),
    )
    .expect("committed marker");
  assert_eq!(committed, "\"committed\"");
  let leaked: Option<String> = backup
    .query_row(
      "SELECT value FROM settings WHERE key = 'test.uncommitted'",
      [],
      |row| row.get(0),
    )
    .optional()
    .expect("query");
  assert_eq!(leaked, None, "an uncommitted row is not in the backup");
  drop(backup);

  // Roll the injected transaction back so the worker shuts down cleanly.
  fx.worker
    .submit(|conn| {
      conn.execute_batch("ROLLBACK")?;
      Ok(())
    })
    .await
    .expect("rollback");
}

/// A write that fails after the VACUUM (the rename onto a slot another
/// handle holds open without sharing) leaves the previous good backup
/// byte-for-byte intact.
#[cfg(windows)]
#[tokio::test]
async fn a_failed_rename_preserves_the_previous_good_backup() {
  use std::os::windows::fs::OpenOptionsExt;

  let _guard = test_guard().await;
  let fx = make_fixture();
  set_marker(&fx.worker, "test.marker", "\"good\"").await;
  let (path, _) = take_backup(&fx, BackupSlot::Daily).await;
  let good_bytes = std::fs::read(&path).expect("good bytes");

  let held = std::fs::OpenOptions::new()
    .read(true)
    .share_mode(0)
    .open(&path)
    .expect("hold the slot");
  let outcome = run_backup(
    Arc::clone(&fx.worker),
    fx.data_dir(),
    BackupSlot::Daily,
    shared_logger(&fx.logger),
  )
  .await
  .expect("worker still answers");
  match &outcome {
    BackupOutcome::Err { reason, .. } => assert_eq!(*reason, BackupFailure::WriteFailed),
    other => panic!("expected a write failure: {other:?}"),
  }
  assert!(!partial_path_for(&fx.data_dir(), BackupSlot::Daily).exists());
  drop(held);

  // The previous good backup is byte-for-byte intact and still opens.
  assert_eq!(std::fs::read(&path).expect("slot"), good_bytes);
  let survivor =
    Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
  let marker: String = survivor
    .query_row(
      "SELECT value FROM settings WHERE key = 'test.marker'",
      [],
      |row| row.get(0),
    )
    .expect("marker");
  assert_eq!(marker, "\"good\"");
}

#[tokio::test]
async fn a_stale_partial_for_the_slot_is_replaced() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  std::fs::create_dir_all(fx.backups_dir()).expect("backups dir");
  let partial = partial_path_for(&fx.data_dir(), BackupSlot::Daily);
  std::fs::write(&partial, "left over from a crash").expect("stale partial");
  assert!(partial.exists());

  take_backup(&fx, BackupSlot::Daily).await;
  assert!(!partial.exists());
}

#[tokio::test]
async fn concurrent_backups_of_the_same_slot_do_not_destroy_each_other() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  set_marker(&fx.worker, "test.marker", "\"concurrent\"").await;
  let logger = shared_logger(&fx.logger);
  let data_dir = fx.data_dir();

  // Bun is safe here by accident of its event loop: VACUUM is synchronous, so
  // the remove-partial / vacuum / rename sequence never interleaves. The Rust
  // port awaits the worker in the middle, so the service serialises itself;
  // without that, the second run deletes the first's in-progress file and the
  // first rename fails.
  let first = run_backup(
    Arc::clone(&fx.worker),
    data_dir.clone(),
    BackupSlot::Daily,
    Arc::clone(&logger),
  );
  let second = run_backup(Arc::clone(&fx.worker), data_dir, BackupSlot::Daily, logger);
  let (first, second) = tokio::join!(first, second);
  assert!(matches!(first, Ok(BackupOutcome::Ok { .. })), "{first:?}");
  assert!(matches!(second, Ok(BackupOutcome::Ok { .. })), "{second:?}");
  assert!(!partial_path_for(&fx.data_dir(), BackupSlot::Daily).exists());
  let slot = Connection::open_with_flags(
    backup_of(&fx, BackupSlot::Daily),
    OpenFlags::SQLITE_OPEN_READ_ONLY,
  )
  .expect("slot opens");
  let integrity: String = slot
    .query_row("PRAGMA integrity_check", [], |row| row.get(0))
    .expect("integrity");
  assert_eq!(integrity, "ok");
}

#[tokio::test]
async fn backup_refuses_while_the_attachment_migration_is_incomplete() {
  let _guard = test_guard().await;
  let fx = make_fixture();

  // Reproduce the window between 007 (nullable `data`) and 008 (skipped
  // while any row still has its bytes on disk): rebuild `attachments`
  // with the nullable shape and one row holding only a stored name.
  fx.worker
    .submit(|conn| {
      conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         ALTER TABLE attachments RENAME TO attachments_settled;
         CREATE TABLE attachments (
           id TEXT PRIMARY KEY,
           mime_type TEXT NOT NULL,
           byte_size INTEGER NOT NULL,
           original_name TEXT,
           checksum TEXT,
           created_at TEXT NOT NULL,
           stored_name TEXT NOT NULL,
           data BLOB
         );
         INSERT INTO attachments (id, mime_type, byte_size, original_name, checksum, created_at, stored_name, data)
         VALUES ('a1', 'image/png', 10, 'a.png', NULL, '2026-01-01T00:00:00.000Z', 'a1.png', NULL);
         DROP TABLE attachments_settled;
         PRAGMA foreign_keys = ON;",
      )?;
      Ok(())
    })
    .await
    .expect("mid-migration fixture");

  let outcome = run_backup(
    Arc::clone(&fx.worker),
    fx.data_dir(),
    BackupSlot::Daily,
    shared_logger(&fx.logger),
  )
  .await
  .expect("worker answers");
  assert!(matches!(
    outcome,
    BackupOutcome::Err {
      reason: BackupFailure::MidMigrationAttachments,
      ..
    }
  ));
  assert!(!backup_of(&fx, BackupSlot::Daily).exists());
  assert_eq!(fx.logger.count("warn", "backup_refused"), 1);
}

#[tokio::test]
async fn a_fully_migrated_database_is_not_mistaken_for_a_mid_migration_one() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  // New rows carry bytes and bytes_stored = 1; a deliberate absence carries 0.
  fx.worker
    .submit(|conn| {
      conn.execute(
        "INSERT INTO attachments (id, mime_type, byte_size, original_name, checksum, created_at, data)
         VALUES ('a2', 'image/png', 4, 'a.png', NULL, '2026-01-01T00:00:00.000Z', x'01020304')",
        [],
      )?;
      Ok(())
    })
    .await
    .expect("attachment row");
  take_backup(&fx, BackupSlot::Daily).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_backup_rechecks_closed_gate_after_acquire_without_touching_sqlite() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let gate = BackupGate::new();

  // Hold the exclusive backup lease so the admitted backup owner queues behind it.
  let held = gate.acquire().await;
  let data_dir = fx.data_dir();
  let logger = shared_logger(&fx.logger);
  let worker = Arc::clone(&fx.worker);
  let gate_for_task = gate.clone();
  let backup = tokio::spawn(async move {
    run_backup_on(gate_for_task, worker, data_dir, BackupSlot::Daily, logger).await
  });

  // Wait deterministically until the owner is admitted and queued on the lease.
  let deadline = tokio::time::Instant::now() + TIMEOUT;
  while gate.admitted_owners() == 0 {
    assert!(
      tokio::time::Instant::now() < deadline,
      "backup owner was never admitted"
    );
    tokio::task::yield_now().await;
  }

  // Close admission while the backup is queued, then release the lease.
  gate.close_admission();
  drop(held);

  let outcome = backup
    .await
    .expect("backup task joins")
    .expect("classified refusal");
  assert!(
    matches!(
      outcome,
      BackupOutcome::Err {
        reason: BackupFailure::Unavailable,
        ..
      }
    ),
    "queued backup must refuse cleanly after shutdown closes admission: {outcome:?}"
  );
  assert!(
    !backup_of(&fx, BackupSlot::Daily).exists(),
    "refused queued backup must not write a slot"
  );
  assert_eq!(gate.admitted_owners(), 0);
  assert_eq!(fx.logger.count("warn", "backup_refused"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn caller_cancellation_retains_whole_operation_lease_and_owner_until_completion() {
  use std::future::Future;

  let _guard = test_guard().await;
  let fx = make_fixture();
  let gate = BackupGate::new();

  // Hold the lease so the spawned owner stays alive while the caller cancels.
  let held = gate.acquire().await;
  let mut fut = Box::pin(run_backup_on(
    gate.clone(),
    Arc::clone(&fx.worker),
    fx.data_dir(),
    BackupSlot::Daily,
    shared_logger(&fx.logger),
  ));
  let waker = std::task::Waker::noop();
  let mut cx = std::task::Context::from_waker(waker);
  assert!(
    matches!(fut.as_mut().poll(&mut cx), std::task::Poll::Pending),
    "backup must wait while the lease is held"
  );
  assert_eq!(
    gate.admitted_owners(),
    1,
    "admitted owner must be registered before the caller cancels"
  );

  // Drop the caller future (HTTP disconnect / caller cancellation): the
  // independent spawned owner must stay registered and finish cleanly.
  drop(fut);
  assert_eq!(
    gate.admitted_owners(),
    1,
    "dropping the caller future must not release the admitted owner"
  );

  drop(held);
  assert!(
    gate.wait_owners_idle_passive(TIMEOUT).await,
    "independent owner finishes and decrements admitted_owners"
  );
  assert!(
    backup_of(&fx, BackupSlot::Daily).exists(),
    "independent owner completes the backup despite caller cancellation"
  );
  assert!(!partial_path_for(&fx.data_dir(), BackupSlot::Daily).exists());
  assert!(
    gate
      .lock_after_interrupt(Duration::from_millis(50))
      .await
      .is_some(),
    "backup lease is released after the blocking body completes"
  );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn schedule_due_loop_stops_when_backup_gate_closes() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let gate = BackupGate::new();
  gate.close_admission();

  let mut options = BackupScheduleOptions::new(
    fx.data_dir(),
    Arc::clone(&fx.worker),
    shared_logger(&fx.logger),
  );
  options.backup_gate = gate.clone();
  options.check_interval = Some(Duration::from_secs(60));
  options.kickoff = Some(Duration::from_secs(60));

  let schedule = start_backup_schedule(options).expect("schedule starts");
  schedule.run_due().await;
  schedule.stop();
  assert!(schedule.wait_idle(TIMEOUT).await);
  assert_eq!(gate.admitted_owners(), 0);
  assert!(!backup_of(&fx, BackupSlot::Daily).exists());
  assert!(!backup_of(&fx, BackupSlot::Weekly).exists());
  assert!(!backup_of(&fx, BackupSlot::Monthly).exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_backup_wakes_immediately_on_close_while_lease_still_held() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let gate = BackupGate::new();
  // Hold the exclusive backup lease so the admitted backup owner queues on
  // `acquire_if_open`.
  let held = gate.acquire().await;

  let backup = tokio::spawn(run_backup_on(
    gate.clone(),
    Arc::clone(&fx.worker),
    fx.data_dir(),
    BackupSlot::Daily,
    shared_logger(&fx.logger),
  ));

  let deadline = tokio::time::Instant::now() + TIMEOUT;
  while gate.admitted_owners() == 0 {
    assert!(
      tokio::time::Instant::now() < deadline,
      "backup owner should be admitted while queued on the lease"
    );
    tokio::time::sleep(Duration::from_millis(5)).await;
  }

  // Close admission WITHOUT dropping `held`: the queued owner must wake
  // immediately via `closed_tx`, refuse with `Unavailable`, and drop its
  // `AdmittedBackupGuard` so `wait_owners_idle` succeeds while `held` is
  // still alive.
  gate.close_admission();
  assert!(
    gate.wait_owners_idle(Duration::from_millis(500)).await,
    "queued owner must release admission immediately on close_admission while lease is held"
  );
  let outcome = backup.await.expect("join").expect("run");
  assert!(
    matches!(
      outcome,
      BackupOutcome::Err {
        reason: BackupFailure::Unavailable,
        ..
      }
    ),
    "expected Unavailable on closed admission, got {outcome:?}"
  );
  assert!(!backup_of(&fx, BackupSlot::Daily).exists());
  drop(held);
}
