//! Parser-pool admission, pre-`spawn_blocking` ownership guards, and
//! persistent event-driven worker retirement (`GC-H2`, `F4`).
//!
//! - One persistent, event-driven reaper thread is spawned via
//!   `std::thread::Builder::spawn()` during pool initialization **before**
//!   parser admission opens. Initialization failure propagates to startup cleanup.
//! - Unsettled workers (`child`, typed `WorkerIoThread` handles, and capacity
//!   `_permit`) are owned by [`RetiringState`] and woken via `Condvar`.
//! - No competing fallback polling mechanisms exist.
//! - [`ParserWorkerPool::retire`] and [`ParserWorkerPool::shutdown`] enforce
//!   single absolute deadlines and require confirmed reaper thread termination
//!   before reporting full retirement.

use super::pool::ParserWorkerPool;
use super::pool_io::poll_retiring_step;
pub(super) use super::pool_io::{RetiringWorker, WorkerIoThread};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{watch, Notify, OwnedSemaphorePermit};

/// Bounded retry interval for the persistent reaper when a retiring child
/// process or helper I/O thread has not yet settled (`F4`).
pub(super) const REAPER_RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// Authoritative outcome of a bounded parser-pool retirement attempt (`GC-H2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParserRetireResult {
  /// Admission is closed, zero parses are in flight, zero idle or retiring
  /// workers remain, every spawned worker process has been reaped
  /// (`spawned == reaped`), and the persistent reaper thread has terminated.
  Retired,
  /// One or more in-flight parses, worker processes, helper I/O threads, or
  /// the persistent reaper thread have not yet settled before the deadline.
  Pending,
}

/// Pool-owned retirement queue shared by normal pool operation and shutdown (`F4`).
pub(super) struct RetiringState {
  pub(super) workers: Vec<RetiringWorker>,
  pub(super) active_reaps: usize,
  pub(super) shutdown_requested: bool,
  pub(super) exited: bool,
}

impl RetiringState {
  pub(super) fn new() -> Self {
    Self {
      workers: Vec::new(),
      active_reaps: 0,
      shutdown_requested: false,
      exited: false,
    }
  }
}

