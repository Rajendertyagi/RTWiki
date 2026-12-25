use super::BackupGate;
use std::sync::atomic::Ordering;
use std::sync::PoisonError;
use tokio::sync::OwnedMutexGuard;

/// Held for the whole backup blocking operation; serialises backups and keeps
/// restore and shutdown out while the `.partial` file dance runs. `'static`
/// via [`OwnedMutexGuard`] so it moves directly into `spawn_blocking` (`R10-C1`).
pub struct BackupGuard {
  pub(super) _lock: OwnedMutexGuard<()>,
}

/// RAII shutdown barrier for backup coordination (mirrors
/// `restore_service::ShutdownBarrier`).
///
/// [`BackupGate::begin_shutdown`] closes backup admission before its first
/// `.await` and drains admitted owners, the exclusive backup lease, and any
/// running `VACUUM INTO` under one shared timeout. Dropping the barrier
/// without [`Self::commit`] (including on timeout or cancellation) cleanly
/// reopens admission so a `Deferred` shutdown never leaves the process in a
/// half-shutdown state.
pub struct BackupShutdownBarrier {
  pub(super) gate: BackupGate,
  pub(super) _lease: Option<BackupGuard>,
  pub(super) owns_admission: bool,
  pub(super) committed: bool,
}

impl BackupShutdownBarrier {
  /// Commits shutdown so backup admission stays permanently closed when the
  /// barrier drops after `DbWorker::close()`.
  pub fn commit(&mut self) {
    self.committed = true;
  }
}

/// Counts one admitted independent backup owner (manual or scheduled, covering
/// its blocking body and any post-lease scheduled bookkeeping). Created BEFORE
/// `tokio::spawn` and moved into the task so an unpolled or panicked task can
/// never leak the count (`F15`, `R8-7`, `R9-F6`).
pub struct AdmittedBackupGuard {
  pub(super) gate: BackupGate,
}

/// Marks one running VACUUM; the count drops on drop from the blocking task.
pub struct VacuumActivity {
  pub(super) gate: BackupGate,
}

/// Owns one running VACUUM's interrupt registration; clears it on drop.
///
/// The handle lives in this guard rather than in a manual install/clear pair
/// so every exit path -- including a panic in the blocking task -- removes it
/// from the process-wide gate. A leaked handle would keep being interrupted
/// by every later restore or quit.
pub struct InterruptGuard {
  pub(super) gate: BackupGate,
  pub(super) id: u64,
}

impl Drop for BackupShutdownBarrier {
  fn drop(&mut self) {
    // Drop the exclusive lease before reopening admission.
    let _ = self._lease.take();
    if !self.committed && self.owns_admission {
      let mut state = self
        .gate
        .inner
        .admission
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
      state.closed = false;
      self.gate.inner.closed_tx.send_replace(false);
    }
  }
}

impl Drop for AdmittedBackupGuard {
  fn drop(&mut self) {
    let mut state = self
      .gate
      .inner
      .admission
      .lock()
      .unwrap_or_else(PoisonError::into_inner);
    state.owners = state.owners.saturating_sub(1);
    self.gate.inner.owners_tx.send_replace(state.owners);
  }
}

impl Drop for VacuumActivity {
  fn drop(&mut self) {
    self
      .gate
      .inner
      .vacuum_running
      .fetch_sub(1, Ordering::SeqCst);
    self.gate.inner.vacuum_done.notify_waiters();
  }
}

impl Drop for InterruptGuard {
  fn drop(&mut self) {
    if let Ok(mut slots) = self.gate.inner.interrupts.lock() {
      slots.retain(|(slot_id, _)| *slot_id != self.id);
    }
  }
}
