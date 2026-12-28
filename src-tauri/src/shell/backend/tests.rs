use super::startup_cleanup::ensure_writable_dir;
use super::*;
use std::time::Duration;

#[test]
fn unwritable_directory_is_reported_with_its_path() {
  // A file where the directory belongs makes create_dir_all fail.
  let base = std::env::temp_dir().join(format!("rtwiki-writable-test-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&base).expect("base");
  let blocked = base.join("data");
  std::fs::write(&blocked, "not a directory").expect("file");
  let error = ensure_writable_dir(&blocked).expect_err("must refuse");
  match error {
    BackendError::Unwritable { path, .. } => assert_eq!(path, blocked),
    other => panic!("expected Unwritable, got {other}"),
  }
  let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn writable_directory_is_accepted_and_the_probe_is_removed() {
  let dir = std::env::temp_dir().join(format!("rtwiki-writable-ok-{}", uuid::Uuid::new_v4()));
  ensure_writable_dir(&dir).expect("writable");
  assert!(dir.is_dir());
  let leftovers: Vec<_> = std::fs::read_dir(&dir)
    .expect("read")
    .filter_map(Result::ok)
    .map(|entry| entry.file_name())
    .collect();
  assert!(
    leftovers.is_empty(),
    "probe file must be removed: {leftovers:?}"
  );
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn port_in_use_message_is_buns_exact_text() {
  let message = BackendError::PortInUse { port: 8080 }.to_string();
  assert!(message.starts_with("Failed to start server: port 8080 is already in use."));
  assert!(message.contains("RTWiki.exe --port <other-port>"));
  assert!(message.contains("If another copy of RTWiki is already running, close it first."));
  assert!(message.ends_with("RTWiki has stopped."));
}

#[tokio::test]
async fn the_listener_stop_drains_asynchronously_and_is_idempotent() {
  use super::listener::ListenerControl;

  let control = ListenerControl::new("127.0.0.1");
  let router = axum::Router::new().route("/health", axum::routing::get(|| async { "ok" }));
  let port = control.start(0, router).await.expect("bind");
  assert!(control.is_listening());
  assert_eq!(control.current_port(), Some(port));

  assert!(
    control.stop(Duration::from_secs(5)).await.settled,
    "the serve task drains and signals completion"
  );
  assert!(!control.is_listening());
  // Stopping again is a no-op success.
  assert!(control.stop(Duration::from_secs(5)).await.settled);
}

/// The bind goes through tokio's `(host, port)` resolution now: a taken port
/// must still surface as `AddrInUse`, which is exactly what `start_backend`
/// maps to Bun's "port is already in use" message.
#[tokio::test]
async fn an_occupied_port_is_reported_as_addr_in_use() {
  use super::listener::ListenerControl;

  let first = ListenerControl::new("127.0.0.1");
  let router = axum::Router::new().route("/health", axum::routing::get(|| async { "ok" }));
  let port = first.start(0, router.clone()).await.expect("first bind");

  let second = ListenerControl::new("127.0.0.1");
  let error = second
    .start(port, router)
    .await
    .expect_err("the port is taken by the first listener");
  assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);

  assert!(first.stop(Duration::from_secs(5)).await.settled);
}

/// P1.4/P2.1: the lifecycle's outer timeout can cancel the `stop_accepting`
/// future. When that hook is the real listener drain, the serve task must stay
/// owned after the cancellation and a later stop must settle it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_listener_drain_stays_owned_through_the_lifecycle() {
  use super::listener::ListenerControl;
  use crate::core::db::DbWorker;
  use crate::core::logging::create_console_logger;
  use crate::features::backup::RestoreGate;
  use crate::shell::lifecycle::{Lifecycle, LifecycleOptions, StartupOutcome};
  use axum::routing::get;
  use std::sync::Arc;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};
  use tokio::sync::{mpsc, watch};

  let base = std::env::temp_dir().join(format!("rtwiki-lifecycle-drain-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&base).expect("base dir");
  let worker = Arc::new(
    DbWorker::start_blocking(base.join("rtwiki.sqlite"), create_console_logger())
      .expect("worker starts"),
  );

  // A handler that signals it started and waits for the test to release it.
  let (entered_tx, mut entered_rx) = mpsc::channel(1);
  let (release_tx, release_rx) = watch::channel(false);
  let router = axum::Router::new().route(
    "/slow",
    get(move || {
      let entered = entered_tx.clone();
      let mut release = release_rx.clone();
      async move {
        let _ = entered.send(()).await;
        let _ = release.wait_for(|open| *open).await;
        "ok"
      }
    }),
  );
  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let port = control.start(0, router).await.expect("listener");
  let client = tokio::spawn(async move {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
      .await
      .expect("connect");
    stream
      .write_all(
        format!("GET /slow HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
          .as_bytes(),
      )
      .await
      .expect("write request");
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response).await;
    String::from_utf8_lossy(&response).into_owned()
  });
  entered_rx.recv().await.expect("the handler started");

  let mut options = LifecycleOptions::new(
    base.clone(),
    worker.clone(),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  options.restore_gate = Some(RestoreGate::new());
  let stopper = control.clone();
  options.stop_accepting = Some(Arc::new(move || {
    let stopper = stopper.clone();
    Box::pin(async move { stopper.stop(Duration::from_millis(50)).await })
  }));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };

  // While the slow request is held, the persistent coordinator stays
  // Pending(ListenerDraining) and never finishes before serve tasks settle (`R10-H2`).
  let result = lifecycle
    .request_shutdown(
      crate::core::shutdown_intent::ShutdownAction::Quit,
      Duration::from_millis(200),
    )
    .await;
  assert_eq!(result, crate::shell::lifecycle::ShutdownWait::TimedOut);
  assert!(
    control.owned_handles().await >= 1,
    "the timed-out drain left the serve task owned"
  );

  release_tx.send(true).expect("release the handler");
  let settled = lifecycle
    .request_shutdown(
      crate::core::shutdown_intent::ShutdownAction::Quit,
      Duration::from_secs(5),
    )
    .await;
  assert!(
    matches!(
      settled,
      crate::shell::lifecycle::ShutdownWait::Finished(ref o)
        if o.exit_class == crate::shell::lifecycle::ShutdownExitClass::Clean
    ),
    "once the slow request ends, the persistent coordinator settles cleanly: {settled:?}"
  );
  let response = client.await.expect("client task");
  assert!(response.starts_with("HTTP/1.1 200"), "{response}");
  let _ = std::fs::remove_dir_all(&base);
}

/// `GC-M1`: listener serve errors and task panics are preserved in
/// `ListenerStopResult.error` with a preserve-first rule (never cleared by a
/// later clean stop).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn listener_stop_preserves_serve_error_and_panic_across_repeated_stops() {
  use super::listener::ListenerControl;

  let err_control = ListenerControl::new("127.0.0.1");
  err_control
    .install_synthetic_for_test(tokio::spawn(async { Err("socket broken".to_string()) }))
    .await;
  let first = err_control.stop(Duration::from_secs(2)).await;
  assert!(first.settled);
  assert_eq!(first.error.as_deref(), Some("socket broken"));
  let second = err_control.stop(Duration::from_secs(2)).await;
  assert!(second.settled);
  assert_eq!(
    second.error.as_deref(),
    Some("socket broken"),
    "later clean stop must never clear recorded error"
  );

  let panic_control = ListenerControl::new("127.0.0.1");
  panic_control
    .install_synthetic_for_test(tokio::spawn(async {
      panic!("listener task exploded");
    }))
    .await;
  let panicked = panic_control.stop(Duration::from_secs(2)).await;
  assert!(panicked.settled);
  assert!(
    panicked
      .error
      .as_deref()
      .is_some_and(|e| e.contains("listener task exploded")),
    "panic payload must be preserved: {panicked:?}"
  );
}

/// `GC-C1`: startup-failure settlement is bounded per resource so a wedged
/// database worker cannot hang startup failure forever, still retires
/// remaining owned resources best-effort, and returns an explicit error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_failure_settlement_is_bounded_and_continues_remaining_resources() {
  use super::startup_cleanup::StartupOwnedResources;
  use crate::core::db::DbWorker;
  use crate::core::logging::create_console_logger;
  use crate::documents::worker::ParserWorkerPool;
  use std::sync::Arc;

  let base = std::env::temp_dir().join(format!("rtwiki-settle-bound-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&base).expect("base dir");
  let logger = create_console_logger();
  let worker = Arc::new(
    DbWorker::start(base.join("rtwiki.sqlite"), logger.clone())
      .await
      .expect("worker starts"),
  );
  let pool = Arc::new(ParserWorkerPool::new(2));

  // Hold the DB worker thread on a deterministic barrier so close times out.
  let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
  let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
  let held = {
    let worker = Arc::clone(&worker);
    tokio::spawn(async move {
      worker
        .submit(move |conn| {
          let _ = entered_tx.send(());
          let _ = release_rx.recv();
          conn.execute_batch("SELECT 1")?;
          Ok(())
        })
        .await
    })
  };
  entered_rx
    .recv_timeout(Duration::from_secs(5))
    .expect("held job entered worker");

  let mut owned = StartupOwnedResources::new();
  owned.worker = Some(Arc::clone(&worker));
  owned.parser_pool = Some(Arc::clone(&pool));
  owned.logger = Some(logger);

  let Err((err, remaining)) = owned
    .settle_on_failure_with_budget(Duration::from_millis(80))
    .await
  else {
    panic!("wedged worker must return explicit bounded settlement error");
  };
  assert!(
    err.contains("database worker"),
    "error must name the unsettled resource: {err}"
  );
  assert!(
    remaining.worker.is_some() && remaining.logger.is_some(),
    "unsettled resources must remain owned rather than abandoned (C-02)"
  );
  assert!(
    pool.is_closed(),
    "settlement must continue best-effort to retire remaining owned resources"
  );

  // Release the barrier and let the retained owner finish settling cleanly.
  release_tx.send(()).expect("release worker");
  let _ = held.await;
  if let Err((err, _)) = remaining
    .settle_on_failure_with_budget(Duration::from_secs(5))
    .await
  {
    panic!("retained startup resources must settle cleanly once unblocked: {err}");
  }
  assert!(worker.is_shutdown());
  let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn startup_failure_retains_unsettled_lifecycle_and_does_not_request_quit() {
  use super::startup_cleanup::StartupOwnedResources;
  use crate::core::config::RuntimePaths;
  use crate::core::db::DbWorker;
  use crate::core::logging::create_console_logger;
  use std::sync::Arc;

  let base = std::env::temp_dir().join(format!(
    "rtwiki-startup-cleanup-lifecycle-{}",
    uuid::Uuid::new_v4()
  ));
  let paths = RuntimePaths::from_base(&base, true);
  let logger = create_console_logger();
  let worker = Arc::new(
    DbWorker::start(paths.database_path.clone(), logger.clone())
      .await
      .expect("start db worker"),
  );
  let intent = Arc::new(crate::core::shutdown_intent::ShutdownIntent::new());
  let recovery = Arc::new(crate::shell::lifecycle::StartupRecoveryGate::new());
  recovery.begin();

  let mut opts = crate::shell::lifecycle::LifecycleOptions::new(
    paths.data_dir.clone(),
    Arc::clone(&worker),
    logger.clone(),
    "127.0.0.1",
    0,
  );
  opts.shutdown_intent = Some(Arc::clone(&intent));
  opts.startup_recovery = Some(Arc::clone(&recovery));
  let rg = crate::features::backup::RestoreGate::new();
  opts.restore_gate = Some(rg.clone());
  opts.backup_gate = Some(crate::features::backup::BackupGate::with_restore_gate(rg));
  let lifecycle = match crate::shell::lifecycle::Lifecycle::start(opts)
    .await
    .expect("start lifecycle")
  {
    crate::shell::lifecycle::StartupOutcome::Started { lifecycle, .. } => *lifecycle,
    crate::shell::lifecycle::StartupOutcome::ExistingInstance { .. } => {
      panic!("unexpected existing instance")
    }
  };

  let mut owned = StartupOwnedResources::new();
  owned.lifecycle = Some(lifecycle);
  owned.logger = Some(logger);

  let Err((err, remaining)) = owned
    .settle_on_failure_with_budget(Duration::from_millis(60))
    .await
  else {
    panic!("active recovery must keep startup settlement pending");
  };
  assert!(err.contains("lifecycle coordinator"));
  assert!(remaining.lifecycle.is_some());
  assert_eq!(
    intent.action(),
    Some(crate::core::shutdown_intent::ShutdownAction::StopServer),
    "ordinary startup failure must request StopServer, never desktop Quit (C-02)"
  );

  recovery.end();
  match remaining
    .settle_on_failure_with_budget(Duration::from_secs(5))
    .await
  {
    Ok(super::startup_cleanup::StartupFailureOwnership::CoordinatorOwned(lifecycle)) => {
      // `Finished(StopServer)` settled the DB worker, but keeps coordinator
      // ownership alive until `Quit` closes the logger (`F3`).
      assert!(worker.is_shutdown());
      assert!(matches!(
        lifecycle.state(),
        crate::shell::lifecycle::ShutdownState::Finished(ref o)
          if o.action == crate::core::shutdown_intent::ShutdownAction::StopServer
      ));
      let quit = lifecycle
        .request_shutdown(
          crate::core::shutdown_intent::ShutdownAction::Quit,
          Duration::from_secs(5),
        )
        .await;
      assert!(matches!(
        quit,
        crate::shell::lifecycle::ShutdownWait::Finished(ref o)
          if o.action == crate::core::shutdown_intent::ShutdownAction::Quit
      ));
    }
    Ok(_) => {
      panic!("StopServer startup cleanup must preserve CoordinatorOwned until logger closes")
    }
    Err((err, _)) => {
      panic!("retained lifecycle must settle once recovery ends: {err}");
    }
  }
  assert!(worker.is_shutdown());
  let _ = std::fs::remove_dir_all(&base);
}

/// `F3`: when the lifecycle coordinator is in `CoordinatorFailed`,
/// `settle_on_failure` halts immediately (never spinning forever), preserves
/// `CoordinatorFailed`, and returns `StartupFailureOwnership::CoordinatorOwned`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_failure_halts_on_coordinator_failed_and_returns_coordinator_owned() {
  use super::startup_cleanup::{StartupFailureOwnership, StartupOwnedResources};
  use crate::core::config::RuntimePaths;
  use crate::core::db::DbWorker;
  use crate::core::logging::create_console_logger;
  use crate::shell::lifecycle::ShutdownState;
  use std::sync::Arc;

  let base = std::env::temp_dir().join(format!(
    "rtwiki-startup-coord-failed-{}",
    uuid::Uuid::new_v4()
  ));
  let paths = RuntimePaths::from_base(&base, true);
  let logger = create_console_logger();
  let worker = Arc::new(
    DbWorker::start(paths.database_path.clone(), logger.clone())
      .await
      .expect("start db worker"),
  );
  let mut opts = crate::shell::lifecycle::LifecycleOptions::new(
    paths.data_dir.clone(),
    Arc::clone(&worker),
    logger.clone(),
    "127.0.0.1",
    0,
  );
  let rg = crate::features::backup::RestoreGate::new();
  opts.restore_gate = Some(rg.clone());
  opts.backup_gate = Some(crate::features::backup::BackupGate::with_restore_gate(rg));
  let lifecycle = match crate::shell::lifecycle::Lifecycle::start(opts)
    .await
    .expect("start lifecycle")
  {
    crate::shell::lifecycle::StartupOutcome::Started { lifecycle, .. } => *lifecycle,
    crate::shell::lifecycle::StartupOutcome::ExistingInstance { .. } => {
      panic!("unexpected existing instance")
    }
  };
  lifecycle.fail_coordinator_for_test("injected startup coordinator failure");

  let mut owned = StartupOwnedResources::new();
  owned.lifecycle = Some(lifecycle);
  owned.logger = Some(logger);

  let (detail, ownership) = owned.settle_on_failure().await;
  assert!(
    detail
      .as_deref()
      .is_some_and(|d| d.contains("coordinator failed")),
    "expected coordinator failure detail, got {detail:?}"
  );
  match ownership {
    StartupFailureOwnership::CoordinatorOwned(returned) => {
      assert!(matches!(
        returned.state(),
        ShutdownState::CoordinatorFailed { ref detail }
          if detail == "injected startup coordinator failure"
      ));
      assert!(returned.has_owned_work());
    }
    _ => panic!("expected StartupFailureOwnership::CoordinatorOwned"),
  }

  let _ = worker.close(Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn embedded_restart_refuses_immediately_when_locked_and_shutdown_waits_for_lock() {
  use super::{start_backend, BackendError, BackendOptions, BackendStart};
  use crate::core::config::RuntimePaths;
  use crate::core::shutdown_intent::ShutdownAction;
  use crate::shell::lifecycle::ShutdownWait;

  let base = std::env::temp_dir().join(format!(
    "rtwiki-embedded-restart-lock-{}",
    uuid::Uuid::new_v4()
  ));
  let paths = RuntimePaths::from_base(&base, true);
  let web_dir = base.join("web");
  std::fs::create_dir_all(&web_dir).expect("create web_dir");
  std::fs::write(web_dir.join("index.html"), "<!doctype html><html></html>")
    .expect("write dummy index.html");
  let options = BackendOptions {
    host: "127.0.0.1".to_string(),
    port: 0,
    resolve_port_from_db: false,
    schedule_check_interval: Some(Duration::from_secs(3600)),
    schedule_kickoff: Some(Duration::from_secs(3600)),
    ..BackendOptions::default()
  };

  let backend = match start_backend(&paths, options).await {
    Ok(BackendStart::Running(backend)) => backend,
    Ok(BackendStart::ExistingInstance { .. }) => panic!("unexpected existing instance"),
    Err(failure) => panic!("start_backend failed: {}", failure.error),
  };

  // Holding the shared restart mutex causes a concurrent restart to refuse immediately.
  let restart_guard = backend.restart.lock().await;
  let err = backend
    .restart_on_port(0, Duration::from_secs(1))
    .await
    .expect_err("concurrent restart must refuse immediately");
  assert!(
    matches!(err, BackendError::RestartRefused { ref reason, .. } if reason.contains("already in progress")),
    "unexpected error: {err:?}"
  );

  // Coordinator shutdown must wait for the restart mutex before finishing.
  let shutdown_wait = backend
    .shutdown_with_action(ShutdownAction::Quit, Duration::from_millis(400))
    .await;
  assert_eq!(
    shutdown_wait,
    ShutdownWait::TimedOut,
    "shutdown must stay pending while restart lock is held"
  );

  drop(restart_guard);
  let finished = backend
    .wait_for_finished(ShutdownAction::Quit, 1, Duration::from_secs(10))
    .await;
  assert!(
    matches!(finished, ShutdownWait::Finished(_)),
    "shutdown must finish once restart lock is released, got {finished:?}"
  );

  let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn embedded_restart_holds_lock_through_handoff_and_skips_handoff_on_shutdown() {
  use super::{start_backend, BackendError, BackendOptions, BackendStart};
  use crate::core::config::RuntimePaths;
  use crate::core::shutdown_intent::ShutdownAction;
  use crate::shell::lifecycle::ShutdownWait;
  use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
  use std::sync::Arc;
  use tokio::sync::{mpsc, watch};

  let base = std::env::temp_dir().join(format!(
    "rtwiki-embedded-restart-handoff-{}",
    uuid::Uuid::new_v4()
  ));
  let paths = RuntimePaths::from_base(&base, true);
  let web_dir = base.join("web");
  std::fs::create_dir_all(&web_dir).expect("create web_dir");
  std::fs::write(web_dir.join("index.html"), "<!doctype html><html></html>")
    .expect("write dummy index.html");
  let options = BackendOptions {
    host: "127.0.0.1".to_string(),
    port: 0,
    resolve_port_from_db: false,
    schedule_check_interval: Some(Duration::from_secs(3600)),
    schedule_kickoff: Some(Duration::from_secs(3600)),
    ..BackendOptions::default()
  };

  let backend = match start_backend(&paths, options).await {
    Ok(BackendStart::Running(backend)) => backend,
    Ok(BackendStart::ExistingInstance { .. }) => panic!("unexpected existing instance"),
    Err(failure) => panic!("start_backend failed: {}", failure.error),
  };

  let published_port = Arc::new(AtomicU16::new(0));
  let (entered_tx, mut entered_rx) = mpsc::channel(1);
  let (release_tx, release_rx) = watch::channel(false);

  let restart_task = {
    let backend = Arc::clone(&backend);
    let published_port = Arc::clone(&published_port);
    tokio::spawn(async move {
      backend
        .restart_on_port_with_handoff(
          0,
          Duration::from_secs(2),
          |port| {
            published_port.store(port, Ordering::SeqCst);
          },
          |bound| {
            let mut release = release_rx.clone();
            async move {
              let _ = entered_tx.send(bound).await;
              let _ = release.wait_for(|open| *open).await;
              Ok(bound)
            }
          },
        )
        .await
    })
  };

  let handed_off_port = entered_rx
    .recv()
    .await
    .expect("restart reached handoff closure");
  assert_eq!(published_port.load(Ordering::SeqCst), handed_off_port);
  assert_eq!(backend.state.current_port(), handed_off_port);

  // While handoff is running, the shared restart mutex must still be held.
  let concurrent = backend
    .restart_on_port(0, Duration::from_secs(1))
    .await
    .expect_err("concurrent restart must refuse during handoff");
  assert!(
    matches!(concurrent, BackendError::RestartRefused { ref reason, .. } if reason.contains("already in progress")),
    "unexpected concurrent error: {concurrent:?}"
  );

  release_tx.send(true).expect("release handoff");
  let returned = restart_task
    .await
    .expect("restart task joined")
    .expect("restart with handoff succeeded");
  assert_eq!(returned, handed_off_port);

  // If shutdown is requested before handoff runs (e.g. during drain), handoff is skipped.
  let handoff_called = Arc::new(AtomicBool::new(false));
  let handoff_called_inner = Arc::clone(&handoff_called);
  let intent_for_publish = backend.shutdown_intent();
  let refused = backend
    .restart_on_port_with_handoff(
      0,
      Duration::from_secs(2),
      move |_| {
        intent_for_publish.request(ShutdownAction::Quit);
      },
      move |_| {
        let handoff_called = Arc::clone(&handoff_called_inner);
        async move {
          handoff_called.store(true, Ordering::SeqCst);
          Ok(())
        }
      },
    )
    .await
    .expect_err("shutdown before handoff must skip handoff");
  assert!(
    matches!(refused, BackendError::Message(ref msg) if msg.contains("has stopped")),
    "expected shutdown message, got {refused:?}"
  );
  assert!(
    !handoff_called.load(Ordering::SeqCst),
    "desktop handoff must not run after shutdown is requested"
  );

  let finished = backend
    .shutdown_with_action(ShutdownAction::Quit, Duration::from_secs(10))
    .await;
  assert!(
    matches!(finished, ShutdownWait::Finished(_)),
    "shutdown must finish cleanly: {finished:?}"
  );
  let _ = std::fs::remove_dir_all(&base);
}
