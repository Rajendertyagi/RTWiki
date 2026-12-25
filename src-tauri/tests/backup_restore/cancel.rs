use super::rollback::preserved_main_databases;
use super::*;
use std::sync::mpsc;

// ---------------------------------------------------------------------------
// Caller cancellation & shutdown barrier
//
// The native restore runs on its own gate-registered task, so aborting the
// caller future -- what dropping a disconnected HTTP handler does -- must
// neither stop the restore nor skip the shutdown request on success.
// ---------------------------------------------------------------------------

/// Waits (bounded) for the detached restore to request shutdown.
async fn wait_for_shutdown(intent: &ShutdownIntent) {
  let snapshot = timeout(TIMEOUT, intent.wait_for_change(0))
    .await
    .expect("the detached restore must request shutdown even when its caller is gone");
  assert_eq!(snapshot.action, Some(ShutdownAction::StopServer));
}

/// Waits (bounded) for the detached restore to reopen the database after a
/// failed maintenance attempt, yielding to the runtime between checks.
async fn wait_for_reopen(worker: &DbWorker) {
  let deadline = std::time::Instant::now() + TIMEOUT;
  while worker.is_shutdown() {
    assert!(
      std::time::Instant::now() < deadline,
      "the detached restore never reopened the database"
    );
    tokio::task::yield_now().await;
  }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MaintenanceOutcomeMode {
  Success,
  Refuse,
}

/// Holds the native restore inside `open_maintenance` (after worker close)
/// until released, then either opens the real maintenance connection or
/// returns a refusal error.
struct GatedMaintenanceOps {
  entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
  release: Mutex<mpsc::Receiver<()>>,
  mode: MaintenanceOutcomeMode,
}

impl GatedMaintenanceOps {
  fn new(
    mode: MaintenanceOutcomeMode,
  ) -> (
    Arc<Self>,
    tokio::sync::oneshot::Receiver<()>,
    mpsc::Sender<()>,
  ) {
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = mpsc::channel();
    (
      Arc::new(Self {
        entered: Mutex::new(Some(entered_tx)),
        release: Mutex::new(release_rx),
        mode,
      }),
      entered_rx,
      release_tx,
    )
  }
}

impl RestoreFileOps for GatedMaintenanceOps {
  fn open_maintenance(&self, path: &Path) -> Result<MaintenanceConnection, MaintenanceError> {
    if let Some(entered) = self.entered.lock().expect("entered lock").take() {
      let _ = entered.send(());
      let _ = self.release.lock().expect("release lock").recv();
    }
    match self.mode {
      MaintenanceOutcomeMode::Success => MaintenanceConnection::open(path),
      MaintenanceOutcomeMode::Refuse => Err(MaintenanceError::NotVerified(
        "injected maintenance refusal".to_string(),
      )),
    }
  }
}

/// Logger that holds the restore at the `restore_written` line -- after the
/// native restore settled durably, before `shutdown_intent.request` -- until
/// the test releases it.
struct PostCopyGateLogger {
  entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
  release: Mutex<mpsc::Receiver<()>>,
}

impl PostCopyGateLogger {
  fn new() -> (
    Arc<Self>,
    tokio::sync::oneshot::Receiver<()>,
    mpsc::Sender<()>,
  ) {
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = mpsc::channel();
    (
      Arc::new(Self {
        entered: Mutex::new(Some(entered_tx)),
        release: Mutex::new(release_rx),
      }),
      entered_rx,
      release_tx,
    )
  }
}

impl Logger for PostCopyGateLogger {
  fn info(&self, _message: &str, context: LogContext<'_>) {
    let restore_written = context
      .iter()
      .any(|(key, value)| *key == "event" && *value == json!("restore_written"));
    if !restore_written {
      return;
    }
    if let Some(entered) = self.entered.lock().expect("entered lock").take() {
      let _ = entered.send(());
      let _ = self.release.lock().expect("release lock").recv();
    }
  }
  fn warn(&self, _message: &str, _context: LogContext<'_>) {}
  fn error(&self, _message: &str, _context: LogContext<'_>) {}
}

/// The stage before the database is closed: the restore is parked on the held
/// backup gate, the caller is aborted, and the restore still completes and
/// requests shutdown once the gate is released.
#[tokio::test]
async fn an_aborted_caller_before_the_close_leaves_the_restore_running() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  let shutdown = Arc::new(ShutdownIntent::new());

  let held = backup_gate().acquire().await;
  let operation = spawn_native_restore(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    Arc::clone(&shutdown),
    chrono::Utc::now(),
  );
  let caller = tokio::spawn(async move { operation.wait().await });
  tokio::task::yield_now().await;
  assert!(
    !fx.worker.is_shutdown(),
    "the restore cannot pass the backup gate"
  );

  caller.abort();
  assert!(caller
    .await
    .expect_err("the caller was aborted")
    .is_cancelled());
  drop(held);

  wait_for_shutdown(&shutdown).await;
  let _ = restore_gate().join_restore_task(DEADLINE).await;
  assert!(fx.worker.is_shutdown(), "left closed for the shutdown");
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
  assert_eq!(preserved_main_databases(&fx.data_dir()).len(), 1);
}

/// The stage after the database is closed inside maintenance: aborting the
/// caller still lets the native restore finish and request shutdown.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_aborted_caller_during_maintenance_leaves_the_restore_running() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  let shutdown = Arc::new(ShutdownIntent::new());

  let (ops, entered, release) = GatedMaintenanceOps::new(MaintenanceOutcomeMode::Success);
  let operation = spawn_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    Arc::clone(&shutdown),
    chrono::Utc::now(),
    ops,
    DEADLINE,
  );
  let caller = tokio::spawn(async move { operation.wait().await });
  entered.await.expect("the restore reached maintenance");

  assert!(fx.worker.is_shutdown());
  assert!(
    !shutdown.is_requested(),
    "shutdown is requested only once the restore settles"
  );

  caller.abort();
  assert!(caller
    .await
    .expect_err("the caller was aborted")
    .is_cancelled());
  release.send(()).expect("release maintenance");

  wait_for_shutdown(&shutdown).await;
  let _ = restore_gate().join_restore_task(DEADLINE).await;
  assert!(fx.worker.is_shutdown(), "left closed for the shutdown");
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
  assert_eq!(preserved_main_databases(&fx.data_dir()).len(), 1);
}

