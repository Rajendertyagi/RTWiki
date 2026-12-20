//! The process-wide restore gate.
//!
//! It has three jobs:
//!
//! - **Serialise restores.** Bun's single event loop is what keeps two
//!   restores from interleaving; in Rust the swap awaits the worker close, so
//!   without a gate a second restore could start moving files while the first
//!   is between its renames.
//! - **Admit or refuse restores across shutdown.** Admission is an explicit
//!   state machine: [`RestoreAdmission::Running`] -> `Quiescing` -> `Stopped`.
//!   A shutdown closes admission first and then waits (bounded) for an
//!   already-admitted restore to release its permit. A restore that arrives
//!   after admission closed is refused instead of queued to run after the
//!   idle check. `Stopped` is terminal: once the shutdown has passed the
//!   barrier and started stopping the listener or closing the database,
//!   admission is never reopened. Only a shutdown attempt that truly returns
//!   [`ShutdownOutcome::Deferred`] reopens it, matching the desktop quit
//!   latch reset.
//! - **Publish the swap window.** While the database file is actually being
//!   moved and copied, the shell's synchronous settings reads/writes (window
//!   geometry, close behaviour) must not open the database: a write inside
//!   the copy window can leave `-wal`/`-shm` beside the restored file and a
//!   held handle can make the rollback renames fail on Windows. They fail
//!   fast while [`RestoreGate::is_swapping`] is set and fall back to their
//!   remembered values, exactly as they already do for a busy database.
//!
//! The state is a [`std::sync::Mutex`] plus a [`tokio::sync::Notify`]: the
//! mutex is only held for the state transition (never across an `.await`),
//! and every waiter registers with `Notified::enable()` while still holding
//! it, so a change between the check and the await cannot be lost.
//!
//! [`ShutdownOutcome::Deferred`]: crate::shell::lifecycle::ShutdownOutcome::Deferred

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::{timeout_at, Instant};

/// The admission phase of the restore gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreAdmission {
  /// New restores may be admitted. One runs at a time; another waits behind it.
  Running,
  /// A shutdown is waiting for an already-admitted restore. New restores are
  /// refused.
  Quiescing,
  /// The shutdown sequence has begun. Terminal: admission never reopens.
  Stopped,
}

/// Why a restore was refused admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreRefused {
  /// The phase that refused it (`Quiescing` or `Stopped`).
  pub admission: RestoreAdmission,
}

/// A shutdown attempt that timed out waiting for an admitted restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreStillRunning {
  pub restore_in_progress: bool,
}

#[derive(Debug)]
struct GateState {
  admission: RestoreAdmission,
  in_restore: bool,
  swapping: bool,
}

struct GateInner {
  state: Mutex<GateState>,
  changed: Notify,
}

/// The gate handle. Cloning shares the same process-wide state, so a test can
/// construct an isolated gate while production uses [`restore_gate`].
#[derive(Clone)]
pub struct RestoreGate {
  inner: Arc<GateInner>,
}

/// Held for the whole restore; marks it in progress and owns its permit.
pub struct RestoreGuard<'a> {
  gate: &'a RestoreGate,
}

/// Held for the file swap only; marks it in progress.
pub struct SwapGuard<'a> {
  gate: &'a RestoreGate,
}

/// The admission barrier a shutdown holds from the moment it closes
/// admission until the sequence ends.
///
/// Dropped **uncommitted** (a shutdown that returns `Deferred`) it reopens
/// admission when it is the barrier that closed it. Once [`commit`] has been
/// called it does nothing on drop: `Stopped` is terminal.
///
/// [`commit`]: ShutdownBarrier::commit
pub struct ShutdownBarrier<'a> {
  gate: &'a RestoreGate,
  owns_admission: bool,
  committed: bool,
}

impl RestoreGate {
  pub fn new() -> Self {
    Self {
      inner: Arc::new(GateInner {
        state: Mutex::new(GateState {
          admission: RestoreAdmission::Running,
          in_restore: false,
          swapping: false,
        }),
        changed: Notify::new(),
      }),
    }
  }

