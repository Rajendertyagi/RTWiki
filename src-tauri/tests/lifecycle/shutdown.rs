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
  // An idle shutdown (no backup, no restore, no drain) finishes well inside
  // the default budget rather than anywhere near it.
  assert!(
    started.elapsed() < Duration::from_secs(3),
    "an idle shutdown is prompt: {:?}",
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

  // One long job holds the worker past the deadline. It is released only
  // after the shutdown's bounded close has given up, so no sleep has to guess
  // when the job started.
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
  release_tx.send(()).expect("release the held job");
  let _ = slow.await;
  // The timed-out close was detached; a second close joins its completion
  // deterministically instead of sleeping and hoping the drain finished.
  let close = fx.worker.close(Duration::from_secs(10)).await;
  assert!(close.closed, "{close:?}");
}

#[tokio::test]
async fn a_restore_in_progress_defers_shutdown_until_it_finishes() {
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
  // The deferred attempt reopens admission (the desktop quit latch is reset
  // to match) and the admitted restore keeps its permit.
  assert_eq!(gate.admission(), RestoreAdmission::Running);
  assert!(gate.is_restore_in_progress());
  drop(held);

  let outcome = lifecycle
    .request_shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(matches!(outcome, ShutdownOutcome::Ok { .. }), "{outcome:?}");
  assert!(fx.worker.is_shutdown());
  // The sequence ran: admission is terminal and never reopens.
  assert_eq!(gate.admission(), RestoreAdmission::Stopped);
  let refused = gate
    .acquire()
    .await
    .expect_err("no restore can enter a stopped gate");
  assert_eq!(refused.admission, RestoreAdmission::Stopped);
}

/// P1.2: a shutdown that has closed admission refuses a new restore while it
/// is stopping the listener - it is not queued to run after the idle check.
#[tokio::test]
async fn a_shutdown_that_closed_admission_refuses_a_new_restore() {
  use rtwiki_lib::features::backup::{RestoreAdmission, RestoreGate};

  let fx = make_fixture();
  let gate = RestoreGate::new();
  let mut options = fx.options(free_port());
  options.restore_gate = Some(gate.clone());
  options.backup_gate = Some(BackupGate::with_restore_gate(gate.clone()));
  // The drain pauses the shutdown inside its sequence: admission is already
  // closed and committed when the test tries to start a restore.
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
      Ok(())
    })
  }));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };

  let shutdown = lifecycle.request_shutdown(Duration::from_secs(5));
  let drive = async {
    entered_rx.await.expect("the drain started");
    assert_eq!(
      gate.admission(),
      RestoreAdmission::Stopped,
      "the sequence has begun: admission is terminal"
    );
    let refused = gate
      .acquire()
      .await
      .expect_err("a new restore is refused, not queued");
    assert_eq!(refused.admission, RestoreAdmission::Stopped);
    let _ = release_tx.send(());
  };
  let (result, ()) = tokio::join!(shutdown, drive);
  assert!(matches!(result, ShutdownOutcome::Ok { .. }), "{result:?}");
}

/// P1.2: a restore admitted before the shutdown quiesces is waited for (with a
/// long enough deadline the shutdown does not defer), and nothing closes
/// while it holds its permit.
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
  let shutdown = lifecycle.request_shutdown(Duration::from_secs(5));
  let release = async {
    tokio::time::timeout(Duration::from_secs(5), async {
      while gate.admission() != RestoreAdmission::Stopped {
        tokio::task::yield_now().await;
      }
    })
    .await
    .expect("the shutdown closed admission");
    assert!(
      !fx.worker.is_shutdown(),
      "the database must not close under an admitted restore"
    );
    drop(held);
  };
  let (result, ()) = tokio::join!(shutdown, release);
  assert!(matches!(result, ShutdownOutcome::Ok { .. }), "{result:?}");
  assert!(fx.worker.is_shutdown());
}

