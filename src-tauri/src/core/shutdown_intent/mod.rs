//! Single upgrade-only shutdown intent shared across the shell, HTTP routes,
//! restore finalizer, and persistent shutdown coordinator (Package 2 Group C).
//!
//! Lock discipline (`G1`, `GC-H6`):
//! - `ShutdownIntent::request()` locks only `intent -> GateState -> BackupGate`
//!   via the registered [`AdmissionCloser`], and **never** acquires any async
//!   mutex (in particular never the restore handle-slot lock).
//! - No `std::sync::Mutex` is ever held across an `.await`.

use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// Callback installed by the shell lifecycle before starting scheduled work
/// (`GC-H4`). Invoked synchronously under the `ShutdownIntent` mutex so
/// shutdown acceptance closes restore and backup admission atomically (`G1`).
pub type AdmissionCloser = Arc<dyn Fn() + Send + Sync>;

/// Monotonically ordered shutdown actions (`StopServer < Quit < Restart`).
/// Upgrades are atomic; downgrades are impossible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ShutdownAction {
  /// Stop the embedded HTTP backend and keep the desktop shell open.
  StopServer,
  /// Stop the backend, close the logger, and exit the desktop shell.
  Quit,
  /// Stop the backend, close the logger, and request a Tauri restart.
  Restart,
}

impl ShutdownAction {
  /// Whether this action terminates the desktop process (`Quit` or `Restart`).
  pub fn is_exit_action(self) -> bool {
    matches!(self, Self::Quit | Self::Restart)
  }
}

/// Point-in-time view of [`ShutdownIntent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownIntentSnapshot {
  pub action: Option<ShutdownAction>,
  pub sequence: u64,
  pub exit_committed: bool,
}

#[derive(Default)]
struct ShutdownIntentState {
  action: Option<ShutdownAction>,
  sequence: u64,
  exit_committed: bool,
  closer: Option<AdmissionCloser>,
}

/// Process-scoped upgrade-only shutdown intent.
///
/// Created at shell startup (before startup-recovery dialogs) and shared with
/// `AppState` via `Arc<ShutdownIntent>`.
pub struct ShutdownIntent {
  state: Mutex<ShutdownIntentState>,
  notify: Notify,
}

impl Default for ShutdownIntent {
  fn default() -> Self {
    Self::new()
  }
}

impl ShutdownIntent {
  pub fn new() -> Self {
    Self {
      state: Mutex::new(ShutdownIntentState::default()),
      notify: Notify::new(),
    }
  }

  /// Synchronously requests `action`.
  ///
  /// - Once [`Self::commit_exit_action`] has committed a final exit action
  ///   (`exit_committed == true`), further upgrades are rejected (`GC-H6`).
  /// - Otherwise, strict upgrades (`None -> Some(_)` or `action > current`)
  ///   increment `sequence`, invoke the installed [`AdmissionCloser`] under the
  ///   same mutex critical section, and wake waiting coordinators.
  /// - Equal or lower actions are idempotent no-ops (sequence unchanged).
  pub fn request(&self, action: ShutdownAction) -> ShutdownIntentSnapshot {
    let (snapshot, upgraded) = {
      let mut state = self.lock_state();
      if state.exit_committed {
        return Self::snapshot_from(&state);
      }
      let upgraded = match state.action {
        None => true,
        Some(current) => action > current,
      };
      if upgraded {
        state.action = Some(action);
        state.sequence = state.sequence.saturating_add(1);
        if let Some(closer) = state.closer.as_ref() {
          closer();
        }
      }
      (Self::snapshot_from(&state), upgraded)
    };
    if upgraded {
      self.notify.notify_waiters();
    }
    snapshot
  }

  /// Installs the lifecycle's [`AdmissionCloser`] before scheduled work starts
  /// (`GC-H4`). If a shutdown intent was already recorded (for example during
  /// startup or startup recovery), the closer is invoked immediately under the
  /// same lock so admission is closed before any scheduled job can start.
  pub fn install_admission_closer(&self, closer: AdmissionCloser) -> ShutdownIntentSnapshot {
    let mut state = self.lock_state();
    let already_requested = state.action.is_some();
    if already_requested {
      closer();
    }
    state.closer = Some(closer);
    Self::snapshot_from(&state)
  }

  /// Atomically commits the highest requested exit action (`Quit` or
  /// `Restart`) and latches `exit_committed = true` under the intent mutex
  /// (`GC-H6`), preventing any racing `Restart` from being accepted after
  /// `Finished(Quit)` is committed.
  ///
  /// Returns `None` when no exit action (`Quit` / `Restart`) has been
  /// requested (e.g., `None` or `StopServer` only).
  pub fn commit_exit_action(&self) -> Option<(ShutdownAction, u64)> {
    let (result, newly_committed) = {
      let mut state = self.lock_state();
      let action = state.action?;
      if !action.is_exit_action() {
        return None;
      }
      let newly_committed = !state.exit_committed;
      state.exit_committed = true;
      ((action, state.sequence), newly_committed)
    };
    if newly_committed {
      self.notify.notify_waiters();
    }
    Some(result)
  }

  /// Current point-in-time snapshot of action, sequence, and commit state.
  pub fn snapshot(&self) -> ShutdownIntentSnapshot {
    let state = self.lock_state();
    Self::snapshot_from(&state)
  }

  /// Whether any shutdown action (`StopServer`, `Quit`, or `Restart`) has been
  /// requested.
  pub fn is_requested(&self) -> bool {
    self.snapshot().action.is_some()
  }

  /// Whether a final exit action (`Quit` or `Restart`) has been committed.
  pub fn is_exit_committed(&self) -> bool {
    self.snapshot().exit_committed
  }

  /// Currently recorded highest action, if any.
  pub fn action(&self) -> Option<ShutdownAction> {
    self.snapshot().action
  }

  /// Current monotonic sequence watermark.
  pub fn sequence(&self) -> u64 {
    self.snapshot().sequence
  }

  /// Cancel-safe wait until `sequence > seen_sequence`, using the
  /// register-before-read `Notify` pattern so no upgrade between check and
  /// await can be lost.
  pub async fn wait_for_change(&self, seen_sequence: u64) -> ShutdownIntentSnapshot {
    loop {
      let notified = {
        let state = self.lock_state();
        if state.sequence > seen_sequence {
          return Self::snapshot_from(&state);
        }
        let mut notified = Box::pin(self.notify.notified());
        notified.as_mut().enable();
        notified
      };
      notified.await;
    }
  }

  fn lock_state(&self) -> std::sync::MutexGuard<'_, ShutdownIntentState> {
    self
      .state
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  fn snapshot_from(state: &ShutdownIntentState) -> ShutdownIntentSnapshot {
    ShutdownIntentSnapshot {
      action: state.action,
      sequence: state.sequence,
      exit_committed: state.exit_committed,
    }
  }
}

#[cfg(test)]
mod tests;
