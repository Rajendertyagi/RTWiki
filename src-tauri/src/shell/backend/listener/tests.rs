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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_probed_publishes_healthy_replacement_and_retires_old() {
  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let intent = ShutdownIntent::new();
  let (router, _entered, _release) = gated_router();
  let first = control.start(0, router.clone()).await.expect("first");
  let prepared = control.bind(0).await.expect("bind replacement");
  let second = prepared.port();

  control
    .install_probed(
      prepared,
      router,
      Duration::from_secs(5),
      Duration::from_secs(1),
      &intent,
      |_| {},
    )
    .await
    .expect("healthy replacement installs");

  assert_eq!(control.current_port(), Some(second));
  assert_ne!(first, second);
  assert_eq!(control.owned_handles().await, 1);
  assert!(http_get(second, "/health")
    .await
    .starts_with("HTTP/1.1 200"));
  assert!(control.stop(Duration::from_secs(5)).await.settled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_probed_failed_health_probe_leaves_old_listener_live() {
  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let intent = ShutdownIntent::new();
  let (good_router, _entered, _release) = gated_router();
  let first = control.start(0, good_router).await.expect("first");

  let bad_router = Router::new().route(
    "/health",
    get(|| async { axum::http::StatusCode::SERVICE_UNAVAILABLE }),
  );
  let prepared = control.bind(0).await.expect("bind unhealthy");

  let err = control
    .install_probed(
      prepared,
      bad_router,
      Duration::from_secs(5),
      Duration::from_secs(1),
      &intent,
      |_| {},
    )
    .await
    .expect_err("503 candidate must be refused");

  assert!(
    matches!(err, InstallError::ReplacementNotReady(_)),
    "unexpected error: {err:?}"
  );
  assert_eq!(control.current_port(), Some(first));
  assert_eq!(control.owned_handles().await, 1);
  assert!(http_get(first, "/health").await.starts_with("HTTP/1.1 200"));
  assert!(control.stop(Duration::from_secs(5)).await.settled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_probed_shutdown_during_probe_cancels_candidate_and_preserves_old() {
  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let intent = Arc::new(ShutdownIntent::new());
  let (good_router, _entered, _release) = gated_router();
  let first = control.start(0, good_router).await.expect("first");

  let (probe_entered_tx, mut probe_entered_rx) = mpsc::channel(2);
  let (probe_release_tx, probe_release_rx) = watch::channel(false);
  let slow_health = Router::new().route(
    "/health",
    get(move || {
      let entered = probe_entered_tx.clone();
      let mut release = probe_release_rx.clone();
      async move {
        let _ = entered.send(()).await;
        let _ = release.wait_for(|open| *open).await;
        "ok"
      }
    }),
  );
  let prepared = control.bind(0).await.expect("bind slow candidate");

  let installing = {
    let control = Arc::clone(&control);
    let intent = Arc::clone(&intent);
    tokio::spawn(async move {
      control
        .install_probed(
          prepared,
          slow_health,
          Duration::from_secs(5),
          Duration::from_secs(10),
          &intent,
          |_| {},
        )
        .await
    })
  };

  probe_entered_rx
    .recv()
    .await
    .expect("probe reached /health");
  intent.request(crate::core::shutdown_intent::ShutdownAction::Quit);
  let _ = probe_release_tx.send(true);

  let err = installing
    .await
    .expect("install task")
    .expect_err("shutdown must abort probe");
  assert_eq!(err, InstallError::ShutdownRequested);
  assert_eq!(control.current_port(), Some(first));
  assert_eq!(control.owned_handles().await, 1);
  assert!(control.stop(Duration::from_secs(5)).await.settled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_probed_stop_during_probe_settles_probing_slot() {
  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let intent = Arc::new(ShutdownIntent::new());
  let (good_router, _entered, _release) = gated_router();
  let _first = control.start(0, good_router).await.expect("first");

  let (probe_entered_tx, mut probe_entered_rx) = mpsc::channel(2);
  let (probe_release_tx, probe_release_rx) = watch::channel(false);
  let slow_health = Router::new().route(
    "/health",
    get(move || {
      let entered = probe_entered_tx.clone();
      let mut release = probe_release_rx.clone();
      async move {
        let _ = entered.send(()).await;
        let _ = release.wait_for(|open| *open).await;
        "ok"
      }
    }),
  );
  let prepared = control.bind(0).await.expect("bind slow candidate");

  let installing = {
    let control = Arc::clone(&control);
    let intent = Arc::clone(&intent);
    tokio::spawn(async move {
      control
        .install_probed(
          prepared,
          slow_health,
          Duration::from_secs(5),
          Duration::from_secs(10),
          &intent,
          |_| {},
        )
        .await
    })
  };

  probe_entered_rx
    .recv()
    .await
    .expect("probe reached /health");
  // Cancelling via stop() cancels probe_cancel, settles the probing slot, and
  // leaves zero owned handles behind.
  assert!(control.stop(Duration::from_secs(5)).await.settled);
  assert_eq!(control.owned_handles().await, 0);

  let _ = probe_release_tx.send(true);
  let err = installing
    .await
    .expect("install task")
    .expect_err("stop during probe must refuse publication");
  assert_eq!(err, InstallError::OwnershipChanged);
  assert_eq!(control.owned_handles().await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_probed_timeout_with_unsettled_candidate_retains_handle_until_stop() {
  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let intent = ShutdownIntent::new();
  let (good_router, _entered, _release) = gated_router();
  let first = control.start(0, good_router).await.expect("first");

  let (probe_entered_tx, mut probe_entered_rx) = mpsc::channel(2);
  let (probe_release_tx, probe_release_rx) = watch::channel(false);
  let slow_health = Router::new().route(
    "/health",
    get(move || {
      let entered = probe_entered_tx.clone();
      let mut release = probe_release_rx.clone();
      async move {
        let _ = entered.send(()).await;
        let _ = release.wait_for(|open| *open).await;
        "ok"
      }
    }),
  );
  let prepared = control.bind(0).await.expect("bind slow candidate");
  let candidate_port = prepared
    .listener
    .local_addr()
    .expect("candidate addr")
    .port();

  // Keep a separate client connection open on the candidate so graceful shutdown
  // remains genuinely unsettled even after probe_loopback_health drops its socket.
  let hold_client = tokio::spawn(async move {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", candidate_port)).await {
      let _ = stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .await;
      let mut buf = [0u8; 64];
      let _ = stream.read(&mut buf).await;
    }
  });

  let err = control
    .install_probed(
      prepared,
      slow_health,
      Duration::from_millis(30),
      Duration::from_millis(50),
      &intent,
      |_| {},
    )
    .await
    .expect_err("probe timeout must fail");

  assert!(
    matches!(err, InstallError::ReplacementNotReady(_)),
    "unexpected error: {err:?}"
  );
  // Wait until at least one slow handler is confirmed active.
  tokio::time::timeout(Duration::from_millis(500), probe_entered_rx.recv())
    .await
    .expect("timeout waiting for handler")
    .expect("handler entered");
  assert_eq!(control.current_port(), Some(first));
  // Candidate stays owned (never detached) while unsettled, before release and stop.
  assert_eq!(control.owned_handles().await, 2);
  let _ = probe_release_tx.send(true);
  let _ = hold_client.await;
  assert!(control.stop(Duration::from_secs(5)).await.settled);
  assert_eq!(control.owned_handles().await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_probed_cancelled_future_keeps_probing_slot_owned() {
  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let intent = ShutdownIntent::new();
  let (good_router, _entered, _release) = gated_router();
  let first = control.start(0, good_router).await.expect("first");

  let (probe_entered_tx, mut probe_entered_rx) = mpsc::channel(2);
  let (probe_release_tx, probe_release_rx) = watch::channel(false);
  let slow_health = Router::new().route(
    "/health",
    get(move || {
      let entered = probe_entered_tx.clone();
      let mut release = probe_release_rx.clone();
      async move {
        let _ = entered.send(()).await;
        let _ = release.wait_for(|open| *open).await;
        "ok"
      }
    }),
  );
  let prepared = control.bind(0).await.expect("bind candidate");

  let installing = {
    let control = Arc::clone(&control);
    tokio::spawn(async move {
      control
        .install_probed(
          prepared,
          slow_health,
          Duration::from_secs(5),
          Duration::from_secs(10),
          &intent,
          |_| {},
        )
        .await
    })
  };

  probe_entered_rx
    .recv()
    .await
    .expect("probe reached /health");
  installing.abort();
  let join_err = installing
    .await
    .expect_err("install task should be aborted");
  assert!(join_err.is_cancelled());

  // Aborting the caller future cancels the candidate via CancellationToken::drop_guard()
  // while keeping its unsettled handle owned until the in-flight handler exits.
  assert_eq!(control.current_port(), Some(first));
  assert_eq!(control.owned_handles().await, 2);
  {
    let state = control.state.lock().await;
    assert!(
      state
        .probing
        .as_ref()
        .is_some_and(|slot| slot.cancel.is_cancelled()),
      "drop_guard must cancel the abandoned candidate listener"
    );
  }

  let _ = probe_release_tx.send(true);
  // Once released, the cancelled candidate stops accepting connections on its own.
  let candidate_port = {
    let state = control.state.lock().await;
    state
      .probing
      .as_ref()
      .map(|slot| slot.port)
      .expect("probing port")
  };
  wait_until("cancelled candidate to close socket", || {
    std::net::TcpStream::connect(("127.0.0.1", candidate_port)).is_err()
  })
  .await;
  assert!(control.stop(Duration::from_secs(5)).await.settled);
  assert_eq!(control.owned_handles().await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_probed_publishes_all_port_state_before_cancellable_drain() {
  use std::sync::atomic::{AtomicU16, Ordering};

  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let intent = ShutdownIntent::new();
  let (router, mut entered, release) = gated_router();
  let first = control.start(0, router.clone()).await.expect("first");
  let client = tokio::spawn(async move { http_get(first, "/slow").await });
  entered.recv().await.expect("slow handler entered");

  let prepared = control.bind(0).await.expect("bind replacement");
  let second = prepared.port();
  let published_port = Arc::new(AtomicU16::new(first));

  let installing = {
    let control = Arc::clone(&control);
    let published_port = Arc::clone(&published_port);
    tokio::spawn(async move {
      control
        .install_probed(
          prepared,
          router,
          Duration::from_secs(30),
          Duration::from_secs(2),
          &intent,
          |port| {
            published_port.store(port, Ordering::SeqCst);
          },
        )
        .await
    })
  };

  wait_until("on_publish callback to run before drain completes", || {
    published_port.load(Ordering::SeqCst) == second
  })
  .await;

  // Cancel the install future while the old listener is still draining.
  installing.abort();
  assert!(installing
    .await
    .expect_err("install future aborted mid-drain")
    .is_cancelled());

  // Both ListenerControl and the caller's published port state stay consistent.
  assert_eq!(control.current_port(), Some(second));
  assert_eq!(published_port.load(Ordering::SeqCst), second);
  assert!(http_get(second, "/health")
    .await
    .starts_with("HTTP/1.1 200"));

  release.send(true).expect("release slow handler");
  assert!(control.stop(Duration::from_secs(5)).await.settled);
  let response = client.await.expect("client task");
  assert!(response.starts_with("HTTP/1.1 200"), "{response}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_probed_rejects_cancelled_candidate_after_timed_out_stop() {
  use std::sync::atomic::{AtomicBool, Ordering};

  let control = Arc::new(ListenerControl::new("127.0.0.1"));
  let intent = Arc::new(ShutdownIntent::new());
  let (router, mut slow_entered, slow_release) = gated_router();
  let first = control.start(0, router).await.expect("first");
  let client = tokio::spawn(async move { http_get(first, "/slow").await });
  slow_entered
    .recv()
    .await
    .expect("slow handler on first listener");

  let (probe_entered_tx, mut probe_entered_rx) = mpsc::channel(2);
  let (probe_release_tx, probe_release_rx) = watch::channel(false);
  let slow_health = Router::new().route(
    "/health",
    get(move || {
      let entered = probe_entered_tx.clone();
      let mut release = probe_release_rx.clone();
      async move {
        let _ = entered.send(()).await;
        let _ = release.wait_for(|open| *open).await;
        "ok"
      }
    }),
  );
  let prepared = control.bind(0).await.expect("bind candidate");
  let published = Arc::new(AtomicBool::new(false));

  let installing = {
    let control = Arc::clone(&control);
    let intent = Arc::clone(&intent);
    let published = Arc::clone(&published);
    tokio::spawn(async move {
      control
        .install_probed(
          prepared,
          slow_health,
          Duration::from_secs(5),
          Duration::from_secs(10),
          &intent,
          |_| {
            published.store(true, Ordering::SeqCst);
          },
        )
        .await
    })
  };

  probe_entered_rx
    .recv()
    .await
    .expect("probe reached /health");

  // stop() times out because `first` has an active /slow request, leaving both
  // `current` and `probing` present in `state`, but cancelled and with a bumped epoch.
  assert!(!control.stop(Duration::from_millis(30)).await.settled);

  // Even when the probe now returns 200 OK, publication must be rejected.
  let _ = probe_release_tx.send(true);
  let err = installing
    .await
    .expect("install task")
    .expect_err("timed-out stop must prevent publishing cancelled candidate");
  assert_eq!(err, InstallError::OwnershipChanged);
  assert!(!published.load(Ordering::SeqCst));

  slow_release.send(true).expect("release first listener");
  assert!(control.stop(Duration::from_secs(5)).await.settled);
  assert_eq!(control.owned_handles().await, 0);
  let _ = client.await;
}
