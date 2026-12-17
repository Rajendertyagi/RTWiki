use super::*;

// ---------------------------------------------------------------------------
// Crash recovery
// ---------------------------------------------------------------------------

#[tokio::test]
async fn crash_recovery_replays_the_leftover_wal_and_sweeps_a_partial_backup() {
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Committed before the crash").await;
  let wal = PathBuf::from(format!("{}-wal", fx.database_path().display()));
  assert!(
    std::fs::metadata(&wal).expect("wal exists").len() > 0,
    "the fixture must really have a non-empty -wal"
  );

  // A crash snapshot: copy the main file and its WAL while the connection is
  // still open (a power cut leaves exactly this pair), into a fresh folder.
  let crashed = fx.base.join("crashed");
  std::fs::create_dir_all(crashed.join("data")).expect("crash dir");
  let crashed_db = crashed.join("data").join("rtwiki.sqlite");
  std::fs::copy(fx.database_path(), &crashed_db).expect("copy db");
  std::fs::copy(&wal, PathBuf::from(format!("{}-wal", crashed_db.display()))).expect("copy wal");
  // A crashed backup and a crashed run's marker.
  std::fs::create_dir_all(crashed.join("data").join("backups")).expect("backups");
  std::fs::write(
    partial_path_for(&crashed.join("data"), BackupSlot::Weekly),
    "incomplete",
  )
  .expect("partial");
  markers::create_clean_exit_marker(&crashed.join("data"));

  // Next start: the worker opens the database and SQLite replays the WAL.
  let logger = RecordingLogger::default();
  let worker = Arc::new(
    DbWorker::start_blocking(
      crashed_db.clone(),
      crashed.join("data").join("attachments"),
      shared_logger(&logger),
    )
    .expect("recovered worker starts"),
  );
  assert_eq!(
    page_count(&worker).await,
    1,
    "committed WAL frames are recovered"
  );

  // The lifecycle reports the unclean run and sweeps the partial backup.
  let options = LifecycleOptions::new(
    crashed.join("data"),
    worker.clone(),
    shared_logger(&logger),
    "127.0.0.1",
    free_port(),
  );
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { report, .. } = outcome else {
    panic!("expected start");
  };
  assert!(report.previous_run_unclean);
  assert_eq!(report.partial_backups_removed, 1);
  assert!(!partial_path_for(&crashed.join("data"), BackupSlot::Weekly).exists());

  let _ = worker.close(Duration::from_secs(5)).await;
}
