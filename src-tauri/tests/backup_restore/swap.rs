use super::rollback::*;
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

// ---------------------------------------------------------------------------
// Native restore execution, gates, deadlines, and worker draining
// ---------------------------------------------------------------------------

/// Waits until the live restore operation reports `want`.
async fn wait_for_live_stage(operation_id: &str, want: RestoreStage) {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
  loop {
    if let Some(status) = rtwiki_lib::features::backup::live_restore_status(Some(operation_id)) {
      if status.stage == want {
        return;
      }
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "the live restore operation never reached {want:?}"
    );
    tokio::task::yield_now().await;
  }
}

/// Records whether `open_maintenance` was reached, delegating all work to the
/// real implementation.
struct RecordingMaintenanceOps {
  opened: AtomicBool,
}

impl RecordingMaintenanceOps {
  fn new() -> Self {
    Self {
      opened: AtomicBool::new(false),
    }
  }

  fn was_opened(&self) -> bool {
    self.opened.load(Ordering::SeqCst)
  }
}

impl RestoreFileOps for RecordingMaintenanceOps {
  fn open_maintenance(&self, path: &Path) -> Result<MaintenanceConnection, MaintenanceError> {
    self.opened.store(true, Ordering::SeqCst);
    MaintenanceConnection::open(path)
  }
}

/// Pauses inside `open_maintenance` (after `DbWorker` has closed) until
/// released, then opens the real maintenance connection.
struct PausingMaintenanceOps {
  entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
  release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl PausingMaintenanceOps {
  fn new() -> (
    Self,
    tokio::sync::oneshot::Receiver<()>,
    std::sync::mpsc::Sender<()>,
  ) {
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    (
      Self {
        entered: Mutex::new(Some(entered_tx)),
        release: Mutex::new(Some(release_rx)),
      },
      entered_rx,
      release_tx,
    )
  }
}

impl RestoreFileOps for PausingMaintenanceOps {
  fn open_maintenance(&self, path: &Path) -> Result<MaintenanceConnection, MaintenanceError> {
    if let Some(entered) = self.entered.lock().expect("entered").take() {
      let _ = entered.send(());
      if let Some(release) = self.release.lock().expect("release").take() {
        let _ = release.recv();
      }
    }
    MaintenanceConnection::open(path)
  }
}

#[tokio::test]
async fn restore_preserves_the_live_database_and_replaces_its_contents_natively() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  insert_page(&fx.worker, "p2", "After").await;

  let now = chrono::DateTime::parse_from_rfc3339("2026-12-16T12:34:56.789Z")
    .expect("timestamp")
    .with_timezone(&chrono::Utc);
  let settlement = run_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    now,
    Arc::new(RealRestoreFileOps),
    DEADLINE,
  )
  .await;
  let RestoreSettlement::Finished(RestoreOutcome::Ok {
    pre_restore_path: preserved,
    ..
  }) = settlement
  else {
    panic!("expected success: {settlement:?}");
  };
  assert_eq!(preserved, pre_restore_path(&fx.data_dir(), now));
  assert!(preserved.exists());
  // The preserved snapshot keeps the pre-restore database intact.
  assert_eq!(page_titles(&preserved), ["After", "Kept"]);
  // The live database keeps its path and now serves the backup's content.
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

#[tokio::test]
async fn a_held_backup_gate_refuses_the_restore_before_anything_changes() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let held = backup_gate().acquire().await;
  let settlement = run_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    Duration::from_millis(50),
  )
  .await;
  assert!(
    matches!(
      settlement,
      RestoreSettlement::Finished(RestoreOutcome::Err(_))
    ),
    "expected refusal while backup gate is held: {settlement:?}"
  );
  assert!(
    !fx.worker.is_shutdown(),
    "the database was never closed while a backup read it"
  );
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
  drop(held);
}

