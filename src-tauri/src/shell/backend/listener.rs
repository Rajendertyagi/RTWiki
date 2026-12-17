use axum::Router;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// One bound listener: the serve task's cancellation token and the channel it
/// signals completion on.
struct ListenerSlot {
  port: u16,
  cancel: CancellationToken,
  done: oneshot::Receiver<()>,
}

/// Owns the current Axum listener and swaps it for a rebind.
pub(super) struct ListenerControl {
  host: String,
  current: Mutex<Option<ListenerSlot>>,
}

impl ListenerControl {
  pub(super) fn new(host: impl Into<String>) -> Self {
    Self {
      host: host.into(),
      current: Mutex::new(None),
    }
  }

  /// Binds `requested_port` and starts serving `router` on it. Returns the
  /// actually bound port (relevant for port 0 in tests). A previous listener
  /// must have been stopped first; refusing here prevents a leaked serve task.
  pub(super) async fn start(&self, requested_port: u16, router: Router) -> std::io::Result<u16> {
    if self.is_listening() {
      return Err(std::io::Error::other(
        "a listener is already running; stop it before rebinding",
      ));
    }
    let addr = resolve_bind_addr(&self.host, requested_port)?;
    let listener = TcpListener::bind(addr).await?;
    let port = listener.local_addr()?.port();
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let (done_tx, done_rx) = oneshot::channel();
    tokio::spawn(async move {
      let result = axum::serve(listener, router)
        .with_graceful_shutdown(async move { token.cancelled().await })
        .await;
      // Signal before logging: the drain waiter only needs the task gone.
      let _ = done_tx.send(());
      if let Err(err) = result {
        log::error!("Embedded HTTP server error: {err}");
      }
    });
    let mut guard = self
      .current
      .lock()
      .map_err(|_| std::io::Error::other("listener state lock poisoned"))?;
    *guard = Some(ListenerSlot {
      port,
      cancel,
      done: done_rx,
    });
    Ok(port)
  }

  /// Cancels the current listener and waits up to `timeout` for the serve
  /// task to finish draining, on the caller's runtime. A timeout is reported
  /// as a warning, not an error: the listener already accepts no new
  /// connections, and Bun's shutdown force-closes after the same bound rather
  /// than hanging (`bootstrap.ts:564-571`). Returns true when the drain
  /// completed.
  pub(super) async fn stop(&self, timeout: Duration) -> bool {
    let slot = match self.current.lock() {
      Ok(mut guard) => guard.take(),
      Err(poisoned) => poisoned.into_inner().take(),
    };
    let Some(slot) = slot else {
      return true;
    };
    slot.cancel.cancel();
    match tokio::time::timeout(timeout, slot.done).await {
      Ok(Ok(())) | Ok(Err(_)) => true,
      Err(_) => {
        log::warn!(
          "HTTP listener did not drain within {timeout:?}; continuing (it accepts no new connections)"
        );
        false
      }
    }
  }

  pub(super) fn current_port(&self) -> Option<u16> {
    self
      .current
      .lock()
      .ok()
      .and_then(|guard| guard.as_ref().map(|slot| slot.port))
  }

  pub(super) fn is_listening(&self) -> bool {
    self
      .current
      .lock()
      .map(|guard| guard.is_some())
      .unwrap_or(false)
  }
}

fn resolve_bind_addr(host: &str, port: u16) -> std::io::Result<SocketAddr> {
  use std::net::ToSocketAddrs;
  (host, port)
    .to_socket_addrs()?
    .next()
    .ok_or_else(|| std::io::Error::other(format!("could not resolve {host}:{port}")))
}
