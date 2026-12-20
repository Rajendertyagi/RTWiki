use super::start::ensure_writable_dir;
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
    control.stop(Duration::from_secs(5)).await,
    "the serve task drains and signals completion"
  );
  assert!(!control.is_listening());
  // Stopping again is a no-op success.
  assert!(control.stop(Duration::from_secs(5)).await);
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

  assert!(first.stop(Duration::from_secs(5)).await);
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
  use crate::shell::lifecycle::{Lifecycle, LifecycleOptions, ShutdownOutcome, StartupOutcome};
  use axum::routing::get;
  use std::sync::Arc;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};
  use tokio::sync::{mpsc, watch};

  let base = std::env::temp_dir().join(format!("rtwiki-lifecycle-drain-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&base).expect("base dir");
  let worker = Arc::new(
    DbWorker::start_blocking(
      base.join("rtwiki.sqlite"),
      base.join("attachments"),
      create_console_logger(),
    )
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
    Box::pin(async move {
      if stopper.stop(Duration::from_secs(30)).await {
        Ok(())
      } else {
        Err("the HTTP listener did not drain".to_string())
      }
    })
  }));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };

  // 40% of this is the pre-close budget: the outer timeout cancels the drain.
  let result = lifecycle.request_shutdown(Duration::from_millis(300)).await;
  assert!(matches!(result, ShutdownOutcome::Ok { .. }), "{result:?}");
  assert!(
    control.owned_handles().await >= 1,
    "the cancelled drain left the serve task owned"
  );

  release_tx.send(true).expect("release the handler");
  assert!(
    control.stop(Duration::from_secs(5)).await,
    "a later stop settles it"
  );
  let response = client.await.expect("client task");
  assert!(response.starts_with("HTTP/1.1 200"), "{response}");
  let _ = std::fs::remove_dir_all(&base);
}
