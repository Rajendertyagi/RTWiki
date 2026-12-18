use super::*;

// ---------------------------------------------------------------------------
// Shutdown
// ---------------------------------------------------------------------------

#[tokio::test]
async fn shutdown_stops_the_schedule_checkpoints_removes_the_marker_and_closes() {
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Durable").await;

  let mut options = fx.options(free_port());
  // Long enough that a kickoff could not have run before shutdown is
  // requested; the assertion is on the stopped schedule, not on timing.
  options.schedule_check_interval = Some(Duration::from_secs(60));
  options.schedule_kickoff = Some(Duration::from_secs(60));
  let stopped_accepting = Arc::new(AtomicBool::new(false));
  let flag = stopped_accepting.clone();
  options.stop_accepting = Some(Arc::new(move || {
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
  assert!(lifecycle.mark_listener_ready());
  assert!(fx.marker().exists());
  assert!(lifecycle.schedule_is_running());

  let started = Instant::now();
  let result = lifecycle
    .request_shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(
    started.elapsed() < TEST_TIMEOUT,
    "shutdown must be bounded: {:?}",
    started.elapsed()
  );
  assert!(
    matches!(
      result,
      ShutdownOutcome::Ok {
        full_save_ok: Some(true)
      }
    ),
    "{result:?}"
  );
  assert!(stopped_accepting.load(Ordering::SeqCst));
  assert!(!fx.marker().exists(), "clean exit removes the marker");
  assert!(fx.worker.is_shutdown());
  assert!(
    !lifecycle.schedule_is_running(),
    "the schedule is stopped first"
  );

  // Clean close: the WAL is checkpointed, and the database opens with its data.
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

  // The strict order: request → stop → save → close DB → marker → complete →
  // logger. The marker removal itself is asserted above.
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
async fn a_failing_listener_stop_is_the_server_stage_and_skips_the_save() {
  let fx = make_fixture();
  let mut options = fx.options(free_port());
  options.stop_accepting = Some(Arc::new(|| {
    Box::pin(async { Err("drain failed".to_string()) })
  }));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  let result = lifecycle
    .request_shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  match result {
    ShutdownOutcome::Failed {
      stage,
      error,
      full_save_ok,
    } => {
      assert_eq!(stage, ShutdownStage::Server);
      assert_eq!(error, "drain failed");
      assert_eq!(full_save_ok, None, "the full save is skipped");
    }
    other => panic!("expected a server-stage failure: {other:?}"),
  }
  // Bun returns before touching the database; the handle is still open.
  assert!(!fx.worker.is_shutdown());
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
  let first = lifecycle.request_shutdown(deadline).await;
  let second = lifecycle.request_shutdown(deadline).await;
  let third = lifecycle.request_shutdown(deadline).await;
  assert_eq!(first, second);
  assert_eq!(second, third);
  // No marker can be created once shutdown began.
  assert!(!lifecycle.mark_listener_ready());
  assert_eq!(fx.logger.count("|shutdown_requested|"), 1);
  assert_eq!(fx.logger.count("|shutdown_complete|"), 1);
  assert_eq!(fx.logger.count("|logger_closed|"), 1);
}

#[tokio::test]
async fn a_shutdown_that_cannot_close_in_time_is_reported_and_keeps_the_marker() {
  let fx = make_fixture();
  let outcome = Lifecycle::start(fx.options(free_port()))
    .await
    .expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());

  // One long job holds the worker past the deadline.
  let worker = fx.worker.clone();
  let slow = tokio::spawn(async move {
    worker
      .submit(|_conn| {
        std::thread::sleep(Duration::from_millis(400));
        Ok(())
      })
      .await
  });
  tokio::time::sleep(Duration::from_millis(20)).await;

  let result = lifecycle.request_shutdown(Duration::from_millis(50)).await;
  match result {
    ShutdownOutcome::Failed {
      stage,
      full_save_ok,
      ..
    } => {
      assert_eq!(stage, ShutdownStage::Database);
      assert_eq!(full_save_ok, Some(false));
    }
    other => panic!("expected a database-stage failure: {other:?}"),
  }
  // A failed close is not a clean exit: the marker must survive so the next
  // run still reports the unclean shutdown.
  assert!(fx.marker().exists());
  let _ = slow.await;
  // Let the detached worker finish draining before the fixture is dropped.
  tokio::time::sleep(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_restore_in_progress_defers_shutdown_until_it_finishes() {
  use rtwiki_lib::features::backup::RestoreGate;

  let fx = make_fixture();
  let gate = RestoreGate::new();
  let mut options = fx.options(free_port());
  options.restore_gate = Some(gate.clone());
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());
  assert!(fx.marker().exists());

  let held = gate.acquire().await;
  let deferred = lifecycle.request_shutdown(Duration::from_millis(50)).await;
  assert_eq!(
    deferred,
    ShutdownOutcome::Deferred {
      restore_in_progress: true
    },
    "a restore holding the gate defers the shutdown"
  );
  // Nothing was stopped or closed under the restore, and the marker stays.
  assert!(!fx.worker.is_shutdown());
  assert!(fx.marker().exists());
  drop(held);

  let outcome = lifecycle
    .request_shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(matches!(outcome, ShutdownOutcome::Ok { .. }), "{outcome:?}");
  assert!(fx.worker.is_shutdown());
}

#[tokio::test]
async fn a_backup_in_flight_is_awaited_and_a_stuck_one_is_reported() {
  use rtwiki_lib::features::backup::BackupGate;

  // Waited: the gate is released while shutdown is waiting.
  let fx = make_fixture();
  let gate = BackupGate::new();
  let mut options = fx.options(free_port());
  options.backup_gate = Some(gate.clone());
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };

  let held = gate.acquire().await;
  let shutdown = async {
    let result = lifecycle
      .request_shutdown(Lifecycle::default_shutdown_deadline())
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
  assert!(
    closed_at >= released_at,
    "the database close waited for the backup gate"
  );
  assert!(matches!(result, ShutdownOutcome::Ok { .. }), "{result:?}");
  assert_eq!(fx.logger.count("shutdown_backup_busy"), 0);

  // Reported: a gate held past the deadline is logged and shutdown still
  // completes, bounded.
  let fx = make_fixture();
  let gate = BackupGate::new();
  let mut options = fx.options(free_port());
  options.backup_gate = Some(gate.clone());
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  let held = gate.acquire().await;
  let result = lifecycle.request_shutdown(Duration::from_millis(50)).await;
  assert!(matches!(result, ShutdownOutcome::Ok { .. }), "{result:?}");
  assert_eq!(fx.logger.count("shutdown_backup_busy"), 1);
  drop(held);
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

  // A second connection holding a read transaction keeps the WAL from being
  // truncated: `wal_checkpoint(TRUNCATE)` reports busy instead of waiting.
  let reader = rusqlite::Connection::open(fx.database_path()).expect("reader");
  reader
    .execute_batch("BEGIN; SELECT count(*) FROM pages;")
    .expect("read transaction");

  let result = lifecycle
    .request_shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  match &result {
    ShutdownOutcome::Ok { full_save_ok } => {
      assert_eq!(
        *full_save_ok,
        Some(false),
        "a busy checkpoint is reported: {result:?}"
      );
    }
    other => panic!("expected a completed shutdown with a busy save: {other:?}"),
  }
  // Not a clean exit: the marker survives so the next start reports it.
  assert!(
    fx.marker().exists(),
    "a busy full save must not count as clean"
  );
  assert!(fx.worker.is_shutdown());
  reader.execute_batch("COMMIT").expect("release the reader");
}
