use super::due::parse_stored_timestamp;
use super::*;
use crate::features::backup::models::BackupSlot;
use crate::features::settings::repo::{
  default_backup_settings, BackupSettings, BackupSlotSettings,
};
use std::sync::Arc;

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

/// A scheduled run holds the activity count for its whole duration, so the
/// shutdown path can wait for it before closing the database and logger.
#[tokio::test]
async fn wait_idle_waits_for_the_in_flight_run_and_is_bounded() {
  use super::runner::Activity;

  let activity = Activity::new();
  let run = activity.enter();
  assert!(
    !activity
      .wait_idle(std::time::Duration::from_millis(20))
      .await,
    "an in-flight run is not idle"
  );
  drop(run);
  assert!(
    activity
      .wait_idle(std::time::Duration::from_millis(20))
      .await,
    "after the run ends the wait completes"
  );
}

/// After `stop` the sleeping timers cancel and `wait_idle` returns at once:
/// the schedule cannot keep shutdown waiting for its check interval.
#[tokio::test]
async fn stop_cancels_the_timers_and_wait_idle_returns() {
  use crate::core::db::DbWorker;
  use crate::core::logging::create_console_logger;

  let dir = std::env::temp_dir().join(format!("rtwiki-schedule-idle-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&dir).expect("dir");
  let worker = Arc::new(
    DbWorker::start_blocking(
      dir.join("rtwiki.sqlite"),
      dir.join("attachments"),
      create_console_logger(),
    )
    .expect("worker"),
  );
  let schedule = start_backup_schedule(BackupScheduleOptions {
    data_dir: dir.clone(),
    worker: worker.clone(),
    logger: create_console_logger(),
    backup_gate: crate::features::backup::backup_gate().clone(),
    check_interval: Some(std::time::Duration::from_secs(3_600)),
    kickoff: Some(std::time::Duration::from_secs(3_600)),
  })
  .expect("schedule");
  schedule.stop();
  assert!(
    schedule.wait_idle(std::time::Duration::from_secs(5)).await,
    "cancelled timers release the activity immediately"
  );
  drop(schedule);
  let _ = worker.close(std::time::Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&dir);
}
