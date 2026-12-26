//! Parser-pool admission, pre-`spawn_blocking` ownership guards, and
//! authoritative worker-process retirement (`GC-H2`, `F4`).
//!
//! - Admission (`!closed`), `in_flight += 1`, and `send_replace` run in one
//!   critical section **before** `spawn_blocking`.
//! - `InFlight::drop` decrements `in_flight` and calls `send_replace` in that
//!   same critical section (zero post-close admissions, zero lost wakeups).
//! - Unsettled workers (`child`, typed `WorkerIoThread` handles, and capacity
//!   `_permit`) are owned by [`RetiringState`] and polled by one shared
//!   background reaper (with direct fallback polling if reaper thread creation
//!   fails) during both normal operation and shutdown (`F4`).
//! - [`ParserWorkerPool::retire`] returns [`ParserRetireResult::Retired`] only
//!   when `closed && in_flight == 0 && idle == 0 && retiring == 0 && spawned == reaped`.

use super::pool::ParserWorkerPool;
use super::pool_io::poll_retiring_step;
pub(super) use super::pool_io::{RetiringWorker, WorkerIoThread};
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

/// Pool-owned retirement queue shared by normal pool operation and shutdown (`F4`).
/// `active_reaps` counts workers currently popped by a polling pass so
/// `is_fully_retired()` never reports true while a pass owns resources.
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
  /// Transfers the semaphore capacity permit out of `InFlight` so
  /// [`super::pool_io::ActiveWorker`] or [`RetiringWorker`] retains capacity
  /// until confirmed settlement (`F4`).
  pub(super) fn take_permit(&mut self) -> Option<OwnedSemaphorePermit> {
    self.permit.take()
  }

  /// Restores a reclaimed capacity permit back into `InFlight` after a clean
  /// disarm or confirmed retirement before retry (`F4`).
  pub(super) fn restore_permit(&mut self, permit: Option<OwnedSemaphorePermit>) {
    self.permit = permit;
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
  pub fn subscribe_in_flight(&self) -> watch::Receiver<usize> {
    self.admission.subscribe()
  }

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

  pub(super) fn is_reaper_running(&self) -> bool {
    self
      .retiring
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .reaper_running
  }

  /// Authoritative retirement predicate (`GC-H2`, `F4`): true only when
  /// admission is closed, zero parses are in flight, zero idle or retiring
  /// workers remain (including workers currently owned by a reaper pass), and
  /// every spawned worker process has been reaped.
  pub fn is_fully_retired(&self) -> bool {
    self.is_closed()
      && self.in_flight_count() == 0
      && self.idle_worker_count() == 0
      && self.retiring_worker_count() == 0
      && self.spawned_worker_count() == self.reaped_worker_count()
  }

  pub(super) fn record_reaped(&self) {
    self.reaped_workers.fetch_add(1, Ordering::SeqCst);
    self.retire_notify.notify_waiters();
  }

  /// Polls `retiring` with non-blocking `try_wait()` and `is_finished()` for
  /// up to `grace`. Returns `(true, reclaimed_permit)` when fully settled, or
  /// enqueues `still_pending` with its permit intact and returns `(false, None)`.
  pub(super) fn try_retire_bounded_reclaim_permit(
    &self,
    mut retiring: RetiringWorker,
    grace: Duration,
  ) -> (bool, Option<OwnedSemaphorePermit>) {
    retiring.kill_nonblocking();
    let deadline = Instant::now() + grace;
    loop {
      match poll_retiring_step(retiring, &self.reaped_workers, &self.retire_notify) {
        Ok(permit) => return (true, permit),
        Err(still_pending) => {
          if Instant::now() >= deadline {
            self.enqueue_retiring(vec![still_pending]);
            return (false, None);
          }
          std::thread::sleep(Duration::from_millis(5));
          retiring = still_pending;
        }
      }
    }
  }

  pub(super) fn try_retire_bounded(&self, retiring: RetiringWorker, grace: Duration) -> bool {
    self.try_retire_bounded_reclaim_permit(retiring, grace).0
  }

  /// Moves unsettled workers into the pool's shared retirement queue and
  /// ensures the background reaper runs until all resources settle (`F4`).
  pub(super) fn enqueue_retiring(&self, workers: Vec<RetiringWorker>) {
    if workers.is_empty() {
      return;
    }
    {
      let mut state = self
        .retiring
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      state.workers.extend(workers);
    }
    self.retire_notify.notify_waiters();
    self.ensure_reaper_running();
  }

  /// Recovers from a prior reaper thread creation failure by spawning the
  /// background reaper whenever retiring workers exist and none is running (`F4`).
  pub(super) fn ensure_reaper_running(&self) {
    let should_spawn = {
      let mut state = self
        .retiring
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      if state.workers.is_empty() || state.reaper_running {
        false
      } else {
        state.reaper_running = true;
        true
      }
    };
    if should_spawn {
      self.spawn_reaper_thread();
    }
  }

  /// Performs one non-blocking poll pass over `RetiringState` on the caller's
  /// thread when reaper creation has failed, ensuring retiring workers still
  /// settle and release permits without losing ownership (`F4`).
  pub(super) fn poll_retiring_once(&self) {
    let _ = poll_retiring_batch(
      &self.retiring,
      &self.reaped_workers,
      &self.retire_notify,
      false,
    );
  }

  fn spawn_reaper_thread(&self) {
    #[cfg(test)]
    if self
      .fail_reaper_spawns
      .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
      .is_ok()
    {
      let mut state = self
        .retiring
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      state.reaper_running = false;
      self.retire_notify.notify_waiters();
      return;
    }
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
    if !idle.is_empty() {
      let batch = idle
        .into_iter()
        .map(|worker| worker.into_retiring(Vec::new(), None, true))
        .collect();
      self.enqueue_retiring(batch);
    } else {
      self.ensure_reaper_running();
    }
  }

  /// Async bounded retirement for the persistent shutdown coordinator (`GC-H2`,
  /// `F4`). If reaper thread creation fails, retries spawning and runs direct
  /// fallback polls so retiring workers still settle without losing ownership.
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

      let fallback_retry = !self.is_reaper_running() && self.retiring_worker_count() > 0;
      let step_deadline = if fallback_retry {
        deadline.min(tokio::time::Instant::now() + self.reaper_retry_interval)
      } else {
        deadline
      };
      let in_flight = *rx.borrow_and_update();
      let wait_result = if in_flight > 0 {
        tokio::time::timeout_at(step_deadline, async {
          tokio::select! {
            _ = rx.changed() => {}
            _ = &mut notified => {}
          }
        })
        .await
      } else {
        tokio::time::timeout_at(step_deadline, &mut notified).await
      };
      if wait_result.is_err() {
        if fallback_retry {
          // Reaper missing: poll on interval/deadline so queued workers settle
          // without creating a notify-driven busy loop.
          self.poll_retiring_once();
        }
        if tokio::time::Instant::now() < deadline {
          continue;
        }
        self.drain_idle_to_retiring();
        if fallback_retry {
          self.poll_retiring_once();
        }
        return if self.is_fully_retired() {
          ParserRetireResult::Retired
        } else {
          ParserRetireResult::Pending
        };
      }

      if fallback_retry {
        // A notify may wake this loop immediately (e.g. empty poll); yield so
        // Tokio timers can advance and the deadline remains enforceable.
        tokio::task::yield_now().await;
      }
    }
  }

  /// Synchronous bounded shutdown: closes admission, moves idle workers to the
  /// shared reaper, and waits up to `deadline` for [`Self::is_fully_retired`].
  pub fn shutdown(&self, deadline: Duration) -> bool {
    self.admission.close();
    self.drain_idle_to_retiring();
    let limit = Instant::now() + deadline;
    while !self.is_fully_retired() {
      if !self.is_reaper_running() && self.retiring_worker_count() > 0 {
        self.poll_retiring_once();
        if self.is_fully_retired() {
          return true;
        }
      }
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

fn poll_retiring_batch(
  retiring: &Mutex<RetiringState>,
  reaped_workers: &AtomicUsize,
  retire_notify: &Notify,
  clear_reaper_if_empty: bool,
) -> bool {
  let (batch, batch_len) = {
    let mut state = retiring
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.workers.is_empty() {
      if clear_reaper_if_empty {
        state.reaper_running = false;
      }
      drop(state);
      retire_notify.notify_waiters();
      return true;
    }
    let batch = std::mem::take(&mut state.workers);
    let len = batch.len();
    state.active_reaps += len;
    (batch, len)
  };

  let mut remaining = Vec::new();
  let mut any_settled = false;
  for worker in batch {
    match poll_retiring_step(worker, reaped_workers, retire_notify) {
      Ok(_permit) => any_settled = true,
      Err(still_pending) => remaining.push(still_pending),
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
    if done && clear_reaper_if_empty {
      state.reaper_running = false;
    }
    done
  };

  if any_settled || all_done {
    retire_notify.notify_waiters();
  }
  all_done
}

fn run_reaper_loop(
  retiring: Arc<Mutex<RetiringState>>,
  reaped_workers: Arc<AtomicUsize>,
  retire_notify: Arc<Notify>,
  retry_interval: Duration,
) {
  while !poll_retiring_batch(&retiring, &reaped_workers, &retire_notify, true) {
    std::thread::sleep(retry_interval);
  }
}
