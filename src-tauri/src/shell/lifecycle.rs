//! Headless backend lifecycle (Phase 8 Round B) — the port of
//! `src/server/bootstrap.ts`'s startup order and
//! `src/server/shutdown-coordinator.ts`'s shutdown sequence, without Tauri.
//!
//! This module is the tested service; the Tauri wiring (listener bind,
//! window, tray, sidecar supervision) stays Phase 9. It deliberately has no
//! dependency on `tauri`, so `tests/lifecycle.rs` drives it directly.
//!
//! # Startup order
//!
//! Mirrors `bootstrap.ts` after the database is open:
//!
//! 1. Running-copy probe (`bootstrap.ts:287-345`): if another RTWiki answers
//!    `/health`, start nothing and return its URL; if another application
//!    holds the port, warn and continue.
//! 2. Runtime directories: `data/`, `data/attachments/`, `data/backups/`
//!    (`bootstrap.ts:352-356`; the DB worker already created `data/`).
//! 3. A leftover `clean-exit` marker means the previous run crashed:
//!    report it once, then clear it (`bootstrap.ts:364-373`). Checked only
//!    after the running-copy probe.
//! 4. Sweep leftover backup `.partial` files
//!    ([`sweep_partial_backups`], `bootstrap.ts:470-475`).
//! 5. Recovery prune then trashed-attachment purge, in one guarded step,
//!    prune first so the purge's condition (c) sees only retained revisions
//!    (`bootstrap.ts:477-504`).
//! 6. Unreferenced-attachment reclaim (`bootstrap.ts:506-540`). Steps 5 and 6
//!    report rather than abort startup.
//! 7. Start the backup schedule (`bootstrap.ts:545-554`).
//!
//! The clean-exit marker is **not** created by [`Lifecycle::start`]: Bun
//! creates it only after the HTTP server is healthy
//! (`bootstrap.ts:635-639`). In this headless backend there is no listener
//! yet, so the caller invokes [`Lifecycle::mark_listener_ready`] once one is
//! bound (Phase 9). That is the only marker-creation path, which is what
//! makes "created only after the checks pass" structural.
//!
//! # Shutdown order
//!
//! Strict, from `shutdown-coordinator.ts:30-37, 89-158`:
//!
//! 1. stop the backup schedule, then stop accepting HTTP work and drain
//!    (the listener drain is the injected `stop_accepting` closure;
//!    `bootstrap.ts:556-572`);
//! 2. full save into the main file (`wal_checkpoint(TRUNCATE)`), busy
//!    reported as failure but close still proceeds;
//! 3. close SQLite;
//! 4. remove the clean-exit marker;
//! 5. log completion;
//! 6. close the logger.
//!
//! The whole sequence is bounded by the caller's deadline and idempotent:
//! repeated requests return the same outcome and log once.

use super::markers;
use super::startup::{self, ExistingInstanceProbe, StartupDecision};
use crate::core::config::{
  APP_VERSION, ATTACHMENTS_DIR, BACKUPS_DIR, SHUTDOWN_DRAIN_TIMEOUT_MS,
  SHUTDOWN_FULL_SAVE_TIMEOUT_MS,
};
use crate::core::db::DbWorker;
use crate::core::error::{CoreError, Result as CoreResult};
use crate::core::logging::SharedLogger;
use crate::features::attachments::models::{
  DEFAULT_UNREFERENCED_MIN_AGE_MS, TRASHED_ATTACHMENT_RETENTION_DAYS,
};
use crate::features::attachments::service as attachments_service;
use crate::features::backup::{
  start_backup_schedule, sweep_partial_backups, BackupSchedule, BackupScheduleOptions,
};
use crate::features::pages::service as pages_service;
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;

/// The Phase 9 hook that stops the Axum listener and performs the bounded
/// drain (`stopGracefully`, `shutdown-coordinator.ts:10-11`). It reports a
/// failure the coordinator maps to the server stage; in headless tests it
/// is a recorder or `None`.
pub type StopAccepting = Arc<dyn Fn() -> std::result::Result<(), String> + Send + Sync>;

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
  /// A running-copy probe the caller already took (the shell probes before
  /// opening the database); `None` makes [`Lifecycle::start`] probe itself.
  pub existing_instance_probe: Option<ExistingInstanceProbe>,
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
      existing_instance_probe: None,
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
    lifecycle: Lifecycle,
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
}

