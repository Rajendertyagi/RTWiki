use super::*;

// ---------------------------------------------------------------------------
// Shutdown
// ---------------------------------------------------------------------------

#[tokio::test]
async fn shutdown_stops_the_schedule_checkpoints_removes_the_marker_and_closes() {
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Durable").await;

  let mut options = fx.options(free_port());
  options.schedule_check_interval = Some(Duration::from_secs(60));
  options.schedule_kickoff = Some(Duration::from_secs(60));
  let stopped_accepting = Arc::new(AtomicBool::new(false));
  let flag = stopped_accepting.clone();
  options.stop_accepting = Some(Arc::new(move || {
    let flag = flag.clone();
    Box::pin(async move {
      flag.store(true, Ordering::SeqCst);
      ListenerStopResult::clean()
    })
  }));

  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());
  assert!(fx.marker().exists());
  assert!(lifecycle.schedule_is_running());

  let started = Instant::now();
  let result = lifecycle
    .request_shutdown(ShutdownAction::Quit, Lifecycle::default_shutdown_deadline())
    .await;
  assert!(started.elapsed() < TEST_TIMEOUT, "{:?}", started.elapsed());
  assert!(
    started.elapsed() < Duration::from_secs(3),
    "{:?}",
    started.elapsed()
  );
  assert!(
    matches!(
      result,
      ShutdownWait::Finished(ref o)
        if o.action == ShutdownAction::Quit
          && o.exit_class == ShutdownExitClass::Clean
          && o.full_save_ok == Some(true)
    ),
    "{result:?}"
  );
  assert!(stopped_accepting.load(Ordering::SeqCst));
  assert!(!fx.marker().exists(), "clean exit removes the marker");
  assert!(fx.worker.is_shutdown());
  assert!(!lifecycle.schedule_is_running(), "schedule stopped first");

  let wal = PathBuf::from(format!("{}-wal", fx.database_path().display()));
  let wal_len = std::fs::metadata(&wal).map(|meta| meta.len()).unwrap_or(0);
  assert_eq!(wal_len, 0, "no non-empty -wal survives a clean shutdown");
  let conn = rusqlite::Connection::open(fx.database_path()).expect("copy opens cleanly");
  let title: String = conn
    .query_row("SELECT title FROM pages WHERE id = 'p1'", [], |row| {
      row.get(0)
    })
    .expect("row");
  assert_eq!(title, "Durable");
  drop(conn);

  let order = [
    "|shutdown_requested|",
    "|shutdown|",
    "|shutdown_server_stopped|",
    "|shutdown_full_save_ok|",
    "|shutdown_database_closed|",
    "|shutdown_complete|",
    "|logger_closed|",
  ];
  let positions: Vec<usize> = order
    .iter()
    .map(|event| {
      fx.logger
        .position(event)
        .unwrap_or_else(|| panic!("{event} missing: {:?}", fx.logger.lines()))
    })
    .collect();
  assert!(
    positions.windows(2).all(|pair| pair[0] < pair[1]),
    "{positions:?}"
  );
}

#[tokio::test]
async fn a_failing_listener_stop_still_closes_database_and_reports_recoverable() {
  let fx = make_fixture();
  let mut options = fx.options(free_port());
  options.stop_accepting = Some(Arc::new(|| {
    Box::pin(async { ListenerStopResult::failed("drain failed") })
  }));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());
  let result = lifecycle
    .request_shutdown(ShutdownAction::Quit, Lifecycle::default_shutdown_deadline())
    .await;
  match result {
    ShutdownWait::Finished(outcome) => {
      assert_eq!(outcome.exit_class, ShutdownExitClass::Recoverable);
      assert_eq!(outcome.detail.as_deref(), Some("drain failed"));
      assert_eq!(outcome.full_save_ok, Some(true));
    }
    other => panic!("expected Finished(Recoverable), got {other:?}"),
  }
  assert!(fx.worker.is_shutdown());
  assert!(fx.marker().exists());
}

