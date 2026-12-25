//! The process-wide backup gate.
//!
//! It has two jobs:
//!
//! - **Serialise backups.** `VACUUM INTO` now runs on its own short-lived
//!   connection off the DB worker, so the remove-partial / vacuum / verify /
//!   rename sequence around it is no longer serialised by the worker's job
//!   queue. Without a gate, two concurrent backups of the same slot could
//!   interleave their filesystem steps and make both fail (the second removes
//!   the first's in-progress file, then the first's rename finds nothing).
//!   Backups are rare, so process-wide serialisation costs nothing real.
//! - **Let restore and quit interrupt or await one.** The backup's read-only
//!   connection keeps a read transaction open for the whole VACUUM: on Windows
//!   that holds the database file open (a restore's renames fail with a
//!   sharing violation) and it keeps the WAL from being truncated (the
//!   shutdown `wal_checkpoint(TRUNCATE)` reports busy). Restore and the
//!   shutdown sequence therefore take this gate before `DbWorker::close()`,
//!   interrupting the running VACUUM through its [`InterruptHandle`].
//!
//! Each backup runs inside an independent admitted owner (`AdmittedBackupGuard`)
//! that transfers the `'static` exclusive lease (`BackupGuard`) into a single
//! `spawn_blocking` body covering `VACUUM INTO`, validation, slot publication,
//! and partial cleanup. Caller cancellation cannot release the lease early.
//! The gate also tracks running `VACUUM INTO` handles (`VacuumActivity` and
//! [`InterruptGuard`]) so restore and shutdown can interrupt SQLite cleanly
//! and never leak an interrupt handle if a blocking task unwinds.

mod guards;
#[cfg(test)]
mod tests;

pub use guards::{
  AdmittedBackupGuard, BackupGuard, BackupShutdownBarrier, InterruptGuard, VacuumActivity,
};

use super::super::restore_service::{restore_gate, RestoreGate};
use rusqlite::InterruptHandle;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use tokio::sync::{watch, Mutex as AsyncMutex, Notify};
use tokio_util::sync::CancellationToken;

/// How often a wait for the VACUUM retries the interrupt. The handle is
/// installed by the blocking task itself, so an interrupt issued just before
/// that would otherwise be lost; retrying closes the race. Shared with the
/// shutdown's schedule wait, which needs the same cadence.
pub const INTERRUPT_RETRY: Duration = Duration::from_millis(50);

pub(super) struct AdmissionState {
  pub(super) closed: bool,
  pub(super) owners: usize,
}

pub(super) struct GateInner {
  /// Associated restore gate for the `R3` restore fence. Production uses the
  /// process-wide [`restore_gate`]; isolated tests bind their own
  /// [`RestoreGate`] so parallel tests never contend on global restore state.
  restore_gate: RestoreGate,
  /// Owned-guard mutex so `BackupGuard` is `'static` and can travel into a
  /// spawned backup owner and its single `spawn_blocking` body (`R10-C1`).
  lock: Arc<AsyncMutex<()>>,
  /// Admission closure flag and admitted backup-owner count under one short
  /// mutex so shutdown admission closure and owner admission are atomic.
  pub(super) admission: Mutex<AdmissionState>,
  /// Publishes admission closure (`true` = closed) so queued backup owners
  /// waiting on `lock` wake immediately instead of stalling until timeout.
  pub(super) closed_tx: watch::Sender<bool>,
  /// Publishes the admitted-owner count (`0` = idle). Every write uses
  /// `send_replace`, never `send`, so zero-receiver updates cannot leave a
  /// stale non-zero count (`R9-F6`).
  pub(super) owners_tx: watch::Sender<usize>,
  /// Number of active `VACUUM INTO` statements, maintained by RAII
  /// [`VacuumActivity`] guards inside the blocking task so restore and
  /// shutdown can confirm no read transaction remains open on the DB file.
  pub(super) vacuum_running: AtomicUsize,
  pub(super) vacuum_done: Notify,
  next_interrupt_id: AtomicU64,
  /// The running vacuums' interrupt handles, each under its own id.
  pub(super) interrupts: Mutex<Vec<(u64, InterruptHandle)>>,
}

