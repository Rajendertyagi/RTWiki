use super::super::markers;
use super::super::startup::{self, StartupDecision};
use super::coordinator::spawn_coordinator;
use super::types::{
  Lifecycle, LifecycleInner, LifecycleOptions, ShutdownState, StartupOutcome, StartupReport,
};
use crate::core::config::{APP_VERSION, ATTACHMENTS_DIR, BACKUPS_DIR};
use crate::core::error::{CoreError, Result as CoreResult};
use crate::core::logging::SharedLogger;
use crate::core::shutdown_intent::ShutdownIntent;
use crate::features::attachments::models::{
  DEFAULT_UNREFERENCED_MIN_AGE_MS, TRASHED_ATTACHMENT_RETENTION_DAYS,
};
use crate::features::attachments::service as attachments_service;
use crate::features::backup::{
  start_backup_schedule, sweep_partial_backups, BackupScheduleOptions,
};
use crate::features::pages::service as pages_service;
use serde_json::json;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tokio::sync::{watch, Mutex as AsyncMutex};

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
      flush_shell_settings,
      retire_parser_pool,
      parser_in_flight_rx,
      restart_lock,
      shutdown_intent,
      startup_recovery,
      existing_instance_probe,
      restore_gate,
      backup_gate,
    } = options;

    // 1. Running-copy probe before touching anything. The caller may have
    // probed already (the shell does, before opening the database), so reuse
    // that result instead of paying for a second 2 s-bounded probe.
    let probe =
      existing_instance_probe.unwrap_or_else(|| startup::probe_existing_instance(&host, port));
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
      &[("event", json!("startup")), ("version", json!(APP_VERSION))],
    );
    step(
      &logger,
      "single_instance_check",
      &[("detected", json!(false)), ("port", json!(port))],
    );

    // 3. Crash marker: only after the running-copy check.
    let mut report = StartupReport {
      previous_run_unclean: markers::previous_run_was_unclean(&data_dir),
      ..Default::default()
    };
    if report.previous_run_unclean {
      logger.warn(
        "Previous run did not close cleanly",
        &[("event", json!("startup_unclean_previous_run"))],
      );
      // Report once, then clear so later clean starts do not repeat it.
      if let markers::ClearMarkerResult::Failed(err) = markers::clear_clean_exit_marker(&data_dir) {
        logger.warn(
          "Failed to clear previous clean-exit marker during startup",
          &[
            ("event", json!("startup_marker_delete_failed")),
            ("error", json!(err)),
          ],
        );
      }
    }

    // 4. Leftover backup `.partial` files.
    step(&logger, "sweep_partial_backups", &[]);
    if !data_dir.as_os_str().is_empty() {
      report.partial_backups_removed =
        sweep_partial_backups(&data_dir, logger.as_ref()).map_err(CoreError::Io)?;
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
    let (restore_gate, backup_gate) = match (restore_gate, backup_gate) {
      (Some(rg), Some(bg)) => {
        debug_assert!(
          bg.restore_gate().is_same_gate(&rg),
          "LifecycleOptions::restore_gate and backup_gate must share the same RestoreGate"
        );
        // The backup gate's associated restore gate is authoritative so
        // shutdown and backup admission can never observe different gates.
        (bg.restore_gate(), bg)
      }
      (Some(rg), None) => {
        let bg = crate::features::backup::BackupGate::with_restore_gate(rg.clone());
        (rg, bg)
      }
      (None, Some(bg)) => (bg.restore_gate(), bg),
      (None, None) => (
        crate::features::backup::restore_gate().clone(),
        crate::features::backup::backup_gate().clone(),
      ),
    };
    // `GC-H4`: install ShutdownIntent's AdmissionCloser and consume any prior
    // intent BEFORE starting the backup schedule so no scheduled backup can
    // slip in after a startup-time quit/shutdown request.
    let intent = shutdown_intent.unwrap_or_else(|| Arc::new(ShutdownIntent::new()));
    let prior_intent = {
      let rg = restore_gate.clone();
      let bg = backup_gate.clone();
      intent.install_admission_closer(Arc::new(move || {
        // Lock order: `intent -> GateState -> BackupGate` (never `handle_slot`).
        rg.close_admission();
        bg.close_admission();
      }))
    };

    let schedule = if prior_intent.action.is_some() {
      None
    } else {
      let mut schedule_options =
        BackupScheduleOptions::new(data_dir.clone(), worker.clone(), logger.clone());
      schedule_options.backup_gate = backup_gate.clone();
      schedule_options.check_interval = schedule_check_interval;
      schedule_options.kickoff = schedule_kickoff;
      start_backup_schedule(schedule_options)
    };
    report.schedule_started = schedule.is_some();

    let restart_lock = restart_lock.unwrap_or_else(|| Arc::new(AsyncMutex::new(())));
    let (state_tx, _) = watch::channel(ShutdownState::Running);
    let inner = Arc::new(LifecycleInner {
      data_dir,
      worker,
      logger,
      port,
      schedule: Mutex::new(schedule),
      stop_accepting,
      flush_shell_settings,
      retire_parser_pool,
      parser_in_flight_rx,
      restart_lock,
      intent,
      startup_recovery,
      stopped: AtomicBool::new(false),
      marker_owned_by_shutdown: Mutex::new(false),
      coordinator_alive: AtomicBool::new(true),
      restore_gate,
      backup_gate,
      state_tx,
    });
    spawn_coordinator(Arc::clone(&inner));

    Ok(StartupOutcome::Started {
      lifecycle: Box::new(Self { inner }),
      report,
    })
  }
}

/// Bun's `step(name, detail)` helper (`bootstrap.ts:360-362`).
pub(super) fn step(logger: &SharedLogger, name: &str, detail: &[(&str, serde_json::Value)]) {
  let mut context: Vec<(&str, serde_json::Value)> =
    vec![("event", json!("bootstrap_step")), ("step", json!(name))];
  context.extend(detail.iter().cloned());
  logger.info(&format!("Bootstrap step: {name}"), &context);
}
