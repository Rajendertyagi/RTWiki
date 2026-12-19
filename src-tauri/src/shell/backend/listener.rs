use axum::Router;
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
    // Resolve and bind on the runtime: `TcpListener::bind` accepts the
    // (host, port) pair directly, so no blocking `ToSocketAddrs` call is made
    // on an async worker. A taken port still surfaces as `AddrInUse`.
    let listener = TcpListener::bind((self.host.as_str(), requested_port)).await?;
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
    // Store the slot on the recovered lock path: a poisoned lock must never
    // drop the cancel token of the task just spawned, or the Axum serve task
    // would run forever. `stop()` has the same recovery guarantee.
    let mut guard = self
      .current
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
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

#[cfg(test)]
mod tests {
  use super::*;
  use axum::routing::get;
  use std::sync::Arc;

  /// Poisons `control`'s slot lock by panicking while holding it.
  fn poison_control(control: &Arc<ListenerControl>) {
    let poisoner = Arc::clone(control);
    let _ = std::thread::spawn(move || {
      let _guard = poisoner.current.lock().expect("fresh lock");
      panic!("poison the listener lock");
    })
    .join();
    assert!(
      control.current.is_poisoned(),
      "the lock must actually be poisoned"
    );
  }

  /// Even with a poisoned slot lock, `start` must store the serve task's
  /// cancel (recovering the guard) so the task can never be leaked.
  #[tokio::test]
  async fn a_poisoned_start_stores_the_cancel_and_the_task_stops() {
    let control = Arc::new(ListenerControl::new("127.0.0.1"));
    poison_control(&control);

    let router = Router::new().route("/health", get(|| async { "ok" }));
    control.start(0, router).await.expect("start recovers");

    let cancel = control
      .current
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner())
      .as_ref()
      .expect("the serve task's slot was stored")
      .cancel
      .clone();
    assert!(!cancel.is_cancelled(), "the task is running before stop");

    assert!(
      control.stop(Duration::from_secs(5)).await,
      "the stored cancel drains the serve task"
    );
    assert!(cancel.is_cancelled(), "the serve task was cancelled");
  }
}