/// The gate handle. Cloning shares the same process-wide state, so a test can
/// construct an isolated gate while production uses [`backup_gate`].
#[derive(Clone)]
pub struct BackupGate {
  pub(super) inner: Arc<GateInner>,
}

impl BackupGate {
  /// Creates an isolated backup gate paired with its own isolated
  /// [`RestoreGate`], so parallel tests never observe each other's restore
  /// state.
  pub fn new() -> Self {
    Self::with_restore_gate(RestoreGate::new())
  }

  /// Creates a backup gate explicitly paired with `restore_gate` for the `R3`
  /// restore fence.
  pub fn with_restore_gate(restore_gate: RestoreGate) -> Self {
    let (closed_tx, _) = watch::channel(false);
    let (owners_tx, _) = watch::channel(0usize);
    Self {
      inner: Arc::new(GateInner {
        restore_gate,
        lock: Arc::new(AsyncMutex::new(())),
        admission: Mutex::new(AdmissionState {
          closed: false,
          owners: 0,
        }),
        closed_tx,
        owners_tx,
        vacuum_running: AtomicUsize::new(0),
        vacuum_done: Notify::new(),
        next_interrupt_id: AtomicU64::new(0),
        interrupts: Mutex::new(Vec::new()),
      }),
    }
  }

  /// Returns the [`RestoreGate`] associated with this backup gate.
  pub fn restore_gate(&self) -> RestoreGate {
    self.inner.restore_gate.clone()
  }

  /// Whether backup admission has been closed (e.g. by shutdown).
  pub fn is_closed(&self) -> bool {
    self
      .inner
      .admission
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .closed
  }

  /// Whether backup admission is closed OR a restore holds unresolved ownership
  /// (`R3` restore fence).
  pub fn is_closed_or_restore_in_progress(&self) -> bool {
    self.is_closed() || self.inner.restore_gate.is_restore_in_progress()
  }

  /// Closes backup admission atomically under the admission mutex and wakes
  /// any queued backup owners waiting to acquire the exclusive lease.
  pub fn close_admission(&self) {
    let mut state = self
      .inner
      .admission
      .lock()
      .unwrap_or_else(PoisonError::into_inner);
    state.closed = true;
    self.inner.closed_tx.send_replace(true);
  }

  /// Integration-test-only helper: resets the process-wide backup and restore
  /// gate singletons between serialized tests in `tests/backup_restore/`. Never
  /// call from production code.
  #[doc(hidden)]
  pub fn reset_for_tests(&self) {
    let mut state = self
      .inner
      .admission
      .lock()
      .unwrap_or_else(PoisonError::into_inner);
    state.closed = false;
    self.inner.closed_tx.send_replace(false);
    drop(state);
    self.inner.restore_gate.reset_for_tests();
  }

  /// Closes backup admission, drains admitted owners, acquires the exclusive
  /// backup lease, and waits for any running `VACUUM INTO` to finish under one
  /// shared `timeout`. Returns `None` on timeout, dropping its internal RAII
  /// barrier uncommitted so admission cleanly reopens.
  pub async fn begin_shutdown(&self, timeout: Duration) -> Option<BackupShutdownBarrier> {
    let deadline = tokio::time::Instant::now() + timeout;
    let owns_admission = {
      let mut state = self
        .inner
        .admission
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
      let was_closed = state.closed;
      state.closed = true;
      self.inner.closed_tx.send_replace(true);
      !was_closed
    };
    let mut barrier = BackupShutdownBarrier {
      gate: self.clone(),
      _lease: None,
      owns_admission,
      committed: false,
    };

    let remaining = || deadline.saturating_duration_since(tokio::time::Instant::now());
    if !self.wait_owners_idle(remaining()).await {
      return None;
    }
    let lease = self.lock_after_interrupt(remaining()).await?;
    barrier._lease = Some(lease);
    if !self.wait_vacuum_idle(remaining()).await {
      return None;
    }
    Some(barrier)
  }

