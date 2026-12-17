use super::rollback::*;
use super::*;

// ---------------------------------------------------------------------------
// The swap
// ---------------------------------------------------------------------------

#[tokio::test]
async fn restore_moves_the_database_and_its_wal_sidecars_aside() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let ops = RecordingOps::new();
  let now = chrono::DateTime::parse_from_rfc3339("2026-12-16T12:34:56.789Z")
    .expect("timestamp")
    .with_timezone(&chrono::Utc);
  let outcome = perform_restore_with(
    &fx.worker,
    &fx.data_dir(),
    "rtwiki-backup-daily",
    shared_logger(&fx.logger),
    now,
    &ops,
    DEADLINE,
  )
  .await;
  let RestoreOutcome::Ok {
    pre_restore_path: preserved,
  } = outcome
  else {
    panic!("expected success: {outcome:?}");
  };
  assert_eq!(preserved, pre_restore_path(&fx.data_dir(), now));

  let renamed: Vec<(PathBuf, PathBuf)> = ops.renamed.lock().expect("renames").clone();
  let suffixes: Vec<String> = renamed
    .iter()
    .map(|(from, to)| {
      let from = from.to_string_lossy();
      let suffix = if from.ends_with("-wal") {
        "-wal"
      } else if from.ends_with("-shm") {
        "-shm"
      } else {
        ""
      };
      assert!(
        to.to_string_lossy().contains("rtwiki.pre-restore-"),
        "moved under the pre-restore base name: {to:?}"
      );
      suffix.to_string()
    })
    .collect();
  assert_eq!(suffixes, ["", "-wal", "-shm"]);
  assert!(preserved.exists());
  // The restored database serves the backup's content.
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

#[tokio::test]
async fn a_second_restore_of_the_same_slot_is_possible() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let first = perform_restore(
    &fx.worker,
    &fx.data_dir(),
    "rtwiki-backup-daily",
    shared_logger(&fx.logger),
    chrono::Utc::now(),
  )
  .await;
  assert!(first.is_ok(), "{first:?}");

  // A fresh worker stands in for the process Bun's user restarts.
  let worker = Arc::new(
    DbWorker::start_blocking(
      fx.database_path(),
      fx.data_dir().join("attachments"),
      shared_logger(&fx.logger),
    )
    .expect("reopen"),
  );
  let second = perform_restore(
    &worker,
    &fx.data_dir(),
    "rtwiki-backup-daily",
    shared_logger(&fx.logger),
    chrono::Utc::now(),
  )
  .await;
  assert!(second.is_ok(), "{second:?}");
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}
