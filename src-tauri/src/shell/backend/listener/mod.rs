use crate::core::shutdown_intent::ShutdownIntent;
use crate::shell::lifecycle::ListenerStopResult;
use axum::Router;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// Single overall deadline for the pre-publish loopback `/health` probe.
pub(super) const HEALTH_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
/// Cap on `/health` response bytes read during the pre-publish probe.
const HEALTH_PROBE_MAX_BYTES: usize = 4096;

/// Outcome of [`ListenerControl::install_probed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum InstallError {
  RetiringBusy,
  ProbingBusy,
  ReplacementNotReady(String),
  ShutdownRequested,
  OwnershipChanged,
}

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
  probing: Option<ListenerSlot>,
  retiring: Option<ListenerSlot>,
  epoch: u64,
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
  #[cfg(test)]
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

  /// Bounded asynchronous loopback `/health` probe verifying an HTTP 200
  /// response under a single overall deadline (connect + write + read).
  pub(super) async fn probe_loopback_health(
    host: &str,
    port: u16,
    deadline: Duration,
  ) -> Result<(), String> {
    tokio::time::timeout(deadline, async move {
      let mut stream = TcpStream::connect((host, port))
        .await
        .map_err(|err| format!("connect failed: {err}"))?;
      let request =
        format!("GET /health HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
      stream
        .write_all(request.as_bytes())
        .await
        .map_err(|err| format!("request write failed: {err}"))?;
      let mut buf = [0u8; HEALTH_PROBE_MAX_BYTES];
      let mut total = 0usize;
      while total < buf.len() {
        match stream.read(&mut buf[total..]).await {
          Ok(0) => break,
          Ok(n) => {
            total += n;
            if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
              break;
            }
          }
          Err(err) => return Err(format!("response read failed: {err}")),
        }
      }
      let head = String::from_utf8_lossy(&buf[..total]);
      let status_line = head.lines().next().unwrap_or("");
      if status_line.starts_with("HTTP/1.1 200") || status_line.starts_with("HTTP/1.0 200") {
        Ok(())
      } else if status_line.is_empty() {
        Err("empty health response".to_string())
      } else {
        Err(format!("unexpected health status: {status_line}"))
      }
    })
    .await
    .map_err(|_| format!("health probe timed out after {deadline:?}"))?
  }

  /// Cancels and settles `state.probing` in place. On timeout the slot stays
  /// owned in `state.probing` so a later stop or install can settle it.
  async fn cancel_and_settle_probing(state: &mut ListenerState, budget: Duration) -> bool {
    let Some(probing) = state.probing.as_mut() else {
      return true;
    };
    probing.cancel.cancel();
    let (settled, err) = probing.settle(budget).await;
    if let Some(err) = err {
      state.record_error(err);
    }
    if settled {
      state.probing = None;
    }
    settled
  }

  /// Starts `prepared` in `state.probing`, drops `self.state` before running
  /// a bounded async loopback `/health` probe raced against `ShutdownIntent`
  /// and `probing`'s cancellation token, then re-acquires `self.state` to
  /// revalidate ownership and atomically publish the replacement.
  pub(super) async fn install_probed(
    &self,
    prepared: PreparedListener,
    router: Router,
    drain_timeout: Duration,
    probe_timeout: Duration,
    shutdown_intent: &ShutdownIntent,
  ) -> Result<(), InstallError> {
    let (expected_epoch, probe_port, probe_cancel, seen_seq) = {
      let mut state = self.state.lock().await;
      if let Some(retiring) = state.retiring.as_mut() {
        let (settled, err) = retiring.settle(drain_timeout).await;
        if let Some(err) = err {
          state.record_error(err);
        }
        if !settled {
          log::warn!("The previous HTTP listener is still draining; keeping the current one");
          return Err(InstallError::RetiringBusy);
        }
        state.retiring = None;
      }
      if state.probing.is_some()
        && !Self::cancel_and_settle_probing(&mut state, drain_timeout).await
      {
        log::warn!("A previous candidate HTTP listener is still draining; keeping the current one");
        return Err(InstallError::ProbingBusy);
      }
      if shutdown_intent.is_requested() {
        return Err(InstallError::ShutdownRequested);
      }
      if state.current.is_none() {
        return Err(InstallError::OwnershipChanged);
      }
      let new_slot = Self::spawn(prepared.listener, router);
      let port = new_slot.port;
      let cancel = new_slot.cancel.clone();
      let epoch = state.epoch;
      let seq = shutdown_intent.sequence();
      // Persistent ownership (token + JoinHandle) before dropping the lock.
      state.probing = Some(new_slot);
      (epoch, port, cancel, seq)
    };

    // Out-of-lock async probe raced against direct stop cancellation and shutdown.
    let probe_outcome = tokio::select! {
      res = Self::probe_loopback_health(&self.host, probe_port, probe_timeout) => {
        match res {
          Ok(()) => Ok(()),
          Err(err) => Err(InstallError::ReplacementNotReady(err)),
        }
      }
      _ = probe_cancel.cancelled() => Err(InstallError::OwnershipChanged),
      _ = shutdown_intent.wait_for_change(seen_seq) => Err(InstallError::ShutdownRequested),
    };

    let mut state = self.state.lock().await;
    if let Err(err) = probe_outcome {
      let settled = Self::cancel_and_settle_probing(&mut state, drain_timeout).await;
      if !settled {
        log::warn!(
          "Candidate HTTP listener on port {probe_port} did not settle within {drain_timeout:?}; kept owned for later stop"
        );
      }
      return Err(err);
    }

    if shutdown_intent.is_requested() {
      let _ = Self::cancel_and_settle_probing(&mut state, drain_timeout).await;
      return Err(InstallError::ShutdownRequested);
    }

    let still_owned = state.epoch == expected_epoch
      && state.current.is_some()
      && state.probing.as_ref().map(|slot| slot.port) == Some(probe_port);
    if !still_owned {
      let _ = Self::cancel_and_settle_probing(&mut state, drain_timeout).await;
      return Err(InstallError::OwnershipChanged);
    }

    let new_slot = state.probing.take().ok_or(InstallError::OwnershipChanged)?;
    state.epoch = state.epoch.wrapping_add(1);
    let old = state.current.replace(new_slot);
    self.port.store(probe_port, Ordering::SeqCst);
    if let Some(old) = old {
      old.cancel.cancel();
      state.retiring = Some(old);
    }
    if let Some(retiring) = state.retiring.as_mut() {
      let (settled, err) = retiring.settle(drain_timeout).await;
      if let Some(err) = err {
        state.record_error(err);
      }
      if settled {
        state.retiring = None;
      } else {
        log::warn!(
          "The previous HTTP listener did not drain within {drain_timeout:?}; it accepts no new connections and is kept for a later stop"
        );
      }
    }
    Ok(())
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
    if let Some(slot) = state.probing.as_mut() {
      slot.cancel.cancel();
    }
    if let Some(slot) = state.retiring.as_mut() {
      slot.cancel.cancel();
    }

    // Settle any in-flight candidate probe before retiring/current.
    if let Some(probing) = state.probing.as_mut() {
      let (settled, err) = probing
        .settle(deadline.saturating_duration_since(Instant::now()))
        .await;
      if let Some(err) = err {
        state.record_error(err);
      }
      if !settled {
        log::warn!(
          "A candidate HTTP listener is still draining; all listeners stay owned for a later stop"
        );
        return ListenerStopResult {
          settled: false,
          error: state.last_error.clone(),
        };
      }
      state.probing = None;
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

  /// Test-only: how many serve handles the control still owns (0, 1, 2 or 3).
  #[cfg(test)]
  pub(super) async fn owned_handles(&self) -> usize {
    let state = self.state.lock().await;
    usize::from(state.current.is_some())
      + usize::from(state.probing.is_some())
      + usize::from(state.retiring.is_some())
  }
}

#[cfg(test)]
mod tests;