#[tokio::test]
async fn repeated_shutdown_returns_the_same_outcome_and_does_no_work_twice() {
  let fx = make_fixture();
  let outcome = Lifecycle::start(fx.options(free_port()))
    .await
    .expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  let deadline = Lifecycle::default_shutdown_deadline();
  let first = lifecycle
    .request_shutdown(ShutdownAction::Quit, deadline)
    .await;
  let second = lifecycle
    .request_shutdown(ShutdownAction::Quit, deadline)
    .await;
  let third = lifecycle
    .request_shutdown(ShutdownAction::Quit, deadline)
    .await;
  assert_eq!(first, second);
  assert_eq!(second, third);
  assert!(!lifecycle.mark_listener_ready());
  assert_eq!(fx.logger.count("|shutdown_requested|"), 1);
  assert_eq!(fx.logger.count("|shutdown_complete|"), 1);
  assert_eq!(fx.logger.count("|logger_closed|"), 1);
}

#[tokio::test]
async fn a_shutdown_blocked_by_a_slow_db_job_keeps_the_marker_and_finishes_when_released() {
  let fx = make_fixture();
  let outcome = Lifecycle::start(fx.options(free_port()))
    .await
    .expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());

  let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
  let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
  let worker = fx.worker.clone();
  let slow = tokio::spawn(async move {
    worker
      .submit(move |_conn| {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
        Ok(())
      })
      .await
  });
  tokio::time::timeout(TEST_TIMEOUT, entered_rx)
    .await
    .expect("the held job started")
    .expect("entered signal");

  let result = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_millis(50))
    .await;
  assert_eq!(result, ShutdownWait::TimedOut);
  assert!(fx.marker().exists());

  release_tx.send(()).expect("release the held job");
  let _ = slow.await;
  let settled = tokio::time::timeout(Duration::from_secs(10), lifecycle.wait_for_any_finished())
    .await
    .expect("coordinator settles once the held DB job exits");
  assert_eq!(settled.action, ShutdownAction::Quit);
  assert!(fx.worker.is_shutdown());
}

#[tokio::test]
async fn a_restore_in_progress_keeps_shutdown_pending_and_auto_resumes_when_released() {
  use rtwiki_lib::features::backup::{RestoreAdmission, RestoreGate};

  let fx = make_fixture();
  let gate = RestoreGate::new();
  let mut options = fx.options(free_port());
  options.restore_gate = Some(gate.clone());
  options.backup_gate = Some(BackupGate::with_restore_gate(gate.clone()));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());
  assert!(fx.marker().exists());

  let held = gate.acquire().await.expect("restore admitted");
  let pending = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_millis(50))
    .await;
  assert_eq!(pending, ShutdownWait::TimedOut);
  assert_eq!(
    lifecycle.state(),
    ShutdownState::Pending(PendingReason::RestoreSettling)
  );
  assert!(!fx.worker.is_shutdown());
  assert!(fx.marker().exists());
  assert_eq!(gate.admission(), RestoreAdmission::Stopped);
  assert!(gate.is_restore_in_progress());
  drop(held);

  let outcome = tokio::time::timeout(
    Lifecycle::default_shutdown_deadline(),
    lifecycle.wait_for_any_finished(),
  )
  .await
  .expect("shutdown finishes after restore release");
  assert_eq!(outcome.exit_class, ShutdownExitClass::Clean, "{outcome:?}");
  assert!(fx.worker.is_shutdown());
  assert_eq!(gate.admission(), RestoreAdmission::Stopped);
  let refused = gate.acquire().await.expect_err("stopped gate refuses");
  assert_eq!(refused.admission, RestoreAdmission::Stopped);
}

