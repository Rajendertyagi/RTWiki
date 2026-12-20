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
/// draining after a timed-out stop (kept so a later stop can settle it).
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
  /// The serving port for synchronous readers (`url()`, restart checks);
  /// 0 while no listener is serving.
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
  /// `AddrInUse` and changes nothing.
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
  /// Returns false (dropping the prepared listener, never served) when a
  /// predecessor from an earlier timed-out stop could not be settled first:
  /// the current listener keeps serving instead of accumulating tasks.
  pub(super) async fn install(
    &self,
    prepared: PreparedListener,
    router: Router,
    timeout: Duration,
  ) -> bool {
    let mut state = self.state.lock().await;
    if let Some(retiring) = state.retiring.as_mut() {
      if !retiring.settle(timeout).await {
        log::warn!("The previous HTTP listener is still draining; keeping the current one");
        return false;
      }
      state.retiring = None;
    }
    let new_slot = Self::spawn(prepared.listener, router);
    let port = new_slot.port;
    if let Some(mut old) = state.current.take() {
      old.cancel.cancel();
      if !old.settle(timeout).await {
        log::warn!(
          "The previous HTTP listener did not drain within {timeout:?}; it accepts no new connections and is kept for a later stop"
        );
        state.retiring = Some(old);
      }
    }
    state.current = Some(new_slot);
    self.port.store(port, Ordering::SeqCst);
    true
  }

  /// Boot path: bind and serve `requested_port`. Returns the actually bound
  /// port (relevant for port 0 in tests).
  pub(super) async fn start(&self, requested_port: u16, router: Router) -> std::io::Result<u16> {
    {
      let state = self.state.lock().await;
      if state.current.is_some() {
        return Err(std::io::Error::other(
          "a listener is already running; stop it before rebinding",
        ));
      }
    }
    let prepared = self.bind(requested_port).await?;
    let port = prepared.port();
    if !self.install(prepared, router, Duration::from_secs(1)).await {
      return Err(std::io::Error::other(
        "the previous HTTP listener is still draining",
      ));
    }
    Ok(port)
  }

  /// Cancels the current listener and waits up to `timeout` for it (and any
  /// predecessor) to finish draining, on the caller's runtime. A timeout is
  /// reported as a warning, not an error: the listener already accepts no new
  /// connections. Returns true when every serve task was settled.
  ///
  /// The serve handles are always retained: a listener that times out stays
  /// owned (in `current` or `retiring`) so a later stop can settle it.
  pub(super) async fn stop(&self, timeout: Duration) -> bool {
    let mut state = self.state.lock().await;
    let deadline = Instant::now() + timeout;
    // Cancel in place: the handle stays owned even if a predecessor below
    // cannot be settled.
    if let Some(slot) = state.current.as_mut() {
      slot.cancel.cancel();
    }
    self.port.store(0, Ordering::SeqCst);

    // Settle a predecessor first: at most one listener is ever retiring, so a
    // timed-out predecessor has to finish before the current one can be kept.
    if let Some(retiring) = state.retiring.as_mut() {
      if !retiring
        .settle(deadline.saturating_duration_since(Instant::now()))
        .await
      {
        log::warn!(
          "A previous HTTP listener is still draining; the current one was cancelled and stays owned for a later stop"
        );
        // Both are cancelled and accept nothing; `current` stays in its slot,
        // so nothing is detached and a later stop can settle both.
        return false;
      }
      state.retiring = None;
    }

    match state.current.take() {
      Some(mut slot) => {
        if slot
          .settle(deadline.saturating_duration_since(Instant::now()))
          .await
        {
          true
        } else {
          log::warn!(
            "HTTP listener did not drain within {timeout:?}; continuing (it accepts no new connections)"
          );
          state.retiring = Some(slot);
          false
        }
      }
      None => true,
    }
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
}

