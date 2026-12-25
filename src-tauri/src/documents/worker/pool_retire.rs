//! Parser-pool admission, pre-`spawn_blocking` ownership guards, and
//! authoritative worker-process retirement (`GC-H2`, `F4`).
//!
//! Single-mutex invariant: `closed`, `in_flight`, and `watch::Sender<usize>`
//! publication are all guarded by one short `std::sync::Mutex<PoolAdmission>`.
//! - Admission (`!closed`), `in_flight += 1`, and `send_replace` run in one
//!   critical section **before** `spawn_blocking`.
//! - `InFlight::drop` decrements `in_flight` and calls `send_replace` in that
//!   same critical section (zero post-close admissions, zero lost wakeups).
//! - Unsettled workers (`child`, typed `WorkerIoThread` handles, and capacity
//!   `_permit`) are owned by [`RetiringState`] and polled by one shared
//!   background reaper during both normal operation and shutdown (`F4`).
//! - [`ParserWorkerPool::retire`] returns [`ParserRetireResult::Retired`] only
//!   when `closed && in_flight == 0 && idle == 0 && retiring == 0 && spawned == reaped`.

use super::pool::ParserWorkerPool;
use std::process::{Child, ChildStdin, ChildStdout};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{watch, Notify, OwnedSemaphorePermit};

/// Bounded retry interval for the background parser-worker reaper when a child
/// process or helper I/O thread has not yet finished (`F4`).
pub(super) const REAPER_RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// Authoritative outcome of a bounded parser-pool retirement attempt (`GC-H2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParserRetireResult {
  /// Admission is closed, zero parses are in flight, zero idle or retiring
  /// workers remain, and every spawned worker process has been reaped
  /// (`spawned == reaped`).
  Retired,
  /// One or more in-flight parses, worker processes, or helper I/O threads have
  /// not yet settled; the coordinator stays `Pending(ParserRetiring)`.
  Pending,
}

/// Owned, cancellable helper I/O thread associated with a worker process (`F4`).
/// Joined strictly after `is_finished()` returns `true` so retirement never
/// blocks indefinitely on a wedged pipe.
pub(super) enum WorkerIoThread {
  StdinWriter(std::thread::JoinHandle<Option<ChildStdin>>),
  StdoutReader(std::thread::JoinHandle<Option<ChildStdout>>),
  StderrDrain(std::thread::JoinHandle<()>),
}

impl WorkerIoThread {
  pub(super) fn is_finished(&self) -> bool {
    match self {
      Self::StdinWriter(handle) => handle.is_finished(),
      Self::StdoutReader(handle) => handle.is_finished(),
      Self::StderrDrain(handle) => handle.is_finished(),
    }
  }

  pub(super) fn join(self) {
    match self {
      Self::StdinWriter(handle) => {
        let _ = handle.join();
      }
      Self::StdoutReader(handle) => {
        let _ = handle.join();
      }
      Self::StderrDrain(handle) => {
        let _ = handle.join();
      }
    }
  }
}

/// An unsettled worker whose child process, helper I/O threads, and capacity
/// permit are retained until confirmed settlement (`F4`).
pub(super) struct RetiringWorker {
  pub(super) child: Option<Child>,
  pub(super) io_threads: Vec<WorkerIoThread>,
  pub(super) _permit: Option<OwnedSemaphorePermit>,
  #[cfg(test)]
  pub(super) simulated_try_wait_failures: usize,
}

impl RetiringWorker {
  pub(super) fn new(
    child: Option<Child>,
    io_threads: Vec<WorkerIoThread>,
    permit: Option<OwnedSemaphorePermit>,
  ) -> Self {
    Self {
      child,
      io_threads,
      _permit: permit,
      #[cfg(test)]
      simulated_try_wait_failures: 0,
    }
  }

  pub(super) fn is_settled(&self) -> bool {
    self.child.is_none() && self.io_threads.is_empty()
  }

  pub(super) fn kill_nonblocking(&mut self) {
    if let Some(child) = self.child.as_mut() {
      let _ = child.kill();
    }
  }
}

