use super::super::*;
use crate::core::config::DATABASE_FILENAME;
use crate::core::logging::create_console_logger;
use crate::features::backup::restore_service::file_ops::RealRestoreFileOps;
use crate::features::backup::restore_service::gate::{GatePhase, RestoreGate};
use crate::features::backup::restore_service::ledger::{
  inspect_control_ledger, ControlLedgerRead, LedgerStage,
};
use crate::features::backup::restore_service::operation::{JournalWorkerState, RestoreSettlement};
use crate::features::settings::repo::{new_generation, GENERATION_BASELINE};
use rusqlite::Connection;

use super::helpers::{
  fixture, operation_id, DeletingMaintenanceOps, FailingSnapshotOps, RefusingMaintenanceOps,
  NATIVE_TEST_LOCK,
};

/// C3: if the live database is missing during settlement, `DbWorker::reopen`
/// must never create an empty database and the restore must settle as
/// `NeedsRecovery`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn c3_missing_live_db_never_recreates_on_reopen_and_settles_needs_recovery() {
  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("c3").await;
  let outcome = perform_native_restore_with(
    Arc::clone(&worker),
    dir.path().to_path_buf(),
    "rtwiki-backup-daily".to_string(),
    operation_id(),
    create_console_logger(),
    chrono::Utc::now(),
    Arc::new(DeletingMaintenanceOps),
    Duration::from_secs(30),
    Duration::from_millis(500),
  )
  .await;
  assert!(
    matches!(outcome, NativeRestoreOutcome::NeedsRecovery { .. }),
    "expected NeedsRecovery when live DB vanished: {outcome:?}"
  );
  assert!(
    !dir.path().join(DATABASE_FILENAME).exists(),
    "restore settlement must never create an empty rtwiki.sqlite"
  );
  assert!(worker.is_shutdown(), "worker must remain closed");
}

/// H5: production acceptance (`accept_restore_operation`, reading `O`
/// through `DbWorker`) fails closed when the live generation is unavailable
/// or unreadable instead of substituting `baseline`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h5_missing_or_unreadable_live_generation_fails_closed() {
  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("h5").await;
  let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
  let gate = RestoreGate::new();
  // No worker available (live generation cannot be read through DbWorker)
  // -> HistoryUnavailable, never silently substituted with `baseline`.
  assert!(worker.close(Duration::from_secs(10)).await.closed);
  let err = accept_restore_operation(&gate, &worker, dir.path().to_path_buf(), &operation, None)
    .await
    .expect_err("a closed worker must fail closed");
  assert!(
    matches!(err, BeginRestoreError::HistoryUnavailable { .. }),
    "{err:?}"
  );
  worker
    .reopen(Duration::from_secs(10))
    .await
    .expect("worker reopens");
  // Malformed stored generation -> HistoryUnavailable (read_generation_strict).
  worker
    .submit(|conn| {
      conn.execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, 'not-json')",
        [crate::core::config::SETTINGS_KEY_RESTORE_GENERATION],
      )?;
      Ok(())
    })
    .await
    .expect("corrupt the generation row");
  let err = accept_restore_operation(&gate, &worker, dir.path().to_path_buf(), &operation, None)
    .await
    .expect_err("a malformed generation must fail closed");
  assert!(
    matches!(err, BeginRestoreError::HistoryUnavailable { .. }),
    "{err:?}"
  );
}

