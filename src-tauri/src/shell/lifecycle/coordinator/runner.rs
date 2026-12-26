//! Fixed-order persistent shutdown execution (`GC-H1`, `GC-H2`, `GC-H4`,
//! `GC-H5`, `GC-H6`, `GC-M1`, `R10-H2`, `R10-H4`, `F1`).

use super::super::super::markers;
use super::super::types::{
  LifecycleInner, PendingReason, ShutdownExitClass, ShutdownOutcome, ShutdownState,
};
use crate::core::config::{SHUTDOWN_DRAIN_TIMEOUT_MS, SHUTDOWN_FULL_SAVE_TIMEOUT_MS};
use crate::core::db::{CloseResult, DetachedWait, LifecycleState};
use crate::core::shutdown_intent::{CommittedExit, ShutdownAction};
use crate::documents::worker::ParserRetireResult;
use crate::features::backup::backup_service::INTERRUPT_RETRY;
use crate::features::backup::restore_service::{RestoreOutcome, RestoreSettlement};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::Duration;

const RESTORE_SLICE: Duration = Duration::from_millis(250);
const FLUSH_SETTINGS_BUDGET: Duration = Duration::from_millis(SHUTDOWN_DRAIN_TIMEOUT_MS);
const BACKUP_SLICE: Duration = Duration::from_millis(250);
const DB_CLOSE_SLICE: Duration = Duration::from_millis(SHUTDOWN_FULL_SAVE_TIMEOUT_MS);
const DETACHED_WAIT_SLICE: Duration = Duration::from_secs(5);
const PARSER_RETIRE_SLICE: Duration = Duration::from_millis(500);
const RESTART_LOCK_SLICE: Duration = Duration::from_millis(250);

fn publish_pending(inner: &LifecycleInner, reason: PendingReason) {
  inner.state_tx.send_replace(ShutdownState::Pending(reason));
}

/// Runs the fixed shutdown sequence once an intent has been requested, then
/// either commits a final exit action (`Quit`/`Restart`) or publishes
/// `Finished(StopServer)` and awaits a delta-only upgrade (`GC-H6`).
pub(super) async fn execute_shutdown_sequence(inner: &LifecycleInner) {
  // 0. Startup-recovery deferral: NO deadline, never close DB/logger/listener/marker.
  if let Some(recovery) = &inner.startup_recovery {
    if recovery.is_active() {
      publish_pending(inner, PendingReason::StartupRecovery);
      recovery.wait_ended().await;
    }
  }

  // 1. Ensure restore & backup admission are closed, then await verified
  //    restore settlement (`Settled` or `Idle { .. }`; `Settling` is not
  //    settled) AND blocking idle AND restore handle-slot completion.
  inner.restore_gate.close_admission();
  inner.backup_gate.close_admission();
  settle_restore_stage(inner).await;

  {
    let mut owned = inner
      .marker_owned_by_shutdown
      .lock()
      .unwrap_or_else(|poison| poison.into_inner());
    *owned = true;
  }
  inner.stopped.store(true, Ordering::SeqCst);
  inner.logger.info(
    "Shutdown requested",
    &[("event", json!("shutdown_requested"))],
  );
  inner
    .logger
    .info("Shutting down", &[("event", json!("shutdown"))]);

  // 2. Flush shell settings (window geometry) unless the restore already
  //    closed DbWorker (restored DB's geometry wins; never reopen worker).
  flush_settings_stage(inner).await;

  // 3. Stop backup schedule and await its timer tasks (F1 non-terminal).
  retire_schedule_stage(inner).await;

  // 4. Stop accepting on the listener under the shared `restart_lock` boundary
  //    (`GC-H4`), preserving any error/panic (`GC-M1`).
  let (mut listener_settled, mut server_error) = stop_accepting_stage(inner).await;

  // 5. Await admitted backup owners -> acquire backup lease -> wait vacuum idle.
  //    Never close DbWorker under an admitted backup owner.
  let backup_lease = drain_backups_stage(inner).await;

  // 6. Close DbWorker; if detached (`closed: false`), stay Pending(DbWorkerDetached)
  //    and wake via WorkerCore::lifecycle_changed (`GC-H1`, `GC-H5`).
  let close = close_db_worker_stage(inner).await;
  drop(backup_lease);

  // 7. Retire parser worker pool and verify `in_flight == 0 && idle == 0 &&
  //    spawned == reaped` (`GC-H2`).
  retire_parser_pool_stage(inner).await;

  // 8. Settle any remaining listener serve tasks under `restart_lock` (`R10-H2`, `GC-M1`).
  while !listener_settled {
    publish_pending(inner, PendingReason::ListenerDraining);
    let Some(stop_accepting) = &inner.stop_accepting else {
      break;
    };
    let res = {
      let _restart_guard = loop {
        match tokio::time::timeout(RESTART_LOCK_SLICE, inner.restart_lock.lock()).await {
          Ok(guard) => break guard,
          Err(_) => publish_pending(inner, PendingReason::ListenerDraining),
        }
      };
      stop_accepting().await
    };
    if server_error.is_none() {
      server_error = res.error;
    }
    listener_settled = res.settled;
    if !listener_settled {
      tokio::task::yield_now().await;
    }
  }

  // 9. Classify exit class for the final DB generation and apply marker policy.
  let (exit_class, full_save_ok, detail) =
    classify_and_apply_marker(inner, &close, server_error.as_deref());
  inner.logger.flush();

  // 10. Publish `Finished(StopServer)` (logger open) or atomically commit
  //     `Finished(Quit)` / `Finished(Restart)` (logger closed) (`GC-H6`).
  finalize_or_await_upgrade(inner, exit_class, full_save_ok, detail).await;
}

