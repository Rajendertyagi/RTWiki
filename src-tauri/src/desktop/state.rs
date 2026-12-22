use super::settings::CloseBehavior;
use crate::core::config::{RuntimePaths, DEFAULT_PORT};
use crate::geom::GeometrySaver;
use crate::shell::backend::EmbeddedBackend;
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

/// Explicit startup state for restore recovery (H2). While the shell asks the
/// user how to recover an interrupted restore, the ordinary backend readiness
/// timeout is suspended: recovery is bounded by its own dialog timeout, and
/// the navigate/reveal thread must not declare the backend dead after ten
/// seconds of a question the user is still answering.
pub(crate) struct StartupRecovery {
  active: Mutex<bool>,
  changed: Condvar,
}

impl StartupRecovery {
  pub(crate) fn new() -> Self {
    Self {
      active: Mutex::new(false),
      changed: Condvar::new(),
    }
  }

  /// Enters the recovery state; the caller must pair it with [`end`](Self::end)
  /// on every path (a guard would be nicer, but the dialog loop returns
  /// through several branches).
  pub(crate) fn begin(&self) {
    let mut active = self
      .active
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    *active = true;
  }

  pub(crate) fn end(&self) {
    let mut active = self
      .active
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    *active = false;
    self.changed.notify_all();
  }

  pub(crate) fn is_active(&self) -> bool {
    *self
      .active
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner())
  }

  /// Waits until recovery settles or `budget` expires; returns whether it is
  /// settled. Used where a thread must not proceed mid-recovery but must stay
  /// bounded if the state is ever left set by a bug.
  pub(crate) fn wait_settled(&self, budget: Duration) -> bool {
    let deadline = Instant::now() + budget;
    let mut active = self
      .active
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    loop {
      if !*active {
        return true;
      }
      let now = Instant::now();
      if now >= deadline {
        return false;
      }
      active = self
        .changed
        .wait_timeout(active, deadline - now)
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .0;
    }
  }
}

/// Shared shell state stored in Tauri's managed state.
pub(crate) struct ShellState {
  /// Executable-relative portable paths (same source the backend uses).
  pub(crate) paths: RuntimePaths,
  /// Startup result, filled by the backend thread.
  pub(crate) backend: Arc<BackendSlot>,
  pub(crate) port: Mutex<u16>,
  pub(crate) quitting: Mutex<bool>,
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
  /// Last-known close behavior, read synchronously by the close handler. The
  /// backend owns the stored value; this cache is refreshed after startup,
  /// on `get_close_behavior`, and by the backend's observer after a
  /// successful settings write - never from a direct database connection.
  pub(crate) close_behavior: Arc<Mutex<CloseBehavior>>,
  /// Makes graceful shutdown idempotent across window close, menu quit, restart
  /// and system shutdown (ExitRequested).
  pub(crate) shutdown_done: AtomicBool,
  /// The explicit startup recovery state (H2): readiness waits are suspended
  /// while a restore-recovery question is open.
  pub(crate) startup_recovery: Arc<StartupRecovery>,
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

/// Safely set the quitting flag to true.
pub(crate) fn set_quitting(state: &ShellState) {
  *state.quitting.lock().unwrap_or_else(|e| e.into_inner()) = true;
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

  /// H2: the recovery state is explicit - a bounded wait does not settle while
  /// it is active, and ending it wakes the waiter immediately.
  #[test]
  fn startup_recovery_suspends_a_bounded_wait_until_it_settles() {
    let recovery = Arc::new(StartupRecovery::new());
    assert!(!recovery.is_active());
    recovery.begin();
    assert!(recovery.is_active());

    let waiter = {
      let recovery = Arc::clone(&recovery);
      thread::spawn(move || recovery.wait_settled(Duration::from_secs(5)))
    };
    // A bounded wait cannot settle while recovery is open: this is the
    // ordinary readiness timeout being suspended.
    assert!(!recovery.wait_settled(Duration::from_millis(20)));
    recovery.end();
    assert!(
      waiter.join().expect("waiter thread finishes"),
      "the settle wakes the waiter"
    );
    assert!(!recovery.is_active());
  }
}