#[tokio::test]
async fn a_shutdown_that_closed_admission_refuses_a_new_restore() {
  use rtwiki_lib::features::backup::{RestoreAdmission, RestoreGate};

  let fx = make_fixture();
  let gate = RestoreGate::new();
  let mut options = fx.options(free_port());
  options.restore_gate = Some(gate.clone());
  options.backup_gate = Some(BackupGate::with_restore_gate(gate.clone()));
  let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
  let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
  let entered = Mutex::new(Some(entered_tx));
  let release = Mutex::new(Some(release_rx));
  options.stop_accepting = Some(Arc::new(move || {
    let entered = entered.lock().expect("entered hook").take();
    let release = release.lock().expect("release hook").take();
    Box::pin(async move {
      if let Some(entered) = entered {
        let _ = entered.send(());
      }
      if let Some(release) = release {
        let _ = release.await;
      }
      ListenerStopResult::clean()
    })
  }));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };

  let shutdown = lifecycle.request_shutdown(ShutdownAction::Quit, Duration::from_secs(5));
  let drive = async {
    entered_rx.await.expect("the drain started");
    assert_eq!(gate.admission(), RestoreAdmission::Stopped);
    let refused = gate.acquire().await.expect_err("new restore refused");
    assert_eq!(refused.admission, RestoreAdmission::Stopped);
    let _ = release_tx.send(());
  };
  let (result, ()) = tokio::join!(shutdown, drive);
  assert!(matches!(result, ShutdownWait::Finished(_)), "{result:?}");
}

#[tokio::test]
async fn a_restore_admitted_before_shutdown_is_waited_for() {
  use rtwiki_lib::features::backup::{RestoreAdmission, RestoreGate};

  let fx = make_fixture();
  let gate = RestoreGate::new();
  let mut options = fx.options(free_port());
  options.restore_gate = Some(gate.clone());
  options.backup_gate = Some(BackupGate::with_restore_gate(gate.clone()));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };

  let held = gate.acquire().await.expect("restore admitted");
  let shutdown = lifecycle.request_shutdown(ShutdownAction::Quit, Duration::from_secs(5));
  let release = async {
    tokio::time::timeout(Duration::from_secs(5), async {
      while gate.admission() != RestoreAdmission::Stopped {
        tokio::task::yield_now().await;
      }
    })
    .await
    .expect("the shutdown closed admission");
    assert!(!fx.worker.is_shutdown());
    drop(held);
  };
  let (result, ()) = tokio::join!(shutdown, release);
  assert!(matches!(result, ShutdownWait::Finished(_)), "{result:?}");
  assert!(fx.worker.is_shutdown());
}

#[tokio::test]
async fn a_backup_in_flight_is_awaited_and_a_stuck_one_stays_pending_until_released() {
  use rtwiki_lib::features::backup::BackupGate;

  let fx = make_fixture();
  let gate = BackupGate::new();
  let mut options = fx.options(free_port());
  options.restore_gate = Some(gate.restore_gate());
  options.backup_gate = Some(gate.clone());
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };

  let held = gate.acquire().await;
  let shutdown = async {
    let result = lifecycle
      .request_shutdown(ShutdownAction::Quit, Lifecycle::default_shutdown_deadline())
      .await;
    (result, Instant::now())
  };
  let release = async {
    tokio::time::sleep(Duration::from_millis(150)).await;
    let at = Instant::now();
    drop(held);
    at
  };
  let ((result, closed_at), released_at) = tokio::join!(shutdown, release);
  assert!(closed_at >= released_at);
  assert!(matches!(result, ShutdownWait::Finished(_)), "{result:?}");

  let fx = make_fixture();
  let gate = BackupGate::new();
  let mut options = fx.options(free_port());
  options.restore_gate = Some(gate.restore_gate());
  options.backup_gate = Some(gate.clone());
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());
  let held = gate.acquire().await;
  let pending = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_millis(350))
    .await;
  assert_eq!(pending, ShutdownWait::TimedOut);
  assert_eq!(
    lifecycle.state(),
    ShutdownState::Pending(PendingReason::BackupDraining)
  );
  assert!(!fx.worker.is_shutdown());
  assert!(fx.marker().exists());
  assert!(gate.is_closed());
  drop(held);

  let outcome = tokio::time::timeout(Duration::from_secs(5), lifecycle.wait_for_any_finished())
    .await
    .expect("shutdown finishes after backup release");
  assert_eq!(outcome.full_save_ok, Some(true), "{outcome:?}");
  assert_eq!(outcome.exit_class, ShutdownExitClass::Clean, "{outcome:?}");
  assert!(!fx.marker().exists());
  assert!(fx.worker.is_shutdown());
}