async fn settle_restore_stage(inner: &LifecycleInner) {
  let mut phase_rx = inner.restore_gate.phase_rx();
  loop {
    let phase_settled = phase_rx.borrow_and_update().is_settled();
    let unresolved = inner.restore_gate.has_unresolved_restore();
    let blocking = inner.restore_gate.blocking_active();
    let has_handle = inner
      .restore_gate
      .handle_slot()
      .try_lock()
      .map(|slot| slot.is_some())
      .unwrap_or(true);

    if phase_settled && !unresolved && blocking == 0 && !has_handle {
      return;
    }

    publish_pending(inner, PendingReason::RestoreSettling);
    if has_handle || unresolved {
      let _ = inner
        .restore_gate
        .join_restore_task_with_shutdown(RESTORE_SLICE, Some(&inner.intent))
        .await;
    }
    if inner.restore_gate.blocking_active() > 0 {
      let _ = tokio::time::timeout(RESTORE_SLICE, inner.restore_gate.wait_blocking_idle()).await;
    }

    let phase_settled = phase_rx.borrow_and_update().is_settled();
    if phase_settled
      && !inner.restore_gate.has_unresolved_restore()
      && inner.restore_gate.blocking_active() == 0
    {
      let slot_empty = inner
        .restore_gate
        .handle_slot()
        .try_lock()
        .map(|slot| slot.is_none())
        .unwrap_or(false);
      if slot_empty {
        return;
      }
    }

    let notified = inner.restore_gate.changed_notify().notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    tokio::select! {
      _ = phase_rx.changed() => {}
      _ = &mut notified => {}
      _ = tokio::time::sleep(RESTORE_SLICE) => {}
    }
  }
}

async fn flush_settings_stage(inner: &LifecycleInner) {
  let Some(flush_shell_settings) = &inner.flush_shell_settings else {
    return;
  };
  if inner.worker.is_shutdown() {
    return;
  }
  match tokio::time::timeout(FLUSH_SETTINGS_BUDGET, flush_shell_settings()).await {
    Ok(Ok(())) => {
      inner.logger.info(
        "Shell settings flushed",
        &[("event", json!("shutdown_settings_flushed"))],
      );
    }
    Ok(Err(error)) => {
      inner.logger.warn(
        "Shell settings flush failed; continuing shutdown",
        &[
          ("event", json!("shutdown_settings_flush_failed")),
          ("error", json!(error)),
        ],
      );
    }
    Err(_) => {
      inner.logger.warn(
        "Shell settings flush did not finish before the shutdown deadline",
        &[("event", json!("shutdown_settings_flush_timeout"))],
      );
    }
  }
}

async fn retire_schedule_stage(inner: &LifecycleInner) {
  let schedule = inner
    .schedule
    .lock()
    .ok()
    .and_then(|mut guard| guard.take());
  let Some(schedule) = schedule else {
    return;
  };
  schedule.stop();
  loop {
    inner.backup_gate.interrupt();
    if schedule.wait_idle(INTERRUPT_RETRY).await {
      return;
    }
    publish_pending(inner, PendingReason::BackupDraining);
  }
}

