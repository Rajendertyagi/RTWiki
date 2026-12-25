use crate::shell::lifecycle::ListenerStopResult;
use axum::Router;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// Formats a `tokio::task::JoinError` preserving panic detail when present.
fn format_join_error(err: tokio::task::JoinError) -> String {
  if err.is_panic() {
    let payload = err.into_panic();
    let detail = payload
      .downcast_ref::<&str>()
      .map(|s| (*s).to_string())
      .or_else(|| payload.downcast_ref::<String>().cloned())
      .unwrap_or_else(|| "non-string panic payload".to_string());
    format!("HTTP listener task panicked: {detail}")
  } else {
    format!("HTTP listener task join failed: {err}")
  }
}

/// One bound listener: its port, the serve task's cancellation token and the
/// serve task itself.
///
/// The `JoinHandle` is retained on purpose: dropping it would detach the task,
/// so a bounded drain that times out would lose ownership and a later stop
/// could no longer settle it.
struct ListenerSlot {
  port: u16,
  cancel: CancellationToken,
  serve: JoinHandle<Result<(), String>>,
}

impl ListenerSlot {
  /// Waits for the serve task, bounded. Returns `(settled, error)` capturing
  /// both `axum::serve` errors and task panics (`GC-M1`).
  async fn settle(&mut self, budget: Duration) -> (bool, Option<String>) {
    match tokio::time::timeout(budget, &mut self.serve).await {
      Ok(Ok(Ok(()))) => (true, None),
      Ok(Ok(Err(err))) => (true, Some(err)),
      Ok(Err(join_err)) => (true, Some(format_join_error(join_err))),
      Err(_) => (false, None),
    }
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
  last_error: Option<String>,
}

impl ListenerState {
  /// Preserve-first error recording: never cleared by a later clean stop (`GC-M1`).
  fn record_error(&mut self, err: String) {
    if self.last_error.is_none() {
      self.last_error = Some(err);
    }
  }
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
      axum::serve(listener, router)
        .with_graceful_shutdown(async move { token.cancelled().await })
        .await
        .map_err(|err| {
          log::error!("Embedded HTTP server error: {err}");
          err.to_string()
        })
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
      let (settled, err) = retiring.settle(timeout).await;
      if let Some(err) = err {
        state.record_error(err);
      }
      if !settled {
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
      let (settled, err) = retiring.settle(timeout).await;
      if let Some(err) = err {
        state.record_error(err);
      }
      if settled {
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
  /// predecessor) to finish draining, on the caller's runtime. Preserves the
  /// first recorded serve error or task panic across repeated calls (`GC-M1`).
  ///
  /// Cancellation-safe: the tasks are cancelled in place and awaited through
  /// the shared state, so a cancelled stop leaves every handle owned.
  pub(super) async fn stop(&self, timeout: Duration) -> ListenerStopResult {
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
      let (settled, err) = retiring
        .settle(deadline.saturating_duration_since(Instant::now()))
        .await;
      if let Some(err) = err {
        state.record_error(err);
      }
      if !settled {
        log::warn!(
          "A previous HTTP listener is still draining; the current one was cancelled and both stay owned for a later stop"
        );
        return ListenerStopResult {
          settled: false,
          error: state.last_error.clone(),
        };
      }
      state.retiring = None;
    }

    if let Some(current) = state.current.as_mut() {
      let (settled, err) = current
        .settle(deadline.saturating_duration_since(Instant::now()))
        .await;
      if let Some(err) = err {
        state.record_error(err);
      }
      if !settled {
        log::warn!(
          "HTTP listener did not drain within {timeout:?}; continuing (it accepts no new connections)"
        );
        return ListenerStopResult {
          settled: false,
          error: state.last_error.clone(),
        };
      }
      state.current = None;
    }
    ListenerStopResult {
      settled: true,
      error: state.last_error.clone(),
    }
  }

  /// Test-only: install a synthetic serve task to test error/panic preservation.
  #[cfg(test)]
  pub(super) async fn install_synthetic_for_test(&self, serve: JoinHandle<Result<(), String>>) {
    let mut state = self.state.lock().await;
    state.current = Some(ListenerSlot {
      port: 1,
      cancel: CancellationToken::new(),
      serve,
    });
    self.port.store(1, Ordering::SeqCst);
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
mod tests;
