use super::settings::CloseBehavior;
use crate::core::config::{RuntimePaths, DEFAULT_PORT};
use crate::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
use crate::features::backup::restore_service::RestoreOperationWireStatus;
use crate::geom::GeometrySaver;
use crate::shell::backend::{EmbeddedBackend, StartupOwnedResources};
use crate::shell::lifecycle::{
  Lifecycle, ShutdownExitClass, ShutdownOutcome, ShutdownState, StartupRecoveryGate,
};
use serde::Serialize;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

/// Outcome of trying to claim the single outstanding close prompt.
pub(crate) enum ClosePromptClaim {
  Granted,
  /// A dialog is already up; this press is a duplicate.
  Duplicate,
  /// No state or a poisoned lock; fall back to the safe default.
  Unavailable,
}

/// Pre-bind startup failure surfaced by the desktop shell before HTTP exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StartupRecoveryKind {
  InterruptedRestore,
  CorruptDatabase,
  NeedsRecovery,
  StartupFailed,
}

/// Structured startup-recovery payload for the bundled recovery page and IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StartupRecoveryPayload {
  pub(crate) kind: StartupRecoveryKind,
  pub(crate) detail: String,
  pub(crate) data_dir: String,
  pub(crate) preserved_filename: Option<String>,
}

/// What the backend startup thread published for the rest of the shell (`F3`).
#[derive(Clone)]
pub(crate) enum BackendEntry {
  /// The in-process Rust backend owns the listener.
  Running(Arc<EmbeddedBackend>),
  /// Another RTWiki already answers; this shell shows it but never owns,
  /// stops or restarts it.
  Borrowed { url: String },
  /// Startup failed and every created resource was confirmed settled.
  FailedSettled(String),
  /// Startup failed while the persistent lifecycle coordinator still owns
  /// resources (for example after `CoordinatorFailed`).
  FailedCoordinatorOwned {
    message: String,
    lifecycle: Lifecycle,
  },
  /// Startup failed with non-coordinator resources still unsettled; retained
  /// explicitly so nothing is dropped and exit is never authorized.
  FailedUnsettled {
    message: String,
    resources: Arc<Mutex<Option<StartupOwnedResources>>>,
  },
  /// The startup finished while the shell was quitting (or recovery chose
  /// quit) and all owned resources were settled before publishing.
  Stopped,
}

impl BackendEntry {
  /// User-facing startup failure message for any failed startup variant.
  pub(crate) fn failure_message(&self) -> Option<&str> {
    match self {
      Self::FailedSettled(message)
      | Self::FailedCoordinatorOwned { message, .. }
      | Self::FailedUnsettled { message, .. } => Some(message.as_str()),
      Self::Running(_) | Self::Borrowed { .. } | Self::Stopped => None,
    }
  }
}

/// One-shot publication of the backend startup result with a condvar so the
/// quit path can wait for a start that is still in flight.
pub(crate) struct BackendSlot {
  entry: Mutex<Option<BackendEntry>>,
  ready: Condvar,
}

impl BackendSlot {
  pub(crate) fn new() -> Self {
    Self {
      entry: Mutex::new(None),
      ready: Condvar::new(),
    }
  }

  pub(crate) fn publish(&self, value: BackendEntry) {
    let mut guard = self
      .entry
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(value);
    self.ready.notify_all();
  }

  pub(crate) fn try_get(&self) -> Option<BackendEntry> {
    self
      .entry
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner())
      .clone()
  }

  /// Waits up to `timeout` for the startup thread to publish. `None` means it
  /// was still starting.
  pub(crate) fn wait(&self, timeout: Duration) -> Option<BackendEntry> {
    let deadline = Instant::now() + timeout;
    let mut guard = self
      .entry
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    loop {
      if let Some(entry) = guard.as_ref() {
        return Some(entry.clone());
      }
      let now = Instant::now();
      if now >= deadline {
        return None;
      }
      let remaining = deadline - now;
      guard = match self.ready.wait_timeout(guard, remaining) {
        Ok((guard, _)) => guard,
        Err(poisoned) => poisoned.into_inner().0,
      };
    }
  }

  /// Waits until the startup thread publishes a settled `BackendEntry`
  /// (intended to run on `tokio::task::spawn_blocking`, never an async worker).
  pub(crate) fn wait_unbounded(&self) -> BackendEntry {
    let mut guard = self
      .entry
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    loop {
      if let Some(entry) = guard.as_ref() {
        return entry.clone();
      }
      guard = match self.ready.wait(guard) {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
      };
    }
  }
}

