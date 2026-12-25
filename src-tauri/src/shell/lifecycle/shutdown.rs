use super::super::markers;
use super::start::step;
use super::types::{Lifecycle, ShutdownOutcome, ShutdownStage};
use crate::core::config::{SHUTDOWN_DRAIN_TIMEOUT_MS, SHUTDOWN_FULL_SAVE_TIMEOUT_MS};
use crate::core::remaining_until;
use crate::features::backup::backup_service::INTERRUPT_RETRY;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::time::Instant;

/// The share of any shutdown deadline the stages before the database close
/// may consume; the rest is reserved for the close itself (queue drain,
/// `wal_checkpoint(TRUNCATE)`, join). Derived from the default split (2 s
/// HTTP drain / 3 s full save) so a drain or backup wait that uses its whole
/// share can never leave the WAL unchecked.
const PRE_CLOSE_BUDGET_SHARE: f64 = SHUTDOWN_DRAIN_TIMEOUT_MS as f64
  / (SHUTDOWN_DRAIN_TIMEOUT_MS + SHUTDOWN_FULL_SAVE_TIMEOUT_MS) as f64;

impl Lifecycle {
  /// Creates the clean-exit marker after the HTTP listener is bound and
  /// healthy (`bootstrap.ts:635-639`). This is the only creation path; a
  /// no-op once shutdown has begun. Returns whether the marker was written
  /// (best effort -- a marker failure never fails startup).
  pub fn mark_listener_ready(&self) -> bool {
    if self.stopped.load(Ordering::SeqCst) {
      return false;
    }
    let created = markers::create_clean_exit_marker(&self.data_dir);
    step(
      &self.logger,
      "server_healthy",
      &[("port", json!(self.port))],
    );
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
  ///
  /// A restore in progress defers the whole sequence: closing the database
  /// and the logger while it is still renaming or copying files would kill
  /// the process mid-swap. Admission is closed atomically first (no new
  /// restore can enter, not merely none after an idle check), the wait is
  /// bounded by `deadline`, and on timeout the barrier reopens admission, the
  /// clean-exit marker is kept and nothing is closed, so a later call can
  /// retry once the restore has finished. Once the sequence has passed the
  /// barrier, admission is terminal and is never reopened.
  pub async fn request_shutdown(&self, deadline: Duration) -> ShutdownOutcome {
    // One budget for the whole sequence. Every stage below waits on what is
    // left of it, so a slow stage shortens the later ones instead of each
    // getting the full deadline again (which would let the total grow to a
    // multiple of it).
    let end = Instant::now() + deadline;
    // The stages before the close are capped at 40% of the deadline: the
    // remaining >= 60% is reserved for the close (queue drain, full save,
    // join), so a listener drain or backup wait that spends its whole share
    // cannot leave the database WAL unchecked.
    let pre_close_end = Instant::now() + deadline.mul_f64(PRE_CLOSE_BUDGET_SHARE);
    let mut settled = self.shutdown.lock().await;
    if let Some(outcome) = settled.as_ref() {
      return outcome.clone();
    }

    // Close restore and backup admission and wait for both to quiesce BEFORE
    // committing or stopping any subsystem (schedule, HTTP listener, DB).
    // Both barriers reopen admission on `Drop` if either times out, so a
    // `Deferred` return never leaves the app in a half-shutdown state.
    // Group C integration note (`B6`): atomic simultaneous restore+backup
    // admission closure at shutdown entry belongs to Group C's persistent
    // shutdown coordinator; do not add a temporary competing admission layer.
    let mut restore_barrier = match self
      .restore_gate
      .begin_shutdown(remaining_until(pre_close_end))
      .await
    {
      Ok(barrier) => barrier,
      Err(wait) => {
        self.logger.warn(
          "Shutdown deferred: a database restore is still running",
          &[
            ("event", json!("shutdown_deferred_restore")),
            ("restoreInProgress", json!(wait.restore_in_progress)),
          ],
        );
        return ShutdownOutcome::Deferred {
          restore_in_progress: wait.restore_in_progress,
        };
      }
    };
    let Some(mut backup_barrier) = self
      .backup_gate
      .begin_shutdown(remaining_until(pre_close_end))
      .await
    else {
      // Drop `restore_barrier` uncommitted so both restore and backup
      // admission cleanly reopen and nothing has been stopped.
      drop(restore_barrier);
      self.logger.warn(
        "A backup did not stop before shutdown; deferring shutdown",
        &[("event", json!("shutdown_backup_busy"))],
      );
      return ShutdownOutcome::Deferred {
        restore_in_progress: false,
      };
    };
    // Both barriers are held and committed together: neither a restore nor a
    // backup can start again, and `backup_barrier` keeps the exclusive backup
    // lease held through schedule stop, listener drain, and `worker.close()`.
    restore_barrier.commit();
    backup_barrier.commit();

    self.stopped.store(true, Ordering::SeqCst);
    self.logger.info(
      "Shutdown requested",
      &[("event", json!("shutdown_requested"))],
    );
    self
      .logger
      .info("Shutting down", &[("event", json!("shutdown"))]);

    // The shell's last settings revision (window geometry) must reach the DB
    // worker before it closes: awaited here, after admission has committed and
    // before the listener drain, bounded by the shared pre-close budget. A
    // deferred attempt returned above, so it never runs against a restore that
    // still owns the database.
    if let Some(flush_shell_settings) = &self.flush_shell_settings {
      match tokio::time::timeout(remaining_until(pre_close_end), flush_shell_settings()).await {
        Ok(Ok(())) => {
          self.logger.info(
            "Shell settings flushed",
            &[("event", json!("shutdown_settings_flushed"))],
          );
        }
        Ok(Err(error)) => {
          self.logger.warn(
            "Shell settings flush failed; continuing shutdown",
            &[
              ("event", json!("shutdown_settings_flush_failed")),
              ("error", json!(error)),
            ],
          );
        }
        Err(_) => {
          self.logger.warn(
            "Shell settings flush did not finish before the shutdown deadline",
            &[("event", json!("shutdown_settings_flush_timeout"))],
          );
        }
      }
    }

    // Phase 1: stop the backup timers and wait (bounded) for a run already in
    // flight -- it would otherwise log into the logger this sequence closes.
    // The wait keeps interrupting a running backup VACUUM: it holds a read
    // transaction that keeps the database file open and the WAL from being
    // truncated, so waiting without the interrupt would stall shutdown until
    // the VACUUM finished on its own (or the budget ran out). `interrupt`
    // never takes the gate's async lock -- a backup trying to finish must be
    // able to take it.
    let schedule = self.schedule.lock().ok().and_then(|mut guard| guard.take());
    if let Some(schedule) = schedule {
      schedule.stop();
      let mut schedule_retired = false;
      loop {
        self.backup_gate.interrupt();
        if schedule
          .wait_idle(remaining_until(pre_close_end).min(INTERRUPT_RETRY))
          .await
        {
          schedule_retired = true;
          break;
        }
        if remaining_until(pre_close_end).is_zero() {
          self.logger.warn(
            "Backup schedule did not confirm retirement before shutdown",
            &[
              ("event", json!("shutdown_schedule_busy")),
              ("retired", json!(false)),
            ],
          );
          break;
        }
      }
      if !schedule_retired {
        // Do not treat timeout as confirmed retirement: retain the handle so
        // Group C's persistent shutdown coordinator can observe it.
        if let Ok(mut guard) = self.schedule.lock() {
          *guard = Some(schedule);
        }
      }
    }

    // The stop hook owns its own drain bound in production; the outer
    // timeout here only makes sure it cannot outlast the shared budget. A
    // drain that times out is reported and the database stages continue on
    // whatever is left (they report themselves if that is nothing):
    // skipping the close would leave the WAL unchecked rather than saved.
    let mut drained = true;
    if let Some(stop_accepting) = &self.stop_accepting {
      match tokio::time::timeout(remaining_until(pre_close_end), stop_accepting()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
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
        Err(_) => {
          drained = false;
          self.logger.warn(
            "HTTP server drain did not finish before the shutdown deadline",
            &[("event", json!("shutdown_server_drain_timeout"))],
          );
        }
      }
    }
    if drained {
      self.logger.info(
        "HTTP server stopped",
        &[("event", json!("shutdown_server_stopped"))],
      );
    }

    // Phases 2+3: drain the DB queue, full save, close -- `backup_barrier`
    // still holds the exclusive backup lease so no backup can touch the
    // database during `wal_checkpoint(TRUNCATE)`.
    let close = self.worker.close(remaining_until(end)).await;
    drop(backup_barrier);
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
    self.logger.info(
      "Database closed",
      &[("event", json!("shutdown_database_closed"))],
    );

    // Phase 4: only a run whose WAL was fully saved is a clean exit. A busy
    // checkpoint leaves the marker in place, so the next start still reports
    // the unclean shutdown -- "safe to copy after a clean close" is only true
    // when the WAL was truncated.
    if close.full_save.ok {
      markers::clear_clean_exit_marker(&self.data_dir);
    } else {
      self.logger.warn(
        "Keeping the clean-exit marker: the final full save did not complete",
        &[("event", json!("shutdown_marker_kept"))],
      );
    }

    // Phase 5: completion is logged while the logger is still open.
    self.logger.info(
      "Shutdown complete",
      &[("event", json!("shutdown_complete"))],
    );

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
