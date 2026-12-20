use axum::Router;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// One bound listener: its port, the serve task's cancellation token and the
/// serve task itself.
///
/// The `JoinHandle` is retained on purpose: dropping it would detach the task,
/// so a bounded drain that times out would lose ownership and a later stop
/// could no longer settle it.
struct ListenerSlot {
  port: u16,
  cancel: CancellationToken,
  serve: JoinHandle<()>,
}

impl ListenerSlot {
  /// Waits for the serve task, bounded. True when it finished (also when it
  /// panicked -- the task is gone either way).
  async fn settle(&mut self, budget: Duration) -> bool {
    tokio::time::timeout(budget, &mut self.serve).await.is_ok()
  }
}

/// The serving listener plus, at most, one cancelled predecessor that is still
/// draining after a timed-out swap.
///
/// Both slots are the persistent owners of their serve tasks: every wait below
/// goes through a mutable reference into this state, so cancelling the
/// enclosing future can never drop (detach) a task.
#[derive(Default)]
struct ListenerState {
  current: Option<ListenerSlot>,
  retiring: Option<ListenerSlot>,
}

/// A listener bound on the requested port but not yet serving. Binding first
/// is what lets a port restart fail without touching the running server.
pub(super) struct PreparedListener {
  listener: TcpListener,
  port: u16,
}

impl PreparedListener {
  pub(super) fn port(&self) -> u16 {
    self.port
  }
}

/// Owns the current Axum listener and swaps it for a rebind.
pub(super) struct ListenerControl {
  host: String,
  state: tokio::sync::Mutex<ListenerState>,
  /// The last published serving port for synchronous readers (`url()`); 0
  /// while nothing is published. [`is_ready`](Self::is_ready) is the
  /// lifecycle-aware answer.
  port: AtomicU16,
}

impl ListenerControl {
  pub(super) fn new(host: impl Into<String>) -> Self {
    Self {
      host: host.into(),
      state: tokio::sync::Mutex::new(ListenerState::default()),
      port: AtomicU16::new(0),
    }
  }

  /// Spawns the serve task for a bound listener.
  fn spawn(listener: TcpListener, router: Router) -> ListenerSlot {
    let port = listener.local_addr().map(|addr| addr.port()).unwrap_or(0);
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let serve = tokio::spawn(async move {
      let result = axum::serve(listener, router)
        .with_graceful_shutdown(async move { token.cancelled().await })
        .await;
      if let Err(err) = result {
        log::error!("Embedded HTTP server error: {err}");
      }
    });
    ListenerSlot {
      port,
      cancel,
      serve,
    }
  }

  /// Binds `requested_port` without serving it yet. A taken port surfaces as
  /// `AddrInUse` and changes nothing. Cancelling this future drops only an
  /// unserved socket.
  pub(super) async fn bind(&self, requested_port: u16) -> std::io::Result<PreparedListener> {
    // `TcpListener::bind` accepts the (host, port) pair directly, so no
    // blocking `ToSocketAddrs` call is made on an async worker.
    let listener = TcpListener::bind((self.host.as_str(), requested_port)).await?;
    let port = listener.local_addr()?.port();
    Ok(PreparedListener { listener, port })
  }

  /// Starts serving a prepared listener and makes it current, retiring the
  /// previous one with a bounded drain. The previous listener keeps serving
  /// until this runs.
  ///
  /// Cancellation-safe: the replacement is published before the old task is
  /// awaited, and the old task is stored in `retiring` before that await, so a
  /// cancelled install leaves the new listener serving and the old one owned.
  ///
  /// Returns false (dropping the prepared listener, never served) when a
  /// predecessor from an earlier timed-out swap could not be settled first:
  /// the current listener keeps serving instead of accumulating tasks.
  pub(super) async fn install(
    &self,
    prepared: PreparedListener,
    router: Router,
    timeout: Duration,
  ) -> bool {
    let mut state = self.state.lock().await;
    // One retiring listener at a time.
    if let Some(retiring) = state.retiring.as_mut() {
      if !retiring.settle(timeout).await {
        log::warn!("The previous HTTP listener is still draining; keeping the current one");
        return false;
      }
      state.retiring = None;
    }
    let new_slot = Self::spawn(prepared.listener, router);
    let port = new_slot.port;
    // Publish the replacement BEFORE any further await: from here on a
    // cancellation leaves it serving.
    let old = state.current.replace(new_slot);
    self.port.store(port, Ordering::SeqCst);
    if let Some(old) = old {
      old.cancel.cancel();
      // Persistent ownership before the cancellable wait.
      state.retiring = Some(old);
    }
    if let Some(retiring) = state.retiring.as_mut() {
      if retiring.settle(timeout).await {
        state.retiring = None;
      } else {
        log::warn!(
          "The previous HTTP listener did not drain within {timeout:?}; it accepts no new connections and is kept for a later stop"
        );
      }
    }
    true
  }