  fn lock_state(&self) -> MutexGuard<'_, GateState> {
    self
      .inner
      .state
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
  }

  /// Acquires the gate for one restore.
  ///
  /// Waits behind another restore while admission is open, but is **refused**
  /// once shutdown has closed admission: it must never be queued to start
  /// after the shutdown's idle wait. The error is the typed refusal every
  /// caller maps to its own contract.
  pub async fn acquire(&self) -> Result<RestoreGuard<'_>, RestoreRefused> {
    loop {
      let notified = self.inner.changed.notified();
      tokio::pin!(notified);
      {
        let mut state = self.lock_state();
        match state.admission {
          RestoreAdmission::Running => {
            if !state.in_restore {
              state.in_restore = true;
              return Ok(RestoreGuard { gate: self });
            }
            // Another restore holds the permit: register before releasing the
            // lock so its release (or a quiesce) cannot be missed.
            notified.as_mut().enable();
          }
          admission => return Err(RestoreRefused { admission }),
        }
      }
      notified.await;
    }
  }

  /// The current admission phase.
  pub fn admission(&self) -> RestoreAdmission {
    self.lock_state().admission
  }

  /// Whether a restore currently holds the permit.
  pub fn is_restore_in_progress(&self) -> bool {
    self.lock_state().in_restore
  }

  /// Whether the file swap is running right now (see the module docs).
  pub fn is_swapping(&self) -> bool {
    self.lock_state().swapping
  }

  /// Marks the file swap as running. Only called while holding a
  /// [`RestoreGuard`] in production; public so the settings fail-fast path
  /// can be tested with an isolated gate.
  pub fn begin_swap(&self) -> SwapGuard<'_> {
    self.lock_state().swapping = true;
    SwapGuard { gate: self }
  }

  /// Atomically closes admission and waits at most `wait` for an
  /// already-admitted restore to release its permit, returning the barrier
  /// the shutdown holds for the rest of its sequence.
  ///
  /// The barrier is uncommitted while it is only waiting or idle: dropping it
  /// reopens admission, which is what a shutdown that returns `Deferred` does.
  /// [`ShutdownBarrier::commit`] must be called before the sequence starts
  /// stopping the listener or closing the database; from then on admission is
  /// terminal.
  ///
  /// `Err` means a restore outlasted the wait. Admission has then been
  /// reopened (when this attempt owned it) and the caller must not stop
  /// anything.
  pub async fn begin_shutdown(
    &self,
    wait: Duration,
  ) -> Result<ShutdownBarrier<'_>, RestoreStillRunning> {
    let deadline = Instant::now() + wait;
    let owns_admission = {
      let mut state = self.lock_state();
      match state.admission {
        RestoreAdmission::Running => {
          state.admission = RestoreAdmission::Quiescing;
          true
        }
        RestoreAdmission::Quiescing | RestoreAdmission::Stopped => false,
      }
    };
    if owns_admission {
      // Wake restores queued behind the active one now, so they are refused
      // at once instead of after the restore releases (the check-then-act
      // gap this barrier replaces).
      self.inner.changed.notify_waiters();
    }
    loop {
      let notified = self.inner.changed.notified();
      tokio::pin!(notified);
      {
        let state = self.lock_state();
        if !state.in_restore {
          let committed = state.admission == RestoreAdmission::Stopped;
          return Ok(ShutdownBarrier {
            gate: self,
            owns_admission,
            committed,
          });
        }
        notified.as_mut().enable();
      }
      if timeout_at(deadline, notified).await.is_err() {
        let reopen = {
          let mut state = self.lock_state();
          // The deadline can expire exactly as the restore finishes: check
          // the state again before reporting a deferral.
          if !state.in_restore {
            let committed = state.admission == RestoreAdmission::Stopped;
            return Ok(ShutdownBarrier {
              gate: self,
              owns_admission,
              committed,
            });
          }
          if owns_admission && state.admission == RestoreAdmission::Quiescing {
            state.admission = RestoreAdmission::Running;
            true
          } else {
            false
          }
        };
        if reopen {
          self.inner.changed.notify_waiters();
        }
        return Err(RestoreStillRunning {
          restore_in_progress: true,
        });
      }
    }
  }
}

impl ShutdownBarrier<'_> {
  /// Makes the shutdown terminal: admission is `Stopped` and never reopens.
  /// Called before the sequence stops the listener or closes the database.
  pub fn commit(&mut self) {
    if self.committed {
      return;
    }
    self.committed = true;
    {
      let mut state = self.gate.lock_state();
      state.admission = RestoreAdmission::Stopped;
    }
    self.gate.inner.changed.notify_waiters();
  }

  pub fn is_committed(&self) -> bool {
    self.committed
  }
}

impl Default for RestoreGate {
  fn default() -> Self {
    Self::new()
  }
}

impl std::fmt::Debug for RestoreGuard<'_> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("RestoreGuard").finish_non_exhaustive()
  }
}

impl Drop for RestoreGuard<'_> {
  fn drop(&mut self) {
    {
      let mut state = self.gate.lock_state();
      state.in_restore = false;
    }
    // Wake the shutdown waiting on this permit (and any queued restore).
    self.gate.inner.changed.notify_waiters();
  }
}

impl Drop for SwapGuard<'_> {
  fn drop(&mut self) {
    self.gate.lock_state().swapping = false;
  }
}

impl Drop for ShutdownBarrier<'_> {
  fn drop(&mut self) {
    if self.committed || !self.owns_admission {
      return;
    }
    let reopened = {
      let mut state = self.gate.lock_state();
      if state.admission == RestoreAdmission::Quiescing {
        state.admission = RestoreAdmission::Running;
        true
      } else {
        false
      }
    };
    if reopened {
      self.gate.inner.changed.notify_waiters();
    }
  }
}

/// The one gate this process uses.
pub fn restore_gate() -> &'static RestoreGate {
  static GATE: OnceLock<RestoreGate> = OnceLock::new();
  GATE.get_or_init(RestoreGate::new)
}
