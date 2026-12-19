use super::helpers::*;
use super::*;

// ---------------------------------------------------------------------------
// Directions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bun_backup_is_validated_and_restored_by_rust() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  seed_workspace(&fx.worker).await;

  // The production Bun backup service on the Rust-made database.
  let (code, payload) = run_bun("backup", &fx.data_dir());
  assert_eq!(code, 0, "{payload}");
  assert_eq!(payload["backup"]["ok"], json!(true), "{payload}");
  assert_migrations_recognised(&payload);
  let backup = fx.backup_path();
  assert!(backup.exists());

  // The expected content is the backup itself (a clean single file).
  let expected = fingerprint(&backup);

  // The production Rust restore path validates, closes, swaps and keeps the
  // slot.
  let outcome = perform_restore(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    logger(),
    chrono::Utc::now(),
  )
  .await;
  assert!(outcome.is_ok(), "{outcome:?}");
  assert!(backup.exists(), "the backup is copied, never consumed");

  let actual = fingerprint(&fx.database_path());
  assert_eq!(actual, expected, "every row survived the restore");
}

#[tokio::test]
async fn rust_backup_is_validated_and_restored_by_bun() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  seed_workspace(&fx.worker).await;

  // The production Rust backup service.
  let backup = match create_backup(
    &fx.worker,
    &fx.data_dir(),
    BackupSlot::Daily,
    logger().as_ref(),
  )
  .await
  {
    Ok(BackupOutcome::Ok { path, .. }) => path,
    other => panic!("backup failed: {other:?}"),
  };
  let expected = fingerprint(&backup);

  // Change the wiki after the backup, so the Bun restore is visibly a
  // rollback rather than a no-op.
  exec(
    &fx.worker,
    "UPDATE pages SET title = 'Changed' WHERE id = 'p1';
     UPDATE settings SET value = '\"minimize\"' WHERE key = 'desktop.closeBehavior';",
  )
  .await;
  let close = fx.worker.close(Duration::from_secs(5)).await;
  assert!(close.closed, "{close:?}");

  // The production Bun validation and restore on the same data directory.
  let (code, payload) = run_bun("restore", &fx.data_dir());
  assert_eq!(code, 0, "{payload}");
  assert_eq!(payload["validation"]["ok"], json!(true), "{payload}");
  assert_eq!(payload["restore"]["ok"], json!(true), "{payload}");
  assert_migrations_recognised(&payload);
  assert_eq!(
    payload["fingerprint"], expected,
    "every row survived the Bun restore"
  );
}
