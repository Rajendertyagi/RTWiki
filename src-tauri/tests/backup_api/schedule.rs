use super::*;

// ---------------------------------------------------------------------------
// Due slots (tests/backup-service.test.ts + tests/backup-schedule.test.ts)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn due_slots_treat_never_taken_as_due_and_disabled_as_not() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  assert_eq!(
    due_slots(&fx.worker, chrono::Utc::now())
      .await
      .expect("due"),
    vec![BackupSlot::Daily, BackupSlot::Weekly, BackupSlot::Monthly]
  );

  write_settings(
    &fx.worker,
    settings_with(
      slot_settings(false, 24, None),
      slot_settings(true, 168, None),
      slot_settings(true, 720, None),
    ),
  )
  .await;
  assert_eq!(
    due_slots(&fx.worker, chrono::Utc::now())
      .await
      .expect("due"),
    vec![BackupSlot::Weekly, BackupSlot::Monthly]
  );
}

#[tokio::test]
async fn a_missed_run_is_caught_up_exactly_once() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  // Three days closed: the daily is overdue by three days, but there is one
  // daily slot, so one backup -- not three identical files.
  let three_days_ago = (chrono::Utc::now() - chrono::Duration::days(3))
    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
    .to_string();
  write_settings(
    &fx.worker,
    settings_with(
      slot_settings(true, 24, Some(&three_days_ago)),
      slot_settings(true, 168, Some(&three_days_ago)),
      slot_settings(true, 720, Some(&three_days_ago)),
    ),
  )
  .await;
  assert_eq!(
    due_slots(&fx.worker, chrono::Utc::now())
      .await
      .expect("due"),
    vec![BackupSlot::Daily]
  );
}

// ---------------------------------------------------------------------------
// Scheduler (tests/backup-schedule.test.ts)
// ---------------------------------------------------------------------------

fn start_schedule(fx: &Fixture, check_interval: Duration, kickoff: Duration) -> BackupSchedule {
  let mut options =
    BackupScheduleOptions::new(fx.data_dir(), fx.worker.clone(), shared_logger(&fx.logger));
  options.check_interval = Some(check_interval);
  options.kickoff = Some(kickoff);
  start_backup_schedule(options).expect("schedule starts")
}

#[tokio::test]
async fn the_overlap_guard_runs_one_backup_for_many_triggers() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  only_daily_due(&fx.worker).await;
  let schedule = start_schedule(&fx, Duration::from_secs(3_600), Duration::from_secs(3_600));

  // Twelve triggers in one tick: the first holds the gate; the rest join it.
  tokio::join!(
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due()
  );

  assert_eq!(fx.logger.count("info", "backup_written"), 1);
  assert!(backup_of(&fx, BackupSlot::Daily).exists());
}

#[tokio::test]
async fn the_overlap_guard_is_released_after_success_and_can_run_again() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  only_daily_due(&fx.worker).await;
  let schedule = start_schedule(&fx, Duration::from_secs(3_600), Duration::from_secs(3_600));

  schedule.run_due().await;
  assert_eq!(fx.logger.count("info", "backup_written"), 1);
  assert_eq!(
    due_slots(&fx.worker, chrono::Utc::now())
      .await
      .expect("due"),
    Vec::<BackupSlot>::new(),
    "a successful run stamps the slot"
  );

  // The next day's check: make it due again; the guard must not still be held.
  only_daily_due(&fx.worker).await;
  schedule.run_due().await;
  assert_eq!(fx.logger.count("info", "backup_written"), 2);
}

#[tokio::test]
async fn a_failed_backup_stays_due_and_does_not_wedge_the_schedule() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  only_daily_due(&fx.worker).await;
  let schedule = start_schedule(&fx, Duration::from_secs(3_600), Duration::from_secs(3_600));

  // A failure with no exception: `backups/` replaced by a file, so the
  // service reports `unavailable` and returns rather than throwing.
  let _ = std::fs::remove_dir_all(fx.backups_dir());
  std::fs::write(fx.backups_dir(), "not a directory").expect("backups as file");
  schedule.run_due().await;
  assert_eq!(fx.logger.count("info", "backup_written"), 0);
  assert_eq!(fx.logger.count("warn", "backup_scheduled_failed"), 1);
  assert_eq!(
    read_settings(&fx.worker).await.slots[0].1.last_run_at,
    None,
    "a failed backup is never stamped, so it stays due for retry"
  );

  // Put it back: still due, guard released, next run succeeds.
  std::fs::remove_file(fx.backups_dir()).expect("remove file");
  std::fs::create_dir_all(fx.backups_dir()).expect("recreate dir");
  schedule.run_due().await;
  assert_eq!(fx.logger.count("info", "backup_written"), 1);
  assert!(read_settings(&fx.worker).await.slots[0]
    .1
    .last_run_at
    .is_some());
}

#[tokio::test]
async fn the_kickoff_timer_runs_due_slots_and_stamps_them() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  only_daily_due(&fx.worker).await;
  let schedule = start_schedule(&fx, Duration::from_millis(50), Duration::from_millis(10));

  timeout(TIMEOUT, async {
    loop {
      if backup_of(&fx, BackupSlot::Daily).exists() {
        break;
      }
      tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // The stamp follows the file write; wait for the whole run to settle.
    loop {
      if read_settings(&fx.worker).await.slots[0]
        .1
        .last_run_at
        .is_some()
      {
        break;
      }
      tokio::time::sleep(Duration::from_millis(5)).await;
    }
  })
  .await
  .expect("scheduled backup ran");
  schedule.stop();

  // Later checks have nothing due, so no second backup.
  let written = fx.logger.count("info", "backup_written");
  tokio::time::sleep(Duration::from_millis(120)).await;
  assert_eq!(fx.logger.count("info", "backup_written"), written);
}

#[tokio::test]
async fn stop_cancels_the_timers() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  only_daily_due(&fx.worker).await;
  let schedule = start_schedule(&fx, Duration::from_millis(20), Duration::from_millis(40));
  schedule.stop();
  tokio::time::sleep(Duration::from_millis(120)).await;
  assert!(!backup_of(&fx, BackupSlot::Daily).exists());
  assert_eq!(fx.logger.count("info", "backup_written"), 0);
}

#[tokio::test]
async fn no_schedule_without_a_data_directory() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let mut options =
    BackupScheduleOptions::new(PathBuf::new(), fx.worker.clone(), shared_logger(&fx.logger));
  options.check_interval = Some(Duration::from_secs(1));
  options.kickoff = Some(Duration::from_secs(1));
  assert!(start_backup_schedule(options).is_none());
}
