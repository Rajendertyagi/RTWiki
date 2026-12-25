use super::super::startup::ExistingInstanceProbe;
use crate::core::db::DbWorker;
use crate::core::logging::SharedLogger;
use crate::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
use crate::documents::worker::ParserRetireResult;
use crate::features::backup::{BackupGate, BackupSchedule, RestoreGate};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{watch, Mutex as AsyncMutex, Notify};

/// Typed outcome of stopping/draining the HTTP listener (`GC-M1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenerStopResult {
  /// True when every owned serve task (`current` and `retiring`) has finished.
  pub settled: bool,
  /// First recorded serve error or task panic across this listener's lifetime
  /// (preserve-first; never cleared by a later clean stop).
  pub error: Option<String>,
}

impl ListenerStopResult {
  pub fn ok() -> Self {
    Self {
      settled: true,
      error: None,
    }
  }

  /// Compatibility alias used by lifecycle tests.
  pub fn clean() -> Self {
    Self::ok()
  }

  pub fn pending(error: Option<String>) -> Self {
    Self {
      settled: false,
      error,
    }
  }

  /// Compatibility alias used by lifecycle tests.
  pub fn still_draining() -> Self {
    Self::pending(None)
  }

  pub fn failed(error: impl Into<String>) -> Self {
    Self {
      settled: true,
      error: Some(error.into()),
    }
  }
}

/// Hook that stops the HTTP listener and drains in-flight connections (`GC-M1`).
pub type StopAccepting =
  Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ListenerStopResult> + Send>> + Send + Sync>;

/// The shell's final settings-write barrier (P1.3), awaited after restore
/// settlement and before `DbWorker::close()`.
pub type FlushShellSettings = Arc<
  dyn Fn() -> Pin<Box<dyn Future<Output = std::result::Result<(), String>> + Send>> + Send + Sync,
>;

/// Hook that retires the parser worker pool with a bounded timeout (`GC-H2`).
pub type RetireParserPool =
  Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ParserRetireResult> + Send>> + Send + Sync>;

/// Signal indicating whether the startup-recovery dialog is currently open.
/// While active, the persistent shutdown coordinator holds in
/// `Pending(StartupRecovery)` with **no deadline** and resumes automatically
/// when [`Self::end`] fires (`GC-C1`, §7.4). Supports both async
/// (`wait_ended`) and sync (`wait_settled`) waiters from one shared gate.
#[derive(Default)]
pub struct StartupRecoveryGate {
  active: Mutex<bool>,
  condvar: Condvar,
  changed: Notify,
}

impl StartupRecoveryGate {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn begin(&self) {
    let mut active = self
      .active
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    *active = true;
    self.changed.notify_waiters();
  }

  pub fn end(&self) {
    let mut active = self
      .active
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    *active = false;
    self.condvar.notify_all();
    self.changed.notify_waiters();
  }

  pub fn is_active(&self) -> bool {
    *self
      .active
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner())
  }

  /// Register-before-read async wait until startup recovery is no longer active.
  pub async fn wait_ended(&self) {
    loop {
      let notified = self.changed.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      if !self.is_active() {
        return;
      }
      notified.await;
    }
  }

  /// Bounded synchronous wait until recovery settles or `budget` expires.
  pub fn wait_settled(&self, budget: Duration) -> bool {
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
        .condvar
        .wait_timeout(active, deadline - now)
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .0;
    }
  }
}

/// Everything the headless lifecycle needs.
pub struct LifecycleOptions {
  pub data_dir: PathBuf,
  pub worker: Arc<DbWorker>,
  pub logger: SharedLogger,
  pub host: String,
  pub port: u16,
  pub schedule_check_interval: Option<Duration>,
  pub schedule_kickoff: Option<Duration>,
  pub stop_accepting: Option<StopAccepting>,
  /// Last shell settings write barrier, awaited before listener drain.
  pub flush_shell_settings: Option<FlushShellSettings>,
  /// Parser-pool retirement hook (`GC-H2`).
  pub retire_parser_pool: Option<RetireParserPool>,
  /// Parser-pool `in_flight` count watch for `Pending(ParserRetiring)` wakes.
  pub parser_in_flight_rx: Option<watch::Receiver<usize>>,
  /// Shared listener/rebind mutex created before coordinator start (`GC-H4`).
  pub restart_lock: Option<Arc<AsyncMutex<()>>>,
  /// Upgrade-only shutdown intent shared with `AppState` and `ShellState`.
  pub shutdown_intent: Option<Arc<ShutdownIntent>>,
  /// Optional startup-recovery gate for `Pending(StartupRecovery)` deferral.
  pub startup_recovery: Option<Arc<StartupRecoveryGate>>,
  /// A running-copy probe the caller already took; `None` probes inline.
  pub existing_instance_probe: Option<ExistingInstanceProbe>,
  /// The restore gate shutdown must respect. `None` uses the process-wide gate.
  pub restore_gate: Option<RestoreGate>,
  /// The backup gate shutdown must interrupt and wait on. `None` uses the
  /// process-wide gate.
  pub backup_gate: Option<BackupGate>,
}

impl LifecycleOptions {
  pub fn new(
    data_dir: PathBuf,
    worker: Arc<DbWorker>,
    logger: SharedLogger,
    host: impl Into<String>,
    port: u16,
  ) -> Self {
    Self {
      data_dir,
      worker,
      logger,
      host: host.into(),
      port,
      schedule_check_interval: None,
      schedule_kickoff: None,
      stop_accepting: None,
      flush_shell_settings: None,
      retire_parser_pool: None,
      parser_in_flight_rx: None,
      restart_lock: None,
      shutdown_intent: None,
      startup_recovery: None,
      existing_instance_probe: None,
      restore_gate: None,
      backup_gate: None,
    }
  }
}

