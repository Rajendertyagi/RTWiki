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
    backup_gate: crate::features::backup::BackupGate::new(),
    check_interval: Some(std::time::Duration::from_secs(3_600)),
    kickoff: Some(std::time::Duration::from_secs(3_600)),
  })
  .expect("schedule");
  // B3: timer ownership is registered BEFORE `tokio::spawn`, so even before
  // yielding to the executor `wait_idle(ZERO)` observes active timer tasks.
  assert!(
    !schedule.wait_idle(std::time::Duration::ZERO).await,
    "spawned schedule timers must be registered before first poll"
  );
  schedule.stop();
  assert!(
    schedule.wait_idle(std::time::Duration::from_secs(5)).await,
    "cancelled timers release the activity immediately"
  );
  drop(schedule);
  let _ = worker.close(std::time::Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&dir);
}

async fn bookkeeping_test_lock() -> tokio::sync::MutexGuard<'static, ()> {
  static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
  LOCK
    .get_or_init(|| tokio::sync::Mutex::new(()))
    .lock()
    .await
}

/// B4: pause REAL scheduled `record_backup_run` bookkeeping (after the
/// exclusive file lease has already been dropped), request shutdown, and
/// verify the database stays open until bookkeeping finishes and persists.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_defers_while_real_scheduled_bookkeeping_runs_and_closes_after() {
  use crate::core::db::DbWorker;
  use crate::core::logging::create_console_logger;
  use crate::features::backup::{slot_path, BackupGate, RestoreGate};
  use crate::shell::lifecycle::{Lifecycle, LifecycleOptions, StartupOutcome};
  use std::time::Duration;

  let _serial = bookkeeping_test_lock().await;
  let dir = std::env::temp_dir().join(format!("rtwiki-schedule-b4-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&dir).expect("dir");
  let worker = Arc::new(
    DbWorker::start_blocking(
      dir.join("rtwiki.sqlite"),
      dir.join("attachments"),
      create_console_logger(),
    )
    .expect("worker"),
  );
  let restore_gate = RestoreGate::new();
  let gate = BackupGate::with_restore_gate(restore_gate.clone());
  let (reached, release) = runner::install_bookkeeping_barrier(dir.clone());

  let mut options = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  options.backup_gate = Some(gate.clone());
  options.restore_gate = Some(restore_gate);
  options.schedule_check_interval = Some(Duration::from_secs(3_600));
  options.schedule_kickoff = Some(Duration::from_millis(1));

  let StartupOutcome::Started { lifecycle, .. } = Lifecycle::start(options).await.expect("start")
  else {
    panic!("expected lifecycle start");
  };

  // Wait until the real scheduled backup finished VACUUM + publish, dropped
  // the exclusive file lease, and entered real `record_backup_run` bookkeeping.
  tokio::time::timeout(Duration::from_secs(10), reached)
    .await
    .expect("scheduled backup reached bookkeeping")
    .expect("reached signal");

  assert!(
    gate.wait_idle(Duration::from_millis(20)).await,
    "exclusive file lease must already be released during post-lease bookkeeping"
  );
  assert_eq!(
    gate.admitted_owners(),
    1,
    "admitted owner must remain active during real scheduled bookkeeping"
  );

  let wait = lifecycle
    .request_shutdown(
      crate::core::shutdown_intent::ShutdownAction::Quit,
      Duration::from_millis(120),
    )
    .await;
  assert_eq!(
    wait,
    crate::shell::lifecycle::ShutdownWait::TimedOut,
    "shutdown must stay Pending while real bookkeeping is running: {wait:?}"
  );
  assert!(
    !worker.is_shutdown(),
    "database worker must stay open while real bookkeeping is still running"
  );

  // Let `record_backup_run` finish and close admission so no further slots start.
  // Once the admitted owner drops, the persistent coordinator automatically
  // resumes from `Pending(BackupDraining)` and closes `worker`.
  gate.close_admission();
  release.send(()).expect("release bookkeeping");
  assert!(
    gate.wait_owners_idle_passive(Duration::from_secs(5)).await,
    "bookkeeping finishes cleanly"
  );
  assert!(slot_path(&dir, BackupSlot::Daily).is_file());

  let completed = lifecycle
    .request_shutdown(
      crate::core::shutdown_intent::ShutdownAction::Quit,
      Duration::from_secs(5),
    )
    .await;
  assert!(
    matches!(
      completed,
      crate::shell::lifecycle::ShutdownWait::Finished(ref o)
        if o.full_save_ok == Some(true)
          && o.exit_class == crate::shell::lifecycle::ShutdownExitClass::Clean
    ),
    "persistent coordinator must finish cleanly after bookkeeping completes: {completed:?}"
  );

  // Verify on a fresh worker that `record_backup_run` persisted the daily
  // timestamp to SQLite before the coordinator closed `worker`.
  let verify_worker = DbWorker::start(
    dir.join("rtwiki.sqlite"),
    dir.join("attachments"),
    create_console_logger(),
  )
  .await
  .expect("reopen worker to verify persisted bookkeeping");
  let remaining_due = due_slots(&verify_worker, chrono::Utc::now())
    .await
    .expect("due slots");
  assert!(
    !remaining_due.contains(&BackupSlot::Daily),
    "real record_backup_run must have persisted the daily timestamp before shutdown closed DB: {remaining_due:?}"
  );
  let _ = verify_worker.close(Duration::from_secs(5)).await;
  assert!(worker.is_shutdown());
  let _ = std::fs::remove_dir_all(&dir);
}

/// B5: when all three slots are due, closing admission while slot 1 is
/// finishing prevents slots 2 and 3 from starting.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn schedule_due_loop_stops_between_slots_when_admission_closes() {
  use crate::core::db::DbWorker;
  use crate::core::logging::create_console_logger;
  use crate::features::backup::{slot_path, BackupGate};
  use std::time::Duration;

  let _serial = bookkeeping_test_lock().await;
  let dir = std::env::temp_dir().join(format!("rtwiki-schedule-b5-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&dir).expect("dir");
  let worker = Arc::new(
    DbWorker::start_blocking(
      dir.join("rtwiki.sqlite"),
      dir.join("attachments"),
      create_console_logger(),
    )
    .expect("worker"),
  );
  let gate = BackupGate::new();
  let schedule = start_backup_schedule(BackupScheduleOptions {
    data_dir: dir.clone(),
    worker: Arc::clone(&worker),
    logger: create_console_logger(),
    backup_gate: gate.clone(),
    check_interval: Some(Duration::from_secs(3_600)),
    kickoff: Some(Duration::from_secs(3_600)),
  })
  .expect("schedule");

  let (reached, release) = runner::install_bookkeeping_barrier(dir.clone());
  let run_handle = tokio::spawn(async move {
    schedule.run_due().await;
    schedule
  });

  // Slot 1 (`Daily`) completed its backup and paused at bookkeeping.
  tokio::time::timeout(Duration::from_secs(10), reached)
    .await
    .expect("slot 1 reached bookkeeping")
    .expect("reached signal");

  // Close admission between slot 1 and slot 2, then let slot 1 finish.
  gate.close_admission();
  release.send(()).expect("release slot 1 bookkeeping");

  let schedule = tokio::time::timeout(Duration::from_secs(10), run_handle)
    .await
    .expect("run_due finished")
    .expect("run_due joined");
  schedule.stop();
  assert!(schedule.wait_idle(Duration::from_secs(5)).await);

  assert!(
    slot_path(&dir, BackupSlot::Daily).is_file(),
    "first due slot must complete"
  );
  assert!(
    !slot_path(&dir, BackupSlot::Weekly).exists(),
    "second due slot must not start after admission closes between slots"
  );
  assert!(
    !slot_path(&dir, BackupSlot::Monthly).exists(),
    "third due slot must not start after admission closes between slots"
  );
  assert_eq!(gate.admitted_owners(), 0);

  let _ = worker.close(Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&dir);
}

/// F4: actual scheduled-backup contention against an admitted native restore
/// on an explicitly paired `(RestoreGate, BackupGate)`: scheduled backups
/// refuse while the native restore holds ownership and succeed once released.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheduled_backup_refuses_while_native_restore_is_admitted_and_runs_after_release() {
  use crate::core::db::DbWorker;
  use crate::core::logging::create_console_logger;
  use crate::features::backup::{slot_path, BackupGate, RestoreGate, RestoreOperation};
  use std::time::Duration;

  let dir = std::env::temp_dir().join(format!("rtwiki-schedule-f4-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&dir).expect("dir");
  let worker = Arc::new(
    DbWorker::start_blocking(
      dir.join("rtwiki.sqlite"),
      dir.join("attachments"),
      create_console_logger(),
    )
    .expect("worker"),
  );
  let restore_gate = RestoreGate::new();
  let backup_gate = BackupGate::with_restore_gate(restore_gate.clone());
  let schedule = start_backup_schedule(BackupScheduleOptions {
    data_dir: dir.clone(),
    worker: Arc::clone(&worker),
    logger: create_console_logger(),
    backup_gate: backup_gate.clone(),
    check_interval: Some(Duration::from_secs(3_600)),
    kickoff: Some(Duration::from_secs(3_600)),
  })
  .expect("schedule");

  // Admit a native restore on the paired RestoreGate.
  let operation = RestoreOperation::with_id(dir.clone(), "f4-native-restore".to_string());
  let _permit = restore_gate
    .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
    .expect("native restore admitted");

  schedule.run_due().await;
  assert!(
    !slot_path(&dir, BackupSlot::Daily).exists(),
    "scheduled daily backup must be refused while native restore is admitted"
  );
  assert!(
    !slot_path(&dir, BackupSlot::Weekly).exists(),
    "scheduled weekly backup must be refused while native restore is admitted"
  );
  assert!(
    !slot_path(&dir, BackupSlot::Monthly).exists(),
    "scheduled monthly backup must be refused while native restore is admitted"
  );
  assert_eq!(backup_gate.admitted_owners(), 0);

  // Release native restore ownership: scheduled backup now runs and completes.
  restore_gate.release_pre_acceptance(&operation);
  schedule.run_due().await;
  assert!(
    slot_path(&dir, BackupSlot::Daily).is_file(),
    "scheduled backup must succeed after native restore releases ownership"
  );
  assert_eq!(backup_gate.admitted_owners(), 0);

  schedule.stop();
  assert!(schedule.wait_idle(Duration::from_secs(5)).await);
  let _ = worker.close(Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&dir);
}

/// F4: competing in-flight scheduled-backup vs. native-restore contention on an
/// explicitly paired `(RestoreGate, BackupGate)`: while a scheduled backup is
/// still active in post-lease bookkeeping, a newly admitted native restore must
/// wait for the scheduled owner to exit before acquiring the backup lease, and
/// subsequent due slots (`Weekly`, `Monthly`) must be refused by the active
/// restore fence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_restore_waits_for_in_flight_scheduled_backup_before_acquiring_lease() {
  use crate::core::db::DbWorker;
  use crate::core::logging::create_console_logger;
  use crate::features::backup::{slot_path, BackupGate, RestoreGate, RestoreOperation};
  use std::time::Duration;

  let _serial = bookkeeping_test_lock().await;
  let dir = std::env::temp_dir().join(format!(
    "rtwiki-schedule-f4-inflight-{}",
    uuid::Uuid::new_v4()
  ));
  std::fs::create_dir_all(&dir).expect("dir");
  let worker = Arc::new(
    DbWorker::start_blocking(
      dir.join("rtwiki.sqlite"),
      dir.join("attachments"),
      create_console_logger(),
    )
    .expect("worker"),
  );
  let restore_gate = RestoreGate::new();
  let backup_gate = BackupGate::with_restore_gate(restore_gate.clone());
  let schedule = start_backup_schedule(BackupScheduleOptions {
    data_dir: dir.clone(),
    worker: Arc::clone(&worker),
    logger: create_console_logger(),
    backup_gate: backup_gate.clone(),
    check_interval: Some(Duration::from_secs(3_600)),
    kickoff: Some(Duration::from_secs(3_600)),
  })
  .expect("schedule");

  let (reached, release) = runner::install_bookkeeping_barrier(dir.clone());
  let run_handle = tokio::spawn(async move {
    schedule.run_due().await;
    schedule
  });

  // Slot 1 (`Daily`) finished VACUUM + publish, released the file lease, and
  // is holding its admitted owner guard inside `record_backup_run`.
  tokio::time::timeout(Duration::from_secs(10), reached)
    .await
    .expect("scheduled backup reached bookkeeping")
    .expect("reached signal");
  assert_eq!(backup_gate.admitted_owners(), 1);

  // Admit a competing native restore on the paired RestoreGate.
  let operation = RestoreOperation::with_id(dir.clone(), "f4-inflight-restore".to_string());
  let _permit = restore_gate
    .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
    .expect("native restore admitted while scheduled backup is in flight");

  // Restore drain must wait while the in-flight scheduled backup owner is active.
  assert!(
    !backup_gate
      .wait_owners_idle(Duration::from_millis(80))
      .await,
    "native restore must wait for the in-flight scheduled backup owner to finish"
  );

  // Release bookkeeping: owner exits cleanly and restore can acquire the lease.
  release.send(()).expect("release bookkeeping");
  assert!(
    backup_gate.wait_owners_idle(Duration::from_secs(5)).await,
    "in-flight scheduled backup owner must exit cleanly after bookkeeping releases"
  );
  let backup_lease = backup_gate
    .lock_after_interrupt(Duration::from_secs(5))
    .await
    .expect("native restore acquires backup lease once scheduled owner exits");

  let schedule = tokio::time::timeout(Duration::from_secs(10), run_handle)
    .await
    .expect("run_due finished")
    .expect("run_due joined");

  assert!(
    slot_path(&dir, BackupSlot::Daily).is_file(),
    "in-flight daily slot must complete cleanly"
  );
  assert!(
    !slot_path(&dir, BackupSlot::Weekly).exists(),
    "weekly slot must be refused while native restore holds ownership"
  );
  assert!(
    !slot_path(&dir, BackupSlot::Monthly).exists(),
    "monthly slot must be refused while native restore holds ownership"
  );
  assert_eq!(backup_gate.admitted_owners(), 0);

  let remaining_due = due_slots(&worker, chrono::Utc::now())
    .await
    .expect("due slots");
  assert!(
    !remaining_due.contains(&BackupSlot::Daily),
    "in-flight daily bookkeeping must have persisted before restore took over: {remaining_due:?}"
  );

  drop(backup_lease);
  restore_gate.release_pre_acceptance(&operation);
  schedule.stop();
  assert!(schedule.wait_idle(Duration::from_secs(5)).await);
  let _ = worker.close(Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&dir);
}
