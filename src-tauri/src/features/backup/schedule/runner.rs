use super::super::backup_service::{backup_gate, run_backup_with_bookkeeping, BackupGate};
use super::super::models::BackupOutcome;
use super::due::due_slots;
use crate::core::config::{BACKUP_CHECK_INTERVAL_MS, BACKUP_STARTUP_KICKOFF_MS};
use crate::core::db::DbWorker;
use crate::core::logging::SharedLogger;
use crate::features::settings::service as settings_service;
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio_util::sync::CancellationToken;

/// Counts the runs (and pending timer wakes) still alive, so shutdown can
/// wait for an in-flight scheduled backup before closing the database and the
/// logger. Without that wait the run's final `record_backup_run` fails against
/// a closed database and its error log goes into a closed logger.
pub(super) struct Activity {
  active: AtomicUsize,
  idle: Notify,
}

impl Activity {
  pub(super) fn new() -> Self {
    Self {
      active: AtomicUsize::new(0),
      idle: Notify::new(),
    }
  }

  /// Counts one run/timer wake as active until the guard drops.
  pub(super) fn enter(&self) -> ActiveRun<'_> {
    self.active.fetch_add(1, Ordering::SeqCst);
    ActiveRun { activity: self }
  }

  /// Waits until nothing is active, at most `timeout`.
  pub(super) async fn wait_idle(&self, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
      // Register before checking, so a completion between the check and the
      // await cannot be lost. `enable` is what registers: `notified()` alone
      // does nothing until the future is polled, and `notify_waiters` wakes
      // only waiters registered at the time of the call.
      let notified = self.idle.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      if self.active.load(Ordering::SeqCst) == 0 {
        return true;
      }
      if tokio::time::timeout_at(deadline, notified).await.is_err() {
        return false;
      }
    }
  }
}

pub(super) struct ActiveRun<'a> {
  activity: &'a Activity,
}

impl Drop for ActiveRun<'_> {
  fn drop(&mut self) {
    self.activity.active.fetch_sub(1, Ordering::SeqCst);
    self.activity.idle.notify_waiters();
  }
}

/// The shared body of the scheduler. `run_due` is the overlap-guarded entry
/// point; the gate is a Tokio mutex so a second trigger waits for the
/// in-flight run and then does nothing, mirroring Bun's second call joining
/// the in-flight promise.
struct ScheduleInner {
  data_dir: PathBuf,
  worker: Arc<DbWorker>,
  logger: SharedLogger,
  backup_gate: BackupGate,
  stop: CancellationToken,
  gate: AsyncMutex<()>,
  activity: Activity,
}

impl ScheduleInner {
  /// Runs any due slots now. Never overlaps itself and never rejects.
  async fn run_due(&self) {
    let _guard = match self.gate.try_lock() {
      Ok(guard) => guard,
      Err(_) => {
        // Join the in-flight run: wait for it to finish, run nothing.
        let _waited = self.gate.lock().await;
        return;
      }
    };
    self.run_body().await;
  }

  async fn run_body(&self) {
    if self.backup_gate.is_closed() || self.stop.is_cancelled() {
      return;
    }
    let due = match due_slots(&self.worker, chrono::Utc::now()).await {
      Ok(due) => due,
      Err(err) => {
        self.log_error(&err.to_string());
        return;
      }
    };
    for slot in due {
      if self.backup_gate.is_closed() || self.stop.is_cancelled() {
        return;
      }
      match run_backup_with_bookkeeping(
        self.backup_gate.clone(),
        Arc::clone(&self.worker),
        self.data_dir.clone(),
        slot,
        Arc::clone(&self.logger),
        Some(self.stop.clone()),
        |worker, slot| async move {
          // Stamped only on success, inside the admitted backup owner after
          // the blocking body drops the file lease so shutdown's
          // `wait_owners_idle` drains bookkeeping before closing `DbWorker`.
          settings_service::record_backup_run(&worker, slot.as_str())
            .await
            .map(|_| ())
        },
      )
      .await
      {
        Ok(Ok(BackupOutcome::Ok { .. })) => {}
        Ok(Ok(BackupOutcome::Err { reason, .. })) => {
          self.logger.warn(
            "Scheduled backup did not complete",
            &[
              ("event", json!("backup_scheduled_failed")),
              ("slot", json!(slot.as_str())),
              ("reason", json!(reason.as_str())),
            ],
          );
        }
        Ok(Err(bookkeeping_err)) => {
          self.log_error(&bookkeeping_err.to_string());
          return;
        }
        Err(err) => {
          self.log_error(&err.to_string());
          return;
        }
      }
    }
  }

  fn log_error(&self, detail: &str) {
    self.logger.error(
      "Scheduled backup run failed",
      &[
        ("event", json!("backup_schedule_error")),
        ("detail", json!(detail)),
      ],
    );
  }
}

/// A running backup schedule (`BackupSchedule`, `schedule.ts:42-46`).
///
/// The spawned tasks own no handle here: their lifecycle is `stop` (which
/// ends the timers) plus [`Activity`] (which lets shutdown wait for a run),
/// and a detached Tokio task ends itself when both are done.
pub struct BackupSchedule {
  inner: Arc<ScheduleInner>,
  stop: CancellationToken,
}

/// Options for [`start_backup_schedule`] (`BackupScheduleOptions`,
/// `schedule.ts:33-40`). The two durations default to the shared constants
/// and are overridable so a test can drive the schedule without waiting
/// hours.
pub struct BackupScheduleOptions {
  pub data_dir: PathBuf,
  pub worker: Arc<DbWorker>,
  pub logger: SharedLogger,
  pub backup_gate: BackupGate,
  pub check_interval: Option<Duration>,
  pub kickoff: Option<Duration>,
}