  /// Boot path: bind and serve `requested_port`. Returns the actually bound
  /// port (relevant for port 0 in tests).
  pub(super) async fn start(&self, requested_port: u16, router: Router) -> std::io::Result<u16> {
    let prepared = self.bind(requested_port).await?;
    let mut state = self.state.lock().await;
    if state.current.is_some() {
      return Err(std::io::Error::other(
        "a listener is already running; stop it before rebinding",
      ));
    }
    let slot = Self::spawn(prepared.listener, router);
    let port = slot.port;
    state.current = Some(slot);
    self.port.store(port, Ordering::SeqCst);
    Ok(port)
  }

  /// Cancels the current listener and waits up to `timeout` for it (and any
  /// predecessor) to finish draining, on the caller's runtime. A timeout is
  /// reported as a warning, not an error: the listener already accepts no new
  /// connections. Returns true when every serve task was settled.
  ///
  /// Cancellation-safe: the tasks are cancelled in place and awaited through
  /// the shared state, so a cancelled stop leaves every handle owned.
  pub(super) async fn stop(&self, timeout: Duration) -> bool {
    let mut state = self.state.lock().await;
    let deadline = Instant::now() + timeout;
    self.port.store(0, Ordering::SeqCst);
    // Cancel in place; ownership never leaves the state.
    if let Some(slot) = state.current.as_mut() {
      slot.cancel.cancel();
    }
    if let Some(slot) = state.retiring.as_mut() {
      slot.cancel.cancel();
    }

    // Settle a predecessor first: at most one listener is ever retiring.
    if let Some(retiring) = state.retiring.as_mut() {
      if !retiring
        .settle(deadline.saturating_duration_since(Instant::now()))
        .await
      {
        log::warn!(
          "A previous HTTP listener is still draining; the current one was cancelled and both stay owned for a later stop"
        );
        return false;
      }
      state.retiring = None;
    }

    if let Some(current) = state.current.as_mut() {
      if !current
        .settle(deadline.saturating_duration_since(Instant::now()))
        .await
      {
        log::warn!(
          "HTTP listener did not drain within {timeout:?}; continuing (it accepts no new connections)"
        );
        return false;
      }
      state.current = None;
    }
    true
  }

  /// Whether a listener is actually serving: the current slot exists, its
  /// serve task has not been cancelled and has not finished. Read from the
  /// owned task lifecycle, not from the last published port.
  pub(super) async fn is_ready(&self) -> bool {
    let state = self.state.lock().await;
    state
      .current
      .as_ref()
      .is_some_and(|slot| !slot.cancel.is_cancelled() && !slot.serve.is_finished())
  }

  pub(super) fn current_port(&self) -> Option<u16> {
    match self.port.load(Ordering::SeqCst) {
      0 => None,
      port => Some(port),
    }
  }

  pub(super) fn is_listening(&self) -> bool {
    self.port.load(Ordering::SeqCst) != 0
  }

  /// Test-only: how many serve handles the control still owns (0, 1 or 2).
  #[cfg(test)]
  pub(super) async fn owned_handles(&self) -> usize {
    let state = self.state.lock().await;
    usize::from(state.current.is_some()) + usize::from(state.retiring.is_some())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use axum::routing::get;
  use std::sync::Arc;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};
  use tokio::sync::{mpsc, watch};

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
      !control.stop(Duration::from_millis(50)).await,
      "the in-flight request outlasts the short timeout"
    );
    assert!(
      !control.is_ready().await,
      "a cancelled listener is not ready even if its task is still running"
    );

    release.send(true).expect("release the handler");
    assert!(
      control.stop(Duration::from_secs(5)).await,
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
    assert!(control.stop(Duration::from_secs(5)).await);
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
    assert!(control.stop(Duration::from_secs(5)).await);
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
    assert!(control.stop(Duration::from_secs(5)).await);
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
    assert!(!control.stop(Duration::from_millis(20)).await);
    {
      let state = control.state.lock().await;
      assert!(
        state.current.as_ref().map(|slot| slot.port) == Some(second),
        "the current serve handle must stay owned"
      );
      assert!(state.retiring.is_some());
    }

    release.send(true).expect("release the handler");
    assert!(control.stop(Duration::from_secs(5)).await);
    let state = control.state.lock().await;
    assert!(state.current.is_none() && state.retiring.is_none());
    drop(state);
    let response = client.await.expect("client task");
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
  }
}
