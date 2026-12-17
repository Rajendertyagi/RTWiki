use crate::core::config::RuntimePaths;
use crate::job;
use crate::shell::backend::{BackendMode, EmbeddedBackend};
use crate::sidecar::{self, CloseBehavior};
use std::process::Child;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tauri::AppHandle;
use tauri::Manager;

/// Outcome of trying to claim the single outstanding close prompt.
pub(crate) enum ClosePromptClaim {
  Granted,
  /// A dialog is already up; this press is a duplicate.
  Duplicate,
  /// No state or a poisoned lock; fall back to the safe default.
  Unavailable,
}
/// What the backend startup thread published for the rest of the shell.
#[derive(Clone)]
pub(crate) enum BackendEntry {
  /// The in-process Rust backend owns the listener.
  Running(Arc<EmbeddedBackend>),
  /// Another RTWiki already answers; this shell shows it but never owns,
  /// stops or restarts it.
  Borrowed { url: String },
  /// Startup failed; the message is already user-facing.
  Failed(String),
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
    if let Ok(mut guard) = self.entry.lock() {
      *guard = Some(value);
      self.ready.notify_all();
    }
  }

  pub(crate) fn try_get(&self) -> Option<BackendEntry> {
    self
      .entry
      .lock()
      .ok()
      .and_then(|guard| guard.clone())
  }

  /// Waits up to `timeout` for the startup thread to publish. `None` means it
  /// was still starting (or the lock was poisoned).
  pub(crate) fn wait(&self, timeout: Duration) -> Option<BackendEntry> {
    let deadline = Instant::now() + timeout;
    let mut guard = self.entry.lock().ok()?;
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
}

/// Shared shell state stored in Tauri's managed state.
pub(crate) struct ShellState {
  /// Executable-relative portable paths (same source the backend uses).
  pub(crate) paths: RuntimePaths,
  /// Which process model hosts the HTTP backend.
  pub(crate) backend_mode: BackendMode,
  /// Startup result, filled by the backend thread.
  pub(crate) backend: Arc<BackendSlot>,
  pub(crate) port: Mutex<u16>,
  /// True only when this shell spawned the current server. A borrowed server
  /// (one already answering at startup, e.g. from browser mode) is never owned,
  /// never stopped, and never restarted by this shell.
  pub(crate) owns_server: Mutex<bool>,
  /// The Job Object that ties an owned sidecar to this shell. Held for the
  /// process lifetime; dropping it at exit is what kills the server.
  pub(crate) job: Mutex<Option<job::SidecarJob>>,
  pub(crate) child: Mutex<Option<Child>>,
  pub(crate) quitting: Mutex<bool>,
  pub(crate) last_geometry_save: Mutex<Instant>,
  /// Set by the in-app close dialog on mount; without a listener, emitting a
  /// close request would show nothing and leave the press unanswered.
  pub(crate) close_prompt_ready: AtomicBool,
  /// Timestamp of an outstanding close prompt, used to ignore duplicate presses
  /// and to expire a prompt that never reached a listener.
  pub(crate) close_prompt_open: Mutex<Option<Instant>>,
  /// Guards the one-time reveal of the main window after the app page loads.
  pub(crate) window_revealed: AtomicBool,
  /// Last-known close behavior, used as fallback when the DB read fails.
  pub(crate) close_behavior: Mutex<CloseBehavior>,
  /// Makes graceful shutdown idempotent across window close, menu quit, restart
  /// and system shutdown (ExitRequested).
  pub(crate) shutdown_done: AtomicBool,
}
pub(crate) fn shell_port(app: &AppHandle) -> u16 {
  app
    .try_state::<ShellState>()
    .and_then(|s| s.port.lock().ok().map(|guard| *guard))
    .unwrap_or(sidecar::DEFAULT_PORT)
}
/// Safely take the child process out of state (if any) and return it.
/// This recovers from poisoned locks idiomatically.
pub(crate) fn take_child_from_state(state: &ShellState) -> Option<Child> {
  state.child.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Safely set the quitting flag to true.
pub(crate) fn set_quitting(state: &ShellState) {
  *state.quitting.lock().unwrap_or_else(|e| e.into_inner()) = true;
}
/// Reads the selected process model from shell state (embedded when absent).
pub(crate) fn shell_backend_mode(app: &AppHandle) -> BackendMode {
  app
    .try_state::<ShellState>()
    .map(|state| state.backend_mode)
    .unwrap_or(BackendMode::Embedded)
}

/// The published backend startup result, if it has finished.
pub(crate) fn backend_entry(app: &AppHandle) -> Option<BackendEntry> {
  app
    .try_state::<ShellState>()
    .and_then(|state| state.backend.try_get())
}