impl BackupScheduleOptions {
  pub fn new(data_dir: PathBuf, worker: Arc<DbWorker>, logger: SharedLogger) -> Self {
    Self {
      data_dir,
      worker,
      logger,
      backup_gate: backup_gate().clone(),
      check_interval: None,
      kickoff: None,
    }
  }
}

impl BackupSchedule {
  /// Runs any due slots now, joining an in-flight run instead of starting
  /// another (`runDue`, `schedule.ts:90-134`). Never rejects: failures are
  /// logged.
  pub async fn run_due(&self) {
    self.inner.run_due().await;
  }

  /// Stops the timers (`stop`, `schedule.ts:159-162`). A backup already
  /// running is not cancelled, exactly as clearing Bun's timers does not
  /// cancel an in-flight promise; use [`BackupSchedule::wait_idle`] to wait
  /// for it before closing the database or the logger.
  pub fn stop(&self) {
    self.stop.cancel();
  }

  /// Waits until no scheduled run is in flight, at most `timeout`. Returns
  /// true when the schedule is idle.
  pub async fn wait_idle(&self, timeout: Duration) -> bool {
    self.inner.activity.wait_idle(timeout).await
  }
}

impl Drop for BackupSchedule {
  fn drop(&mut self) {
    // A background schedule must never be the reason a process stays
    // alive; a dropped handle stops the timers. The spawned tasks are
    // detached (not aborted): a run already in flight finishes, exactly as
    // clearing Bun's timers does not cancel an in-flight promise.
    self.stop.cancel();
  }
}

/// Starts the schedule (`startBackupSchedule`, `schedule.ts:77-164`).
///
/// A no-op when there is no data directory -- the case in the default test
/// instance, which must never write to a real location. RTWiki itself is
/// desktop-only with a filesystem beside the executable, so it always
/// schedules.
pub fn start_backup_schedule(options: BackupScheduleOptions) -> Option<BackupSchedule> {
  let BackupScheduleOptions {
    data_dir,
    worker,
    logger,
    backup_gate,
    check_interval,
    kickoff,
  } = options;
  if data_dir.as_os_str().is_empty() {
    return None;
  }
  let check_interval = check_interval.unwrap_or(Duration::from_millis(BACKUP_CHECK_INTERVAL_MS));
  let kickoff = kickoff.unwrap_or(Duration::from_millis(BACKUP_STARTUP_KICKOFF_MS));
  let stop = CancellationToken::new();

  let inner = Arc::new(ScheduleInner {
    data_dir,
    worker,
    logger: logger.clone(),
    backup_gate,
    stop: stop.clone(),
    gate: AsyncMutex::new(()),
    activity: Activity::new(),
  });

  // Kickoff timer: one run shortly after startup. The handle is dropped on
  // purpose: the task is detached and ends via `stop`/`activity`.
  {
    let inner = inner.clone();
    let stop = stop.clone();
    tokio::spawn(async move {
      let _active = inner.activity.enter();
      tokio::select! {
        _ = stop.cancelled() => return,
        _ = tokio::time::sleep(kickoff) => {}
      }
      inner.run_due().await;
    });
  }

  // Periodic check, like `setInterval`: first run after one interval.
  {
    let inner = inner.clone();
    let stop = stop.clone();
    tokio::spawn(async move {
      loop {
        // Counted across the sleep and the run: after `stop`, the sleep
        // cancels at once and the count drops, so `wait_idle` never misses
        // a run that is about to start.
        let _active = inner.activity.enter();
        tokio::select! {
          _ = stop.cancelled() => return,
          _ = tokio::time::sleep(check_interval) => {}
        }
        inner.run_due().await;
      }
    });
  }

  logger.info(
    "Backup schedule started",
    &[
      ("event", json!("backup_schedule")),
      ("checkIntervalMs", json!(check_interval.as_millis() as u64)),
      ("kickoffMs", json!(kickoff.as_millis() as u64)),
    ],
  );

  Some(BackupSchedule { inner, stop })
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::future::Future;
  use std::pin::Pin;
  use std::task::{Context, Poll, Waker};

  /// Polls a boxed future exactly once with a no-op waker: no timing, no
  /// executor, so the test observes the poll itself.
  fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    future.poll(&mut cx)
  }

  /// A run that finishes right after the waiter has registered wakes it on
  /// the next poll instead of leaving it parked until the timeout.
  ///
  /// The waiter registers (`enable`) before it reads the counter, so the
  /// `notify_waiters` in `ActiveRun::drop` cannot fall into the gap between
  /// the check and the first await. The hour-long timeout proves the wake
  /// comes from the notification, not from the timer.
  #[tokio::test]
  async fn a_completion_after_registration_wakes_the_idle_wait() {
    let activity = Activity::new();
    let run = activity.enter();
    let mut wait = Box::pin(activity.wait_idle(Duration::from_secs(3600)));
    assert!(
      poll_once(wait.as_mut()).is_pending(),
      "one run is active, so the wait parks on the notify"
    );
    drop(run);
    assert_eq!(
      poll_once(wait.as_mut()),
      Poll::Ready(true),
      "the completion wakes the registered waiter immediately"
    );
  }

  /// The bound still applies: a busy activity times out instead of hanging.
  #[tokio::test]
  async fn a_busy_activity_times_out() {
    let activity = Activity::new();
    let _run = activity.enter();
    assert!(!activity.wait_idle(Duration::ZERO).await);
  }
}