/// A started backend lifecycle: the backup schedule and the one shutdown
/// operation.
pub struct Lifecycle {
  data_dir: PathBuf,
  worker: Arc<DbWorker>,
  logger: SharedLogger,
  port: u16,
  schedule: Mutex<Option<BackupSchedule>>,
  stop_accepting: Option<StopAccepting>,
  stopped: AtomicBool,
  /// `None` until shutdown runs; the settled outcome afterwards. Held across
  /// the sequence so a second caller waits for the same result.
  shutdown: AsyncMutex<Option<ShutdownOutcome>>,
}

impl Lifecycle {
  /// Runs the startup maintenance sequence and starts the backup schedule
  /// (see the module docs for the order).
  pub async fn start(options: LifecycleOptions) -> CoreResult<StartupOutcome> {
    let LifecycleOptions {
      data_dir,
      worker,
      logger,
      host,
      port,
      schedule_check_interval,
      schedule_kickoff,
      stop_accepting,
      existing_instance_probe,
    } = options;

    // 1. Running-copy probe before touching anything. The caller may have
    // probed already (the shell does, before opening the database), so reuse
    // that result instead of paying for a second 2 s-bounded probe.
    let probe = existing_instance_probe
      .unwrap_or_else(|| startup::probe_existing_instance(&host, port));
    match startup::decide_startup(&probe) {
      StartupDecision::ExitExistingInstance { url } => {
        logger.info(
          "Existing RTWiki instance detected",
          &[
            ("event", json!("single_instance")),
            ("port", json!(port)),
            ("detected", json!(true)),
          ],
        );
        logger.info(
          "Exiting: existing RTWiki instance already running",
          &[("event", json!("single_instance"))],
        );
        return Ok(StartupOutcome::ExistingInstance { url });
      }
      StartupDecision::WarnPortOccupied { status } => {
        logger.warn(
          "Port occupied by a different application",
          &[
            ("event", json!("single_instance")),
            ("port", json!(port)),
            ("detected", json!(false)),
            ("status", json!(status)),
          ],
        );
      }
      StartupDecision::Continue => {}
    }

    // 2. Runtime directories (never for the empty test instance).
    if !data_dir.as_os_str().is_empty() {
      for dir in [
        data_dir.clone(),
        data_dir.join(ATTACHMENTS_DIR),
        data_dir.join(BACKUPS_DIR),
      ] {
        std::fs::create_dir_all(&dir).map_err(CoreError::Io)?;
      }
    }
    // Bun logs the data directory redacted; the redaction context (exe dir)
    // is only available to Phase 9's shell wiring, so no path is logged here.
    logger.info(
      "RTWiki starting",
      &[
        ("event", json!("startup")),
        ("version", json!(APP_VERSION)),
      ],
    );
    step(
      &logger,
      "single_instance_check",
      &[("detected", json!(false)), ("port", json!(port))],
    );

    let mut report = StartupReport::default();

    // 3. Crash marker: only after the running-copy check.
    report.previous_run_unclean = markers::previous_run_was_unclean(&data_dir);
    if report.previous_run_unclean {
      logger.warn(
        "Previous run did not close cleanly",
        &[("event", json!("startup_unclean_previous_run"))],
      );
      // Report once, then clear so later clean starts do not repeat it.
      markers::clear_clean_exit_marker(&data_dir);
    }

    // 4. Leftover backup `.partial` files.
    step(&logger, "sweep_partial_backups", &[]);
    if !data_dir.as_os_str().is_empty() {
      report.partial_backups_removed = sweep_partial_backups(&data_dir, logger.as_ref())
        .map_err(CoreError::Io)?;
    }

    // 5. Recovery prune then trashed purge, one guarded step.
    step(&logger, "recovery_prune", &[]);
    let now_ms = chrono::Utc::now().timestamp_millis();
    let recovery: std::result::Result<_, String> = async {
      let pruned = pages_service::prune_recovery_data(&worker)
        .await
        .map_err(|err| err.to_string())?;
      let purged = attachments_service::purge_expired_trashed_attachments(
        &worker,
        now_ms,
        TRASHED_ATTACHMENT_RETENTION_DAYS,
      )
      .await
      .map_err(|err| err.to_string())?;
      Ok((pruned, purged))
    }
    .await;
    match recovery {
      Ok((pruned, purged)) => {
        report.operations_pruned = pruned.operations_deleted;
        report.revisions_pruned = pruned.revisions_deleted;
        report.trashed_attachments_purged = purged.purged.len();
        if report.operations_pruned > 0
          || report.revisions_pruned > 0
          || report.trashed_attachments_purged > 0
        {
          logger.info(
            "Recovery prune completed",
            &[
              ("event", json!("startup")),
              ("action", json!("recovery_prune")),
              ("operationsDeleted", json!(pruned.operations_deleted)),
              ("revisionsDeleted", json!(pruned.revisions_deleted)),
              ("attachmentsPurged", json!(purged.purged.len())),
              ("bytesReclaimed", json!(purged.bytes)),
            ],
          );
        }
      }
      Err(detail) => {
        // A failed pass rolls its own transaction back; stale recovery data
        // is not a reason to refuse to start.
        report.recovery_failed = true;
        logger.warn(
          "Recovery prune failed",
          &[
            ("event", json!("startup")),
            ("action", json!("recovery_prune")),
            ("detail", json!(detail)),
          ],
        );
      }
    }

    // 6. Unreferenced-attachment reclaim.
    step(&logger, "reclaim_attachments", &[]);
    match attachments_service::reclaim_unreferenced_attachments(
      &worker,
      DEFAULT_UNREFERENCED_MIN_AGE_MS,
      now_ms,
    )
    .await
    {
      Ok(reclaimed) => {
        report.attachments_reclaimed = reclaimed.reclaimed.len();
        if !reclaimed.reclaimed.is_empty() || !reclaimed.failed.is_empty() {
          logger.info(
            "Reclaimed unreferenced attachments",
            &[
              ("event", json!("startup")),
              ("action", json!("reclaim_attachments")),
              ("reclaimed", json!(reclaimed.reclaimed.len())),
              ("bytes", json!(reclaimed.bytes)),
              ("failed", json!(reclaimed.failed.len())),
              ("tooYoung", json!(reclaimed.too_young.len())),
            ],
          );
        }
        for failure in &reclaimed.failed {
          logger.warn(
            "Could not reclaim an unreferenced attachment",
            &[
              ("event", json!("startup")),
              ("action", json!("reclaim_attachments")),
              ("detail", json!(failure.reason)),
            ],
          );
        }
      }
      Err(err) => {
        report.reclaim_failed = true;
        logger.warn(
          "Attachment reclaim pass failed",
          &[
            ("event", json!("startup")),
            ("action", json!("reclaim_attachments")),
            ("detail", json!(err.to_string())),
          ],
        );
      }
    }

    // 7. Backup schedule (stopped first thing at shutdown).
    step(&logger, "backup_schedule", &[]);
    let mut schedule_options =
      BackupScheduleOptions::new(data_dir.clone(), worker.clone(), logger.clone());
    schedule_options.check_interval = schedule_check_interval;
    schedule_options.kickoff = schedule_kickoff;
    let schedule = start_backup_schedule(schedule_options);
    report.schedule_started = schedule.is_some();

    Ok(StartupOutcome::Started {
      lifecycle: Self {
        data_dir,
        worker,
        logger,
        port,
        schedule: Mutex::new(schedule),
        stop_accepting,
        stopped: AtomicBool::new(false),
        shutdown: AsyncMutex::new(None),
      },
      report,
    })
  }

