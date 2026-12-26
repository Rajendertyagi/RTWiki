//! F6 integration tests: complete startup-failure test matrix and
//! production-path lifecycle fault handling (`F1`, `F3`, `F4`, `F6`).
//!
//! Exercises the real production `start_backend`, `Lifecycle`, `DbWorker`,
//! `SharedLogger`, and `ParserWorkerPool` paths across every startup phase:
//! 1. Unwritable directory (phase 2) -> `BackendError::Unwritable`, `Settled`.
//! 2. Missing web assets (phase 3) -> `BackendError::MissingWebAssets`, `Settled`.
//! 3. Interrupted restore leftover (phase 4) -> `BackendError::InterruptedRestore`, `Settled`.
//! 4. Corrupt database at reconciliation (phase 4b) -> `BackendError::InterruptedRestore`, `Settled`.
//! 5. Database worker migration failure (phase 5) -> `BackendError::Database`, `Settled`.
//! 6. Parser reaper init failure (phase 5b) -> `BackendError::Lifecycle`, `Settled`
//!    with DB + logger cleaned up through `fail_startup`.
//! 7. Shutdown requested before bind (phase 7a) -> `CoordinatorOwned(lifecycle)`
//!    until `Quit` closes the logger cleanly.
//! 8. Post-`Lifecycle` occupied-port bind failure (phase 7b) -> `BackendError::PortInUse`
//!    + `CoordinatorOwned(lifecycle)` until `Quit` closes the logger cleanly.
//! 9. Production `Lifecycle` pending listener drain deferral and listener-fault
//!    `Recoverable` (non-`Clean`) classification preserving the clean-exit marker.

mod common;

use axum::http::StatusCode;
use axum::Router;
use rtwiki_lib::core::config::{RuntimePaths, CLEAN_EXIT_MARKER_FILENAME};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::logging::{create_logger, LoggerOptions};
use rtwiki_lib::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
use rtwiki_lib::documents::worker::ParserWorkerPool;
use rtwiki_lib::features::backup::{BackupGate, RestoreGate};
use rtwiki_lib::shell::backend::{
  start_backend, BackendError, BackendOptions, StartupFailureOwnership,
};
use rtwiki_lib::shell::lifecycle::{
  Lifecycle, LifecycleOptions, ListenerStopResult, ShutdownExitClass, ShutdownWait, StartupOutcome,
  StopAccepting,
};
use rtwiki_lib::shell::startup::ExistingInstanceProbe;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const HOST: &str = "127.0.0.1";
const INDEX_HTML: &str =
  "<!DOCTYPE html><html><head><title>RTWiki</title></head><body><div id=\"root\"></div></body></html>";
const DEFAULT_THEME: &str =
  r#"{"schemaVersion":1,"id":"default","name":"Test","primaryColor":"blue"}"#;

fn fixture_paths(temp: &common::TempDir, with_web: bool) -> RuntimePaths {
  let base = temp.join("app");
  std::fs::create_dir_all(base.join("data")).expect("data dir");
  let paths = RuntimePaths::from_base(&base, true);
  if with_web {
    std::fs::create_dir_all(paths.frontend_dist_dir.join("themes")).expect("themes dir");
    std::fs::write(paths.frontend_dist_dir.join("index.html"), INDEX_HTML).expect("index");
    std::fs::write(
      paths.frontend_dist_dir.join("themes").join("default.json"),
      DEFAULT_THEME,
    )
    .expect("theme");
  }
  paths
}

fn test_options(port: u16) -> BackendOptions {
  BackendOptions {
    host: HOST.to_string(),
    port,
    schedule_check_interval: Some(Duration::from_secs(60)),
    schedule_kickoff: Some(Duration::from_secs(60)),
    ..BackendOptions::default()
  }
}

struct HeldPort {
  port: u16,
  stop: Option<tokio::sync::oneshot::Sender<()>>,
  serving: Option<tokio::task::JoinHandle<()>>,
}

impl HeldPort {
  async fn start(status: StatusCode, body: &'static str) -> Self {
    let listener = tokio::net::TcpListener::bind((HOST, 0))
      .await
      .expect("bind held port");
    let port = listener.local_addr().expect("addr").port();
    let app = Router::new().fallback(move || async move { (status, body) });
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(async move {
      axum::serve(listener, app)
        .with_graceful_shutdown(async move {
          let _ = stopped.await;
        })
        .await
        .expect("serve held port");
    });
    Self {
      port,
      stop: Some(stop),
      serving: Some(serving),
    }
  }