/// One-shot readiness handshake between the in-app close dialog and the
/// shell's close handler.
pub(crate) struct ClosePromptSignal {
  ready: Mutex<bool>,
  wake: Condvar,
}

impl ClosePromptSignal {
  pub(crate) fn new() -> Self {
    Self {
      ready: Mutex::new(false),
      wake: Condvar::new(),
    }
  }

  pub(crate) fn is_ready(&self) -> bool {
    *self
      .ready
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner())
  }

  /// Marks the dialog listener ready and wakes every waiter.
  pub(crate) fn set_ready(&self) {
    let mut ready = self
      .ready
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    *ready = true;
    self.wake.notify_all();
  }

  /// Waits up to `timeout` for readiness: immediately when already ready,
  /// otherwise until notified or the timeout expires (`false`).
  pub(crate) fn wait_timeout(&self, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut ready = self
      .ready
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    loop {
      if *ready {
        return true;
      }
      let now = Instant::now();
      if now >= deadline {
        return false;
      }
      ready = self
        .wake
        .wait_timeout(ready, deadline - now)
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .0;
    }
  }
}

/// Shared shell state stored in Tauri's managed state.
///
/// Legacy quit latches (`QUIT_GATE`, `EXIT_PERMITTED`, `quitting`,
/// `shutdown_done`) are retired (`GC-C3`): `shutdown_intent` and the
/// coordinator's `ShutdownState` are the single source of truth.
pub(crate) struct ShellState {
  /// Executable-relative portable paths (same source the backend uses).
  pub(crate) paths: RuntimePaths,
  /// Startup result, filled by the backend thread.
  pub(crate) backend: Arc<BackendSlot>,
  pub(crate) port: Mutex<u16>,
  /// Explicit `--port` CLI override, if any (`None` means `start_backend`
  /// resolves the persisted port from the database settings table).
  pub(crate) port_override: Option<u16>,
  /// Shared upgrade-only shutdown intent passed through `BackendOptions` into
  /// `Lifecycle` and `AppState`.
  pub(crate) shutdown_intent: Arc<ShutdownIntent>,
  /// Coalesced window-geometry persistence through the backend's DB worker.
  /// The writer is attached once the embedded backend owns the database.
  pub(crate) geometry: Arc<GeometrySaver>,
  /// Set by the in-app close dialog on mount; without a listener, emitting a
  /// close request would show nothing and leave the press unanswered.
  pub(crate) close_prompt_signal: ClosePromptSignal,
  /// Timestamp of an outstanding close prompt, used to ignore duplicate presses
  /// and to expire a prompt that never reached a listener.
  pub(crate) close_prompt_open: Mutex<Option<Instant>>,
  /// Guards the one-time reveal of the main window after the app page loads.
  pub(crate) window_revealed: AtomicBool,
  /// Last-known close behavior, read synchronously by the close handler.
  pub(crate) close_behavior: Arc<Mutex<CloseBehavior>>,
  /// Shared startup-recovery gate: suspends readiness timeouts and holds the
  /// coordinator in `Pending(StartupRecovery)` with no deadline until ended.
  pub(crate) startup_recovery: Arc<StartupRecoveryGate>,
  /// Pre-bind startup recovery payload surfaced when the backend cannot start.
  pub(crate) startup_recovery_payload: Arc<Mutex<Option<StartupRecoveryPayload>>>,
  /// Last terminal restore outcome latched before `backend:lifecycle` (`stopped`) is emitted.
  pub(crate) last_terminal_restore: Mutex<Option<RestoreOperationWireStatus>>,
  /// Single-flight guard for the stopped-backend reload redirect.
  pub(crate) redirect_in_flight: Arc<AtomicBool>,
  /// Authoritative read-only projection of backend lifecycle state (`P2-5`, `A4`).
  pub(crate) lifecycle: Arc<super::backend_lifecycle::BackendLifecycle>,
}

