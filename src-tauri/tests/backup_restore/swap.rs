use super::rollback::*;
use super::*;

// ---------------------------------------------------------------------------
// The swap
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

#[tokio::test]
async fn restore_moves_the_database_and_its_wal_sidecars_aside() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let ops = Arc::new(RecordingOps::new());
  let now = chrono::DateTime::parse_from_rfc3339("2026-12-16T12:34:56.789Z")
    .expect("timestamp")
    .with_timezone(&chrono::Utc);
  let outcome = perform_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    now,
    ops.clone(),
    DEADLINE,
  )
  .await;
  let RestoreOutcome::Ok {
    pre_restore_path: preserved,
    ..
  } = outcome
  else {
    panic!("expected success: {outcome:?}");
  };
  assert_eq!(preserved, pre_restore_path(&fx.data_dir(), now));

  let renamed: Vec<(PathBuf, PathBuf)> = ops.renamed.lock().expect("renames").clone();
  let suffixes: Vec<String> = renamed
    .iter()
    .map(|(from, to)| {
      let from = from.to_string_lossy();
      let suffix = if from.ends_with("-wal") {
        "-wal"
      } else if from.ends_with("-shm") {
        "-shm"
      } else {
        ""
      };
      assert!(
        to.to_string_lossy().contains("rtwiki.pre-restore-"),
        "moved under the pre-restore base name: {to:?}"
      );
      suffix.to_string()
    })
    .collect();
  assert_eq!(suffixes, ["", "-wal", "-shm"]);
  assert!(preserved.exists());
  // The restored database serves the backup's content.
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

#[tokio::test]
async fn a_held_backup_gate_refuses_the_restore_before_anything_moves() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let held = backup_gate().acquire().await;
  let ops = Arc::new(RecordingOps::new());
  let outcome = perform_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    ops,
    Duration::from_millis(50),
  )
  .await;
  match &outcome {
    RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail,
      reopen_error,
    }) => {
      assert!(detail.contains("backup"), "{detail}");
      assert_eq!(*reopen_error, None);
    }
    other => panic!("expected a swap failure: {other:?}"),
  }
  assert!(
    !fx.worker.is_shutdown(),
    "the database was never closed while a backup read it"
  );
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
  drop(held);
}

