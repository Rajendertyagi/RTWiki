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
//! The gate tracks two things separately because they can outlive each other:
//! the operation lock (held by the async backup flow) and the running VACUUM
//! (held by the blocking task itself). A cancelled backup future releases the
//! lock while `spawn_blocking` keeps the VACUUM running; waiting on the
//! running count is what still protects the database file in that case. It is
//! a count, not a flag, because that cancelled VACUUM can overlap the next
//! backup, and each VACUUM's interrupt handle is registered under its own id so
//! one finishing cannot clear the other's. The registration is owned by an
//! [`InterruptGuard`], so a panicking VACUUM cannot leak its handle into the
//! process-wide gate.

use rusqlite::InterruptHandle;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{Mutex as AsyncMutex, Notify};

/// How often a wait for the VACUUM retries the interrupt. The handle is
/// installed by the blocking task itself, so an interrupt issued just before
/// that would otherwise be lost; retrying closes the race. Shared with the
/// shutdown's schedule wait, which needs the same cadence.
pub const INTERRUPT_RETRY: Duration = Duration::from_millis(50);

struct GateInner {
  lock: AsyncMutex<()>,
  /// Number of running `VACUUM INTO`s, maintained by the blocking tasks.
  /// Separate from `lock` because a detached VACUUM can outlive a cancelled
  /// backup future.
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

/// Held for the whole backup operation; serialises backups and keeps restore
/// and shutdown out while the `.partial` file dance runs.
pub struct BackupGuard<'a> {
  _lock: tokio::sync::MutexGuard<'a, ()>,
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
  pub fn new() -> Self {
    Self {
      inner: Arc::new(GateInner {
        lock: AsyncMutex::new(()),
        vacuum_running: AtomicUsize::new(0),
        vacuum_done: Notify::new(),
        next_interrupt_id: AtomicU64::new(0),
        interrupts: Mutex::new(Vec::new()),
      }),
    }
  }

  /// Acquires the gate for one backup; serialises concurrent backups.
  pub async fn acquire(&self) -> BackupGuard<'_> {
    BackupGuard {
      _lock: self.inner.lock.lock().await,
    }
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
  pub async fn lock_after_interrupt(&self, timeout: Duration) -> Option<BackupGuard<'_>> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
      self.interrupt();
      let wake = deadline.min(tokio::time::Instant::now() + INTERRUPT_RETRY);
      match tokio::time::timeout_at(wake, self.inner.lock.lock()).await {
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

/// The one gate this process uses.
pub fn backup_gate() -> &'static BackupGate {
  static GATE: OnceLock<BackupGate> = OnceLock::new();
  GATE.get_or_init(BackupGate::new)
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
}