  /// Creates the clean-exit marker after the HTTP listener is bound and
  /// healthy (`bootstrap.ts:635-639`). This is the only creation path; a
  /// no-op once shutdown has begun. Returns whether the marker was written
  /// (best effort -- a marker failure never fails startup).
  pub fn mark_listener_ready(&self) -> bool {
    if self.stopped.load(Ordering::SeqCst) {
      return false;
    }
    let created = markers::create_clean_exit_marker(&self.data_dir);
    step(&self.logger, "server_healthy", &[("port", json!(self.port))]);
    created
  }

  /// Whether the backup schedule is still held (stopped at shutdown).
  pub fn schedule_is_running(&self) -> bool {
    self
      .schedule
      .lock()
      .map(|guard| guard.is_some())
      .unwrap_or(false)
  }

  /// The deadline a caller should pass to [`Lifecycle::request_shutdown`]
  /// by default: Bun's drain bound plus its full-save bound.
  pub fn default_shutdown_deadline() -> Duration {
    Duration::from_millis(SHUTDOWN_DRAIN_TIMEOUT_MS + SHUTDOWN_FULL_SAVE_TIMEOUT_MS)
  }

  /// Requests shutdown and resolves with the final outcome. Idempotent:
  /// repeated calls return the same outcome and do no work again
  /// (`ShutdownCoordinator.requestShutdown`, `shutdown-coordinator.ts:66-76`).
  pub async fn request_shutdown(&self, deadline: Duration) -> ShutdownOutcome {
    let mut settled = self.shutdown.lock().await;
    if let Some(outcome) = settled.as_ref() {
      return outcome.clone();
    }
    self.stopped.store(true, Ordering::SeqCst);
    self
      .logger
      .info("Shutdown requested", &[("event", json!("shutdown_requested"))]);
    self
      .logger
      .info("Shutting down", &[("event", json!("shutdown"))]);

    // Phase 1: stop the backup timers, then stop accepting work and drain.
    if let Some(schedule) = self.schedule.lock().ok().and_then(|mut guard| guard.take()) {
      schedule.stop();
    }
    if let Some(stop_accepting) = &self.stop_accepting {
      if let Err(error) = stop_accepting() {
        // Bun's runSafely maps an unexpected stopGracefully throw to the
        // server stage and skips the full save.
        self.logger.error(
          "HTTP server could not be stopped",
          &[
            ("event", json!("shutdown_server_stop_failed")),
            ("error", json!(error)),
          ],
        );
        let outcome = ShutdownOutcome::Failed {
          stage: ShutdownStage::Server,
          error,
          full_save_ok: None,
        };
        *settled = Some(outcome.clone());
        return outcome;
      }
    }
    self.logger.info(
      "HTTP server stopped",
      &[("event", json!("shutdown_server_stopped"))],
    );

    // Phases 2+3: drain the DB queue, full save, close -- busy is reported
    // and the close still proceeds.
    let close = self.worker.close(deadline).await;
    let full_save_ok = Some(close.full_save.ok);
    if close.full_save.ok {
      self.logger.info(
        "Pending database changes saved to the main file",
        &[("event", json!("shutdown_full_save_ok"))],
      );
    } else {
      self.logger.warn(
        "Could not fully save pending database changes",
        &[
          ("event", json!("shutdown_full_save_failed")),
          (
            "detail",
            json!(close
              .full_save
              .detail
              .clone()
              .unwrap_or_else(|| "unknown error".to_string())),
          ),
        ],
      );
    }
    if !close.closed {
      // The worker is still draining; the marker must stay so the next run
      // still knows this one did not close cleanly.
      let outcome = ShutdownOutcome::Failed {
        stage: ShutdownStage::Database,
        error: "database worker did not close within the deadline".to_string(),
        full_save_ok,
      };
      *settled = Some(outcome.clone());
      return outcome;
    }
    self
      .logger
      .info("Database closed", &[("event", json!("shutdown_database_closed"))]);

    // Phase 4: clean exit, so the marker can go.
    markers::clear_clean_exit_marker(&self.data_dir);

    // Phase 5: completion is logged while the logger is still open.
    self
      .logger
      .info("Shutdown complete", &[("event", json!("shutdown_complete"))]);

    // Phase 6: flush and close the logger. Writes are synchronous, so this
    // cannot fail -- `ShutdownStage::Logger` exists for parity but is
    // unreachable.
    self.logger.flush();
    self.logger.close();

    let outcome = ShutdownOutcome::Ok { full_save_ok };
    *settled = Some(outcome.clone());
    outcome
  }
}

impl std::fmt::Debug for Lifecycle {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Lifecycle")
      .field("data_dir", &self.data_dir)
      .field("schedule_running", &self.schedule_is_running())
      .field("stopped", &self.stopped.load(Ordering::SeqCst))
      .finish_non_exhaustive()
  }
}

/// Bun's `step(name, detail)` helper (`bootstrap.ts:360-362`).
fn step(logger: &SharedLogger, name: &str, detail: &[(&str, serde_json::Value)]) {
  let mut context: Vec<(&str, serde_json::Value)> = vec![
    ("event", json!("bootstrap_step")),
    ("step", json!(name)),
  ];
  context.extend(detail.iter().cloned());
  logger.info(&format!("Bootstrap step: {name}"), &context);
}