#[tokio::test]
async fn a_backup_in_flight_is_awaited_and_a_stuck_one_is_reported() {
  use rtwiki_lib::features::backup::BackupGate;

  // Waited: the gate is released while shutdown is waiting.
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

  // Group B (`R8-6`): a backup gate held past the pre-close deadline defers
  // shutdown BEFORE committing or stopping any subsystem (listener, settings
  // flush, schedule, DB), cleanly reopens backup admission on barrier drop,
  // and keeps the clean-exit marker in place. Once the held backup releases,
  // a retry commits and completes cleanly.
  let fx = make_fixture();
  let gate = BackupGate::new();
  let flushed = Arc::new(AtomicBool::new(false));
  let stopped_accepting = Arc::new(AtomicBool::new(false));
  let mut options = fx.options(free_port());
  options.restore_gate = Some(gate.restore_gate());
  options.backup_gate = Some(gate.clone());
  let flushed_hook = Arc::clone(&flushed);
  options.flush_shell_settings = Some(Arc::new(move || {
    let flushed_hook = Arc::clone(&flushed_hook);
    Box::pin(async move {
      flushed_hook.store(true, Ordering::SeqCst);
      Ok(())
    })
  }));
  let stop_hook = Arc::clone(&stopped_accepting);
  options.stop_accepting = Some(Arc::new(move || {
    let stop_hook = Arc::clone(&stop_hook);
    Box::pin(async move {
      stop_hook.store(true, Ordering::SeqCst);
      Ok(())
    })
  }));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());
  let held = gate.acquire().await;
  let deferred = lifecycle.request_shutdown(Duration::from_millis(250)).await;
  assert_eq!(fx.logger.count("shutdown_backup_busy"), 1);
  assert!(
    matches!(
      deferred,
      ShutdownOutcome::Deferred {
        restore_in_progress: false
      }
    ),
    "{deferred:?}"
  );
  assert!(
    !fx.worker.is_shutdown(),
    "deferring on a busy backup must keep the database worker open"
  );
  assert!(
    fx.marker().exists(),
    "a deferred shutdown must keep the clean-exit marker"
  );
  assert!(
    !flushed.load(Ordering::SeqCst),
    "a deferred shutdown must not flush settings or stop subsystems"
  );
  assert!(
    !stopped_accepting.load(Ordering::SeqCst),
    "a deferred shutdown must not stop the HTTP listener"
  );
  assert!(
    !gate.is_closed(),
    "dropping an uncommitted BackupShutdownBarrier cleanly reopens backup admission"
  );
  assert!(
    gate.try_admit_owner().is_some(),
    "backup admission is usable again after a pre-commit deferral"
  );
  drop(held);

  // Retry after the backup releases: commits, stops subsystems, closes, and clears the marker.
  let result = lifecycle.request_shutdown(Duration::from_secs(2)).await;
  assert!(
    matches!(
      result,
      ShutdownOutcome::Ok {
        full_save_ok: Some(true)
      }
    ),
    "{result:?}"
  );
  assert!(
    gate.is_closed(),
    "committed shutdown permanently closes backup admission"
  );
  assert!(flushed.load(Ordering::SeqCst));
  assert!(stopped_accepting.load(Ordering::SeqCst));
  assert!(!fx.marker().exists(), "a clean close removes the marker");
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

// ---------------------------------------------------------------------------
// One shutdown budget
// ---------------------------------------------------------------------------

/// Records the instant it is dropped, so a test can time a stage that the
/// shared budget may cancel as well as one that completes.
struct RecordOnDrop(Arc<Mutex<Option<Instant>>>);

impl Drop for RecordOnDrop {
  fn drop(&mut self) {
    *self.0.lock().expect("drain time") = Some(Instant::now());
  }
}

