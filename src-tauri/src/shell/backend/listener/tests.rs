use super::*;
use axum::routing::get;
use axum::Router;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

/// A router whose `/slow` handler signals that it started and then waits for
/// the test to release it. `/health` answers at once. No sleeps: the test
/// synchronises on the handler's own signal.
fn gated_router() -> (Router, mpsc::Receiver<()>, watch::Sender<bool>) {
  let (entered_tx, entered_rx) = mpsc::channel(4);
  let (release_tx, release_rx) = watch::channel(false);
  let router = Router::new()
    .route("/health", get(|| async { "ok" }))
    .route(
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
  (router, entered_rx, release_tx)
}

/// One real HTTP GET, with its response verified by the caller.
async fn http_get(port: u16, path: &str) -> String {
  let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
    .await
    .expect("connect");
  stream
    .write_all(
      format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
        .as_bytes(),
    )
    .await
    .expect("write request");
  let mut response = Vec::new();
  stream
    .read_to_end(&mut response)
    .await
    .expect("read response");
  String::from_utf8_lossy(&response).into_owned()
}

/// Waits until `condition` holds, yielding to the runtime (no sleeps).
async fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
  let deadline = Instant::now() + Duration::from_secs(10);
  while !condition() {
    assert!(Instant::now() < deadline, "timed out waiting for {what}");
    tokio::task::yield_now().await;
  }
}

/// One in-flight request keeps Axum's graceful shutdown waiting, so a short
/// drain timeout fires. The serve handle must survive that timeout: a later
/// stop settles the same task instead of detaching it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_drain_times_out_and_a_later_stop_settles_it() {
  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let (router, mut entered, release) = gated_router();
  let port = control.start(0, router).await.expect("start");

  let client = tokio::spawn(async move { http_get(port, "/slow").await });
  entered.recv().await.expect("the handler started");

  assert!(
    !control.stop(Duration::from_millis(50)).await.settled,
    "the in-flight request outlasts the short timeout"
  );
  assert!(
    !control.is_ready().await,
    "a cancelled listener is not ready even if its task is still running"
  );

  release.send(true).expect("release the handler");
  assert!(
    control.stop(Duration::from_secs(5)).await.settled,
    "a later stop settles the retained serve task"
  );
  let response = client.await.expect("client task");
  assert!(response.starts_with("HTTP/1.1 200"), "{response}");
}

/// The normal replacement path: the new listener serves, the old one is
/// drained and its port closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn installing_a_prepared_listener_serves_the_new_port_and_retires_the_old() {
  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let (router, _entered, _release) = gated_router();
  let first = control.start(0, router.clone()).await.expect("first");
  assert!(control.is_ready().await);
  assert!(http_get(first, "/health").await.starts_with("HTTP/1.1 200"));

  let prepared = control.bind(0).await.expect("bind replacement");
  let second = prepared.port();
  assert_ne!(first, second);
  assert!(
    control
      .install(prepared, router, Duration::from_secs(5))
      .await,
    "the old listener drains and the new one is installed"
  );
  assert!(control.is_ready().await);
  assert_eq!(control.current_port(), Some(second));
  assert!(
    http_get(second, "/health")
      .await
      .starts_with("HTTP/1.1 200"),
    "the new listener serves"
  );
  assert!(
    tokio::net::TcpStream::connect(("127.0.0.1", first))
      .await
      .is_err(),
    "the old listener's socket is closed"
  );
  assert!(control.stop(Duration::from_secs(5)).await.settled);
}