fn lock_state<T>(lock: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
  lock
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Spawns the single persistent, event-driven reaper thread via
/// `std::thread::Builder::spawn()` before parser admission opens (`F4`).
pub(super) fn spawn_persistent_reaper(
  retiring: Arc<(Mutex<RetiringState>, Condvar)>,
  reaped_workers: Arc<AtomicUsize>,
  retire_notify: Arc<Notify>,
  retry_interval: Arc<AtomicUsize>,
) -> Result<std::thread::JoinHandle<()>, String> {
  std::thread::Builder::new()
    .name("parser-worker-reaper".to_string())
    .spawn(move || {
      run_persistent_reaper_loop(retiring, reaped_workers, retire_notify, retry_interval);
    })
    .map_err(|err| format!("spawn parser worker reaper thread: {err}"))
}

fn run_persistent_reaper_loop(
  retiring: Arc<(Mutex<RetiringState>, Condvar)>,
  reaped_workers: Arc<AtomicUsize>,
  retire_notify: Arc<Notify>,
  retry_interval_ms: Arc<AtomicUsize>,
) {
  let (lock, condvar) = &*retiring;
  loop {
    let (batch, batch_len) = {
      let mut state = lock_state(lock);
      while state.workers.is_empty() && !state.shutdown_requested {
        state = condvar
          .wait(state)
          .unwrap_or_else(std::sync::PoisonError::into_inner);
      }
      if state.workers.is_empty() && state.shutdown_requested {
        state.exited = true;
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
      match poll_retiring_step(worker, &reaped_workers, &retire_notify) {
        Ok(_permit) => any_settled = true,
        Err(still_pending) => remaining.push(still_pending),
      }
    }

    let (should_notify, _should_wait_retry) = {
      let mut state = lock_state(lock);
      state.active_reaps = state.active_reaps.saturating_sub(batch_len);
      if !remaining.is_empty() {
        state.workers.extend(remaining);
      }
      let empty = state.workers.is_empty();
      if empty && state.shutdown_requested {
        state.exited = true;
        drop(state);
        retire_notify.notify_waiters();
        return;
      }
      if !empty {
        let interval =
          Duration::from_millis(retry_interval_ms.load(Ordering::SeqCst).max(1) as u64);
        if any_settled {
          drop(state);
          retire_notify.notify_waiters();
          let mut state = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
          if state.workers.is_empty() && state.shutdown_requested {
            state.exited = true;
            drop(state);
            retire_notify.notify_waiters();
            return;
          } else if state.workers.is_empty() {
            (false, false)
          } else {
            let _ = condvar
              .wait_timeout(state, interval)
              .unwrap_or_else(std::sync::PoisonError::into_inner);
            (false, true)
          }
        } else {
          let _ = condvar
            .wait_timeout(state, interval)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
          (false, true)
        }
      } else {
        (any_settled || empty, false)
      }
    };

    if should_notify {
      retire_notify.notify_waiters();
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
    *self.rx.borrow()
  }

  pub(super) fn subscribe(&self) -> watch::Receiver<usize> {
    self.rx.clone()
  }

  pub(super) fn close(&self) {
    let mut state = lock_state(&self.inner);
    state.closed = true;
    self.closed_flag.store(true, Ordering::SeqCst);
  }

  pub(super) fn try_admit(
    &self,
    permit: OwnedSemaphorePermit,
    max_in_flight: &AtomicUsize,
  ) -> Option<InFlight> {
    let mut state = lock_state(&self.inner);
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
      admission: Some(Arc::clone(&self.inner)),
    })
  }
}

/// Ownership guard registered **before** `spawn_blocking` and moved into the
/// blocking parse closure until the worker process is checked back in or
/// transferred to [`RetiringState`] (`GC-H2`, `F4`).
pub(super) struct InFlight {
  permit: Option<OwnedSemaphorePermit>,
  admission: Option<Arc<Mutex<PoolAdmission>>>,
}

impl InFlight {
  pub(super) fn take_permit(&mut self) -> Option<OwnedSemaphorePermit> {
    self.permit.take()
  }

  pub(super) fn restore_permit(&mut self, permit: Option<OwnedSemaphorePermit>) {
    self.permit = permit;
  }

  /// Decrements `in_flight` accounting idempotently before a permit is handed
  /// off to the background reaper so a newly admitted parse can never overlap
  /// with stale accounting from the retiring parse.
  pub(super) fn release_accounting(&mut self) {
    if let Some(admission) = self.admission.take() {
      let mut state = admission
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      state.in_flight = state.in_flight.saturating_sub(1);
      let now = state.in_flight;
      state.tx.send_replace(now);
    }
  }
}

impl Drop for InFlight {
  fn drop(&mut self) {
    self.release_accounting();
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
  /// persistent retirement reaper (`F4`).
  pub fn retiring_worker_count(&self) -> usize {
    let (lock, _) = &*self.retiring;
    let state = lock_state(lock);
    state.workers.len() + state.active_reaps
  }

  /// True only once the persistent reaper thread has been joined (`F4`).
  pub fn is_reaper_terminated(&self) -> bool {
    self
      .reaper_handle
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .is_none()
  }

  /// Signals the persistent reaper to exit once its retirement queue is empty.
  pub(super) fn request_reaper_shutdown(&self) {
    let (lock, condvar) = &*self.retiring;
    let mut state = lock_state(lock);
    state.shutdown_requested = true;
    condvar.notify_all();
  }

  /// Non-blocking reaper join: joins the persistent reaper handle strictly
  /// after `JoinHandle::is_finished()` confirms termination (`F4`).
  pub(super) fn try_join_reaper_nonblocking(&self) -> bool {
    let finished_handle = {
      let mut guard = self
        .reaper_handle
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      match guard.as_ref() {
        None => return true,
        Some(handle) if handle.is_finished() => guard.take(),
        Some(_) => return false,
      }
    };
    if let Some(handle) = finished_handle {
      let _ = handle.join();
    }
    true
  }

  /// True when all workers and in-flight parses have settled (reaper may now
  /// be shut down and joined).
  fn workers_settled_for_shutdown(&self) -> bool {
    self.is_closed()
      && self.in_flight_count() == 0
      && self.idle_worker_count() == 0
      && self.retiring_worker_count() == 0
      && self.spawned_worker_count() == self.reaped_worker_count()
  }

  /// Authoritative retirement predicate (`GC-H2`, `F4`): true only when
  /// admission is closed, zero parses are in flight, zero idle or retiring
  /// workers remain, every spawned worker process has been reaped, and the
  /// persistent reaper thread has terminated.
  pub fn is_fully_retired(&self) -> bool {
    self.workers_settled_for_shutdown() && self.is_reaper_terminated()
  }

  pub(super) fn record_reaped(&self) {
    self.reaped_workers.fetch_add(1, Ordering::SeqCst);
    self.retire_notify.notify_waiters();
  }

  /// Polls `retiring` with non-blocking `try_wait()` and `is_finished()` up to
  /// the caller's absolute `deadline_at`. Returns `(true, reclaimed_permit)`
  /// when fully settled, or hands `still_pending` (with permit intact) to the
  /// persistent reaper and returns `(false, None)`.
  pub(super) fn try_retire_bounded_reclaim_permit(
    &self,
    mut retiring: RetiringWorker,
    deadline_at: Instant,
    mut in_flight: Option<&mut InFlight>,
  ) -> (bool, Option<OwnedSemaphorePermit>) {
    retiring.kill_nonblocking();
    loop {
      match poll_retiring_step(retiring, &self.reaped_workers, &self.retire_notify) {
        Ok(permit) => return (true, permit),
        Err(still_pending) => {
          let remaining = deadline_at.saturating_duration_since(Instant::now());
          if remaining.is_zero() {
            if let Some(guard) = in_flight.take() {
              guard.release_accounting();
            }
            self.enqueue_retiring(vec![still_pending]);
            return (false, None);
          }
          std::thread::sleep(remaining.min(Duration::from_millis(5)));
          retiring = still_pending;
        }
      }
    }
  }

  /// Moves unsettled workers into the pool's shared retirement queue and wakes
  /// the persistent event-driven reaper via `Condvar` (`F4`).
  pub(super) fn enqueue_retiring(&self, workers: Vec<RetiringWorker>) {
    if workers.is_empty() {
      return;
    }
    let (lock, condvar) = &*self.retiring;
    {
      let mut state = lock_state(lock);
      state.workers.extend(workers);
      condvar.notify_one();
    }
    self.retire_notify.notify_waiters();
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
    }
  }

  fn is_reaper_exited_flag(&self) -> bool {
    let (lock, _) = &*self.retiring;
    lock_state(lock).exited
  }

  /// Async bounded retirement for the persistent shutdown coordinator (`GC-H2`,
  /// `F4`): enforces one absolute `deadline` and confirms persistent reaper
  /// thread termination before returning [`ParserRetireResult::Retired`].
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
      if self.workers_settled_for_shutdown() {
        self.request_reaper_shutdown();
        if self.try_join_reaper_nonblocking() && self.is_fully_retired() {
          return ParserRetireResult::Retired;
        }
        // If the reaper already set `exited = true` and notified before OS
        // thread teardown flipped `is_finished()`, yield within the same
        // absolute deadline rather than sleeping indefinitely.
        if self.is_reaper_exited_flag() {
          let now = tokio::time::Instant::now();
          if now >= deadline {
            return if self.try_join_reaper_nonblocking() && self.is_fully_retired() {
              ParserRetireResult::Retired
            } else {
              ParserRetireResult::Pending
            };
          }
          let step = deadline.min(now + Duration::from_millis(2));
          let _ = tokio::time::timeout_at(step, &mut notified).await;
          continue;
        }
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
        if self.workers_settled_for_shutdown() {
          self.request_reaper_shutdown();
          let _ = self.try_join_reaper_nonblocking();
        }
        return if self.is_fully_retired() {
          ParserRetireResult::Retired
        } else {
          ParserRetireResult::Pending
        };
      }
    }
  }

  /// Synchronous bounded shutdown: enforces one absolute `deadline` and
  /// confirms persistent reaper thread termination before returning `true`.
  pub fn shutdown(&self, deadline: Duration) -> bool {
    let limit = Instant::now() + deadline;
    self.admission.close();
    self.drain_idle_to_retiring();
    loop {
      self.drain_idle_to_retiring();
      if self.workers_settled_for_shutdown() {
        self.request_reaper_shutdown();
        if self.try_join_reaper_nonblocking() && self.is_fully_retired() {
          return true;
        }
      }
      let remaining = limit.saturating_duration_since(Instant::now());
      if remaining.is_zero() {
        return self.is_fully_retired();
      }
      std::thread::sleep(remaining.min(Duration::from_millis(5)));
    }
  }

  /// High-water mark of concurrent worker parses.
  pub fn max_in_flight(&self) -> usize {
    self.max_in_flight.load(Ordering::SeqCst)
  }

  /// Workers currently waiting in the idle list (test/observability).
  pub fn idle_worker_count(&self) -> usize {
    self.lock_idle().len()
  }

  /// Worker processes spawned over this pool's lifetime.
  pub fn spawned_worker_count(&self) -> usize {
    self.spawned_workers.load(Ordering::SeqCst)
  }

  /// Worker process statuses collected over this pool's lifetime.
  pub fn reaped_worker_count(&self) -> usize {
    self.reaped_workers.load(Ordering::SeqCst)
  }

  pub fn is_closed(&self) -> bool {
    self.admission.is_closed()
  }

  pub(super) fn lock_idle(&self) -> std::sync::MutexGuard<'_, Vec<super::pool_io::Worker>> {
    self.idle.lock().unwrap_or_else(|err| err.into_inner())
  }
}

/// Non-blocking `Drop` (`F4`): closes admission, kills any queued retiring
/// workers in place, moves remaining idle workers into `RetiringState`,
/// signals the persistent reaper to exit once drained, and joins it if already
/// finished without blocking on `wait()` or `join()`.
impl Drop for ParserWorkerPool {
  fn drop(&mut self) {
    self.admission.close();
    {
      let (lock, _) = &*self.retiring;
      let mut state = lock_state(lock);
      for worker in &mut state.workers {
        worker.kill_nonblocking();
      }
    }
    self.drain_idle_to_retiring();
    self.request_reaper_shutdown();
    let _ = self.try_join_reaper_nonblocking();
  }
}