impl ShellState {
  /// True when the owned loopback backend is stopped/recovering and reloads
  /// must be redirected to the bundled shell page. Never blocks the UI thread.
  pub(crate) fn is_loopback_stopped_or_recovering(&self) -> bool {
    if self.startup_recovery.is_active() {
      return true;
    }
    if self
      .startup_recovery_payload
      .try_lock()
      .ok()
      .is_some_and(|payload| payload.is_some())
    {
      return true;
    }
    match self.backend.try_get() {
      Some(BackendEntry::Stopped)
      | Some(BackendEntry::FailedSettled(_))
      | Some(BackendEntry::FailedCoordinatorOwned { .. })
      | Some(BackendEntry::FailedUnsettled { .. }) => true,
      Some(BackendEntry::Running(backend)) => match backend.shutdown_state() {
        ShutdownState::Finished(..) => true,
        ShutdownState::CoordinatorFailed { .. } => !backend.is_listening(),
        _ => false,
      },
      Some(BackendEntry::Borrowed { .. }) | None => false,
    }
  }

  /// Deterministic single source for whether this shell still holds unsettled
  /// owned backend resources (`GC-C1`, `F3`, `exit_policy`).
  ///
  /// - `None` (startup still in progress) => `true`
  /// - `Running(backend)` => `backend.has_owned_work()`
  /// - `FailedCoordinatorOwned { lifecycle, .. }` => `lifecycle.has_owned_work()`
  /// - `FailedUnsettled { resources, .. }` => `true` while resources remain
  /// - `Borrowed` / `FailedSettled` / `Stopped` => `false`
  pub(crate) fn has_owned_work(&self) -> bool {
    match self.backend.try_get() {
      None => true,
      Some(BackendEntry::Running(backend)) => backend.has_owned_work(),
      Some(BackendEntry::FailedCoordinatorOwned { lifecycle, .. }) => lifecycle.has_owned_work(),
      Some(BackendEntry::FailedUnsettled { resources, .. }) => resources
        .lock()
        .map(|guard| {
          guard
            .as_ref()
            .is_some_and(StartupOwnedResources::has_owned_work)
        })
        .unwrap_or(true),
      Some(
        BackendEntry::Borrowed { .. } | BackendEntry::FailedSettled(_) | BackendEntry::Stopped,
      ) => false,
    }
  }

  /// Effective `ShutdownState` projection for `should_prevent_exit` (`F1`, `F3`):
  /// - `Running(backend)` => coordinator's live `ShutdownState`
  /// - `FailedCoordinatorOwned { lifecycle, .. }` => coordinator's live `ShutdownState`
  /// - `FailedUnsettled` => `None` (unsettled resources never authorize exit)
  /// - `Borrowed` / `Stopped` with committed exit => `Finished(action, Clean)`
  /// - `FailedSettled` with committed exit => `Finished(action, Recoverable)`
  ///   (`full_save_ok: None` because no owned backend/DB ever ran)
  /// - Otherwise => `None`
  pub(crate) fn effective_shutdown_state(&self) -> Option<ShutdownState> {
    match self.backend.try_get() {
      Some(BackendEntry::Running(backend)) => Some(backend.shutdown_state()),
      Some(BackendEntry::FailedCoordinatorOwned { lifecycle, .. }) => Some(lifecycle.state()),
      Some(BackendEntry::FailedUnsettled { .. }) | None => None,
      Some(
        entry @ (BackendEntry::Borrowed { .. }
        | BackendEntry::FailedSettled(_)
        | BackendEntry::Stopped),
      ) => {
        if self.shutdown_intent.is_exit_committed() {
          let snap = self.shutdown_intent.snapshot();
          let exit_class = match entry {
            BackendEntry::FailedSettled(_) => ShutdownExitClass::Recoverable,
            _ => ShutdownExitClass::Clean,
          };
          Some(ShutdownState::Finished(ShutdownOutcome {
            action: snap.action.unwrap_or(ShutdownAction::Quit),
            exit_class,
            handled_sequence: snap.sequence,
            exit_code: if snap.fatal { 1 } else { 0 },
            full_save_ok: None,
            detail: None,
          }))
        } else {
          None
        }
      }
    }
  }
}