#[cfg(test)]
mod tests {
  use super::*;
  use axum::routing::get;
  use std::sync::Arc;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};

  /// One in-flight request keeps Axum's graceful shutdown waiting, so a short
  /// drain timeout fires. The serve handle must survive that timeout: a later
  /// stop settles the same task instead of detaching it.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn a_slow_drain_times_out_and_a_later_stop_settles_it() {
    let control = Arc::new(ListenerControl::new("127.0.0.1"));
    let router = Router::new().route(
      "/slow",
      get(|| async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        "ok"
      }),
    );
    let port = control.start(0, router).await.expect("start");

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
    });
    // Let the request reach the handler before draining.
    tokio::time::sleep(Duration::from_millis(50)).await;

    assert!(
      !control.stop(Duration::from_millis(50)).await,
      "the in-flight request outlasts the short timeout"
    );
    assert!(
      control.stop(Duration::from_secs(5)).await,
      "a later stop settles the retained serve task"
    );
    client.await.expect("client");
    let state = control.state.lock().await;
    assert!(
      state.retiring.is_none() && state.current.is_none(),
      "no serve task is left behind"
    );
    drop(state);
  }

  /// A successful install serves the new port and retires the old listener.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn installing_a_prepared_listener_swaps_and_drains_the_old_one() {
    let control = Arc::new(ListenerControl::new("127.0.0.1"));
    let router = Router::new().route("/health", get(|| async { "ok" }));
    let first = control.start(0, router.clone()).await.expect("first");

    let prepared = control.bind(0).await.expect("bind replacement");
    let second = prepared.port();
    assert_ne!(first, second);
    assert!(
      control
        .install(prepared, router, Duration::from_secs(5))
        .await,
      "the old listener drains and the new one is installed"
    );
    assert_eq!(control.current_port(), Some(second));
    // The old port is gone (its socket was closed when the task settled).
    assert!(
      tokio::net::TcpStream::connect(("127.0.0.1", first))
        .await
        .is_err(),
      "the old listener stopped"
    );
    assert!(control.stop(Duration::from_secs(5)).await);
  }

  /// A stuck predecessor must never cost the current serve handle: `stop`
  /// cancels the current listener in place and leaves it owned, so a later
  /// stop (after the predecessor drains) still settles both tasks.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn a_stuck_retiring_listener_leaves_the_current_handle_owned() {
    let control = Arc::new(ListenerControl::new("127.0.0.1"));
    let router = Router::new().route(
      "/slow",
      get(|| async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        "ok"
      }),
    );
    let first_port = control.start(0, router.clone()).await.expect("first");
    let client = tokio::spawn(async move {
      let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", first_port))
        .await
        .expect("connect");
      stream
        .write_all(
          format!(
            "GET /slow HTTP/1.1\r\nHost: 127.0.0.1:{first_port}\r\nConnection: close\r\n\r\n"
          )
          .as_bytes(),
        )
        .await
        .expect("write request");
      let mut response = Vec::new();
      let _ = stream.read_to_end(&mut response).await;
    });
    tokio::time::sleep(Duration::from_millis(50)).await;

    // A short drain timeout leaves the first listener in `retiring`.
    assert!(!control.stop(Duration::from_millis(50)).await);
    {
      let state = control.state.lock().await;
      assert!(
        state.retiring.is_some(),
        "the first listener is stuck retiring"
      );
      assert!(state.current.is_none());
    }

    // A second listener becomes current directly (install() refuses while the
    // predecessor is stuck, which is exactly the state under test).
    let prepared = control.bind(0).await.expect("bind second");
    let second = ListenerControl::spawn(prepared.listener, router);
    let second_port = second.port;
    control.state.lock().await.current = Some(second);

    // The predecessor still will not settle: the stop reports failure but the
    // second handle stays owned in `current`, never detached.
    assert!(!control.stop(Duration::from_millis(20)).await);
    {
      let state = control.state.lock().await;
      assert!(
        state.current.is_some(),
        "the current serve handle must stay owned"
      );
      assert_eq!(
        state.current.as_ref().map(|slot| slot.port),
        Some(second_port)
      );
      assert!(state.retiring.is_some());
    }

    // Once the slow request finishes, one final stop settles everything.
    client.await.expect("client");
    assert!(control.stop(Duration::from_secs(5)).await);
    let state = control.state.lock().await;
    assert!(state.current.is_none() && state.retiring.is_none());
    drop(state);
  }
}