/// Pool-owned retirement queue shared by normal pool operation and shutdown (`F4`).
/// `active_reaps` counts workers currently popped by the reaper pass so
/// `is_fully_retired()` never reports true while the reaper owns resources.
pub(super) struct RetiringState {
  pub(super) workers: Vec<RetiringWorker>,
  pub(super) active_reaps: usize,
  pub(super) reaper_running: bool,
}

impl RetiringState {
  pub(super) fn new() -> Self {
    Self {
      workers: Vec::new(),
      active_reaps: 0,
      reaper_running: false,
    }
  }
}

/// Non-blocking single poll step for one [`RetiringWorker`] (`F4`).
/// Uses `Child::try_wait()` and `JoinHandle::is_finished()` strictly before
/// joining, counts each reaped child process exactly once, and releases
/// `_permit` only when both the child and all helper I/O threads are settled.
pub(super) fn poll_retiring_worker(
  mut worker: RetiringWorker,
  reaped_workers: &AtomicUsize,
  retire_notify: &Notify,
) -> Option<RetiringWorker> {
  if let Some(child) = worker.child.as_mut() {
    #[cfg(test)]
    let injected_failure = if worker.simulated_try_wait_failures > 0 {
      worker.simulated_try_wait_failures -= 1;
      true
    } else {
      false
    };
    #[cfg(not(test))]
    let injected_failure = false;

    if !injected_failure {
      let reaped = match child.try_wait() {
        Ok(Some(_)) => true,
        Ok(None) => {
          let _ = child.kill();
          matches!(child.try_wait(), Ok(Some(_)))
        }
        Err(_) => {
          let _ = child.kill();
          false
        }
      };
      if reaped {
        worker.child = None;
        reaped_workers.fetch_add(1, Ordering::SeqCst);
        retire_notify.notify_waiters();
      }
    }
  }

  if !worker.io_threads.is_empty() {
    let threads = std::mem::take(&mut worker.io_threads);
    for thread in threads {
      if thread.is_finished() {
        thread.join();
      } else {
        worker.io_threads.push(thread);
      }
    }
  }

  if worker.is_settled() {
    drop(worker);
    retire_notify.notify_waiters();
    None
  } else {
    Some(worker)
  }
}

pub(super) struct PoolAdmission {
  closed: bool,
  in_flight: usize,
  tx: watch::Sender<usize>,
}

/// Short-mutex admission + in-flight counter + `watch<usize>` publisher.
pub(super) struct AdmissionState {
  inner: Arc<Mutex<PoolAdmission>>,
  /// Lock-free mirror of `PoolAdmission::closed` (written under `inner` in
  /// `close()`), so `checkin()` never nests `idle -> admission` locks.
  closed_flag: AtomicBool,
  rx: watch::Receiver<usize>,
}

impl AdmissionState {
  pub(super) fn new() -> Self {
    let (tx, rx) = watch::channel(0usize);
    Self {
      inner: Arc::new(Mutex::new(PoolAdmission {
        closed: false,
        in_flight: 0,
        tx,
      })),
      closed_flag: AtomicBool::new(false),
      rx,
    }
  }

  pub(super) fn is_closed(&self) -> bool {
    self.closed_flag.load(Ordering::SeqCst)
  }

  pub(super) fn in_flight_count(&self) -> usize {
    self
      .inner
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .in_flight
  }

  pub(super) fn subscribe(&self) -> watch::Receiver<usize> {
    self.rx.clone()
  }

  pub(super) fn close(&self) {
    let mut state = self
      .inner
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.closed = true;
    self.closed_flag.store(true, Ordering::SeqCst);
  }

  /// Atomically verifies `!closed`, increments `in_flight`, publishes the new
  /// count via `send_replace`, and returns the [`InFlight`] guard **before**
  /// `spawn_blocking` (`GC-H2`). Returns `None` (dropping `permit`) if the
  /// pool is already closed.
  pub(super) fn try_admit(
    &self,
    permit: OwnedSemaphorePermit,
    max_in_flight: &AtomicUsize,
  ) -> Option<InFlight> {
    let mut state = self
      .inner
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.closed {
      drop(permit);
      return None;
    }
    state.in_flight += 1;
    let now = state.in_flight;
    max_in_flight.fetch_max(now, Ordering::SeqCst);
    state.tx.send_replace(now);
    Some(InFlight {
      permit: Some(permit),
      admission: Arc::clone(&self.inner),
    })
  }
}