async fn stop_accepting_stage(inner: &LifecycleInner) -> (bool, Option<String>) {
  let Some(stop_accepting) = &inner.stop_accepting else {
    return (true, None);
  };
  // Acquire the shared listener/rebind mutex with bounded retries (`GC-H4`)
  // so `restart_on_port` / startup cannot publish a listener after stop begins.
  let _restart_guard = loop {
    match tokio::time::timeout(RESTART_LOCK_SLICE, inner.restart_lock.lock()).await {
      Ok(guard) => break guard,
      Err(_) => publish_pending(inner, PendingReason::ListenerDraining),
    }
  };
  let res = stop_accepting().await;
  if let Some(error) = &res.error {
    inner.logger.error(
      "HTTP server reported an error while stopping",
      &[
        ("event", json!("shutdown_server_stop_failed")),
        ("error", json!(error)),
      ],
    );
  } else if res.settled {
    inner.logger.info(
      "HTTP server stopped",
      &[("event", json!("shutdown_server_stopped"))],
    );
  } else {
    inner.logger.warn(
      "HTTP server drain did not finish within the initial slice; continuing DB settlement",
      &[("event", json!("shutdown_server_drain_timeout"))],
    );
  }
  (res.settled, res.error)
}

async fn drain_backups_stage(inner: &LifecycleInner) -> crate::features::backup::BackupGuard {
  loop {
    if inner.backup_gate.wait_owners_idle(BACKUP_SLICE).await {
      break;
    }
    publish_pending(inner, PendingReason::BackupDraining);
  }
  let lease = loop {
    if let Some(lease) = inner.backup_gate.lock_after_interrupt(BACKUP_SLICE).await {
      break lease;
    }
    publish_pending(inner, PendingReason::BackupDraining);
  };
  loop {
    if inner.backup_gate.wait_vacuum_idle(BACKUP_SLICE).await {
      break;
    }
    publish_pending(inner, PendingReason::BackupDraining);
  }
  lease
}

