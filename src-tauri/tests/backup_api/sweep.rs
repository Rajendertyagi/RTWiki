use super::*;

#[tokio::test]
async fn sweep_removes_every_partial_and_leaves_real_backups_alone() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  std::fs::create_dir_all(fx.backups_dir()).expect("backups dir");
  std::fs::write(
    partial_path_for(&fx.data_dir(), BackupSlot::Daily),
    "incomplete",
  )
  .expect("daily");
  std::fs::write(
    partial_path_for(&fx.data_dir(), BackupSlot::Weekly),
    "incomplete",
  )
  .expect("weekly");
  let keep = backup_of(&fx, BackupSlot::Monthly);
  std::fs::write(&keep, "a real backup").expect("real slot");

  let removed =
    sweep_partial_backups(&fx.data_dir(), shared_logger(&fx.logger).as_ref()).expect("sweep");
  assert_eq!(removed, 2);
  assert!(!partial_path_for(&fx.data_dir(), BackupSlot::Daily).exists());
  assert!(!partial_path_for(&fx.data_dir(), BackupSlot::Weekly).exists());
  assert_eq!(
    std::fs::read_to_string(&keep).expect("kept"),
    "a real backup"
  );
  assert_eq!(fx.logger.count("info", "backup_sweep"), 1);
}

#[tokio::test]
async fn sweep_of_a_missing_directory_returns_zero() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  // No backups/ directory yet: nothing to sweep, no error.
  assert_eq!(
    sweep_partial_backups(&fx.data_dir(), shared_logger(&fx.logger).as_ref()).expect("missing dir"),
    0
  );
  // The empty data directory callers use in a default test instance.
  assert_eq!(
    sweep_partial_backups(Path::new(""), shared_logger(&fx.logger).as_ref()).expect("empty"),
    0
  );
}

#[tokio::test]
async fn listing_reports_every_slot_including_absent_ones() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  take_backup(&fx, BackupSlot::Weekly).await;

  let listed = list_backups(&fx.data_dir());
  let names: Vec<&str> = listed.iter().map(|file| file.slot.as_str()).collect();
  assert_eq!(names, BACKUP_SLOTS);
  assert_eq!(
    listed
      .iter()
      .find(|f| f.slot == BackupSlot::Daily)
      .unwrap()
      .byte_size,
    None
  );
  let weekly = listed
    .iter()
    .find(|f| f.slot == BackupSlot::Weekly)
    .unwrap();
  assert!(weekly.byte_size.unwrap() > 0);
  assert_eq!(weekly.filename, "rtwiki-backup-weekly");
  assert!(weekly.modified_at.is_some());
}

#[tokio::test]
async fn the_backup_is_the_database_only_and_never_contains_logs() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  // Logs live beside `data/`, not inside it, but assert the invariant on the
  // bytes: a marker written to the log must not appear in any backup.
  let logs = fx.base.join("logs");
  std::fs::create_dir_all(&logs).expect("logs dir");
  std::fs::write(logs.join("rtwiki.log"), "LOG-MARKER-MUST-NOT-BE-BACKED-UP").expect("log");

  let (path, _) = take_backup(&fx, BackupSlot::Daily).await;
  let bytes = std::fs::read(&path).expect("backup bytes");
  assert!(
    !bytes
      .windows(b"LOG-MARKER-MUST-NOT-BE-BACKED-UP".len())
      .any(|window| window == b"LOG-MARKER-MUST-NOT-BE-BACKED-UP"),
    "logs are excluded from backups"
  );
  // One file per slot, no directory of extras.
  let entries: Vec<_> = std::fs::read_dir(fx.backups_dir())
    .expect("backups dir")
    .flatten()
    .map(|entry| entry.file_name().to_string_lossy().into_owned())
    .collect();
  assert_eq!(entries, ["rtwiki-backup-daily"]);
}
