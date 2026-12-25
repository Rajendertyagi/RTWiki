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

use super::super::restore_service::{restore_gate, RestoreGate};
use rusqlite::InterruptHandle;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use tokio::sync::{watch, Mutex as AsyncMutex, Notify, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;

/// How often a wait for the VACUUM retries the interrupt. The handle is
/// installed by the blocking task itself, so an interrupt issued just before
/// that would otherwise be lost; retrying closes the race. Shared with the
/// shutdown's schedule wait, which needs the same cadence.
pub const INTERRUPT_RETRY: Duration = Duration::from_millis(50);

struct AdmissionState {
  closed: bool,
  owners: usize,
}

struct GateInner {
  /// Associated restore gate for the `R3` restore fence. Production uses the
  /// process-wide [`restore_gate`]; isolated tests bind their own
  /// [`RestoreGate`] so parallel tests never contend on global restore state.
  restore_gate: RestoreGate,
  /// Owned-guard mutex so `BackupGuard` is `'static` and can travel into a
  /// spawned backup owner and its single `spawn_blocking` body (`R10-C1`).
  lock: Arc<AsyncMutex<()>>,
  /// Admission closure flag and admitted backup-owner count under one short
  /// mutex so shutdown admission closure and owner admission are atomic.
  admission: Mutex<AdmissionState>,
  /// Publishes admission closure (`true` = closed) so queued backup owners
  /// waiting on `lock` wake immediately instead of stalling until timeout.
  closed_tx: watch::Sender<bool>,
  /// Publishes the admitted-owner count (`0` = idle). Every write uses
  /// `send_replace`, never `send`, so zero-receiver updates cannot leave a
  /// stale non-zero count (`R9-F6`).
  owners_tx: watch::Sender<usize>,
  /// Number of active `VACUUM INTO` statements, maintained by RAII
  /// [`VacuumActivity`] guards inside the blocking task so restore and
  /// shutdown can confirm no read transaction remains open on the DB file.
  vacuum_running: AtomicUsize,
  vacuum_done: Notify,
  next_interrupt_id: AtomicU64,
  /// The running vacuums' interrupt handles, each under its own id.
  interrupts: Mutex<Vec<(u64, InterruptHandle)>>,
}

/// The gate handle. Cloning shares the same process-wide state, so a test can
/// construct an isolated gate while production uses [`backup_gate`].
#[derive(Clone)]
pub struct BackupGate {
  inner: Arc<GateInner>,
}

/// Held for the whole backup blocking operation; serialises backups and keeps
/// restore and shutdown out while the `.partial` file dance runs. `'static`
/// via [`OwnedMutexGuard`] so it moves directly into `spawn_blocking` (`R10-C1`).
pub struct BackupGuard {
  _lock: OwnedMutexGuard<()>,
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
  gate: BackupGate,
  _lease: Option<BackupGuard>,
  owns_admission: bool,
  committed: bool,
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
  gate: BackupGate,
}

/// Marks one running VACUUM; the count drops on drop from the blocking task.
pub struct VacuumActivity {
  gate: BackupGate,
}

/// Owns one running VACUUM's interrupt registration; clears it on drop.
///
/// The handle lives in this guard rather than in a manual install/clear pair
/// so every exit path -- including a panic in the blocking task -- removes it
/// from the process-wide gate. A leaked handle would keep being interrupted
/// by every later restore or quit.
pub struct InterruptGuard {
  gate: BackupGate,
  id: u64,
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

/// The one gate this process uses, paired with the process-wide [`restore_gate`].
pub fn backup_gate() -> &'static BackupGate {
  static GATE: OnceLock<BackupGate> = OnceLock::new();
  GATE.get_or_init(|| BackupGate::with_restore_gate(restore_gate().clone()))
}

#[cfg(test)]
mod tests {
  use super::*;
  use rusqlite::Connection;

  /// Polls a boxed future exactly once with a no-op waker: no timing, no
  /// executor, so the test observes the poll itself.
  fn poll_once<F: std::future::Future>(
    future: std::pin::Pin<&mut F>,
  ) -> std::task::Poll<F::Output> {
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    future.poll(&mut cx)
  }

  #[tokio::test]
  async fn the_gate_serialises_and_the_wait_is_bounded() {
    let gate = BackupGate::new();
    let held = gate.acquire().await;
    assert!(
      !gate.wait_idle(Duration::from_millis(20)).await,
      "a held gate is not idle"
    );
    drop(held);
    assert!(
      gate.wait_idle(Duration::from_millis(50)).await,
      "after release the wait completes"
    );
  }

  #[tokio::test]
  async fn a_backup_cannot_acquire_the_gate_while_the_restore_lease_is_held() {
    let gate = BackupGate::new();
    let lease = gate
      .lock_after_interrupt(Duration::from_millis(50))
      .await
      .expect("a free gate is acquired");
    let mut acquire = Box::pin(gate.acquire());
    assert!(
      poll_once(acquire.as_mut()).is_pending(),
      "a backup must wait while the restore holds the lease"
    );
    drop(lease);
    let guard = acquire.await;
    drop(guard);
  }

  #[tokio::test]
  async fn overlapping_vacuum_activities_keep_the_wait_until_both_drop() {
    let gate = BackupGate::new();
    let first = gate.vacuum_activity();
    let second = gate.vacuum_activity();
    drop(first);
    assert!(
      !gate.wait_vacuum_idle(Duration::from_millis(20)).await,
      "one vacuum is still running"
    );
    drop(second);
    assert!(
      gate.wait_vacuum_idle(Duration::from_millis(50)).await,
      "after the last vacuum ends the wait completes"
    );
  }

  /// A vacuum that finishes right after the waiter has registered wakes it on
  /// the next poll instead of leaving it parked until the retry tick or the
  /// timeout.
  ///
  /// The waiter registers (`enable`) before it reads the counter, so the
  /// `notify_waiters` in `VacuumActivity::drop` cannot fall into the gap
  /// between the check and the first await. The hour-long timeout proves the
  /// wake comes from the notification, not from the retry tick.
  #[tokio::test]
  async fn a_vacuum_completion_after_registration_wakes_the_wait() {
    let gate = BackupGate::new();
    let vacuum = gate.vacuum_activity();
    let mut wait = Box::pin(gate.wait_vacuum_idle(Duration::from_secs(3600)));
    assert!(
      poll_once(wait.as_mut()).is_pending(),
      "one vacuum is running, so the wait parks on the notify"
    );
    drop(vacuum);
    assert_eq!(
      poll_once(wait.as_mut()),
      std::task::Poll::Ready(true),
      "the completion wakes the registered waiter immediately"
    );
  }

  /// The interrupt is retried while the gate is held: a backup that has
  /// taken the gate but not yet installed its handle is still interrupted
  /// once it does, instead of the one early interrupt being lost.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn a_late_registered_interrupt_handle_is_still_interrupted() {
    use std::future::Future;
    use std::task::Poll;

    let gate = BackupGate::new();
    let conn = Connection::open_in_memory().expect("memory db");
    conn
      .execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);")
      .expect("fixture");
    let handle = conn.get_interrupt_handle();
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<()>();
    let worker = std::thread::spawn(move || {
      let result = conn.query_row(
        "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000000000)
         SELECT count(*) FROM c",
        [],
        |row| row.get::<_, i64>(0),
      );
      let _ = done_tx.send(());
      result
    });

    // Stands in for a backup that holds the gate while still counting
    // attachments or opening its connection: no handle registered yet.
    let held = gate.acquire().await;

    // Poll the wait once: its first interrupt runs before the handle below
    // is registered, so only a retry can reach it.
    let mut wait = Box::pin(gate.lock_after_interrupt(Duration::from_secs(5)));
    let first = std::future::poll_fn(|cx| Poll::Ready(wait.as_mut().poll(cx))).await;
    assert!(matches!(first, Poll::Pending), "the gate is held");

    let _interrupt = gate.install_interrupt(handle);

    // Drive the wait while the statement is expected to abort: the retry loop
    // only interrupts while its future is polled, and the gate is still held,
    // so only a retried interrupt can stop the statement.
    let interrupted = tokio::time::timeout(Duration::from_secs(1), async {
      tokio::select! {
        _ = &mut done_rx => true,
        _ = &mut wait => false,
      }
    })
    .await
    .unwrap_or(false);
    if !interrupted {
      // Stop the runaway statement before joining on a failed run.
      gate.interrupt();
    }
    let worker_result = worker.join().expect("worker joins");
    assert!(
      interrupted,
      "the retried interrupt reached the late-registered handle"
    );
    match worker_result {
      Err(rusqlite::Error::SqliteFailure(code, _)) => {
        assert_eq!(code.code, rusqlite::ErrorCode::OperationInterrupted)
      }
      other => panic!("expected an interrupted statement, got {other:?}"),
    }

    drop(held);
    assert!(
      wait.await.is_some(),
      "the gate is acquired once the holder releases it"
    );
  }

  /// The interrupt handle really aborts the statement it belongs to: a long
  /// recursive count is stopped from another thread.
  #[test]
  fn interrupt_aborts_a_running_statement() {
    let gate = BackupGate::new();
    let conn = Connection::open_in_memory().expect("memory db");
    conn
      .execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);")
      .expect("fixture");
    let interrupt = gate.install_interrupt(conn.get_interrupt_handle());
    let worker = std::thread::spawn(move || {
      conn.query_row(
        "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000000000)
         SELECT count(*) FROM c",
        [],
        |row| row.get::<_, i64>(0),
      )
    });
    std::thread::sleep(Duration::from_millis(50));
    gate.interrupt();
    match worker.join().expect("worker joins") {
      Err(rusqlite::Error::SqliteFailure(code, _)) => {
        assert_eq!(code.code, rusqlite::ErrorCode::OperationInterrupted)
      }
      other => panic!("expected an interrupted statement, got {other:?}"),
    }
    drop(interrupt);
    assert!(gate.inner.interrupts.lock().expect("slots").is_empty());
  }

  /// The guard owns the registration: dropping it removes the handle.
  #[test]
  fn the_interrupt_guard_clears_the_handle_on_drop() {
    let gate = BackupGate::new();
    let conn = Connection::open_in_memory().expect("memory db");
    let guard = gate.install_interrupt(conn.get_interrupt_handle());
    assert_eq!(gate.inner.interrupts.lock().expect("slots").len(), 1);
    drop(guard);
    assert!(gate.inner.interrupts.lock().expect("slots").is_empty());
  }

  /// A panic unwinds through the guard too: the handle must not stay in the
  /// process-wide gate after a failed VACUUM.
  #[test]
  fn the_interrupt_guard_clears_the_handle_when_unwinding() {
    let gate = BackupGate::new();
    let conn = Connection::open_in_memory().expect("memory db");
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      let _guard = gate.install_interrupt(conn.get_interrupt_handle());
      panic!("vacuum task panics");
    }));
    assert!(unwound.is_err(), "the closure panicked");
    assert!(
      gate.inner.interrupts.lock().expect("slots").is_empty(),
      "the unwind ran the guard's drop"
    );
  }

  /// Group B (`R9-F6`): zero-receiver updates use `send_replace`, never `send`,
  /// so an owner that completes before any waiter subscribes never leaves a
  /// stale non-zero count, and a decrement between read and await still wakes.
  #[tokio::test]
  async fn admitted_owner_wait_loses_no_wakeup_and_uses_send_replace() {
    let gate = BackupGate::new();
    let owner = gate.try_admit_owner().expect("admitted");
    assert_eq!(gate.admitted_owners(), 1);
    drop(owner);
    // No receiver existed during drop; `wait_owners_idle` must see 0 immediately.
    assert!(gate.wait_owners_idle(Duration::ZERO).await);

    let owner = gate.try_admit_owner().expect("admitted");
    let mut wait = Box::pin(gate.wait_owners_idle(Duration::from_secs(3600)));
    assert!(poll_once(wait.as_mut()).is_pending());
    drop(owner);
    assert_eq!(
      poll_once(wait.as_mut()),
      std::task::Poll::Ready(true),
      "decrementing admitted owners wakes wait_owners_idle immediately"
    );
  }

  /// Group B (`R10-H3`): closing admission atomically refuses new backup owners.
  #[tokio::test]
  async fn close_admission_refuses_new_owners_atomically() {
    let gate = BackupGate::new();
    let existing = gate.try_admit_owner().expect("admitted before close");
    gate.close_admission();
    assert!(gate.is_closed());
    assert!(gate.try_admit_owner().is_none(), "refused after close");
    assert!(!gate.wait_owners_idle(Duration::ZERO).await);
    drop(existing);
    assert!(gate.wait_owners_idle(Duration::ZERO).await);
  }
}
