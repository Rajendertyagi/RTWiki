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
struct ActivityInner {
  active: AtomicUsize,
  idle: Notify,
}

pub(super) struct Activity {
  inner: Arc<ActivityInner>,
}

impl Activity {
  pub(super) fn new() -> Self {
    Self {
      inner: Arc::new(ActivityInner {
        active: AtomicUsize::new(0),
        idle: Notify::new(),
      }),
    }
  }

  /// Counts one run or spawned timer task as active until the owned guard
  /// drops. Registering **before** `tokio::spawn` ensures `wait_idle` can
  /// never observe `0` before a newly spawned timer task gets its first poll.
  pub(super) fn enter(&self) -> ActiveRun {
    self.inner.active.fetch_add(1, Ordering::SeqCst);
    ActiveRun {
      inner: Arc::clone(&self.inner),
    }
  }

  /// Waits until nothing is active, at most `timeout`.
  pub(super) async fn wait_idle(&self, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
      // Register before checking, so a completion between the check and the
      // await cannot be lost. `enable` is what registers: `notified()` alone
      // does nothing until the future is polled, and `notify_waiters` wakes
      // only waiters registered at the time of the call.
      let notified = self.inner.idle.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      if self.inner.active.load(Ordering::SeqCst) == 0 {
        return true;
      }
      if tokio::time::timeout_at(deadline, notified).await.is_err() {
        return false;
      }
    }
  }
}

pub(super) struct ActiveRun {
  inner: Arc<ActivityInner>,
}

impl Drop for ActiveRun {
  fn drop(&mut self) {
    self.inner.active.fetch_sub(1, Ordering::SeqCst);
    self.inner.idle.notify_waiters();
  }
}

#[cfg(test)]
struct BookkeepingBarrier {
  data_dir: PathBuf,
  reached: tokio::sync::oneshot::Sender<()>,
  release: tokio::sync::oneshot::Receiver<()>,
}

#[cfg(test)]
static BOOKKEEPING_BARRIER: std::sync::OnceLock<std::sync::Mutex<Option<BookkeepingBarrier>>> =
  std::sync::OnceLock::new();

#[cfg(test)]
pub(super) fn install_bookkeeping_barrier(
  data_dir: PathBuf,
) -> (
  tokio::sync::oneshot::Receiver<()>,
  tokio::sync::oneshot::Sender<()>,
) {
  let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
  let (release_tx, release_rx) = tokio::sync::oneshot::channel();
  let slot = BOOKKEEPING_BARRIER.get_or_init(|| std::sync::Mutex::new(None));
  *slot.lock().expect("bookkeeping barrier lock") = Some(BookkeepingBarrier {
    data_dir,
    reached: reached_tx,
    release: release_rx,
  });
  (reached_rx, release_tx)
}

#[cfg(test)]
async fn maybe_pause_bookkeeping(data_dir: &std::path::Path) {
  let barrier = {
    let mut guard = BOOKKEEPING_BARRIER
      .get_or_init(|| std::sync::Mutex::new(None))
      .lock()
      .expect("bookkeeping barrier lock");
    if guard.as_ref().is_some_and(|b| b.data_dir == data_dir) {
      guard.take()
    } else {
      None
    }
  };
  if let Some(barrier) = barrier {
    let _ = barrier.reached.send(());
    let _ = barrier.release.await;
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
    let _active = self.activity.enter();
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
      #[cfg(test)]
      let bookkeeping_data_dir = self.data_dir.clone();
      match run_backup_with_bookkeeping(
        self.backup_gate.clone(),
        Arc::clone(&self.worker),
        self.data_dir.clone(),
        slot,
        Arc::clone(&self.logger),
        Some(self.stop.clone()),
        move |worker, slot| async move {
          // Stamped only on success, inside the admitted backup owner after
          // the blocking body drops the file lease so shutdown's
          // `wait_owners_idle` drains bookkeeping before closing `DbWorker`.
          #[cfg(test)]
          maybe_pause_bookkeeping(&bookkeeping_data_dir).await;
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

  // Kickoff timer: one run shortly after startup. Ownership is registered
  // BEFORE `tokio::spawn` and retained until the task actually exits, so
  // `wait_idle` can never observe 0 before the task's first poll.
  {
    let inner = inner.clone();
    let stop = stop.clone();
    let active = inner.activity.enter();
    tokio::spawn(async move {
      let _active = active;
      tokio::select! {
        _ = stop.cancelled() => return,
        _ = tokio::time::sleep(kickoff) => {}
      }
      inner.run_due().await;
    });
  }

  // Periodic check, like `setInterval`: first run after one interval.
  // Ownership is registered BEFORE `tokio::spawn` and held for the task's
  // entire lifetime until `stop` causes it to exit.
  {
    let inner = inner.clone();
    let stop = stop.clone();
    let active = inner.activity.enter();
    tokio::spawn(async move {
      let _active = active;
      loop {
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