/// Ownership guard registered **before** `spawn_blocking` and moved into the
/// blocking parse closure until the worker process is checked back in or
/// transferred to [`RetiringState`] (`GC-H2`, `F4`).
pub(super) struct InFlight {
  permit: Option<OwnedSemaphorePermit>,
  admission: Arc<Mutex<PoolAdmission>>,
}

impl InFlight {
  /// Transfers the semaphore capacity permit out of `InFlight` so a
  /// [`RetiringWorker`] retains capacity until confirmed settlement (`F4`).
  pub(super) fn take_permit(&mut self) -> Option<OwnedSemaphorePermit> {
    self.permit.take()
  }
}

impl Drop for InFlight {
  fn drop(&mut self) {
    let mut state = self
      .admission
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.in_flight = state.in_flight.saturating_sub(1);
    let now = state.in_flight;
    state.tx.send_replace(now);
  }
}

impl ParserWorkerPool {
  /// Subscribes to the pool's `in_flight` count (`0` = idle) so a
  /// `Pending(ParserRetiring)` coordinator wakes immediately when the last
  /// in-flight parse settles (`GC-H2`).
  pub fn subscribe_in_flight(&self) -> watch::Receiver<usize> {
    self.admission.subscribe()
  }

  /// Number of admitted parses currently queued for or executing in
  /// `spawn_blocking`.
  pub fn in_flight_count(&self) -> usize {
    self.admission.in_flight_count()
  }

  /// Number of workers currently queued for or actively being polled by the
  /// retirement reaper (`F4`).
  pub fn retiring_worker_count(&self) -> usize {
    let state = self
      .retiring
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.workers.len() + state.active_reaps
  }

  /// Authoritative retirement predicate (`GC-H2`, `F4`): true only when
  /// admission is closed, zero parses are in flight, zero idle or retiring
  /// workers remain (including workers currently owned by the reaper), and
  /// every spawned worker process has been reaped.
  pub fn is_fully_retired(&self) -> bool {
    self.is_closed()
      && self.in_flight_count() == 0
      && self.idle_worker_count() == 0
      && self.retiring_worker_count() == 0
      && self.spawned_worker_count() == self.reaped_worker_count()
  }

  /// Records a single confirmed child-process reap (for example when
  /// `checkout()` observes `try_wait() == Ok(Some(_))` on an idle worker).
  pub(super) fn record_reaped(&self) {
    self.reaped_workers.fetch_add(1, Ordering::SeqCst);
    self.retire_notify.notify_waiters();
  }

  /// Polls `retiring` with non-blocking `try_wait()` and `is_finished()` for
  /// up to `grace`. Returns `true` when fully settled (releasing `_permit`),
  /// or hands the unsettled worker to [`Self::enqueue_retiring`] so the
  /// background reaper keeps polling until settled even without new requests.
  pub(super) fn try_retire_bounded(&self, mut retiring: RetiringWorker, grace: Duration) -> bool {
    retiring.kill_nonblocking();
    let deadline = Instant::now() + grace;
    loop {
      match poll_retiring_worker(retiring, &self.reaped_workers, &self.retire_notify) {
        None => return true,
        Some(still_pending) => {
          if Instant::now() >= deadline {
            self.enqueue_retiring(vec![still_pending]);
            return false;
          }
          std::thread::sleep(Duration::from_millis(5));
          retiring = still_pending;
        }
      }
    }
  }

  /// Moves unsettled workers into the pool's shared retirement queue and
  /// ensures the background reaper runs until all resources settle — even
  /// during normal pool operation with zero new parse requests (`F4`).
  pub(super) fn enqueue_retiring(&self, workers: Vec<RetiringWorker>) {
    if workers.is_empty() {
      return;
    }
    let should_spawn = {
      let mut state = self
        .retiring
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      state.workers.extend(workers);
      if state.reaper_running {
        false
      } else {
        state.reaper_running = true;
        true
      }
    };
    self.retire_notify.notify_waiters();
    if should_spawn {
      self.spawn_reaper_thread();
    }
  }