pub(crate) fn shell_port(app: &AppHandle) -> u16 {
  app
    .try_state::<ShellState>()
    .map(|s| {
      *s.port
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
    })
    .unwrap_or(DEFAULT_PORT)
}

/// The published backend startup result, if it has finished.
pub(crate) fn backend_entry(app: &AppHandle) -> Option<BackendEntry> {
  app
    .try_state::<ShellState>()
    .and_then(|state| state.backend.try_get())
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::thread;

  #[test]
  fn ready_before_wait_returns_immediately() {
    let signal = ClosePromptSignal::new();
    signal.set_ready();
    let started = Instant::now();
    assert!(signal.wait_timeout(Duration::from_secs(5)));
    assert!(
      started.elapsed() < Duration::from_millis(500),
      "an already-ready signal must not wait"
    );
  }

  #[test]
  fn ready_during_wait_wakes_the_waiter() {
    let signal = Arc::new(ClosePromptSignal::new());
    let waiter = {
      let signal = Arc::clone(&signal);
      thread::spawn(move || signal.wait_timeout(Duration::from_secs(5)))
    };
    thread::sleep(Duration::from_millis(100));
    signal.set_ready();
    assert!(waiter.join().expect("waiter thread finishes"));
  }

  #[test]
  fn wait_is_bounded_by_the_timeout() {
    let signal = ClosePromptSignal::new();
    let started = Instant::now();
    assert!(!signal.wait_timeout(Duration::from_millis(150)));
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(150), "{elapsed:?}");
    assert!(
      elapsed < Duration::from_secs(5),
      "bounded, not a hang: {elapsed:?}"
    );
  }

  fn poison_slot(slot: &Arc<BackendSlot>) {
    let poisoner = Arc::clone(slot);
    let _ = thread::spawn(move || {
      let _guard = poisoner.entry.lock().expect("fresh lock");
      panic!("poison the backend slot");
    })
    .join();
    assert!(
      slot.entry.is_poisoned(),
      "the lock must actually be poisoned"
    );
  }

  #[test]
  fn a_poisoned_backend_slot_still_publishes_and_returns_its_entry() {
    let slot = Arc::new(BackendSlot::new());
    poison_slot(&slot);

    slot.publish(BackendEntry::Stopped);
    assert!(matches!(slot.try_get(), Some(BackendEntry::Stopped)));
    assert!(matches!(
      slot.wait(Duration::from_millis(50)),
      Some(BackendEntry::Stopped)
    ));
  }

  #[test]
  fn a_poisoned_backend_slot_wait_still_honours_the_timeout() {
    let slot = Arc::new(BackendSlot::new());
    poison_slot(&slot);

    let started = Instant::now();
    assert!(slot.wait(Duration::from_millis(150)).is_none());
    assert!(
      started.elapsed() >= Duration::from_millis(100),
      "a poisoned lock must still wait: {:?}",
      started.elapsed()
    );
  }

  #[test]
  fn startup_recovery_suspends_a_bounded_wait_until_it_settles() {
    let recovery = Arc::new(StartupRecoveryGate::new());
    assert!(!recovery.is_active());
    recovery.begin();
    assert!(recovery.is_active());

    let waiter = {
      let recovery = Arc::clone(&recovery);
      thread::spawn(move || recovery.wait_settled(Duration::from_secs(5)))
    };
    assert!(!recovery.wait_settled(Duration::from_millis(20)));
    recovery.end();
    assert!(
      waiter.join().expect("waiter thread finishes"),
      "the settle wakes the waiter"
    );
    assert!(!recovery.is_active());
  }
}