/// H6: a valid migrated backup with a mismatched `page_size` (4096 vs 8192)
/// is refused before closing `DbWorker`, leaving the original database open
/// and serving.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h6_mismatched_page_size_is_refused_before_closing_worker() {
  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("h6").await;
  let backups_dir = dir.path().join("backups");
  std::fs::create_dir_all(&backups_dir).expect("backups dir");
  let wrong_page_size = backups_dir.join("rtwiki-backup-weekly");
  {
    let mut conn = Connection::open(&wrong_page_size).expect("backup db");
    let attachments = dir.path().join("attachments-4096");
    std::fs::create_dir_all(&attachments).expect("attachments");
    crate::core::db::migrations::run_migrations(
      &mut conn,
      &attachments,
      create_console_logger().as_ref(),
    )
    .expect("migrations");
    conn
      .execute_batch("PRAGMA journal_mode = DELETE; PRAGMA page_size = 4096; VACUUM;")
      .expect("rebuild with page_size 4096");
    assert_eq!(
      crate::core::db::pragmas::read_pragma(&conn, "page_size"),
      Some(4096)
    );
  }

  let outcome = perform_native_restore_with(
    Arc::clone(&worker),
    dir.path().to_path_buf(),
    "rtwiki-backup-weekly".to_string(),
    operation_id(),
    create_console_logger(),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    Duration::from_secs(30),
    Duration::from_millis(500),
  )
  .await;
  match outcome {
    NativeRestoreOutcome::Failed {
      detail,
      reopen_error,
      worker_state,

      lease: None,
    } => {
      assert!(
        detail.contains("page size"),
        "expected page-size refusal: {detail}"
      );
      assert!(reopen_error.is_none());
      // F7: the worker was never closed on this path, so the status must
      // say so instead of claiming a reopen.
      assert_eq!(worker_state, JournalWorkerState::Open);
    }
    other => panic!("expected pre-close Failed on page_size mismatch, got {other:?}"),
  }
  assert!(
    !worker.is_shutdown(),
    "worker was never closed and still serves"
  );
  let title: String = worker
    .submit(|conn| {
      Ok(
        conn.query_row("SELECT title FROM pages WHERE id = 'page-1'", [], |r| {
          r.get(0)
        })?,
      )
    })
    .await
    .expect("original DB still serving");
  assert_eq!(title, "Kept");
  assert!(worker.close(Duration::from_secs(10)).await.closed);
}

/// H8: dropping the outer `start_native_restore_operation` future mid-flight
/// must not strand `REGISTRY.active` or leave an orphaned `accepted` row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h8_dropped_admission_future_does_not_strand_active_slot() {
  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("h8").await;
  let op_id = operation_id();
  let shutdown = Arc::new(crate::core::shutdown_intent::ShutdownIntent::new());
  {
    let mut fut = std::pin::pin!(start_native_restore_operation(
      Arc::clone(&worker),
      dir.path().to_path_buf(),
      "rtwiki-backup-daily".to_string(),
      Some(op_id.clone()),
      create_console_logger(),
      Arc::clone(&shutdown),
      chrono::Utc::now(),
      Arc::new(RealRestoreFileOps),
      Duration::from_secs(30),
    ));
    // One poll deterministically spawns the detached coordinator and parks at
    // `rx.await`; dropping `fut` immediately cancels the caller mid-flight.
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(matches!(
      std::future::Future::poll(fut.as_mut(), &mut cx),
      std::task::Poll::Pending
    ));
  }

  // Join the registered restore task directly (no sleeps, and immune to the
  // `Settled -> Idle { last }` watch transition from `L-A1`).
  assert!(
    restore_gate()
      .join_restore_task(Duration::from_secs(30))
      .await
      .expect("the handle slot lock is never held across an await"),
    "the restore task did not finish"
  );
  let settlement = restore_gate()
    .phase()
    .last_settlement()
    .cloned()
    .expect("the restore task published its terminal settlement");
  assert!(
    matches!(
      settlement,
      RestoreSettlement::Finished(RestoreOutcome::Ok { .. })
    ),
    "the restore settled as {settlement:?}"
  );
  assert!(
    matches!(restore_gate().phase(), GatePhase::Idle { last: Some(_) }),
    "the gate returned to Idle preserving last settlement"
  );
  assert!(
    crate::features::backup::restore_service::operation::live_restore_status(None).is_none(),
    "the in-memory active slot was not released"
  );
  let record = match inspect_control_ledger(dir.path()) {
    ControlLedgerRead::Ready(snapshot) => snapshot
      .find(&op_id)
      .cloned()
      .expect("the operation was recorded"),
    other => panic!("the control ledger is unreadable after the restore: {other:?}"),
  };
  assert_eq!(
    record.stage,
    LedgerStage::Succeeded,
    "the durable terminal record was not written"
  );
  assert!(
    shutdown.is_requested(),
    "restore completed and signalled shutdown"
  );
}