  fn spawn_reaper_thread(&self) {
    let retiring = Arc::clone(&self.retiring);
    let reaped_workers = Arc::clone(&self.reaped_workers);
    let retire_notify = Arc::clone(&self.retire_notify);
    let retry_interval = self.reaper_retry_interval;
    let spawned = std::thread::Builder::new()
      .name("parser-worker-reaper".to_string())
      .spawn(move || {
        run_reaper_loop(retiring, reaped_workers, retire_notify, retry_interval);
      });
    if spawned.is_err() {
      let mut state = self
        .retiring
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      state.reaper_running = false;
      self.retire_notify.notify_waiters();
    }
  }

  /// Moves all currently idle workers into [`RetiringState`] without blocking.
  pub(super) fn drain_idle_to_retiring(&self) {
    let idle = {
      let mut guard = self.lock_idle();
      std::mem::take(&mut *guard)
    };
    if idle.is_empty() {
      return;
    }
    let batch = idle
      .into_iter()
      .map(|worker| worker.into_retiring(Vec::new(), None, true))
      .collect();
    self.enqueue_retiring(batch);
  }

  /// Async bounded retirement for the persistent shutdown coordinator (`GC-H2`,
  /// `F4`): closes admission, moves idle workers into the shared retirement
  /// mechanism, awaits `in_flight == 0` and reaper settlement via `Notify` and
  /// `watch`, and rechecks `is_fully_retired`.
  pub async fn retire(&self, timeout: Duration) -> ParserRetireResult {
    let deadline = tokio::time::Instant::now() + timeout;
    self.admission.close();
    self.drain_idle_to_retiring();

    let mut rx = self.admission.subscribe();
    loop {
      let notified = self.retire_notify.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();

      self.drain_idle_to_retiring();
      if self.is_fully_retired() {
        return ParserRetireResult::Retired;
      }

      let in_flight = *rx.borrow_and_update();
      let wait_result = if in_flight > 0 {
        tokio::time::timeout_at(deadline, async {
          tokio::select! {
            _ = rx.changed() => {}
            _ = &mut notified => {}
          }
        })
        .await
      } else {
        tokio::time::timeout_at(deadline, &mut notified).await
      };
      if wait_result.is_err() {
        self.drain_idle_to_retiring();
        return if self.is_fully_retired() {
          ParserRetireResult::Retired
        } else {
          ParserRetireResult::Pending
        };
      }
    }
  }

  /// Synchronous bounded shutdown (retained for existing blocking callers and
  /// tests): closes admission, moves idle workers to the shared reaper, and
  /// waits up to `deadline` for [`Self::is_fully_retired`].
  pub fn shutdown(&self, deadline: Duration) -> bool {
    self.admission.close();
    self.drain_idle_to_retiring();
    let limit = Instant::now() + deadline;
    while !self.is_fully_retired() {
      if Instant::now() >= limit {
        self.drain_idle_to_retiring();
        return self.is_fully_retired();
      }
      std::thread::sleep(Duration::from_millis(5));
      self.drain_idle_to_retiring();
    }
    true
  }
}

fn run_reaper_loop(
  retiring: Arc<Mutex<RetiringState>>,
  reaped_workers: Arc<AtomicUsize>,
  retire_notify: Arc<Notify>,
  retry_interval: Duration,
) {
  loop {
    let (batch, batch_len) = {
      let mut state = retiring
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      if state.workers.is_empty() {
        state.reaper_running = false;
        drop(state);
        retire_notify.notify_waiters();
        return;
      }
      let batch = std::mem::take(&mut state.workers);
      let len = batch.len();
      state.active_reaps += len;
      (batch, len)
    };

    let mut remaining = Vec::new();
    let mut any_settled = false;
    for worker in batch {
      match poll_retiring_worker(worker, &reaped_workers, &retire_notify) {
        Some(still_pending) => remaining.push(still_pending),
        None => any_settled = true,
      }
    }

    let all_done = {
      let mut state = retiring
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      state.active_reaps = state.active_reaps.saturating_sub(batch_len);
      if !remaining.is_empty() {
        state.workers.extend(remaining);
      }
      let done = state.workers.is_empty();
      if done {
        state.reaper_running = false;
      }
      done
    };

    if any_settled || all_done {
      retire_notify.notify_waiters();
    }
    if all_done {
      return;
    }
    std::thread::sleep(retry_interval);
  }
}
