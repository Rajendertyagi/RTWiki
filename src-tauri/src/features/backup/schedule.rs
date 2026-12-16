//! Backup scheduling (Phase 8 Round A) — port of
//! `src/server/backup/schedule.ts` (`docs/BACKUP_PLAN.md` §8).
//!
//! The smallest shape that is honest about the fixed-slot model:
//!
//! - A periodic check plus a kickoff shortly after startup. Because each
//!   slot is one file that overwrites itself, catching up overwrites rather
//!   than accumulates, so a long startup delay costs nothing and a short
//!   interval buys no accuracy.
//! - A missed run is caught up exactly once. Three days closed produces one
//!   daily backup, not three: the other two would be byte-identical copies
//!   of the same database taken seconds apart, and there is nowhere to put
//!   them.
//! - Each slot keeps its own last-run timestamp, so enabling the monthly
//!   does not disturb the daily.
//! - An in-flight backup is never overlapped by the next check.
//!
//! Bun's scheduler is timer-driven (`setTimeout` + `setInterval`); here it
//! is two Tokio tasks cancelled by a [`CancellationToken`]. [`run_due`] is
//! exposed so tests can drive a run explicitly without waiting for a timer,
//! exactly as the Bun tests call `schedule.runDue()`.
//!
//! Lifecycle: [`start_backup_schedule`] is not called from Tauri startup in
//! Round A. Round B / Phase 9's lifecycle module starts it after the
//! database is open and stops it at the beginning of shutdown, as
//! `bootstrap.ts:545-560` does.

use super::backup_service::create_backup;
use super::models::{BackupOutcome, BackupSlot};
use crate::core::config::{BACKUP_CHECK_INTERVAL_MS, BACKUP_STARTUP_KICKOFF_MS};
use crate::core::db::DbWorker;
use crate::core::logging::SharedLogger;
use crate::features::settings::repo::{BackupSettings, SettingsError};
use crate::features::settings::service as settings_service;
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Which slots are due at `now`, ignoring whether one is already running
/// (`dueSlots`, `schedule.ts:49-68`).
///
/// - Never taken: due immediately. On a fresh install this fires all three
///   slots once, which establishes them.
/// - Otherwise due when at least `intervalHours` have elapsed.
///
/// A stored timestamp that cannot be parsed is treated as not due, which is
/// what JavaScript's `NaN >= interval` comparison does.
pub fn due_slots_from_settings(
  settings: &BackupSettings,
  now: chrono::DateTime<chrono::Utc>,
) -> Vec<BackupSlot> {
  let mut due = Vec::new();
  for (name, config) in &settings.slots {
    let Some(slot) = BackupSlot::parse(name) else {
      continue;
    };
    if !config.enabled {
      continue;
    }
    let Some(last_run_at) = config.last_run_at.as_deref() else {
      due.push(slot);
      continue;
    };
    let Some(last) = parse_stored_timestamp(last_run_at) else {
      continue;
    };
    let elapsed_ms = (now - last).num_milliseconds();
    if elapsed_ms >= config.interval_hours.saturating_mul(3_600_000) {
      due.push(slot);
    }
  }
  due
}

/// Reads the schedule and returns every due slot (`dueSlots(getDb)`,
/// `schedule.ts:49-68`).
pub async fn due_slots(
  worker: &DbWorker,
  now: chrono::DateTime<chrono::Utc>,
) -> Result<Vec<BackupSlot>, SettingsError> {
  let settings = settings_service::read_backup_settings(worker).await?;
  Ok(due_slots_from_settings(&settings, now))
}

/// Parses a stored `lastRunAt` the way `Date.parse` accepted it when the
/// setting was read: `toISOString()` output, or the date-only form.
fn parse_stored_timestamp(value: &str) -> Option<chrono::DateTime<chrono::Utc>> {
  if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(value) {
    return Some(parsed.with_timezone(&chrono::Utc));
  }
  let date = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
  let midnight = date.and_hms_opt(0, 0, 0)?;
  Some(chrono::DateTime::from_naive_utc_and_offset(
    midnight,
    chrono::Utc,
  ))
}