/// What the startup maintenance did, for tests and the startup log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartupReport {
  pub previous_run_unclean: bool,
  pub partial_backups_removed: usize,
  pub operations_pruned: i64,
  pub revisions_pruned: i64,
  pub trashed_attachments_purged: usize,
  /// True when the recovery prune/purge step failed (reported, not fatal).
  pub recovery_failed: bool,
  pub attachments_reclaimed: usize,
  /// True when the reclaim step failed (reported, not fatal).
  pub reclaim_failed: bool,
  pub schedule_started: bool,
}

/// Result of [`Lifecycle::start`].
#[derive(Debug)]
pub enum StartupOutcome {
  /// Another RTWiki already answers `/health`; nothing was started.
  ExistingInstance { url: String },
  Started {
    lifecycle: Box<Lifecycle>,
    report: StartupReport,
  },
}

/// Why the persistent shutdown coordinator is still `Pending` (all 7 wait
/// states from plan Â§9.2 Group C).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingReason {
  StartupRecovery,
  StartupSettling,
  RestoreSettling,
  BackupDraining,
  DbWorkerDetached,
  ListenerDraining,
  ParserRetiring,
}

/// Durability classification of a finished shutdown (`NF9`, `R10-H4`, `GC-H5`,
/// `GC-M1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownExitClass {
  /// Final DB generation confirmed closed with clean checkpoint, no
  /// `NeedsRecovery` restore, no listener error/panic, and all tasks settled.
  Clean,
  /// All resources are settled, but the clean-exit marker was preserved
  /// because of a checkpoint warning/failure, `NeedsRecovery` restore, or
  /// listener error/panic.
  Recoverable,
}

/// Terminal outcome published by the persistent shutdown coordinator (`GC-H3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShutdownOutcome {
  pub action: ShutdownAction,
  pub exit_class: ShutdownExitClass,
  pub handled_sequence: u64,
  /// Whether the governing final database generation's checkpoint and close
  /// succeeded (`R10-H4`):
  /// - Normal shutdown: `close.closed && close.full_save.ok`.
  /// - Committed restore (`RestoreOutcome::Ok`): `close.closed && checkpoint_warning.is_none()`
  ///   (the restore maintenance connection's final checkpoint governs the
  ///   restored generation).
  /// - `NeedsRecovery`: `Some(false)`.
  /// - Abnormal coordinator exit: `None`.
  pub full_save_ok: Option<bool>,
  pub detail: Option<String>,
}

/// State published over the single `ShutdownState` watch channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShutdownState {
  Running,
  Pending(PendingReason),
  /// Non-terminal failure: the persistent coordinator task exited abnormally
  /// before proving all owned resources settled (`C-01`). Never authorizes
  /// process exit (`has_owned_work()` remains `true`).
  CoordinatorFailed {
    detail: String,
  },
  Finished(ShutdownOutcome),
}

/// Caller-side result of waiting for shutdown completion (`GC-H3`).
/// `TimedOut` bounds only the caller's wait; the persistent coordinator keeps
/// running until `Finished`. `CoordinatorFailed` reports an abnormal
/// coordinator exit without fabricating `Finished` (`C-01`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShutdownWait {
  Finished(ShutdownOutcome),
  TimedOut,
  CoordinatorFailed(String),
}

pub(super) struct LifecycleInner {
  pub(super) data_dir: PathBuf,
  pub(super) worker: Arc<DbWorker>,
  pub(super) logger: SharedLogger,
  pub(super) port: u16,
  pub(super) schedule: Mutex<Option<BackupSchedule>>,
  pub(super) stop_accepting: Option<StopAccepting>,
  pub(super) flush_shell_settings: Option<FlushShellSettings>,
  pub(super) retire_parser_pool: Option<RetireParserPool>,
  pub(super) parser_in_flight_rx: Option<watch::Receiver<usize>>,
  pub(super) restart_lock: Arc<AsyncMutex<()>>,
  pub(super) intent: Arc<ShutdownIntent>,
  pub(super) startup_recovery: Option<Arc<StartupRecoveryGate>>,
  pub(super) stopped: AtomicBool,
  /// Serializes clean-exit marker creation in `mark_listener_ready()` against
  /// shutdown marker ownership (`GC-H4`), eliminating any TOCTOU window where
  /// a late readiness call could recreate the marker after shutdown clears it.
  pub(super) marker_owned_by_shutdown: Mutex<bool>,
  /// False once the persistent coordinator task has exited (normally or via
  /// panic guard), preventing waiters from looping forever on an exited task.
  pub(super) coordinator_alive: AtomicBool,
  pub(super) restore_gate: RestoreGate,
  pub(super) backup_gate: BackupGate,
  pub(super) state_tx: watch::Sender<ShutdownState>,
}

/// Cheap handle to the started backend lifecycle and its persistent shutdown
/// coordinator (`GC-C1`, `GC-H3`).
#[derive(Clone)]
pub struct Lifecycle {
  pub(super) inner: Arc<LifecycleInner>,
}

impl std::fmt::Debug for Lifecycle {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Lifecycle")
      .field("data_dir", &self.inner.data_dir)
      .field("schedule_running", &self.schedule_is_running())
      .field("state", &self.state())
      .finish_non_exhaustive()
  }
}
