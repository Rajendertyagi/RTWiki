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
#[derive(
  Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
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

/// First-writer-wins initiating cause of a backend shutdown or lifecycle failure.
/// Recorded atomically under `ShutdownIntent`'s mutex and never overwritten by
/// subsequent action escalations (`StopServer -> Quit | Restart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LifecycleCause {
  Startup,
  UserStop,
  Restore,
  Crash,
  Error,
  Exit,
}

/// Point-in-time view of [`ShutdownIntent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownIntentSnapshot {
  pub action: Option<ShutdownAction>,
  pub initiating_cause: Option<LifecycleCause>,
  pub sequence: u64,
  pub exit_committed: bool,
  pub fatal: bool,
}

/// Atomic outcome of [`ShutdownIntent::request_with_cause_result`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownRequestResult {
  pub snapshot: ShutdownIntentSnapshot,
  pub accepted: bool,
  pub upgraded: bool,
}

/// Atomically committed exit decision returned by
/// [`ShutdownIntent::commit_exit_action`] (`F1`, `GC-H6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommittedExit {
  pub action: ShutdownAction,
  pub sequence: u64,
  pub exit_code: i32,
}

#[derive(Default)]
struct ShutdownIntentState {
  action: Option<ShutdownAction>,
  initiating_cause: Option<LifecycleCause>,
  sequence: u64,
  stop_server_operation_id: Option<String>,
  exit_committed: bool,
  fatal: bool,
  fatal_dialog_claimed: bool,
  fatal_dialog_done: Option<tokio::sync::oneshot::Receiver<()>>,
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
  ///   (`exit_committed == true`), or once a fatal quit has been recorded
  ///   (`fatal == true`), further upgrades (including racing `Restart`) are
  ///   rejected (`GC-H6`, `F1`).
  /// - Otherwise, strict upgrades (`None -> Some(_)` or `action > current`)
  ///   increment `sequence`, invoke the installed [`AdmissionCloser`] under the
  ///   same mutex critical section, and wake waiting coordinators.
  /// - Equal or lower actions are idempotent no-ops (sequence unchanged).
  pub fn request(&self, action: ShutdownAction) -> ShutdownIntentSnapshot {
    let default_cause = if action.is_exit_action() {
      LifecycleCause::Exit
    } else {
      LifecycleCause::UserStop
    };
    self.request_with_cause(action, default_cause)
  }

  /// Synchronously requests `action` and atomically records first-writer-wins
  /// `initiating_cause` under the same mutex critical section.
  pub fn request_with_cause(
    &self,
    action: ShutdownAction,
    cause: LifecycleCause,
  ) -> ShutdownIntentSnapshot {
    self.request_with_cause_result(action, cause).snapshot
  }

  /// Synchronously requests `action`, atomically recording first-writer-wins
  /// `initiating_cause` and reporting whether the request was accepted
  /// (`!exit_committed && !fatal && upgraded`).
  pub fn request_with_cause_result(
    &self,
    action: ShutdownAction,
    cause: LifecycleCause,
  ) -> ShutdownRequestResult {
    let result = {
      let mut state = self.lock_state();
      if state.exit_committed || state.fatal {
        return ShutdownRequestResult {
          snapshot: Self::snapshot_from(&state),
          accepted: false,
          upgraded: false,
        };
      }
      let upgraded = match state.action {
        None => true,
        Some(current) => action > current,
      };
      if upgraded {
        if state.initiating_cause.is_none() {
          state.initiating_cause = Some(cause);
        }
        state.action = Some(action);
        state.sequence = state.sequence.saturating_add(1);
        if let Some(closer) = state.closer.as_ref() {
          closer();
        }
      }
      ShutdownRequestResult {
        snapshot: Self::snapshot_from(&state),
        accepted: upgraded,
        upgraded,
      }
    };
    if result.upgraded {
      self.notify.notify_waiters();
    }
    result
  }