/// The gate and the vacuum-idle wait share one deadline: time spent on the
/// gate is not handed to the vacuum wait again. (The close/swap budget is a
/// separate one that starts only after validation -- see `staging.rs`.)
#[tokio::test]
async fn a_restore_spends_one_deadline_across_its_stages() {
  use std::time::Instant;

  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let gate = backup_gate();
  let held = gate.acquire().await;
  // Stands in for a detached VACUUM: the gate models it as a count that can
  // outlive the backup future, not as a flag. Held until the test ends, so it
  // outlives the restore's budget.
  let _vacuum = gate.vacuum_activity();
  let (released_tx, released_rx) = tokio::sync::oneshot::channel::<Instant>();
  let release_gate = tokio::spawn(async move {
    tokio::time::sleep(Duration::from_millis(700)).await;
    let released_at = Instant::now();
    drop(held);
    let _ = released_tx.send(released_at);
  });

  let ops = Arc::new(RecordingOps::new());
  let budget = Duration::from_millis(1000);
  let started = Instant::now();
  let outcome = perform_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    ops,
    budget,
  )
  .await;
  let elapsed = started.elapsed();
  release_gate.await.expect("release gate");
  let released_at = released_rx.await.expect("release timestamp");
  let gate_held = released_at.saturating_duration_since(started);

  match &outcome {
    RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail,
      reopen_error,
    }) => {
      assert!(detail.contains("database read did not stop"), "{detail}");
      assert_eq!(*reopen_error, None);
    }
    other => panic!("expected the vacuum wait to run out: {other:?}"),
  }
  // ~700 ms on the gate leaves ~300 ms of the single 1000 ms budget for the
  // vacuum wait. A fresh deadline per stage would wait a full 1000 ms after
  // gate release instead. Assert on post-gate wait (not total wall time) so
  // scheduler stall before release does not collapse the distinction.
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

  let first = perform_restore(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
  )
  .await;
  assert!(first.is_ok(), "{first:?}");

  // A fresh worker stands in for the process Bun's user restarts.
  let worker = Arc::new(
    DbWorker::start_blocking(
      fx.database_path(),
      fx.data_dir().join("attachments"),
      shared_logger(&fx.logger),
    )
    .expect("reopen"),
  );
  let second = perform_restore(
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
/// starts is drained before any file moves. The restore closes the worker
/// first, and the close waits for the in-flight job - so the database cannot
/// be renamed out from under an open job.
#[tokio::test]
async fn a_restore_waits_for_a_held_settings_write_before_renaming() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  // One worker job writing a shell setting, held on the worker thread.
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

  let ops = Arc::new(RecordingOps::new());
  let operation = begin_restore_operation(fx.worker.clone(), fx.data_dir(), None)
    .await
    .expect("begin restore operation");
  let shutdown = tokio_util::sync::CancellationToken::new();
  spawn_restore_for_operation(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    shutdown,
    chrono::Utc::now(),
    ops.clone(),
    DEADLINE,
    operation.clone(),
  );

  // The restore may stage and validate meanwhile, but it can never pass the
  // worker close: it notes `closing_database` first and then blocks on the
  // held settings job. That live stage is the barrier.
  wait_for_live_stage(operation.id(), RestoreStage::ClosingDatabase).await;
  assert!(
    ops.renamed.lock().expect("renames").is_empty(),
    "no file may move while the settings job is held"
  );
  assert!(
    operation.settlement().is_none(),
    "the restore must wait for the held settings job"
  );

  release_tx.send(()).expect("release the settings job");
  held.await.expect("held task").expect("held job");
  let settlement = operation.wait().await;
  assert!(
    matches!(
      settlement,
      RestoreSettlement::Finished(RestoreOutcome::Ok { .. })
    ),
    "{settlement:?}"
  );
  assert!(
    !ops.renamed.lock().expect("renames").is_empty(),
    "the restore renamed after the release"
  );
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

/// Real file operations that pause on the candidate copy: the swap window,
/// after the worker was closed and the live database renamed aside, with the
/// restore's swap guard held.
struct PausingOps {
  entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
  release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl PausingOps {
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

impl RestoreFileOps for PausingOps {
  fn exists(&self, path: &Path) -> bool {
    RealRestoreFileOps.exists(path)
  }
  fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
    RealRestoreFileOps.rename(from, to)
  }
  fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
    if let Some(entered) = self.entered.lock().expect("entered").take() {
      let _ = entered.send(());
      if let Some(release) = self.release.lock().expect("release").take() {
        let _ = release.recv();
      }
    }
    RealRestoreFileOps.copy(from, to)
  }
  fn remove_file(&self, path: &Path) -> io::Result<()> {
    RealRestoreFileOps.remove_file(path)
  }
  // The default `copy_is_blocking` (false) keeps the pause on the restore
  // task, so the test can act while it is held.
}

/// P1.3 swap boundary: while a restore is inside the swap (worker closed,
/// live database renamed aside, candidate copy in progress), the shell's
/// settings paths must fall back promptly instead of opening a raw handle
/// against the changing path - and the restore must not be disturbed.
///
/// Covered here: the worker-backed primitives the shell uses (the desktop
/// read behind the close behaviour, the raw geometry write). The Tauri
/// wrappers (`GeometrySaver`, `refresh_close_behavior`) are private to the
/// shell crate and are unit-tested in `geom.rs`/`desktop/window.rs`; no shell
/// runtime path opens a raw SQLite connection any more (only the pre-worker
/// startup port probe does).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shell_settings_fall_back_promptly_during_the_swap() {
  use std::time::Instant;

  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  // A stored close behaviour, so a successful read would be distinguishable.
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

  let (ops, entered, release) = PausingOps::new();
  let restore = {
    let worker = fx.worker.clone();
    let data_dir = fx.data_dir();
    let logger = shared_logger(&fx.logger);
    let ops: Arc<dyn RestoreFileOps> = Arc::new(ops);
    tokio::spawn(async move {
      perform_restore_with(
        worker,
        data_dir,
        "rtwiki-backup-daily".to_string(),
        logger,
        chrono::Utc::now(),
        ops,
        DEADLINE,
      )
      .await
    })
  };

  // The pause is the candidate copy: the worker has been closed and the live
  // database renamed aside, so the path is genuinely changing.
  tokio::time::timeout(Duration::from_secs(10), entered)
    .await
    .expect("the restore reached the swap")
    .expect("entered signal");
  assert!(restore_gate().is_swapping(), "the swap flag is held");
  assert!(
    !fx.database_path().exists(),
    "the live database is moved aside"
  );

  // The shell's close-behaviour read and geometry write, attempted while
  // the swap holds the path. Both go through the worker only.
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
    "both fall back promptly instead of waiting on the swap: {elapsed:?}"
  );
  // Nothing opened the live path: it is still absent, so no empty database
  // was recreated behind the restore's back.
  assert!(
    !fx.database_path().exists(),
    "no raw handle touched the changing path"
  );
  assert!(!restore.is_finished(), "the restore was not disturbed");

  release.send(()).expect("release the swap");
  let outcome = restore.await.expect("restore task");
  assert!(matches!(outcome, RestoreOutcome::Ok { .. }), "{outcome:?}");
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