/// The gate and the vacuum-idle wait share one deadline: time spent on the
/// gate is not handed to the vacuum wait again.
#[tokio::test]
async fn a_restore_spends_one_deadline_across_its_stages() {
  use std::time::Instant;

  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let gate = backup_gate();
  let held = gate.acquire().await;
  let _vacuum = gate.vacuum_activity();
  let (released_tx, released_rx) = tokio::sync::oneshot::channel::<Instant>();
  let release_gate = tokio::spawn(async move {
    tokio::time::sleep(Duration::from_millis(700)).await;
    let released_at = Instant::now();
    drop(held);
    let _ = released_tx.send(released_at);
  });

  let budget = Duration::from_millis(1000);
  let started = Instant::now();
  let settlement = run_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    budget,
  )
  .await;
  let elapsed = started.elapsed();
  release_gate.await.expect("release gate");
  let released_at = released_rx.await.expect("release timestamp");
  let gate_held = released_at.saturating_duration_since(started);

  assert!(
    matches!(
      settlement,
      RestoreSettlement::Finished(RestoreOutcome::Err(_))
    ),
    "expected the vacuum wait to run out: {settlement:?}"
  );
  let post_gate = elapsed.saturating_sub(gate_held);
  let remaining_budget = budget.saturating_sub(gate_held);
  assert!(
    elapsed >= gate_held,
    "the gate was held: elapsed={elapsed:?} gate_held={gate_held:?}"
  );
  assert!(
    post_gate < remaining_budget.saturating_add(Duration::from_millis(450)),
    "shared deadline exhausted after gate release: post_gate={post_gate:?} remaining_budget={remaining_budget:?} elapsed={elapsed:?} gate_held={gate_held:?}"
  );
  assert!(
    post_gate < Duration::from_millis(750),
    "did not grant a fresh full budget after gate release: post_gate={post_gate:?} elapsed={elapsed:?} gate_held={gate_held:?}"
  );
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

#[tokio::test]
async fn a_second_restore_of_the_same_slot_is_possible() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let first = run_native_restore(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
  )
  .await;
  assert!(first.is_ok(), "{first:?}");

  // A fresh worker stands in for the restarted process.
  let worker = Arc::new(
    DbWorker::start_blocking(
      fx.database_path(),
      fx.data_dir().join("attachments"),
      shared_logger(&fx.logger),
    )
    .expect("reopen"),
  );
  let second = run_native_restore(
    worker,
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
  )
  .await;
  assert!(second.is_ok(), "{second:?}");
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

/// P1.3: a settings-style worker job that is already running when a restore
/// starts is drained before maintenance opens. The restore closes the worker
/// first, and the close waits for the in-flight job.
#[tokio::test]
async fn a_restore_waits_for_a_held_settings_write_before_maintenance() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
  let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
  let holder = fx.worker.clone();
  let held = tokio::spawn(async move {
    holder
      .submit(move |conn| {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
        conn.execute(
          "INSERT INTO settings (key, value) VALUES ('window.geometry', '{\"x\":1}') \
           ON CONFLICT(key) DO UPDATE SET value = excluded.value",
          [],
        )?;
        Ok(())
      })
      .await
  });
  tokio::time::timeout(Duration::from_secs(5), entered_rx)
    .await
    .expect("the settings write started")
    .expect("entered signal");

  let ops = Arc::new(RecordingMaintenanceOps::new());
  let operation = spawn_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    Arc::new(ShutdownIntent::new()),
    chrono::Utc::now(),
    ops.clone(),
    DEADLINE,
  );

  // Native restore reads the original generation on `DbWorker` during
  // acceptance, so it queues behind the held settings job at `Accepted` and
  // cannot open maintenance until the held job finishes.
  wait_for_live_stage(operation.id(), RestoreStage::Accepted).await;
  assert!(
    !ops.was_opened(),
    "maintenance must not open while the settings job is held"
  );
  assert!(
    operation.settlement().is_none(),
    "the restore must wait for the held settings job"
  );

  release_tx.send(()).expect("release the settings job");
  held.await.expect("held task").expect("held job");
  let settlement = operation.wait().await;
  let _ = restore_gate().join_restore_task(DEADLINE).await;
  assert!(
    matches!(
      settlement,
      RestoreSettlement::Finished(RestoreOutcome::Ok { .. })
    ),
    "{settlement:?}"
  );
  assert!(
    ops.was_opened(),
    "maintenance opened after the worker drained"
  );
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

