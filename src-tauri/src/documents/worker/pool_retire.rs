//! Parser-pool admission, pre-`spawn_blocking` ownership guards, and
//! authoritative worker-process retirement (`GC-H2`).
//!
//! Single-mutex invariant: `closed`, `in_flight`, and `watch::Sender<usize>`
//! publication are all guarded by one short `std::sync::Mutex<PoolAdmission>`.
//! - Admission (`!closed`), `in_flight += 1`, and `send_replace` run in one
//!   critical section **before** `spawn_blocking`.
//! - `InFlight::drop` decrements `in_flight` and calls `send_replace` in that
//!   same critical section (zero post-close admissions, zero lost wakeups).
//! - [`ParserWorkerPool::retire`] returns [`ParserRetireResult::Retired`] only
//!   when `in_flight == 0 && idle.is_empty() && spawned_workers == reaped_workers`
//!   (always rechecked after the bounded watch wait, including on timeout).

use super::pool::ParserWorkerPool;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{watch, OwnedSemaphorePermit};

/// Authoritative outcome of a bounded parser-pool retirement attempt (`GC-H2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParserRetireResult {
  /// Admission is closed, zero parses are in flight, zero idle workers remain,
  /// and every spawned worker process has been reaped (`spawned == reaped`).
  Retired,
  /// One or more in-flight parses or worker processes have not yet retired;
  /// the coordinator must stay `Pending(ParserRetiring)` and await the pool's
  /// `in_flight` watch channel.
  Pending,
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
  /// `close()`), so `checkin()` / `spawn_replacement_if_needed()` never nest
  /// `idle -> admission` locks.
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
      _permit: permit,
      admission: Arc::clone(&self.inner),
    })
  }
}

/// Ownership guard registered **before** `spawn_blocking` and moved into the
/// blocking parse closure until the worker process is checked back in or
/// killed/reaped (`GC-H2`).
pub(super) struct InFlight {
  _permit: OwnedSemaphorePermit,
  admission: Arc<Mutex<PoolAdmission>>,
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
  /// in-flight parse reaps its worker (`GC-H2`).
  pub fn subscribe_in_flight(&self) -> watch::Receiver<usize> {
    self.admission.subscribe()
  }

  /// Number of admitted parses currently queued for or executing in
  /// `spawn_blocking`.
  pub fn in_flight_count(&self) -> usize {
    self.admission.in_flight_count()
  }

  /// Authoritative retirement predicate (`GC-H2`): true only when admission is
  /// closed, zero parses are in flight, zero idle workers remain, and every
  /// spawned worker process has been reaped.
  pub fn is_fully_retired(&self) -> bool {
    self.is_closed()
      && self.in_flight_count() == 0
      && self.idle_worker_count() == 0
      && self.spawned_worker_count() == self.reaped_worker_count()
  }

  /// Kills and reaps every worker currently in the idle list on a blocking
  /// thread, retaining any unreaped worker back in `idle` for retry (`H-02`).
  fn drain_idle_workers_shared(idle_lock: &std::sync::Mutex<Vec<super::pool::Worker>>) {
    let idle = {
      let mut guard = idle_lock.lock().unwrap_or_else(|err| err.into_inner());
      std::mem::take(&mut *guard)
    };
    let mut unreaped = Vec::new();
    for worker in idle {
      if let Some(retained) = worker.kill_or_retain() {
        unreaped.push(retained);
      }
    }
    if !unreaped.is_empty() {
      let mut guard = idle_lock.lock().unwrap_or_else(|err| err.into_inner());
      guard.extend(unreaped);
    }
  }

  /// Synchronous idle drain for blocking callers.
  pub(super) fn drain_idle_workers(&self) {
    Self::drain_idle_workers_shared(&self.idle);
  }

  /// Drives the single retained `spawn_blocking` idle-reaper up to `deadline`
  /// without ever running blocking process waits on a Tokio core thread or
  /// detaching an in-flight reaper on timeout (`H-02`).
  async fn drain_idle_workers_async(&self, deadline: tokio::time::Instant) -> bool {
    let Ok(mut slot) = tokio::time::timeout_at(deadline, self.retire_task.lock()).await else {
      return false;
    };
    if slot.is_none() && self.idle_worker_count() > 0 {
      let idle = std::sync::Arc::clone(&self.idle);
      *slot = Some(tokio::task::spawn_blocking(move || {
        Self::drain_idle_workers_shared(&idle);
      }));
    }
    if let Some(handle) = slot.as_mut() {
      match tokio::time::timeout_at(deadline, handle).await {
        Ok(_) => {
          *slot = None;
          true
        }
        Err(_) => false,
      }
    } else {
      true
    }
  }

  /// Async bounded retirement for the persistent shutdown coordinator (`GC-H2`,
  /// `H-02`, `H-04`): establishes the deadline first, closes admission, drains
  /// idle workers on `spawn_blocking` (retaining the handle on timeout), awaits
  /// `in_flight == 0` and reaping completion, and rechecks `is_fully_retired`.
  pub async fn retire(&self, timeout: Duration) -> ParserRetireResult {
    let deadline = tokio::time::Instant::now() + timeout;
    self.admission.close();
    let _ = self.drain_idle_workers_async(deadline).await;

    let mut rx = self.admission.subscribe();
    loop {
      let current = *rx.borrow_and_update();
      if current == 0 {
        break;
      }
      if tokio::time::timeout_at(deadline, rx.changed())
        .await
        .is_err()
      {
        break;
      }
    }

    // Drain any worker that raced into `idle` before observing `closed`, then
    // recheck the authoritative retirement invariant (including on timeout).
    let _ = self.drain_idle_workers_async(deadline).await;
    if self.is_fully_retired() {
      ParserRetireResult::Retired
    } else {
      ParserRetireResult::Pending
    }
  }

  /// Synchronous bounded shutdown (retained for existing blocking callers and
  /// tests): closes admission, reaps idle workers, and waits up to `deadline`
  /// for [`Self::is_fully_retired`].
  pub fn shutdown(&self, deadline: Duration) -> bool {
    self.admission.close();
    self.drain_idle_workers();
    let limit = Instant::now() + deadline;
    while !self.is_fully_retired() {
      if Instant::now() >= limit {
        self.drain_idle_workers();
        return self.is_fully_retired();
      }
      std::thread::sleep(Duration::from_millis(5));
      self.drain_idle_workers();
    }
    true
  }
}