  /// Checks `closed` atomically with incrementing the admitted-owner count
  /// under the admission mutex, and enforces the `R3` restore fence without
  /// ever nesting `BackupGate` -> `GateState` locks (preserving the Group C
  /// lock order `intent -> GateState -> BackupGate`). Returns `None` if
  /// admission is closed or a restore holds unresolved ownership.
  pub fn try_admit_owner(&self) -> Option<AdmittedBackupGuard> {
    if self.inner.restore_gate.is_restore_in_progress() {
      return None;
    }
    let guard = {
      let mut state = self
        .inner
        .admission
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
      if state.closed {
        return None;
      }
      state.owners += 1;
      self.inner.owners_tx.send_replace(state.owners);
      AdmittedBackupGuard { gate: self.clone() }
    };
    if self.inner.restore_gate.is_restore_in_progress() {
      drop(guard);
      return None;
    }
    Some(guard)
  }

  /// Current number of admitted backup owners (0 = idle).
  pub fn admitted_owners(&self) -> usize {
    self
      .inner
      .admission
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .owners
  }

  /// Waits until all admitted backup owners have finished (`owners == 0`),
  /// retrying [`Self::interrupt`] on [`INTERRUPT_RETRY`] so a long `VACUUM`
  /// stops promptly. Uses a `watch` receiver (cancel-safe, no lost wakeup) and
  /// never holds `watch::Ref` across an `.await` (`R8-7`, `R9-F6`).
  pub async fn wait_owners_idle(&self, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut rx = self.inner.owners_tx.subscribe();
    loop {
      let count = *rx.borrow_and_update();
      if count == 0 {
        return true;
      }
      self.interrupt();
      let wake = deadline.min(tokio::time::Instant::now() + INTERRUPT_RETRY);
      match tokio::time::timeout_at(wake, rx.changed()).await {
        Ok(Ok(())) => {}
        Ok(Err(_)) => return *rx.borrow_and_update() == 0,
        Err(_) => {
          if tokio::time::Instant::now() >= deadline {
            return *rx.borrow_and_update() == 0;
          }
        }
      }
    }
  }

  /// Passively waits until all admitted backup owners have finished
  /// (`owners == 0`) without interrupting any running `VACUUM INTO`.
  /// Intended for tests and observers that want the in-flight backup to
  /// complete normally; restore and shutdown use [`Self::wait_owners_idle`].
  pub async fn wait_owners_idle_passive(&self, timeout: Duration) -> bool {
    let mut rx = self.inner.owners_tx.subscribe();
    tokio::time::timeout(timeout, rx.wait_for(|count| *count == 0))
      .await
      .is_ok_and(|res| res.is_ok())
  }

  /// Acquires the gate for one backup; serialises concurrent backups.
  pub async fn acquire(&self) -> BackupGuard {
    BackupGuard {
      _lock: Arc::clone(&self.inner.lock).lock_owned().await,
    }
  }

  /// Acquires the exclusive backup lease while admission stays open, no
  /// restore is in progress, and `cancel` is not triggered. Uses cancel-safe
  /// `watch::Receiver::wait_for` alongside `Mutex::lock_owned` so a queued
  /// owner wakes immediately on shutdown, restore start, or schedule stop
  /// without stalling `wait_owners_idle` until timeout.
  pub async fn acquire_if_open(&self, cancel: Option<&CancellationToken>) -> Option<BackupGuard> {
    if self.is_closed_or_restore_in_progress()
      || cancel.is_some_and(CancellationToken::is_cancelled)
    {
      return None;
    }
    let mut closed_rx = self.inner.closed_tx.subscribe();
    let mut restore_rx = self.inner.restore_gate.phase_rx();
    let lock_fut = Arc::clone(&self.inner.lock).lock_owned();
    tokio::pin!(lock_fut);
    let cancel_fut = async {
      match cancel {
        Some(token) => token.cancelled().await,
        None => std::future::pending::<()>().await,
      }
    };
    let guard = tokio::select! {
      biased;
      _ = closed_rx.wait_for(|closed| *closed) => return None,
      _ = restore_rx.wait_for(|phase| !phase.is_settled()) => return None,
      _ = cancel_fut => return None,
      guard = &mut lock_fut => guard,
    };
    if self.is_closed_or_restore_in_progress()
      || cancel.is_some_and(CancellationToken::is_cancelled)
    {
      drop(guard);
      return None;
    }
    Some(BackupGuard { _lock: guard })
  }

