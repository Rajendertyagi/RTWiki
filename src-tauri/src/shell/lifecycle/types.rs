use super::super::startup::ExistingInstanceProbe;
use crate::core::db::DbWorker;
use crate::core::logging::SharedLogger;
use crate::features::backup::{BackupGate, BackupSchedule, RestoreGate};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;

/// The Phase 9 hook that stops the Axum listener and performs the bounded
/// drain (`stopGracefully`, `shutdown-coordinator.ts:10-11`). It reports a
/// failure the coordinator maps to the server stage; in headless tests it
/// is a recorder or `None`. The future is boxed so the drain can await on the
/// caller's runtime instead of blocking a thread.
pub type StopAccepting = Arc<
  dyn Fn() -> std::pin::Pin<
      Box<dyn std::future::Future<Output = std::result::Result<(), String>> + Send>,
    > + Send
    + Sync,
>;

/// The shell's final settings-write barrier (P1.3): awaited right after the
/// restore admission barrier commits and before the listener drain, so the
/// last queued shell settings revision (window geometry) is submitted to the
/// DB worker before it closes. Bounded by the caller's remaining pre-close
/// budget; a failure or timeout is logged and shutdown continues. Same boxed
/// future shape as [`StopAccepting`].
pub type FlushShellSettings = Arc<
  dyn Fn() -> std::pin::Pin<
      Box<dyn std::future::Future<Output = std::result::Result<(), String>> + Send>,
    > + Send
    + Sync,
>;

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
  /// Last shell settings write barrier, awaited before the listener drain.
  pub flush_shell_settings: Option<FlushShellSettings>,
  /// A running-copy probe the caller already took (the shell probes before
  /// opening the database); `None` makes [`Lifecycle::start`] probe itself.
  pub existing_instance_probe: Option<ExistingInstanceProbe>,
  /// The restore gate shutdown must respect. `None` uses the process-wide
  /// gate; tests pass an isolated one.
  pub restore_gate: Option<RestoreGate>,
  /// The backup gate shutdown must interrupt and wait on. `None` uses the
  /// process-wide gate; tests pass an isolated one.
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
      existing_instance_probe: None,
      restore_gate: None,
      backup_gate: None,
    }
  }
}

/// What the startup maintenance did, for tests and the Phase 9 startup log.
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

/// The stage a failed shutdown reached (`ShutdownResult`'s `stage`,
/// `shutdown-coordinator.ts:5-7`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownStage {
  Server,
  Database,
  Logger,
}

/// Final shutdown outcome (`ShutdownResult`,
/// `shutdown-coordinator.ts:5-7`). `full_save_ok` is `Some(false)` when the
/// checkpoint was busy or failed -- reported, not fatal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShutdownOutcome {
  Ok {
    full_save_ok: Option<bool>,
  },
  Failed {
    stage: ShutdownStage,
    error: String,
    full_save_ok: Option<bool>,
  },
  /// A restore still held the database swap past the deadline. Nothing was
  /// stopped or closed, the clean-exit marker was kept, and a later call may
  /// retry once the restore has finished.
  Deferred {
    restore_in_progress: bool,
  },
}

/// A started backend lifecycle: the backup schedule and the one shutdown
/// operation.
pub struct Lifecycle {
  pub(super) data_dir: PathBuf,
  pub(super) worker: Arc<DbWorker>,
  pub(super) logger: SharedLogger,
  pub(super) port: u16,
  pub(super) schedule: Mutex<Option<BackupSchedule>>,
  pub(super) stop_accepting: Option<StopAccepting>,
  /// Last shell settings write barrier, run before the listener drain.
  pub(super) flush_shell_settings: Option<FlushShellSettings>,
  pub(super) stopped: AtomicBool,
  /// The gate a restore holds while it swaps the database.
  pub(super) restore_gate: RestoreGate,
  /// The gate a backup holds while it vacuums the database.
  pub(super) backup_gate: BackupGate,
  /// `None` until shutdown runs; the settled outcome afterwards. Held across
  /// the sequence so a second caller waits for the same result.
  pub(super) shutdown: AsyncMutex<Option<ShutdownOutcome>>,
}