async fn close_db_worker_stage(inner: &LifecycleInner) -> CloseResult {
  loop {
    let close = inner.worker.close(DB_CLOSE_SLICE).await;
    if close.closed {
      if close.full_save.ok {
        inner.logger.info(
          "Pending database changes saved to the main file",
          &[("event", json!("shutdown_full_save_ok"))],
        );
      } else {
        inner.logger.warn(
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
      inner.logger.info(
        "Database closed",
        &[("event", json!("shutdown_database_closed"))],
      );
      return close;
    }
    publish_pending(inner, PendingReason::DbWorkerDetached);
    match inner
      .worker
      .wait_for_detached_exit(DETACHED_WAIT_SLICE)
      .await
    {
      DetachedWait::Settled | DetachedWait::ReadyToJoin | DetachedWait::TimedOut => {}
      DetachedWait::Unconfirmed => {
        // Park on lifecycle_changed without busy-looping; never authorize exit.
        let _ = inner
          .worker
          .wait_for_lifecycle_change(DETACHED_WAIT_SLICE, |state| {
            state != LifecycleState::DetachedUnconfirmed
          })
          .await;
      }
    }
  }
}

async fn retire_parser_pool_stage(inner: &LifecycleInner) {
  let Some(retire) = &inner.retire_parser_pool else {
    return;
  };
  let mut rx = inner.parser_in_flight_rx.clone();
  loop {
    if retire(PARSER_RETIRE_SLICE).await == ParserRetireResult::Retired {
      return;
    }
    publish_pending(inner, PendingReason::ParserRetiring);
    if let Some(rx) = rx.as_mut() {
      let count = *rx.borrow_and_update();
      if count > 0 {
        let _ = tokio::time::timeout(PARSER_RETIRE_SLICE, rx.changed()).await;
      } else {
        tokio::time::sleep(PARSER_RETIRE_SLICE).await;
      }
    } else {
      tokio::time::sleep(PARSER_RETIRE_SLICE).await;
    }
  }
}

fn classify_and_apply_marker(
  inner: &LifecycleInner,
  close: &CloseResult,
  server_error: Option<&str>,
) -> (ShutdownExitClass, Option<bool>, Option<String>) {
  let restore_settlement = inner
    .restore_gate
    .phase()
    .last_settlement()
    .cloned()
    .or_else(|| inner.restore_gate.last_settlement());

  // Governing final-generation checkpoint/close contract (`R10-H4`):
  // - Committed restore (`RestoreOutcome::Ok`): the restore maintenance
  //   connection's final checkpoint governs the restored DB generation,
  //   combined with confirmed serving-worker closure (`close.closed`).
  // - `NeedsRecovery`: final DB generation requires startup recovery.
  // - Normal shutdown (no committed restore): `close.closed && close.full_save.ok`.
  let (governing_clean, full_save_ok, mut detail) = match restore_settlement {
    Some(RestoreSettlement::Finished(RestoreOutcome::Ok {
      checkpoint_warning, ..
    })) => {
      let ok = checkpoint_warning.is_none() && close.closed;
      let detail = checkpoint_warning.or_else(|| {
        if close.closed {
          None
        } else {
          close.full_save.detail.clone()
        }
      });
      (ok, Some(ok), detail)
    }
    Some(RestoreSettlement::NeedsRecovery { detail }) => (false, Some(false), Some(detail)),
    _ => {
      let ok = close.closed && close.full_save.ok;
      let detail = if ok {
        None
      } else {
        close.full_save.detail.clone()
      };
      (ok, Some(ok), detail)
    }
  };

  if let Some(err) = server_error {
    if detail.is_none() {
      detail = Some(err.to_string());
    }
  }

  let clean = governing_clean && close.closed && server_error.is_none();
  let exit_class = {
    let mut owned = inner
      .marker_owned_by_shutdown
      .lock()
      .unwrap_or_else(|poison| poison.into_inner());
    *owned = true;
    if clean {
      match markers::clear_clean_exit_marker(&inner.data_dir) {
        markers::ClearMarkerResult::Removed | markers::ClearMarkerResult::AlreadyAbsent => {
          ShutdownExitClass::Clean
        }
        markers::ClearMarkerResult::Failed(err) => {
          let msg = format!("clean-exit marker deletion failed: {err}");
          inner.logger.warn(
            "Clean-exit marker deletion failed: classifying shutdown as recoverable",
            &[
              ("event", json!("shutdown_marker_delete_failed")),
              ("error", json!(err)),
            ],
          );
          if detail.is_none() {
            detail = Some(msg);
          }
          ShutdownExitClass::Recoverable
        }
      }
    } else {
      inner.logger.warn(
        "Keeping the clean-exit marker: shutdown finished as recoverable",
        &[("event", json!("shutdown_marker_kept"))],
      );
      ShutdownExitClass::Recoverable
    }
  };
  (exit_class, full_save_ok, detail)
}

async fn finalize_or_await_upgrade(
  inner: &LifecycleInner,
  exit_class: ShutdownExitClass,
  full_save_ok: Option<bool>,
  detail: Option<String>,
) {
  let snap = inner.intent.snapshot();
  if snap.action == Some(ShutdownAction::StopServer) {
    // StopServer keeps the logger open; all owned resources and clean-exit
    // marker are already settled (`GC-H6`).
    inner.logger.info(
      "Backend server stopped (awaiting exit or close)",
      &[("event", json!("shutdown_complete"))],
    );
    inner.logger.flush();
    inner
      .state_tx
      .send_replace(ShutdownState::Finished(ShutdownOutcome {
        action: ShutdownAction::StopServer,
        exit_class,
        handled_sequence: snap.sequence,
        exit_code: 0,
        full_save_ok,
        detail: detail.clone(),
      }));

    // Wait for a delta-only upgrade to Quit or Restart (`GC-H6`).
    let mut seen = snap.sequence;
    loop {
      let next = inner.intent.wait_for_change(seen).await;
      seen = next.sequence;
      if next.action.is_some_and(ShutdownAction::is_exit_action) {
        break;
      }
    }
  }

  // Delta-only / final exit commit (`GC-H6`, `F1`): close logger, atomically
  // commit the highest exit action and exit code under the intent mutex, then
  // publish `Finished`.
  inner.logger.info(
    "Shutdown complete",
    &[("event", json!("shutdown_complete"))],
  );
  inner.logger.flush();
  inner.logger.close();

  let committed = inner.intent.commit_exit_action().unwrap_or_else(|| {
    let s = inner.intent.snapshot();
    CommittedExit {
      action: s.action.unwrap_or(ShutdownAction::Quit),
      sequence: s.sequence,
      exit_code: if s.fatal { 1 } else { 0 },
    }
  });
  inner
    .state_tx
    .send_replace(ShutdownState::Finished(ShutdownOutcome {
      action: committed.action,
      exit_class,
      handled_sequence: committed.sequence,
      exit_code: committed.exit_code,
      full_save_ok,
      detail,
    }));
}