/// A maintenance failure with the caller already aborted still reopens the
/// database: a disconnected client cannot leave the server on a closed DB.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_aborted_caller_during_a_failing_maintenance_still_reopens() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  let backup = take_backup(&fx).await;
  insert_page(&fx.worker, "p2", "After").await;
  let shutdown = Arc::new(ShutdownIntent::new());

  let (ops, entered, release) = GatedMaintenanceOps::new(MaintenanceOutcomeMode::Refuse);
  let operation = spawn_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    Arc::clone(&shutdown),
    chrono::Utc::now(),
    ops,
    DEADLINE,
  );
  let caller = tokio::spawn(async move { operation.wait().await });
  entered.await.expect("the restore reached maintenance");
  assert!(fx.worker.is_shutdown(), "closed before maintenance");

  caller.abort();
  assert!(caller
    .await
    .expect_err("the caller was aborted")
    .is_cancelled());
  release.send(()).expect("release failing maintenance");

  wait_for_reopen(&fx.worker).await;
  let _ = restore_gate().join_restore_task(DEADLINE).await;
  assert_eq!(page_titles(&fx.database_path()), ["After", "Before"]);
  fx.worker
    .submit(|conn| {
      conn.query_row("SELECT count(*) FROM pages", [], |row| row.get::<_, i64>(0))?;
      Ok(())
    })
    .await
    .expect("the worker serves after the failed maintenance");
  assert!(!shutdown.is_requested());
  assert!(backup.exists());
}

/// The stage after the copy completed: the caller is aborted at the
/// `restore_written` log line, before shutdown is requested, and the shutdown
/// request still happens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_aborted_caller_after_the_copy_still_requests_shutdown() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  let shutdown = Arc::new(ShutdownIntent::new());

  let (logger, entered, release) = PostCopyGateLogger::new();
  let operation = spawn_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    logger,
    Arc::clone(&shutdown),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    DEADLINE,
  );
  let caller = tokio::spawn(async move { operation.wait().await });
  entered.await.expect("the restore copied the backup");

  caller.abort();
  assert!(caller
    .await
    .expect_err("the caller was aborted")
    .is_cancelled());
  release.send(()).expect("release the logger");

  wait_for_shutdown(&shutdown).await;
  let _ = restore_gate().join_restore_task(DEADLINE).await;
  assert!(fx.worker.is_shutdown(), "left closed for the shutdown");
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
  assert_eq!(preserved_main_databases(&fx.data_dir()).len(), 1);
}

/// P1.4: the single gate-registered native restore task owns its settlement
/// permit until the terminal outcome is durably recorded, so a shutdown
/// barrier cannot pass before settlement.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shutdown_barrier_waits_for_the_native_settlement() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let (ops, entered, release) = GatedMaintenanceOps::new(MaintenanceOutcomeMode::Success);
  let operation = spawn_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    Arc::new(ShutdownIntent::new()),
    chrono::Utc::now(),
    ops,
    DEADLINE,
  );
  entered.await.expect("the restore reached maintenance");

  let barrier =
    tokio::spawn(async move { restore_gate().begin_shutdown(Duration::from_secs(10)).await });
  tokio::time::sleep(Duration::from_millis(50)).await;
  assert!(
    !barrier.is_finished(),
    "the barrier waits for the native restore settlement"
  );
  assert!(operation.settlement().is_none(), "nothing settled yet");

  release.send(()).expect("release maintenance");
  let barrier = barrier
    .await
    .expect("barrier task")
    .expect("the barrier follows settlement");
  // Wait for operation.complete() which runs right after settle_and_release.
  let settlement = operation.wait().await;
  assert!(settlement.is_ok(), "{settlement:?}");
  let status = ledger_restore_status(&fx.data_dir(), Some(operation.id())).expect("ledger status");
  assert_eq!(status.stage, RestoreStage::Succeeded);
  assert!(
    restore_gate()
      .join_restore_task(Duration::from_secs(5))
      .await
      .expect("the handle slot locks"),
    "the restore task is joinable and finishes"
  );
  drop(barrier);
  assert_eq!(restore_gate().admission(), RestoreAdmission::Running);
}
