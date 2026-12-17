use super::*;

// ---------------------------------------------------------------------------
// Backup slot settings (service level; execution is Phase 8)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn backup_slot_settings_shape_and_writes() {
  let fx = make_fixture();
  let defaults = settings_service::read_backup_settings(&fx.worker)
    .await
    .expect("read backup settings");
  assert_eq!(
    defaults.to_json(),
    json!({
      "slots": {
        "daily": {"enabled": true, "intervalHours": 24, "lastRunAt": null},
        "weekly": {"enabled": true, "intervalHours": 168, "lastRunAt": null},
        "monthly": {"enabled": true, "intervalHours": 720, "lastRunAt": null},
      }
    })
  );

  // Write round-trip through the service.
  let mut next = defaults.clone();
  next.slots[0].1.interval_hours = 12;
  next.slots[1].1.enabled = false;
  let written = settings_service::write_backup_settings(&fx.worker, next)
    .await
    .expect("write backup settings");
  assert_eq!(written.slots[0].1.interval_hours, 12);
  let reread = settings_service::read_backup_settings(&fx.worker)
    .await
    .expect("reread");
  assert_eq!(reread, written);

  // An out-of-range interval is refused and stores nothing.
  let mut bad = written.clone();
  bad.slots[2].1.interval_hours = 24 * 365 + 1;
  let err = settings_service::write_backup_settings(&fx.worker, bad)
    .await
    .expect_err("interval ceiling must refuse");
  assert!(matches!(err, SettingsError::Invalid(_)), "{err:?}");
  assert_eq!(
    settings_service::read_backup_settings(&fx.worker)
      .await
      .expect("reread"),
    written
  );

  // recordBackupRun stamps only the named slot with an ISO time.
  let stamped = settings_service::record_backup_run(&fx.worker, "daily")
    .await
    .expect("stamp");
  let daily = stamped.slot("daily").expect("daily");
  assert!(daily.last_run_at.is_some(), "{daily:?}");
  assert_eq!(stamped.slot("weekly").expect("weekly").last_run_at, None);
}