/// P1.3 maintenance boundary: while a restore is inside maintenance (worker
/// closed), the shell's settings paths must fall back promptly instead of
/// opening a raw handle against the live path - and the restore must not be
/// disturbed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shell_settings_fall_back_promptly_during_maintenance() {
  use std::time::Instant;

  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  fx.worker
    .submit(|conn| {
      conn.execute(
        "INSERT INTO settings (key, value) VALUES ('desktop.closeBehavior', '\"minimize\"') \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [],
      )?;
      Ok(())
    })
    .await
    .expect("seed close behaviour");

  let (ops, entered, release) = PausingMaintenanceOps::new();
  let operation = spawn_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    Arc::new(ShutdownIntent::new()),
    chrono::Utc::now(),
    Arc::new(ops),
    DEADLINE,
  );

  tokio::time::timeout(Duration::from_secs(10), entered)
    .await
    .expect("the restore reached maintenance")
    .expect("entered signal");
  assert!(
    fx.worker.is_shutdown(),
    "the worker is closed for maintenance"
  );

  let started = Instant::now();
  let close_behavior =
    rtwiki_lib::features::settings::service::read_desktop_settings(&fx.worker).await;
  let geometry_saved = rtwiki_lib::features::settings::repo::write_setting_raw(
    &fx.worker,
    rtwiki_lib::core::config::SETTINGS_KEY_WINDOW_GEOMETRY,
    "{\"x\":1,\"y\":2,\"width\":800,\"height\":600,\"maximized\":false}",
  )
  .await;
  let elapsed = started.elapsed();
  assert!(
    close_behavior.is_err(),
    "the closed worker cannot answer; the shell keeps its remembered value: {close_behavior:?}"
  );
  assert!(!geometry_saved, "the geometry write is refused, not fatal");
  assert!(
    elapsed < Duration::from_secs(1),
    "both fall back promptly instead of waiting on maintenance: {elapsed:?}"
  );
  assert!(
    operation.settlement().is_none(),
    "the restore is still paused"
  );

  release.send(()).expect("release maintenance");
  let settlement = operation.wait().await;
  let _ = restore_gate().join_restore_task(DEADLINE).await;
  assert!(settlement.is_ok(), "{settlement:?}");
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

/// P1.4: the control ledger must be durable before any destructive step. A
/// ledger write failure stops the restore before closing the database, and the
/// worker keeps serving.
#[tokio::test]
async fn a_ledger_write_failure_stops_the_restore_before_maintenance() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  for suffix in ["", "-wal", "-shm"] {
    let _ = std::fs::remove_file(
      fx.data_dir()
        .join(format!("restore-control.sqlite{suffix}")),
    );
  }
  std::fs::create_dir(fx.data_dir().join("restore-control.sqlite"))
    .expect("block the control ledger file");

  let settlement = run_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    DEADLINE,
  )
  .await;
  assert!(
    matches!(
      settlement,
      RestoreSettlement::Finished(RestoreOutcome::Err(_))
    ),
    "expected a refusal when the ledger is blocked: {settlement:?}"
  );
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
  assert!(preserved_main_databases(&fx.data_dir()).is_empty());
  fx.worker
    .submit(|conn| {
      conn.query_row("SELECT count(*) FROM pages", [], |row| row.get::<_, i64>(0))?;
      Ok(())
    })
    .await
    .expect("the worker still serves");
}