  /// Marks one running VACUUM until the returned guard drops.
  pub fn vacuum_activity(&self) -> VacuumActivity {
    self.inner.vacuum_running.fetch_add(1, Ordering::SeqCst);
    VacuumActivity { gate: self.clone() }
  }

  /// Registers a running VACUUM's interrupt handle; the handle is removed
  /// when the returned guard drops.
  pub fn install_interrupt(&self, handle: InterruptHandle) -> InterruptGuard {
    let id = self.inner.next_interrupt_id.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut slots) = self.inner.interrupts.lock() {
      slots.push((id, handle));
    }
    InterruptGuard {
      gate: self.clone(),
      id,
    }
  }

  /// Interrupts every running VACUUM. Safe to call when none runs: it is a
  /// no-op, exactly as `sqlite3_interrupt` is.
  pub fn interrupt(&self) {
    if let Ok(slots) = self.inner.interrupts.lock() {
      for (_, handle) in slots.iter() {
        handle.interrupt();
      }
    }
  }

  /// Waits until no `VACUUM INTO` is running, retrying the interrupt so one
  /// that starts (or installs its handle) after the first call is still
  /// stopped. Bounded; true when idle.
  pub async fn wait_vacuum_idle(&self, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
      // Register before checking, so a completion between the check and the
      // await cannot be lost. `enable` is what registers: `notified()` alone
      // does nothing until the future is polled, and `notify_waiters` wakes
      // only waiters registered at the time of the call.
      let notified = self.inner.vacuum_done.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      if self.inner.vacuum_running.load(Ordering::SeqCst) == 0 {
        return true;
      }
      self.interrupt();
      let wake = deadline.min(tokio::time::Instant::now() + INTERRUPT_RETRY);
      match tokio::time::timeout_at(wake, notified).await {
        // Notified: re-check the count.
        Ok(()) => {}
        // Timed out: either the retry tick (interrupt again) or the deadline.
        Err(_) => {
          if tokio::time::Instant::now() >= deadline {
            return self.inner.vacuum_running.load(Ordering::SeqCst) == 0;
          }
        }
      }
    }
  }

  /// Waits at most `timeout` for the gate itself to be released. True when it
  /// is free (or became free). The lock is released before returning.
  pub async fn wait_idle(&self, timeout: Duration) -> bool {
    match tokio::time::timeout(timeout, self.inner.lock.lock()).await {
      Ok(guard) => {
        drop(guard);
        true
      }
      Err(_) => false,
    }
  }

  /// Interrupts any in-flight backup, waits for the operation to release the
  /// gate, and returns it held. The caller keeps the guard while it closes the
  /// database or swaps files, so no backup can start in between. `None` when
  /// the backup did not release the gate within `timeout`.
  ///
  /// The interrupt is retried on the [`INTERRUPT_RETRY`] cadence, like
  /// [`Self::wait_vacuum_idle`]: a backup that has taken the gate but not yet
  /// installed its interrupt handle (still counting attachments or opening the
  /// connection) would otherwise miss the single early interrupt and run to
  /// completion while restore or quit waits.
  pub async fn lock_after_interrupt(&self, timeout: Duration) -> Option<BackupGuard> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
      self.interrupt();
      let wake = deadline.min(tokio::time::Instant::now() + INTERRUPT_RETRY);
      match tokio::time::timeout_at(wake, Arc::clone(&self.inner.lock).lock_owned()).await {
        Ok(guard) => return Some(BackupGuard { _lock: guard }),
        // Timed out: either the retry tick (interrupt again) or the deadline.
        Err(_) => {
          if tokio::time::Instant::now() >= deadline {
            return None;
          }
        }
      }
    }
  }
}

impl Default for BackupGate {
  fn default() -> Self {
    Self::new()
  }
}

/// The one gate this process uses, paired with the process-wide [`restore_gate`].
pub fn backup_gate() -> &'static BackupGate {
  static GATE: OnceLock<BackupGate> = OnceLock::new();
  GATE.get_or_init(|| BackupGate::with_restore_gate(restore_gate().clone()))
}