  /// Requests `ShutdownAction::StopServer` and associates it with the exact
  /// restore operation that triggered the shutdown so the desktop shell never
  /// latches an unrelated earlier restore outcome.
  pub fn request_stop_for_restore(&self, operation_id: &str) -> ShutdownIntentSnapshot {
    let (snapshot, upgraded) = {
      let mut state = self.lock_state();
      if state.exit_committed || state.fatal {
        return Self::snapshot_from(&state);
      }
      if state.stop_server_operation_id.is_none() && !operation_id.is_empty() {
        state.stop_server_operation_id = Some(operation_id.to_string());
      }
      let upgraded = match state.action {
        None => true,
        Some(current) => ShutdownAction::StopServer > current,
      };
      if upgraded {
        if state.initiating_cause.is_none() {
          state.initiating_cause = Some(LifecycleCause::Restore);
        }
        state.action = Some(ShutdownAction::StopServer);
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

  /// Restore operation ID that requested `StopServer`, if any.
  pub fn stop_server_operation_id(&self) -> Option<String> {
    self.lock_state().stop_server_operation_id.clone()
  }

  /// Atomically records fatal quit intent (exit code `1`), overrides any
  /// uncommitted `Restart`, closes admission, and claims the single idempotent
  /// fatal dialog registration under the same mutex (`F1`).
  ///
  /// - Returns `Some(sender)` only on the first call before `exit_committed`,
  ///   so callers show at most one non-blocking fatal dialog. Dropping or
  ///   sending on `sender` unblocks [`Self::take_fatal_dialog_waiter`].
  /// - Subsequent calls (or calls after `exit_committed`) return `None`.
  pub fn request_fatal_quit_with_dialog(
    &self,
  ) -> (
    ShutdownIntentSnapshot,
    Option<tokio::sync::oneshot::Sender<()>>,
  ) {
    self.request_fatal_quit_with_dialog_cause(LifecycleCause::Error)
  }

  /// Variant of [`Self::request_fatal_quit_with_dialog`] allowing callers to
  /// specify the first-writer-wins `cause` (e.g. `Error` vs `Crash`).
  pub fn request_fatal_quit_with_dialog_cause(
    &self,
    cause: LifecycleCause,
  ) -> (
    ShutdownIntentSnapshot,
    Option<tokio::sync::oneshot::Sender<()>>,
  ) {
    let (snapshot, changed, dialog_tx) = {
      let mut state = self.lock_state();
      if state.exit_committed {
        return (Self::snapshot_from(&state), None);
      }
      let changed = !state.fatal || state.action != Some(ShutdownAction::Quit);
      if state.initiating_cause.is_none() {
        state.initiating_cause = Some(cause);
      }
      state.fatal = true;
      state.action = Some(ShutdownAction::Quit);
      if changed {
        state.sequence = state.sequence.saturating_add(1);
        if let Some(closer) = state.closer.as_ref() {
          closer();
        }
      }
      let dialog_tx = if !state.fatal_dialog_claimed {
        state.fatal_dialog_claimed = true;
        let (tx, rx) = tokio::sync::oneshot::channel();
        state.fatal_dialog_done = Some(rx);
        Some(tx)
      } else {
        None
      };
      (Self::snapshot_from(&state), changed, dialog_tx)
    };
    if changed {
      self.notify.notify_waiters();
    }
    (snapshot, dialog_tx)
  }

  /// Takes the oneshot waiter for the registered non-blocking fatal dialog, if
  /// any (`F1`). Awaited by the desktop exit executor after resource settlement
  /// and before calling `app.exit(1)`.
  pub fn take_fatal_dialog_waiter(&self) -> Option<tokio::sync::oneshot::Receiver<()>> {
    self.lock_state().fatal_dialog_done.take()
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
  /// `Restart`) and exit code (`1` for fatal quit, `0` otherwise), latching
  /// `exit_committed = true` under the intent mutex (`GC-H6`, `F1`).
  ///
  /// Returns `None` when no exit action (`Quit` / `Restart`) has been
  /// requested (e.g., `None` or `StopServer` only).
  pub fn commit_exit_action(&self) -> Option<CommittedExit> {
    let (result, newly_committed) = {
      let mut state = self.lock_state();
      let action = state.action?;
      if !action.is_exit_action() {
        return None;
      }
      let newly_committed = !state.exit_committed;
      state.exit_committed = true;
      let exit_code = if state.fatal { 1 } else { 0 };
      (
        CommittedExit {
          action,
          sequence: state.sequence,
          exit_code,
        },
        newly_committed,
      )
    };
    if newly_committed {
      self.notify.notify_waiters();
    }
    Some(result)
  }

  /// Current point-in-time snapshot of action, sequence, commit, and fatal state.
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

  /// Whether a fatal quit (exit code `1`) has been recorded.
  pub fn is_fatal(&self) -> bool {
    self.snapshot().fatal
  }

  /// Currently recorded highest action, if any.
  pub fn action(&self) -> Option<ShutdownAction> {
    self.snapshot().action
  }

  /// First-writer-wins initiating cause, if any.
  pub fn initiating_cause(&self) -> Option<LifecycleCause> {
    self.snapshot().initiating_cause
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
      initiating_cause: state.initiating_cause,
      sequence: state.sequence,
      exit_committed: state.exit_committed,
      fatal: state.fatal,
    }
  }
}

#[cfg(test)]
mod tests;