/// One budget for the whole sequence: a stage that spends it leaves only the
/// remainder for the next, so the total stays near the deadline instead of
/// growing by a full deadline per stage. The stages before the close are also
/// capped, so the close always keeps its reserved share.
///
/// The budget is 2 s rather than the 400 ms this test once used. The property
/// is the *split* (40% before the close, 60% reserved for it), which scales
/// with the budget, but the close is real work on a real thread: a 240 ms
/// reserve is smaller than the worker's own bounded shutdown steps (a
/// `PRAGMA optimize` with a 250 ms busy timeout, then the checkpoint) and was
/// measured timing out on a loaded CI runner while its sibling test passed
/// with an even smaller reserve. Production reserves 3 s of its 5 s default
/// for exactly this reason, so 240 ms was stricter than the product it
/// describes. At 2 s the close keeps 1.2 s, and an idle close still takes
/// milliseconds.
#[tokio::test]
async fn one_budget_covers_every_shutdown_stage() {
  let budget = Duration::from_secs(2);
  let fx = make_fixture();
  let mut options = fx.options(free_port());
  // The settings flush never finishes on its own, so only the pre-close cap
  // can end it: the premise (the pre-close share is spent) does not depend on
  // how fast the runner schedules a sleep. It records when it ended
  // (completed or cancelled) so the subsequent listener drain timeout can be
  // measured on its own.
  let flush_finished: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
  let recorded = flush_finished.clone();
  options.flush_shell_settings = Some(Arc::new(move || {
    let recorded = recorded.clone();
    Box::pin(async move {
      let _record = RecordOnDrop(recorded);
      tokio::time::sleep(Duration::from_secs(10)).await;
      Ok(())
    })
  }));
  options.stop_accepting = Some(Arc::new(|| {
    Box::pin(async {
      tokio::time::sleep(Duration::from_secs(10)).await;
      Ok(())
    })
  }));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());

  let result = lifecycle.request_shutdown(budget).await;

  // The settings flush spent the whole pre-close share, so the listener drain
  // gets ~0; a fresh deadline for every stage would give it another share.
  let flushed_at = flush_finished
    .lock()
    .expect("flush time")
    .expect("the flush ran");
  let drain_timeout_at = fx
    .logger
    .at("shutdown_server_drain_timeout")
    .expect("the listener drain timeout was reported");
  let after_flush = drain_timeout_at.duration_since(flushed_at);
  assert!(
    after_flush < Duration::from_millis(250),
    "one shared budget, not one per stage: {after_flush:?}"
  );
  assert_eq!(fx.logger.count("shutdown_settings_flush_timeout"), 1);
  assert_eq!(fx.logger.count("shutdown_server_drain_timeout"), 1);
  // The close kept its reserved 60% share of the budget and closed cleanly.
  assert!(
    matches!(
      result,
      ShutdownOutcome::Ok {
        full_save_ok: Some(true)
      }
    ),
    "{result:?}"
  );
  assert!(!fx.marker().exists(), "a clean close removes the marker");
  assert!(fx.worker.is_shutdown());
}

/// Regression: a listener drain that spends the whole deadline must not
/// starve the database close. The pre-close stages are capped to a share of
/// the budget, so the close keeps its reserved time and still checkpoints and
/// closes an idle worker.
#[tokio::test]
async fn a_drain_that_spends_the_whole_deadline_still_closes_the_database() {
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Durable").await;

  // 2 s, not a few hundred milliseconds: the property is the 40/60 split, which
  // scales with the budget, while the close's own bounded steps (a 250 ms
  // `PRAGMA optimize` busy timeout, then the checkpoint) do not. A 180 ms reserve
  // was therefore stricter than the product it describes and could time out on a
  // loaded runner; production reserves 3 s of its 5 s default for the close. At
  // 2 s the close keeps 1.2 s, and an idle close still takes milliseconds.
  let deadline = Duration::from_secs(2);
  let mut options = fx.options(free_port());
  options.stop_accepting = Some(Arc::new(move || {
    Box::pin(async move {
      // Longer than the deadline: only the pre-close cap can end this.
      tokio::time::sleep(deadline + Duration::from_secs(1)).await;
      Ok(())
    })
  }));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());

  let started = Instant::now();
  let result = lifecycle.request_shutdown(deadline).await;
  let elapsed = started.elapsed();

  assert!(
    matches!(
      result,
      ShutdownOutcome::Ok {
        full_save_ok: Some(true)
      }
    ),
    "the reserved close budget must still checkpoint and close: {result:?}"
  );
  assert!(fx.worker.is_shutdown());
  assert!(!fx.marker().exists(), "a clean close removes the marker");
  assert!(
    elapsed < deadline + Duration::from_millis(250),
    "still bounded by the one deadline: {elapsed:?}"
  );
}

/// An in-flight scheduled backup is interrupted while shutdown waits for the
/// schedule: without the interrupt the wait would last until the VACUUM
/// finished on its own (or the whole budget ran out) before the database
/// could be closed.
#[tokio::test]
async fn an_active_scheduled_vacuum_is_interrupted_and_shutdown_stays_prompt() {
  let fx = make_fixture();
  // Enough data that the VACUUM outlives the handshake below by a wide
  // margin (~2 ms per MB measured): the test proves the interrupt, not a
  // fast vacuum.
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
  // The scheduled backup and lifecycle share the fixture's isolated
  // `BackupGate`, so shutdown interrupts the VACUUM without contending with
  // parallel lifecycle tests.
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };

  // The `.partial` output file appears when VACUUM INTO starts, which is
  // after the interrupt handle is registered.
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
    .request_shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  let elapsed = started.elapsed();

  assert!(
    elapsed < Duration::from_secs(3),
    "the VACUUM must be interrupted, not awaited: {elapsed:?}"
  );
  // The interrupted run is reported through the ordinary failure path, and
  // no backup was written from a VACUUM the shutdown cut short.
  assert!(
    fx.logger.count("backup_failed") >= 1,
    "{:?}",
    fx.logger.lines()
  );
  assert_eq!(fx.logger.count("backup_written"), 0);
  assert!(
    matches!(
      result,
      ShutdownOutcome::Ok {
        full_save_ok: Some(true)
      }
    ),
    "{result:?}"
  );
  assert!(fx.worker.is_shutdown());
}

