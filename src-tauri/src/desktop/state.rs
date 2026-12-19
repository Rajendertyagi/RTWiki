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
  /// The startup finished while the shell was quitting and its backend was
  /// shut down by the startup thread. Published so the quit path returns
  /// instead of waiting out the startup grace.
  Stopped,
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
    // A panic elsewhere must not silence the startup result: recover the
    // poisoned lock (the same pattern as `stop()` and the close prompt).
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
}

/// One-shot readiness handshake between the in-app close dialog and the
/// shell's close handler.
///
/// Readiness is a latch (set once, never cleared) guarded by a mutex, and a
/// condvar wakes the handler's retry thread. The mutex is what makes the
/// waiter's check-then-wait atomic: a notification sent between the two
/// would otherwise be lost and the waiter would sit out its whole timeout.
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
  pub(crate) close_prompt_signal: ClosePromptSignal,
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
    .map(|s| {
      *s.port
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
    })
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

  /// Poisons `slot`'s entry lock by panicking while holding it.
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

  /// Recovery, not early return: without it `wait` would give up the moment
  /// the lock is poisoned instead of waiting out its timeout.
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
}