/// A snapshot failure is not a replacement attempt: the snapshot only reads
/// the live database, so an intact original must settle as an untouched
/// original that startup accepts and serves - never as an operation that
/// demands a recovery artifact which was never recorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_snapshot_failure_with_an_intact_original_settles_and_startup_serves() {
  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("snapshot-fail").await;
  let data_dir = dir.path().to_path_buf();
  let live = data_dir.join(DATABASE_FILENAME);
  let now = chrono::Utc::now();
  let pre_restore = unique_pre_restore_path(&data_dir, now);
  let ops = Arc::new(FailingSnapshotOps {
    live: live.clone(),
    pre_restore,
    readonly: std::sync::Mutex::new(None),
  });
  let op_id = operation_id();
  let outcome = perform_native_restore_with(
    Arc::clone(&worker),
    data_dir.clone(),
    "rtwiki-backup-daily".to_string(),
    op_id.clone(),
    create_console_logger(),
    now,
    ops.clone(),
    Duration::from_secs(30),
    Duration::from_millis(500),
  )
  .await;
  assert!(
    matches!(outcome, NativeRestoreOutcome::NeedsRecovery { .. }),
    "the reopen is blocked, so the not-yet-replaced original is unresolved: {outcome:?}"
  );
  ops.release();

  // The durable record never claimed a replacement: the snapshot's failure
  // stayed pre-destructive and no preserved identity was recorded.
  let ledger = ControlLedger::open_existing(&data_dir).expect("ledger");
  let operation = ledger.find(&op_id).expect("read").expect("present");
  assert_eq!(operation.stage, LedgerStage::NeedsRecovery);
  assert_eq!(
    operation.phase,
    crate::features::backup::restore_service::ExecutionPhase::Staged,
    "taking a snapshot is not a destructive step"
  );
  assert_eq!(operation.preserved_filename, None);

  // Startup proves the intact original and settles it as unsuccessful.
  let decision = crate::features::backup::restore_service::reconcile_startup(&data_dir);
  assert_eq!(
    decision,
    crate::features::backup::restore_service::StartupDecision::RecordUnsuccessful {
      operation_id: op_id.clone()
    },
    "an intact original settles instead of demanding recovery"
  );
  crate::features::backup::restore_service::apply_startup_decision(&data_dir, &decision)
    .expect("apply");
  assert_eq!(
    crate::features::backup::restore_service::reconcile_startup(&data_dir),
    crate::features::backup::restore_service::StartupDecision::Proceed {
      restore_disabled: None
    }
  );

  // It serves again, with the original content intact.
  worker
    .reopen(Duration::from_secs(10))
    .await
    .expect("the original reopens");
  let title: String = worker
    .submit(|conn| {
      Ok(
        conn.query_row("SELECT title FROM pages WHERE id = 'page-1'", [], |row| {
          row.get(0)
        })?,
      )
    })
    .await
    .expect("the original serves");
  assert_eq!(title, "Kept");
  assert!(worker.close(Duration::from_secs(10)).await.closed);
}

/// `O` is read through the `DbWorker` (`R10-C2`, Â§9.2 Group A): the original
/// generation comes from `worker.submit(...)`, never a raw second connection.
/// A stored generation is returned verbatim; a database with no generation
/// row is the baseline.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_original_generation_o_is_read_through_the_worker() {
  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("gen-o").await;
  // No generation row yet: the strict read is the baseline.
  assert_eq!(
    read_original_generation(&worker)
      .await
      .expect("baseline read"),
    GENERATION_BASELINE
  );
  // A stored generation is read back through the worker verbatim.
  let generation = new_generation();
  let to_write = generation.clone();
  worker
    .submit(move |conn| {
      crate::features::settings::repo::write_generation_core(conn, &to_write).map_err(|err| {
        crate::core::error::CoreError::Config(format!("the generation write failed: {err}"))
      })
    })
    .await
    .expect("the generation write succeeds");
  assert_eq!(
    read_original_generation(&worker)
      .await
      .expect("stored read"),
    generation
  );
  assert!(worker.close(Duration::from_secs(10)).await.closed);
  let _ = std::fs::remove_dir_all(dir.path());
}

