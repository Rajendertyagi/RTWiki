//! F6 integration tests: production-path lifecycle and startup-cleanup fault
//! handling (`F1`, `F3`, `F6`).
//!
//! Exercises the real production `start_backend`, `Lifecycle`, `DbWorker`,
//! `SharedLogger`, and `ParserWorkerPool` paths (no mocks):
//! 1. Post-`Lifecycle` startup bind failure preserves `CoordinatorOwned`
//!    ownership across `Finished(StopServer)` until `Quit` closes the logger.
//! 2. A blocking listener drain holds `Lifecycle::request_shutdown` in
//!    `Pending` without removing the clean-exit marker, and a listener fault
//!    surfaces as non-`Clean` (`Recoverable`) while preserving the marker.

mod common;

use axum::http::StatusCode;
use axum::Router;
use rtwiki_lib::core::config::{RuntimePaths, CLEAN_EXIT_MARKER_FILENAME};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::logging::{create_logger, LoggerOptions};
use rtwiki_lib::core::shutdown_intent::ShutdownAction;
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
async fn startup_bind_failure_preserves_coordinator_ownership_until_quit_closes_logger() {
  let temp = common::TempDir::new();
  let base = temp.join("app");
  std::fs::create_dir_all(base.join("data")).expect("data dir");
  let paths = RuntimePaths::from_base(&base, true);
  std::fs::create_dir_all(paths.frontend_dist_dir.join("themes")).expect("themes dir");
  std::fs::write(paths.frontend_dist_dir.join("index.html"), INDEX_HTML).expect("index");
  std::fs::write(
    paths.frontend_dist_dir.join("themes").join("default.json"),
    DEFAULT_THEME,
  )
  .expect("theme");

  let foreign = HeldPort::start(StatusCode::NOT_FOUND, "not rtwiki").await;
  let options = BackendOptions {
    host: HOST.to_string(),
    port: foreign.port,
    schedule_check_interval: Some(Duration::from_secs(60)),
    schedule_kickoff: Some(Duration::from_secs(60)),
    ..BackendOptions::default()
  };

  let failure = match start_backend(&paths, options).await {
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
    other => panic!(
      "expected CoordinatorOwned after post-Lifecycle bind failure, got {}",
      match other {
        StartupFailureOwnership::Settled => "Settled",
        StartupFailureOwnership::CoordinatorOwned(_) => "CoordinatorOwned",
        StartupFailureOwnership::Unsettled(_) => "Unsettled",
      }
    ),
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
  let attachments_dir = data_dir.join("attachments");
  std::fs::create_dir_all(&attachments_dir).expect("attachments dir");
  let logger = create_logger(log_dir.join("rtwiki.log"), LoggerOptions::default());
  let worker = Arc::new(
    DbWorker::start(db_path, attachments_dir, logger.clone())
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
  // parser retirement, classifies exit as Recoverable (never Clean), and keeps
  // the clean-exit marker so the next startup reports the unclean shutdown.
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
  assert!(parser_pool.is_fully_retired(), "ParserWorkerPool retired");
  assert!(
    marker.exists(),
    "non-Clean exit must preserve clean-exit marker for next-run reporting"
  );
}