#[tokio::test]
async fn a_busy_full_save_is_reported_but_keeps_the_marker() {
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Durable").await;
  let outcome = Lifecycle::start(fx.options(free_port()))
    .await
    .expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());
  assert!(fx.marker().exists());

  let reader = rusqlite::Connection::open(fx.database_path()).expect("reader");
  reader
    .execute_batch("BEGIN; SELECT count(*) FROM pages;")
    .expect("read transaction");

  let result = lifecycle
    .request_shutdown(ShutdownAction::Quit, Lifecycle::default_shutdown_deadline())
    .await;
  match &result {
    ShutdownWait::Finished(outcome) => {
      assert_eq!(outcome.full_save_ok, Some(false), "{result:?}");
      assert_eq!(outcome.exit_class, ShutdownExitClass::Recoverable);
    }
    other => panic!("expected Finished(Recoverable), got {other:?}"),
  }
  assert!(fx.marker().exists());
  assert!(fx.worker.is_shutdown());
  reader.execute_batch("COMMIT").expect("release the reader");
}

#[tokio::test]
async fn a_slow_listener_drain_still_closes_the_database_then_settles() {
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Durable").await;

  let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
  let calls_hook = Arc::clone(&calls);
  let mut options = fx.options(free_port());
  options.stop_accepting = Some(Arc::new(move || {
    let n = calls_hook.fetch_add(1, Ordering::SeqCst);
    Box::pin(async move {
      if n == 0 {
        ListenerStopResult::still_draining()
      } else {
        ListenerStopResult::clean()
      }
    })
  }));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());

  let result = lifecycle
    .request_shutdown(ShutdownAction::Quit, Lifecycle::default_shutdown_deadline())
    .await;
  assert!(
    matches!(
      result,
      ShutdownWait::Finished(ref o)
        if o.full_save_ok == Some(true) && o.exit_class == ShutdownExitClass::Clean
    ),
    "{result:?}"
  );
  assert_eq!(fx.logger.count("shutdown_server_drain_timeout"), 1);
  assert!(calls.load(Ordering::SeqCst) >= 2);
  assert!(fx.worker.is_shutdown());
  assert!(!fx.marker().exists());
}

#[tokio::test]
async fn an_active_scheduled_vacuum_is_interrupted_and_shutdown_stays_prompt() {
  let fx = make_fixture();
  fx.worker
    .submit(|conn| {
      conn.execute_batch(
        "CREATE TABLE filler (id INTEGER PRIMARY KEY, blob BLOB);
         INSERT INTO filler(blob)
         SELECT zeroblob(65536) FROM (
           WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 2048)
           SELECT x FROM c
         );",
      )?;
      Ok(())
    })
    .await
    .expect("seed filler");

  let mut options = fx.options(free_port());
  options.schedule_check_interval = Some(Duration::from_secs(60));
  options.schedule_kickoff = Some(Duration::from_millis(1));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };

  let partial = partial_path_for(&fx.data_dir(), BackupSlot::Daily);
  let wait_started = Instant::now();
  while !partial.exists() {
    assert!(
      wait_started.elapsed() < Duration::from_secs(10),
      "the scheduled backup never started"
    );
    tokio::time::sleep(Duration::from_millis(2)).await;
  }

  let started = Instant::now();
  let result = lifecycle
    .request_shutdown(ShutdownAction::Quit, Lifecycle::default_shutdown_deadline())
    .await;
  let elapsed = started.elapsed();

  assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
  assert!(fx.logger.count("backup_failed") >= 1);
  assert_eq!(fx.logger.count("backup_written"), 0);
  assert!(
    matches!(
      result,
      ShutdownWait::Finished(ref o) if o.full_save_ok == Some(true)
    ),
    "{result:?}"
  );
  assert!(fx.worker.is_shutdown());
}