/// G4 settlement ordering (`R10-C2`): a failed restore records its terminal
/// `Failed` ledger entry durably, and only then may the privately reopened
/// worker resume serving. The outcome proves the order: the durable record
/// exists and the worker serves with the original content.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_failed_settlement_is_durable_before_the_worker_resumes_serving() {
  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("g4-order").await;
  let data_dir = dir.path().to_path_buf();
  let op_id = operation_id();
  let outcome = perform_native_restore_with(
    Arc::clone(&worker),
    data_dir.clone(),
    "rtwiki-backup-daily".to_string(),
    op_id.clone(),
    create_console_logger(),
    chrono::Utc::now(),
    Arc::new(RefusingMaintenanceOps),
    Duration::from_secs(30),
    Duration::from_millis(500),
  )
  .await;
  assert!(
    matches!(
      &outcome,
      NativeRestoreOutcome::Failed {
        worker_state: JournalWorkerState::Reopened,
        ..
      }
    ),
    "the failure path must fence-reopen: {outcome:?}"
  );
  // The durable record: terminal `Failed` for exactly this operation.
  let ledger = ControlLedger::open_existing(&data_dir).expect("ledger");
  let record = ledger
    .find(&op_id)
    .expect("the accepted record exists")
    .expect("the record is present");
  assert_eq!(record.stage, LedgerStage::Failed);
  // The fence was lifted only after that durable write: the worker serves.
  assert!(!worker.is_shutdown());
  let title: String = worker
    .submit(|conn| {
      Ok(
        conn.query_row("SELECT title FROM pages WHERE id = 'page-1'", [], |r| {
          r.get(0)
        })?,
      )
    })
    .await
    .expect("the worker serves after the durable Failed record");
  assert_eq!(title, "Kept");
  assert!(worker.close(Duration::from_secs(10)).await.closed);
}

/// The panic window after a persisted terminal record (`R10-C2`): once the
/// terminal record is durable, the owner reads it back and never attempts a
/// second write. A second terminal write is a no-op that changes nothing -
/// no overwrite, no write-failure latch - so a panic between the durable
/// write and the read-back can never corrupt the ledger history.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_terminal_write_never_overwrites_the_persisted_record() {
  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("panic-window").await;
  let data_dir = dir.path().to_path_buf();
  let op_id = operation_id();
  let outcome = perform_native_restore_with(
    Arc::clone(&worker),
    data_dir.clone(),
    "rtwiki-backup-daily".to_string(),
    op_id.clone(),
    create_console_logger(),
    chrono::Utc::now(),
    Arc::new(RefusingMaintenanceOps),
    Duration::from_secs(30),
    Duration::from_millis(500),
  )
  .await;
  assert!(matches!(outcome, NativeRestoreOutcome::Failed { .. }));

  let ledger = ControlLedger::open_existing(&data_dir).expect("ledger");
  let before = ledger
    .find(&op_id)
    .expect("present")
    .expect("present")
    .clone();
  assert_eq!(before.stage, LedgerStage::Failed);

  // The simulated panic-window retry: a second terminal write for the same
  // operation must never overwrite the persisted record. An idempotent
  // repeat of the exact same stage is a no-op (`Ok(false)`); a conflicting
  // stage fails closed. Either way the durable record is unchanged and no
  // write-failure latch is applied.
  let same = ledger
    .record_terminal(
      &op_id,
      LedgerStage::Failed,
      Some("an idempotent repeat of the same terminal stage"),
      &now_text(),
    )
    .expect("the same-stage repeat is allowed and inert");
  assert!(
    !same,
    "a terminal record is never overwritten by a second write"
  );
  let conflicting = ledger.record_terminal(
    &op_id,
    LedgerStage::Succeeded,
    Some("a conflicting stage the owner must never write"),
    &now_text(),
  );
  assert!(
    conflicting.is_err(),
    "a conflicting terminal stage fails closed: {conflicting:?}"
  );
  let after = ledger.find(&op_id).expect("present").expect("present");
  assert_eq!(after.stage, before.stage);
  assert_eq!(after.detail, before.detail);
  assert_eq!(after.updated_at, before.updated_at);
  assert!(worker.close(Duration::from_secs(10)).await.closed);
}