// ---------------------------------------------------------------------------
// Shell settings flush (P1.3)
// ---------------------------------------------------------------------------

/// The shell's final settings write is awaited after the restore barrier
/// commits and before the listener drain, and shutdown does not proceed until
/// it finished.
#[tokio::test]
async fn the_shell_settings_flush_runs_before_the_listener_drain() {
  let fx = make_fixture();
  let events: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));

  let mut options = fx.options(free_port());
  let flush_events = events.clone();
  options.flush_shell_settings = Some(Arc::new(move || {
    let events = flush_events.clone();
    Box::pin(async move {
      // A real DB write takes time; the drain must wait for it.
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
      Ok(())
    })
  }));

  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  let result = lifecycle
    .request_shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(matches!(result, ShutdownOutcome::Ok { .. }), "{result:?}");
  assert_eq!(
    *events.lock().expect("events"),
    ["flush", "drain"],
    "the flush must finish before the listener drain starts"
  );
  assert_eq!(fx.logger.count("shutdown_settings_flushed"), 1);
}

/// A flush that never returns is bounded by the shared pre-close budget,
/// logged as a warning, and shutdown still closes the database.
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
  let result = lifecycle.request_shutdown(Duration::from_secs(1)).await;
  assert!(
    started.elapsed() < Duration::from_secs(2),
    "the hanging flush is bounded: {:?}",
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
  assert_eq!(fx.logger.count("shutdown_settings_flush_timeout"), 1);
  assert!(fx.worker.is_shutdown());
}

/// A restore still swapping the database defers the whole shutdown: the shell
/// settings flush must never run against a database a restore owns.
#[tokio::test]
async fn a_deferred_shutdown_never_runs_the_shell_settings_flush() {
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
  let deferred = lifecycle.request_shutdown(Duration::from_millis(50)).await;
  assert!(
    matches!(deferred, ShutdownOutcome::Deferred { .. }),
    "{deferred:?}"
  );
  assert!(
    !flushed.load(Ordering::SeqCst),
    "a deferred shutdown must not run the flush"
  );
  drop(held);

  // A later attempt completes and does run the hook.
  let result = lifecycle
    .request_shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(matches!(result, ShutdownOutcome::Ok { .. }), "{result:?}");
  assert!(flushed.load(Ordering::SeqCst));
}

/// Group B: an admitted backup owner still finishing post-lease bookkeeping
/// (even when the backup lease itself is free) defers shutdown without closing
/// `DbWorker`, and a retry once the owner finishes closes cleanly.
#[tokio::test]
async fn wait_owners_idle_times_out_without_closing_worker_and_retries_cleanly() {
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

  // Hold ONLY an admitted owner guard (not the file lease) to represent
  // post-lease scheduled bookkeeping (`record_backup_run`).
  let admitted = gate.try_admit_owner().expect("admitted owner");
  let deferred = lifecycle.request_shutdown(Duration::from_millis(120)).await;
  assert_eq!(fx.logger.count("shutdown_backup_busy"), 1);
  assert!(
    matches!(
      deferred,
      ShutdownOutcome::Deferred {
        restore_in_progress: false
      }
    ),
    "{deferred:?}"
  );
  assert!(
    !fx.worker.is_shutdown(),
    "wait_owners_idle timeout must not close DbWorker"
  );
  assert!(fx.marker().exists(), "deferred shutdown keeps the marker");
  assert!(
    !gate.is_closed(),
    "uncommitted BackupShutdownBarrier reopens admission on deferral"
  );
  drop(admitted);

  let retry = lifecycle.request_shutdown(Duration::from_secs(2)).await;
  assert!(
    matches!(
      retry,
      ShutdownOutcome::Ok {
        full_save_ok: Some(true)
      }
    ),
    "{retry:?}"
  );
  assert!(gate.is_closed());
  assert!(!fx.marker().exists());
  assert!(fx.worker.is_shutdown());
}