  async fn stop(mut self) {
    if let Some(tx) = self.stop.take() {
      let _ = tx.send(());
    }
    if let Some(handle) = self.serving.take() {
      let _ = handle.await;
    }
  }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn startup_failure_matrix_pre_lifecycle_phases_settle_cleanly() {
  // Phase 2: unwritable data directory (blocked by a regular file).
  {
    let temp = common::TempDir::new();
    let base = temp.join("app");
    std::fs::create_dir_all(&base).expect("base");
    let paths = RuntimePaths::from_base(&base, true);
    std::fs::write(&paths.data_dir, "file blocking data dir").expect("blocker file");
    let failure = match start_backend(&paths, test_options(0)).await {
      Ok(_) => panic!("unwritable data dir must fail"),
      Err(f) => f,
    };
    assert!(
      matches!(failure.error, BackendError::Unwritable { .. }),
      "expected Unwritable, got {:?}",
      failure.error
    );
    assert!(matches!(
      failure.ownership,
      StartupFailureOwnership::Settled
    ));
  }

  // Phase 3: missing web assets (logger created and closed cleanly, no DB opened).
  {
    let temp = common::TempDir::new();
    let paths = fixture_paths(&temp, false);
    let failure = match start_backend(&paths, test_options(0)).await {
      Ok(_) => panic!("missing web assets must fail"),
      Err(f) => f,
    };
    assert!(
      matches!(failure.error, BackendError::MissingWebAssets(_)),
      "expected MissingWebAssets, got {:?}",
      failure.error
    );
    assert!(matches!(
      failure.ownership,
      StartupFailureOwnership::Settled
    ));
    assert!(!paths.database_path.exists());
    assert!(!paths.data_dir.join(CLEAN_EXIT_MARKER_FILENAME).exists());
  }

  // Phase 4: interrupted restore leftover (pre-restore copy with missing live DB).
  {
    let temp = common::TempDir::new();
    let paths = fixture_paths(&temp, true);
    std::fs::write(
      paths
        .data_dir
        .join("rtwiki.pre-restore-2026-12-22T00-00-00-000Zrtwiki.sqlite"),
      b"preserved",
    )
    .expect("leftover");
    let failure = match start_backend(&paths, test_options(0)).await {
      Ok(_) => panic!("interrupted restore leftover must fail"),
      Err(f) => f,
    };
    assert!(
      matches!(failure.error, BackendError::InterruptedRestore(_)),
      "expected InterruptedRestore, got {:?}",
      failure.error
    );
    assert!(matches!(
      failure.ownership,
      StartupFailureOwnership::Settled
    ));
    assert!(!paths.database_path.exists());
  }

  // Phase 4b: corrupt database file fails startup reconciliation closed and settles logger cleanly.
  {
    let temp = common::TempDir::new();
    let paths = fixture_paths(&temp, true);
    std::fs::write(&paths.database_path, b"not a valid sqlite database").expect("corrupt db");
    let failure = match start_backend(&paths, test_options(0)).await {
      Ok(_) => panic!("corrupt db must fail"),
      Err(f) => f,
    };
    assert!(
      matches!(failure.error, BackendError::InterruptedRestore(_)),
      "expected InterruptedRestore for unreadable/corrupt DB at reconciliation, got {:?}",
      failure.error
    );
    assert!(matches!(
      failure.ownership,
      StartupFailureOwnership::Settled
    ));
    assert!(!paths.data_dir.join(CLEAN_EXIT_MARKER_FILENAME).exists());
  }

  // Phase 5: valid SQLite file with malformed `_migrations` schema passes Phase 4/4b
  // reconciliation and fails inside `DbWorker::start`, settling logger cleanly.
  {
    let temp = common::TempDir::new();
    let paths = fixture_paths(&temp, true);
    {
      let conn = rusqlite::Connection::open(&paths.database_path).expect("create sqlite db");
      conn
        .execute_batch("CREATE TABLE _migrations (wrong_col INTEGER);")
        .expect("seed malformed _migrations table");
    }
    let failure = match start_backend(&paths, test_options(0)).await {
      Ok(_) => panic!("malformed _migrations table must fail DbWorker::start"),
      Err(f) => f,
    };
    assert!(
      matches!(failure.error, BackendError::Database(_)),
      "expected BackendError::Database from Phase 5 DbWorker::start, got {:?}",
      failure.error
    );
    assert!(matches!(
      failure.ownership,
      StartupFailureOwnership::Settled
    ));
    assert!(!paths.data_dir.join(CLEAN_EXIT_MARKER_FILENAME).exists());
  }

  // Phase 5b: parser reaper thread initialization failure propagates through
  // `fail_startup`, closing the opened DbWorker and logger cleanly (`F4`).
  {
    let temp = common::TempDir::new();
    let paths = fixture_paths(&temp, true);
    let mut options = test_options(0);
    options.parser_pool_init = Some(Arc::new(|| {
      Err("spawn parser worker reaper thread: simulated failure".to_string())
    }));
    let failure = match start_backend(&paths, options).await {
      Ok(_) => panic!("parser reaper init failure must fail startup"),
      Err(f) => f,
    };
    assert!(
      matches!(
        &failure.error,
        BackendError::Lifecycle(msg) if msg.contains("reaper thread")
      ),
      "expected Lifecycle reaper init error, got {:?}",
      failure.error
    );
    assert!(
      matches!(failure.ownership, StartupFailureOwnership::Settled),
      "pre-Lifecycle parser reaper failure must settle DB + logger cleanly"
    );
    assert!(!paths.data_dir.join(CLEAN_EXIT_MARKER_FILENAME).exists());
  }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn startup_shutdown_requested_before_bind_preserves_coordinator_ownership() {
  let temp = common::TempDir::new();
  let paths = fixture_paths(&temp, true);
  let intent = Arc::new(ShutdownIntent::new());
  intent.request(ShutdownAction::StopServer);

  let mut options = test_options(0);
  options.shutdown_intent = Some(intent);

  let failure = match start_backend(&paths, options).await {
    Ok(_) => panic!("pre-requested shutdown must abort startup before bind"),
    Err(f) => f,
  };
  assert!(
    matches!(
      &failure.error,
      BackendError::Lifecycle(msg) if msg.contains("Shutdown requested during backend startup")
    ),
    "unexpected error: {:?}",
    failure.error
  );
  let lifecycle = match failure.ownership {
    StartupFailureOwnership::CoordinatorOwned(lifecycle) => lifecycle,
    _ => panic!("expected CoordinatorOwned after post-Lifecycle startup abort"),
  };
  let wait = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_secs(10))
    .await;
  match wait {
    ShutdownWait::Finished(outcome) => {
      assert_eq!(outcome.action, ShutdownAction::Quit);
      assert_eq!(outcome.exit_class, ShutdownExitClass::Clean);
    }
    other => panic!("expected Quit to close logger cleanly, got {other:?}"),
  }
  assert!(!paths.data_dir.join(CLEAN_EXIT_MARKER_FILENAME).exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn startup_bind_failure_preserves_coordinator_ownership_until_quit_closes_logger() {
  let temp = common::TempDir::new();
  let paths = fixture_paths(&temp, true);

  let foreign = HeldPort::start(StatusCode::NOT_FOUND, "not rtwiki").await;
  let failure = match start_backend(&paths, test_options(foreign.port)).await {
    Ok(_) => panic!("occupied port must fail startup"),
    Err(failure) => failure,
  };
  assert!(
    matches!(failure.error, BackendError::PortInUse { port, .. } if port == foreign.port),
    "unexpected error: {:?}",
    failure.error
  );

  // `Finished(StopServer)` settled DB/parser, but logger remains open until
  // `Quit` is explicitly requested on the retained coordinator (`F3`).
  let lifecycle = match failure.ownership {
    StartupFailureOwnership::CoordinatorOwned(lifecycle) => lifecycle,
    _ => panic!("expected CoordinatorOwned after post-Lifecycle bind failure"),
  };

  let wait = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_secs(10))
    .await;
  match wait {
    ShutdownWait::Finished(outcome) => {
      assert_eq!(outcome.action, ShutdownAction::Quit);
      assert_eq!(outcome.exit_class, ShutdownExitClass::Clean);
    }
    other => panic!("expected Quit to close logger cleanly, got {other:?}"),
  }
  assert!(
    !paths.data_dir.join(CLEAN_EXIT_MARKER_FILENAME).exists(),
    "failed bind must leave no clean-exit marker"
  );

  foreign.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn production_lifecycle_defers_pending_listener_and_classifies_listener_fault_non_clean() {
  let temp = common::TempDir::new();
  let data_dir = temp.join("data");
  let log_dir = temp.join("logs");
  std::fs::create_dir_all(&data_dir).expect("data dir");
  std::fs::create_dir_all(&log_dir).expect("log dir");

  let db_path = data_dir.join("rtwiki.sqlite");
  let logger = create_logger(log_dir.join("rtwiki.log"), LoggerOptions::default());
  let worker = Arc::new(
    DbWorker::start(db_path, data_dir.join("attachments"), logger.clone())
      .await
      .expect("start real DbWorker"),
  );
  let parser_pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
  let release_rx = Arc::new(tokio::sync::Mutex::new(Some(release_rx)));
  let stop_accepting: StopAccepting = Arc::new(move || {
    let release_rx = Arc::clone(&release_rx);
    Box::pin(async move {
      if let Some(rx) = release_rx.lock().await.take() {
        let _ = rx.await;
      }
      ListenerStopResult::failed("simulated production listener drain failure")
    })
  });

  let mut opts = LifecycleOptions::new(data_dir.clone(), Arc::clone(&worker), logger, HOST, 0);
  opts.existing_instance_probe = Some(ExistingInstanceProbe::Free);
  opts.schedule_check_interval = Some(Duration::from_secs(60));
  opts.schedule_kickoff = Some(Duration::from_secs(60));
  opts.stop_accepting = Some(stop_accepting);
  opts.parser_in_flight_rx = Some(parser_pool.subscribe_in_flight());
  opts.retire_parser_pool = Some({
    let pool = Arc::clone(&parser_pool);
    Arc::new(move |timeout| {
      let pool = Arc::clone(&pool);
      Box::pin(async move { pool.retire(timeout).await })
    })
  });
  let restore_gate = RestoreGate::new();
  opts.backup_gate = Some(BackupGate::with_restore_gate(restore_gate.clone()));
  opts.restore_gate = Some(restore_gate);

  let lifecycle = match Lifecycle::start(opts).await.expect("lifecycle starts") {
    StartupOutcome::Started { lifecycle, .. } => *lifecycle,
    StartupOutcome::ExistingInstance { url } => panic!("unexpected existing instance: {url}"),
  };
  lifecycle.mark_listener_ready();
  let marker = data_dir.join(CLEAN_EXIT_MARKER_FILENAME);
  assert!(marker.exists(), "clean-exit marker written when ready");

  // While the listener stop hook is blocked, shutdown stays Pending and does
  // NOT remove the clean-exit marker or close the database prematurely.
  let pending = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_millis(50))
    .await;
  assert!(
    matches!(pending, ShutdownWait::TimedOut),
    "blocked listener stop must remain pending (caller wait times out), got {pending:?}"
  );
  assert!(
    marker.exists(),
    "clean-exit marker must remain on disk while shutdown is Pending"
  );

  // Release the listener stop hook with a failure: coordinator finishes DB and
  // parser retirement (including confirmed persistent reaper termination),
  // classifies exit as Recoverable (never Clean), and keeps the clean-exit marker.
  release_tx.send(()).expect("release listener stop hook");
  let finished = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_secs(10))
    .await;
  match finished {
    ShutdownWait::Finished(outcome) => {
      assert_eq!(outcome.action, ShutdownAction::Quit);
      assert_eq!(
        outcome.exit_class,
        ShutdownExitClass::Recoverable,
        "listener drain error must prevent Clean exit classification: {outcome:?}"
      );
      assert!(
        outcome.detail.is_some(),
        "listener failure detail should be recorded"
      );
    }
    other => panic!("expected Finished(Recoverable), got {other:?}"),
  }
  assert!(worker.is_shutdown(), "DbWorker still closed cleanly");
  assert!(
    parser_pool.is_reaper_terminated(),
    "persistent parser reaper thread confirmed terminated"
  );
  assert!(parser_pool.is_fully_retired(), "ParserWorkerPool retired");
  assert!(
    marker.exists(),
    "non-Clean exit must preserve clean-exit marker for next-run reporting"
  );
}