#[tokio::test]
async fn the_shell_settings_flush_runs_before_the_listener_drain() {
  let fx = make_fixture();
  let events: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));

  let mut options = fx.options(free_port());
  let flush_events = events.clone();
  options.flush_shell_settings = Some(Arc::new(move || {
    let events = flush_events.clone();
    Box::pin(async move {
      tokio::time::sleep(Duration::from_millis(100)).await;
      events.lock().expect("events").push("flush");
      Ok(())
    })
  }));
  let drain_events = events.clone();
  options.stop_accepting = Some(Arc::new(move || {
    let events = drain_events.clone();
    Box::pin(async move {
      events.lock().expect("events").push("drain");
      ListenerStopResult::clean()
    })
  }));

  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  let result = lifecycle
    .request_shutdown(ShutdownAction::Quit, Lifecycle::default_shutdown_deadline())
    .await;
  assert!(matches!(result, ShutdownWait::Finished(_)), "{result:?}");
  assert_eq!(*events.lock().expect("events"), ["flush", "drain"]);
  assert_eq!(fx.logger.count("shutdown_settings_flushed"), 1);
}

#[tokio::test]
async fn a_hanging_shell_settings_flush_is_bounded_and_shutdown_still_closes() {
  let fx = make_fixture();
  let mut options = fx.options(free_port());
  options.flush_shell_settings = Some(Arc::new(|| {
    Box::pin(async {
      tokio::time::sleep(Duration::from_secs(30)).await;
      Ok(())
    })
  }));

  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  let started = Instant::now();
  let result = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_secs(6))
    .await;
  assert!(started.elapsed() < Duration::from_secs(5));
  assert!(
    matches!(
      result,
      ShutdownWait::Finished(ref o) if o.full_save_ok == Some(true)
    ),
    "{result:?}"
  );
  assert_eq!(fx.logger.count("shutdown_settings_flush_timeout"), 1);
  assert!(fx.worker.is_shutdown());
}

#[tokio::test]
async fn a_pending_restore_never_runs_the_shell_settings_flush_early() {
  use rtwiki_lib::features::backup::RestoreGate;

  let fx = make_fixture();
  let gate = RestoreGate::new();
  let mut options = fx.options(free_port());
  options.restore_gate = Some(gate.clone());
  options.backup_gate = Some(BackupGate::with_restore_gate(gate.clone()));
  let flushed = Arc::new(AtomicBool::new(false));
  let flag = flushed.clone();
  options.flush_shell_settings = Some(Arc::new(move || {
    let flag = flag.clone();
    Box::pin(async move {
      flag.store(true, Ordering::SeqCst);
      Ok(())
    })
  }));

  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  let held = gate.acquire().await.expect("restore admitted");
  let pending = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_millis(50))
    .await;
  assert_eq!(pending, ShutdownWait::TimedOut);
  assert_eq!(
    lifecycle.state(),
    ShutdownState::Pending(PendingReason::RestoreSettling)
  );
  assert!(!flushed.load(Ordering::SeqCst));
  drop(held);

  let outcome = tokio::time::timeout(
    Lifecycle::default_shutdown_deadline(),
    lifecycle.wait_for_any_finished(),
  )
  .await
  .expect("shutdown finishes after restore release");
  assert_eq!(outcome.action, ShutdownAction::Quit);
  assert!(flushed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn wait_owners_idle_keeps_worker_open_until_owner_finishes() {
  use rtwiki_lib::features::backup::BackupGate;

  let fx = make_fixture();
  let gate = BackupGate::new();
  let mut options = fx.options(free_port());
  options.restore_gate = Some(gate.restore_gate());
  options.backup_gate = Some(gate.clone());
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());

  let admitted = gate.try_admit_owner().expect("admitted owner");
  let pending = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_millis(350))
    .await;
  assert_eq!(pending, ShutdownWait::TimedOut);
  assert_eq!(
    lifecycle.state(),
    ShutdownState::Pending(PendingReason::BackupDraining)
  );
  assert!(!fx.worker.is_shutdown());
  assert!(fx.marker().exists());
  assert!(gate.is_closed());
  drop(admitted);

  let settled = tokio::time::timeout(Duration::from_secs(5), lifecycle.wait_for_any_finished())
    .await
    .expect("shutdown finishes after backup owner release");
  assert_eq!(settled.full_save_ok, Some(true), "{settled:?}");
  assert_eq!(settled.exit_class, ShutdownExitClass::Clean, "{settled:?}");
  assert!(!fx.marker().exists());
  assert!(fx.worker.is_shutdown());
}