/// P1.4: the recovery record must be durable before the first file moves. A
/// journal write failure at that boundary stops the swap, nothing is renamed,
/// and the worker is reopened so RTWiki keeps serving.
#[tokio::test]
async fn a_journal_write_failure_stops_the_swap_before_any_rename() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  // Replace the initialized control ledger with a directory so every ledger
  // write fails.
  for suffix in ["", "-wal", "-shm"] {
    let _ = std::fs::remove_file(
      fx.data_dir()
        .join(format!("restore-control.sqlite{suffix}")),
    );
  }
  std::fs::create_dir(fx.data_dir().join("restore-control.sqlite"))
    .expect("block the control ledger file");

  let outcome = perform_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    DEADLINE,
  )
  .await;
  match &outcome {
    RestoreOutcome::Err(RestoreFailure::SwapFailed { detail, .. }) => assert!(
      detail.contains("could not record its recovery state"),
      "{detail}"
    ),
    other => panic!("expected a swap failure: {other:?}"),
  }
  // No destructive change happened: the live database is intact and there is
  // no preserved copy.
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
  assert!(preserved_main_databases(&fx.data_dir()).is_empty());
  // The worker was reopened instead of being left closed.
  fx.worker
    .submit(|conn| {
      conn.query_row("SELECT count(*) FROM pages", [], |row| row.get::<_, i64>(0))?;
      Ok(())
    })
    .await
    .expect("the worker serves again");
}

/// A close that times out leaves the worker unavailable. Absence of file
/// changes is not enough: the settlement must prove the database serves again
/// (bounded reopen) or keep recovery state.
#[tokio::test]
async fn a_close_timeout_with_a_held_job_settles_as_needs_recovery() {
  use tokio_util::sync::CancellationToken;

  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  let shutdown = CancellationToken::new();

  // One long job holds the worker past the restore's close deadline.
  let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
  let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
  let holder = fx.worker.clone();
  let held = tokio::spawn(async move {
    holder
      .submit(move |_conn| {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
        Ok(())
      })
      .await
  });
  tokio::time::timeout(Duration::from_secs(5), entered_rx)
    .await
    .expect("the held job started")
    .expect("entered signal");

  let operation = spawn_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    shutdown.clone(),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    Duration::from_millis(100),
  );
  let settlement = operation.wait().await;
  assert!(
    matches!(settlement, RestoreSettlement::NeedsRecovery { .. }),
    "a close that timed out must not settle as ordinary: {settlement:?}"
  );
  assert!(
    shutdown.is_cancelled(),
    "recovery requests the controlled shutdown"
  );
  assert!(fx.worker.is_shutdown());

  // Cleanup: release the job and prove the database can be reopened.
  release_tx.send(()).expect("release");
  held.await.expect("held task").expect("held job");
  fx.worker
    .reopen(Duration::from_secs(10))
    .await
    .expect("reopen after the job was released");
  let close = fx.worker.close(Duration::from_secs(10)).await;
  assert!(close.closed, "{close:?}");
}
