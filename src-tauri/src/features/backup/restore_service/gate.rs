//! The process-wide restore gate.
//!
//! It has three jobs:
//!
//! - **Serialise restores.** Bun's single event loop is what keeps two
//!   restores from interleaving; in Rust the swap awaits the worker close, so
//!   without a gate a second restore could start moving files while the first
//!   is between its renames.
//! - **Let the quit path wait for one, bounded.** Closing the database and
//!   the logger under a restore that is still renaming files would kill the
//!   process mid-swap (a data-loss class, narrow window). The lifecycle waits
//!   on this gate before shutting down; if a restore holds it past the
//!   deadline, shutdown is deferred with a clear report instead of racing it.
//! - **Publish the swap window.** While the database file is actually being
//!   moved and copied, the shell's synchronous settings reads/writes (window
//!   geometry, close behaviour) must not open the database: a write inside
//!   the copy window can leave `-wal`/`-shm` beside the restored file and a
//!   held handle can make the rollback renames fail on Windows. They fail
//!   fast while [`RestoreGate::is_swapping`] is set and fall back to their
//!   remembered values, exactly as they already do for a busy database.
//!
//! The shutdown's wait is a bounded *acquire-and-release*: a restore that
//! starts after it is the same pre-existing exposure as before (the restore
//! route itself requests the shutdown only once it has finished, so the
//! normal flow never races).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

struct GateInner {
  lock: tokio::sync::Mutex<()>,
  in_progress: AtomicBool,
  swapping: AtomicBool,
}

/// The gate handle. Cloning shares the same process-wide state, so a test can
/// construct an isolated gate while production uses [`restore_gate`].
#[derive(Clone)]
pub struct RestoreGate {
  inner: Arc<GateInner>,
}

/// Held for the whole restore; marks it in progress.
pub struct RestoreGuard<'a> {
  gate: &'a RestoreGate,
  _lock: tokio::sync::MutexGuard<'a, ()>,
}

/// Held for the file swap only; marks it in progress.
pub struct SwapGuard<'a> {
  gate: &'a RestoreGate,
}

impl RestoreGate {
  pub fn new() -> Self {
    Self {
      inner: Arc::new(GateInner {
        lock: tokio::sync::Mutex::new(()),
        in_progress: AtomicBool::new(false),
        swapping: AtomicBool::new(false),
      }),
    }
  }

  /// Acquires the gate for one restore; serialises concurrent restores.
  pub async fn acquire(&self) -> RestoreGuard<'_> {
    let lock = self.inner.lock.lock().await;
    self.inner.in_progress.store(true, Ordering::SeqCst);
    RestoreGuard {
      gate: self,
      _lock: lock,
    }
  }

  /// Whether a restore currently holds the gate.
  pub fn is_restore_in_progress(&self) -> bool {
    self.inner.in_progress.load(Ordering::SeqCst)
  }

  /// Whether the file swap is running right now (see the module docs).
  pub fn is_swapping(&self) -> bool {
    self.inner.swapping.load(Ordering::SeqCst)
  }

  /// Marks the file swap as running. Only called while holding a
  /// [`RestoreGuard`] in production; public so the settings fail-fast path
  /// can be tested with an isolated gate.
  pub fn begin_swap(&self) -> SwapGuard<'_> {
    self.inner.swapping.store(true, Ordering::SeqCst);
    SwapGuard { gate: self }
  }

  /// Waits at most `timeout` for an in-flight restore to release the gate.
  /// True when the gate is free (or became free). The lock is released
  /// before returning, so the caller does not hold it.
  pub async fn wait_idle(&self, timeout: Duration) -> bool {
    match tokio::time::timeout(timeout, self.inner.lock.lock()).await {
      Ok(guard) => {
        drop(guard);
        true
      }
      Err(_) => false,
    }
  }
}

impl Default for RestoreGate {
  fn default() -> Self {
    Self::new()
  }
}

impl Drop for RestoreGuard<'_> {
  fn drop(&mut self) {
    self.gate.inner.in_progress.store(false, Ordering::SeqCst);
  }
}

impl Drop for SwapGuard<'_> {
  fn drop(&mut self) {
    self.gate.inner.swapping.store(false, Ordering::SeqCst);
  }
}

/// The one gate this process uses.
pub fn restore_gate() -> &'static RestoreGate {
  static GATE: OnceLock<RestoreGate> = OnceLock::new();
  GATE.get_or_init(RestoreGate::new)
}