/// The shared body of the scheduler. `run_due` is the overlap-guarded entry
/// point; the gate is a Tokio mutex so a second trigger waits for the
/// in-flight run and then does nothing, mirroring Bun's second call joining
/// the in-flight promise.
struct ScheduleInner {
  data_dir: PathBuf,
  worker: Arc<DbWorker>,
  logger: SharedLogger,
  gate: AsyncMutex<()>,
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
    let due = match due_slots(&self.worker, chrono::Utc::now()).await {
      Ok(due) => due,
      Err(err) => {
        self.log_error(&err.to_string());
        return;
      }
    };
    for slot in due {
      match create_backup(&self.worker, &self.data_dir, slot, self.logger.as_ref()).await {
        Ok(BackupOutcome::Ok { .. }) => {
          // Stamped only on success. A failed backup leaves the slot due,
          // so it is retried on the next check instead of being silently
          // skipped for a whole interval -- a schedule that quietly stops
          // is the failure this feature exists to prevent.
          if let Err(err) = settings_service::record_backup_run(&self.worker, slot.as_str()).await
          {
            // Bun's bookkeeping throw aborts the remaining slots; only the
            // reporting differs (the run body must not reject).
            self.log_error(&err.to_string());
            return;
          }
        }
        Ok(BackupOutcome::Err { reason, .. }) => {
          self.logger.warn(
            "Scheduled backup did not complete",
            &[
              ("event", json!("backup_scheduled_failed")),
              ("slot", json!(slot.as_str())),
              ("reason", json!(reason.as_str())),
            ],
          );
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
pub struct BackupSchedule {
  inner: Arc<ScheduleInner>,
  stop: CancellationToken,
  tasks: Mutex<Vec<JoinHandle<()>>>,
}

/// Options for [`start_backup_schedule`] (`BackupScheduleOptions`,
/// `schedule.ts:33-40`). The two durations default to the shared constants
/// and are overridable so a test can drive the schedule without waiting
/// hours.
pub struct BackupScheduleOptions {
  pub data_dir: PathBuf,
  pub worker: Arc<DbWorker>,
  pub logger: SharedLogger,
  pub check_interval: Option<Duration>,
  pub kickoff: Option<Duration>,
}

impl BackupScheduleOptions {
  pub fn new(data_dir: PathBuf, worker: Arc<DbWorker>, logger: SharedLogger) -> Self {
    Self {
      data_dir,
      worker,
      logger,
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
  /// cancel an in-flight promise.
  pub fn stop(&self) {
    self.stop.cancel();
  }
}

impl Drop for BackupSchedule {
  fn drop(&mut self) {
    // A background schedule must never be the reason a process stays
    // alive; a dropped handle stops the timers. The task handles are
    // detached (not aborted): a run already in flight finishes, exactly as
    // clearing Bun's timers does not cancel an in-flight promise.
    self.stop.cancel();
    if let Ok(mut tasks) = self.tasks.lock() {
      tasks.clear();
    }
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
    check_interval,
    kickoff,
  } = options;
  if data_dir.as_os_str().is_empty() {
    return None;
  }
  let check_interval =
    check_interval.unwrap_or(Duration::from_millis(BACKUP_CHECK_INTERVAL_MS));
  let kickoff = kickoff.unwrap_or(Duration::from_millis(BACKUP_STARTUP_KICKOFF_MS));

  let inner = Arc::new(ScheduleInner {
    data_dir,
    worker,
    logger: logger.clone(),
    gate: AsyncMutex::new(()),
  });
  let stop = CancellationToken::new();
  let mut tasks = Vec::new();

  // Kickoff timer: one run shortly after startup.
  {
    let inner = inner.clone();
    let stop = stop.clone();
    tasks.push(tokio::spawn(async move {
      tokio::select! {
        _ = stop.cancelled() => return,
        _ = tokio::time::sleep(kickoff) => {}
      }
      inner.run_due().await;
    }));
  }

  // Periodic check, like `setInterval`: first run after one interval.
  {
    let inner = inner.clone();
    let stop = stop.clone();
    tasks.push(tokio::spawn(async move {
      loop {
        tokio::select! {
          _ = stop.cancelled() => return,
          _ = tokio::time::sleep(check_interval) => {}
        }
        inner.run_due().await;
      }
    }));
  }

  logger.info(
    "Backup schedule started",
    &[
      ("event", json!("backup_schedule")),
      ("checkIntervalMs", json!(check_interval.as_millis() as u64)),
      ("kickoffMs", json!(kickoff.as_millis() as u64)),
    ],
  );

  Some(BackupSchedule {
    inner,
    stop,
    tasks: Mutex::new(tasks),
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::features::settings::repo::{default_backup_settings, BackupSlotSettings};

  fn settings_with(
    daily: BackupSlotSettings,
    weekly: BackupSlotSettings,
    monthly: BackupSlotSettings,
  ) -> BackupSettings {
    BackupSettings {
      slots: vec![
        ("daily".to_string(), daily),
        ("weekly".to_string(), weekly),
        ("monthly".to_string(), monthly),
      ],
    }
  }

  fn slot(enabled: bool, interval_hours: i64, last_run_at: Option<&str>) -> BackupSlotSettings {
    BackupSlotSettings {
      enabled,
      interval_hours,
      last_run_at: last_run_at.map(str::to_string),
    }
  }

  fn at(iso: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(iso)
      .expect("valid timestamp")
      .with_timezone(&chrono::Utc)
  }

  #[test]
  fn never_taken_slots_are_all_due() {
    let defaults = default_backup_settings();
    assert_eq!(
      due_slots_from_settings(&defaults, at("2026-01-01T00:00:00.000Z")),
      vec![BackupSlot::Daily, BackupSlot::Weekly, BackupSlot::Monthly]
    );
  }

  #[test]
  fn a_missed_run_is_caught_up_exactly_once() {
    // Three days closed: only the daily's 24h interval has elapsed. One
    // due slot means one backup, not one per missed period.
    let settings = settings_with(
      slot(true, 24, Some("2025-12-29T00:00:00.000Z")),
      slot(true, 168, Some("2025-12-29T00:00:00.000Z")),
      slot(true, 720, Some("2025-12-29T00:00:00.000Z")),
    );
    assert_eq!(
      due_slots_from_settings(&settings, at("2026-01-01T00:00:00.000Z")),
      vec![BackupSlot::Daily]
    );
  }

  #[test]
  fn disabled_slots_and_unparseable_stamps_are_not_due() {
    let settings = settings_with(
      slot(false, 24, None),
      slot(true, 168, None),
      slot(true, 720, Some("not-a-date")),
    );
    assert_eq!(
      due_slots_from_settings(&settings, at("2026-01-01T00:00:00.000Z")),
      vec![BackupSlot::Weekly]
    );
  }

  #[test]
  fn exactly_at_the_interval_is_due() {
    let settings = settings_with(
      slot(true, 24, Some("2025-12-31T00:00:00.000Z")),
      slot(false, 168, None),
      slot(false, 720, None),
    );
    assert_eq!(
      due_slots_from_settings(&settings, at("2026-01-01T00:00:00.000Z")),
      vec![BackupSlot::Daily]
    );
    // A future stamp is a negative elapsed time: not due.
    let settings = settings_with(
      slot(true, 24, Some("2026-01-02T00:00:00.000Z")),
      slot(false, 168, None),
      slot(false, 720, None),
    );
    assert!(due_slots_from_settings(&settings, at("2026-01-01T00:00:00.000Z")).is_empty());
  }

  #[test]
  fn date_only_stamps_parse_as_utc_midnight() {
    let parsed = parse_stored_timestamp("2026-01-02").expect("date-only parses");
    assert_eq!(parsed, at("2026-01-02T00:00:00.000Z"));
    assert_eq!(parse_stored_timestamp("nope"), None);
  }
}