/// Cancelling the install future mid-drain must not detach either task: the
/// replacement is already current and serving, the old one is still owned in
/// `retiring`, and a later stop settles it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_install_keeps_both_listeners_owned() {
  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let (router, mut entered, release) = gated_router();
  let first = control.start(0, router.clone()).await.expect("first");
  let client = tokio::spawn(async move { http_get(first, "/slow").await });
  entered.recv().await.expect("the handler started");

  let prepared = control.bind(0).await.expect("bind");
  let second = prepared.port();
  let installing = {
    let control = Arc::clone(&control);
    tokio::spawn(async move {
      control
        .install(prepared, router, Duration::from_secs(30))
        .await
    })
  };
  // The install publishes the replacement before it awaits the old drain.
  wait_until("the replacement to be published", || {
    control.current_port() == Some(second)
  })
  .await;
  installing.abort();
  assert!(installing
    .await
    .expect_err("the install was aborted")
    .is_cancelled());

  assert!(
    http_get(second, "/health")
      .await
      .starts_with("HTTP/1.1 200"),
    "the published replacement keeps serving after the cancellation"
  );
  {
    let state = control.state.lock().await;
    assert!(state.current.is_some());
    assert!(
      state.retiring.is_some(),
      "the cancelled install kept the old handle"
    );
  }

  release.send(true).expect("release the handler");
  assert!(control.stop(Duration::from_secs(5)).await.settled);
  let response = client.await.expect("client task");
  assert!(response.starts_with("HTTP/1.1 200"), "{response}");
}

/// Cancelling the stop future mid-drain must leave the listener owned too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_stop_keeps_the_listener_owned() {
  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let (router, mut entered, release) = gated_router();
  let port = control.start(0, router).await.expect("start");
  let client = tokio::spawn(async move { http_get(port, "/slow").await });
  entered.recv().await.expect("the handler started");

  let stopping = {
    let control = Arc::clone(&control);
    tokio::spawn(async move { control.stop(Duration::from_secs(30)).await })
  };
  // The stop cancels the slot before it awaits the drain.
  wait_until("the stop to cancel the listener", || {
    !control.is_listening()
  })
  .await;
  stopping.abort();
  assert!(stopping
    .await
    .expect_err("the stop was aborted")
    .is_cancelled());
  {
    let state = control.state.lock().await;
    assert!(
      state.current.is_some(),
      "the cancelled stop left the handle owned"
    );
  }

  release.send(true).expect("release the handler");
  assert!(control.stop(Duration::from_secs(5)).await.settled);
  let response = client.await.expect("client task");
  assert!(response.starts_with("HTTP/1.1 200"), "{response}");
}

/// A predecessor that will not drain must never cost the current handle:
/// after a timed-out swap and a timed-out stop, both stay owned and a final
/// stop settles them once the slow request finishes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stuck_retiring_listener_leaves_the_current_handle_owned() {
  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let (router, mut entered, release) = gated_router();
  let first = control.start(0, router.clone()).await.expect("first");
  let client = tokio::spawn(async move { http_get(first, "/slow").await });
  entered.recv().await.expect("the handler started");

  // A short drain timeout leaves the first listener in `retiring` while the
  // replacement is already current.
  let prepared = control.bind(0).await.expect("bind");
  let second = prepared.port();
  assert!(
    control
      .install(prepared, router, Duration::from_millis(50))
      .await
  );
  {
    let state = control.state.lock().await;
    assert!(state.current.is_some());
    assert!(
      state.retiring.is_some(),
      "the first listener is still draining"
    );
  }

  // The stop cannot settle the predecessor: the current handle stays owned.
  assert!(!control.stop(Duration::from_millis(20)).await.settled);
  {
    let state = control.state.lock().await;
    assert!(
      state.current.as_ref().map(|slot| slot.port) == Some(second),
      "the current serve handle must stay owned"
    );
    assert!(state.retiring.is_some());
  }

  release.send(true).expect("release the handler");
  assert!(control.stop(Duration::from_secs(5)).await.settled);
  let state = control.state.lock().await;
  assert!(state.current.is_none() && state.retiring.is_none());
  drop(state);
  let response = client.await.expect("client task");
  assert!(response.starts_with("HTTP/1.1 200"), "{response}");
}
