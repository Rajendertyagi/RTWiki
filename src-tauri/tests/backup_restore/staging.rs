//! Phase 1 P1.1: the native restore validates the exact immutable staged
//! artifact it later consumes, under a backup lease that excludes RTWiki's own
//! slot writer.
//!
//! Every pause is a gate (a held lease, a channel inside the logger), never a
//! sleep.

use super::*;
use std::sync::mpsc;
use std::task::Poll;

/// Polls a future exactly once with a no-op waker: no timing, no executor.
fn poll_once<F: std::future::Future>(future: std::pin::Pin<&mut F>) -> Poll<F::Output> {
  let waker = std::task::Waker::noop();
  let mut cx = std::task::Context::from_waker(waker);
  future.poll(&mut cx)
}

// ---------------------------------------------------------------------------
// A logger that pauses the restore right after staging & validation
// ---------------------------------------------------------------------------

/// Holds the native restore at the `restore_maintenance_start` line -- after
/// the staged artifact was validated and written with the restored generation,
/// while the staged file is still on disk and the backup lease is held -- until
/// the test releases it.
struct MaintenanceStartGateLogger {
  entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
  release: Mutex<mpsc::Receiver<()>>,
}

impl MaintenanceStartGateLogger {
  fn new() -> (
    Arc<Self>,
    tokio::sync::oneshot::Receiver<()>,
    mpsc::Sender<()>,
  ) {
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = mpsc::channel();
    (
      Arc::new(Self {
        entered: Mutex::new(Some(entered_tx)),
        release: Mutex::new(release_rx),
      }),
      entered_rx,
      release_tx,
    )
  }
}

impl Logger for MaintenanceStartGateLogger {
  fn info(&self, _message: &str, context: LogContext<'_>) {
    let at_maintenance = context
      .iter()
      .any(|(key, value)| *key == "event" && *value == json!("restore_maintenance_start"));
    if !at_maintenance {
      return;
    }
    if let Some(entered) = self.entered.lock().expect("entered lock").take() {
      let _ = entered.send(());
      let _ = self.release.lock().expect("release lock").recv();
    }
  }

  fn warn(&self, _message: &str, _context: LogContext<'_>) {}

  fn error(&self, _message: &str, _context: LogContext<'_>) {}
}

// ---------------------------------------------------------------------------
// Reparse-point helpers
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn create_dir_junction(link: &Path, target: &Path) -> bool {
  std::process::Command::new("cmd")
    .args(["/C", "mklink", "/J"])
    .arg(link)
    .arg(target)
    .output()
    .map(|output| output.status.success())
    .unwrap_or(false)
}

#[cfg(unix)]
fn create_dir_junction(link: &Path, target: &Path) -> bool {
  std::os::unix::fs::symlink(target, link).is_ok()
}

fn remove_dir_junction(path: &Path) {
  #[cfg(windows)]
  {
    let _ = std::fs::remove_dir(path);
  }
  #[cfg(unix)]
  {
    let _ = std::fs::remove_file(path);
  }
}

/// Removes the reparse point before the fixture's temp directory is dropped.
struct JunctionGuard(PathBuf);

impl Drop for JunctionGuard {
  fn drop(&mut self) {
    remove_dir_junction(&self.0);
  }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// After validation the slot is replaced (bypassing the gate, as an outside
/// writer would): the restore must still write the validated staged bytes,
/// never the unvalidated replacement.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_paused_restore_keeps_the_validated_bytes_when_the_slot_is_replaced() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Original").await;
  let slot = take_backup(&fx).await;
  let original = std::fs::read(&slot).expect("slot bytes");
  insert_page(&fx.worker, "p2", "After").await;

  let replacement = fx.data_dir().join("replacement.sqlite");
  {
    let conn = Connection::open_with_flags(fx.database_path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
      .expect("live database");
    conn
      .execute(
        "VACUUM INTO ?1",
        [replacement.to_string_lossy().to_string()],
      )
      .expect("replacement database");
  }
  let replacement_bytes = std::fs::read(&replacement).expect("replacement bytes");
  assert_ne!(replacement_bytes, original);

  let (logger, entered, release) = MaintenanceStartGateLogger::new();
  let operation = spawn_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    logger,
    Arc::new(ShutdownIntent::new()),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    DEADLINE,
  );
  let restore = tokio::spawn(async move { operation.wait().await });
  entered
    .await
    .expect("the restore validated the staged copy");
  assert!(
    fx.data_dir().join(RESTORE_STAGING_FILENAME).is_file(),
    "the staged artifact exists while the restore is paused"
  );

  std::fs::write(&slot, &replacement_bytes).expect("replace the slot while paused");

  release.send(()).expect("resume the restore");
  let settlement = restore.await.expect("restore task");
  let _ = restore_gate().join_restore_task(DEADLINE).await;
  assert!(settlement.is_ok(), "{settlement:?}");
  // The validated bytes, not the replacement that appeared afterwards.
  assert_eq!(page_titles(&fx.database_path()), ["Original"]);
  // The slot stays intact: never consumed, never deleted.
  assert_eq!(std::fs::read(&slot).expect("slot"), replacement_bytes);
  assert!(
    !fx.data_dir().join(RESTORE_STAGING_FILENAME).exists(),
    "the staging file is cleaned up after a successful restore"
  );
}

/// While the restore holds the backup lease, a backup cannot even get past its
/// first await.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_backup_can_start_while_the_restore_holds_the_backup_lease() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  let slot = take_backup(&fx).await;
  let slot_bytes = std::fs::read(&slot).expect("slot bytes");

  let (logger, entered, release) = MaintenanceStartGateLogger::new();
  let operation = spawn_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    logger,
    Arc::new(ShutdownIntent::new()),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    DEADLINE,
  );
  let restore = tokio::spawn(async move { operation.wait().await });
  entered.await.expect("the restore holds the lease");

  let acquire = backup_gate().acquire();
  tokio::pin!(acquire);
  assert!(
    matches!(poll_once(acquire.as_mut()), Poll::Pending),
    "the restore must hold the backup lease during validation and maintenance"
  );

  let data_dir = fx.data_dir();
  let backup_logger = shared_logger(&fx.logger);
  let outcome = run_backup(
    Arc::clone(&fx.worker),
    data_dir,
    BackupSlot::Daily,
    backup_logger,
  )
  .await
  .expect("backup call");
  assert!(
    matches!(
      outcome,
      BackupOutcome::Err {
        reason: rtwiki_lib::features::backup::BackupFailure::Unavailable,
        ..
      }
    ),
    "a backup must be refused while the restore holds the lease: {outcome:?}"
  );

  release.send(()).expect("resume the restore");
  let settlement = restore.await.expect("restore task");
  let _ = restore_gate().join_restore_task(DEADLINE).await;
  assert!(settlement.is_ok(), "{settlement:?}");
  assert_eq!(
    std::fs::read(&slot).expect("slot"),
    slot_bytes,
    "the backup slot was never replaced"
  );
}

/// A running VACUUM is interrupted and drained before the restore validates.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_active_vacuum_is_interrupted_and_drained_before_validation() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let conn = Connection::open_in_memory().expect("memory db");
  conn
    .execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);")
    .expect("fixture");
  let handle = conn.get_interrupt_handle();
  let activity = backup_gate().vacuum_activity();
  let interrupt = backup_gate().install_interrupt(handle);
  let vacuum = std::thread::spawn(move || {
    let result = conn.query_row(
      "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000000000)
       SELECT count(*) FROM c",
      [],
      |row| row.get::<_, i64>(0),
    );
    drop(interrupt);
    drop(activity);
    result
  });

  let settlement = run_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    DEADLINE,
  )
  .await;

  backup_gate().interrupt();
  let vacuum_result = vacuum.join().expect("vacuum thread");
  assert!(
    matches!(
      vacuum_result,
      Err(rusqlite::Error::SqliteFailure(code, _))
        if code.code == rusqlite::ErrorCode::OperationInterrupted
    ),
    "the VACUUM was interrupted: {vacuum_result:?}"
  );
  assert!(
    settlement.is_ok(),
    "the restore proceeded only after the VACUUM drained: {settlement:?}"
  );
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

/// A VACUUM that will not stop refuses the restore without closing or modifying
/// the live database.
#[tokio::test]
async fn a_stuck_vacuum_refuses_the_restore_without_moving_the_live_database() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  let live_before = std::fs::read(fx.database_path()).expect("live bytes");

  let _vacuum = backup_gate().vacuum_activity();
  let settlement = run_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    Duration::from_millis(100),
  )
  .await;

  assert!(
    matches!(
      settlement,
      RestoreSettlement::Finished(RestoreOutcome::Err(_))
    ),
    "expected the vacuum wait to run out: {settlement:?}"
  );
  assert!(!fx.worker.is_shutdown(), "the database was never closed");
  assert_eq!(
    std::fs::read(fx.database_path()).expect("live bytes"),
    live_before,
    "the live database was not modified"
  );
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
  assert!(!fx.data_dir().join(RESTORE_STAGING_FILENAME).exists());
}

#[tokio::test]
async fn a_missing_backup_is_refused_and_leaves_no_staging_file() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let settlement = run_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    DEADLINE,
  )
  .await;
  match &settlement {
    RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail, ..
    })) => assert!(detail.contains("does not exist"), "{detail}"),
    other => panic!("expected missing-file refusal: {other:?}"),
  }
  assert!(!fx.data_dir().join(RESTORE_STAGING_FILENAME).exists());
  assert!(!fx.worker.is_shutdown());
}

#[tokio::test]
async fn a_corrupt_backup_is_refused_after_staging_and_leaves_no_staging_file() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let backups = fx.data_dir().join("backups");
  std::fs::create_dir_all(&backups).expect("backups");
  std::fs::write(backups.join("rtwiki-backup-daily"), b"not a database").expect("slot");
  let settlement = run_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    DEADLINE,
  )
  .await;
  match &settlement {
    RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail, ..
    })) => assert!(detail.contains("NotADatabase"), "{detail}"),
    other => panic!("expected corrupt-backup refusal: {other:?}"),
  }
  assert!(!fx.data_dir().join(RESTORE_STAGING_FILENAME).exists());
  assert!(!fx.worker.is_shutdown(), "the database was never closed");
}

#[tokio::test]
async fn a_traversing_backup_name_is_refused_before_any_staging() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let settlement = run_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "../rtwiki.sqlite".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    DEADLINE,
  )
  .await;
  assert!(
    matches!(
      settlement,
      RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::AdmissionClosed))
    ),
    "expected pre-acceptance refusal for path traversal: {settlement:?}"
  );
  assert!(
    ledger_restore_status(&fx.data_dir(), None).is_none(),
    "path traversal is refused before writing any durable acceptance row"
  );
  assert!(!fx.data_dir().join(RESTORE_STAGING_FILENAME).exists());
  assert!(!fx.worker.is_shutdown());
}

/// A reparse point turning `data/backups` into somewhere else is refused at
/// the filesystem boundary, even though the bare filename itself is legal.
#[tokio::test]
async fn a_backups_directory_reparse_point_redirecting_outside_is_refused() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let outside = fx.base.join("outside-backups");
  std::fs::create_dir_all(&outside).expect("outside");
  std::fs::write(outside.join("rtwiki-backup-daily"), b"not a database").expect("candidate");
  let backups = fx.data_dir().join("backups");
  if !create_dir_junction(&backups, &outside) {
    return;
  }
  let _junction = JunctionGuard(backups.clone());

  let settlement = run_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    DEADLINE,
  )
  .await;
  match &settlement {
    RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail, ..
    })) => assert!(detail.contains("outside backups/"), "{detail}"),
    other => panic!("expected reparse-point refusal: {other:?}"),
  }
  assert!(!fx.data_dir().join(RESTORE_STAGING_FILENAME).exists());
  assert!(!fx.worker.is_shutdown());
}

/// A reparse point planted at the staging name is refused instead of written
/// through.
#[tokio::test]
async fn a_reparse_point_at_the_staging_name_is_refused() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  let outside = fx.base.join("outside-staging");
  std::fs::create_dir_all(&outside).expect("outside");
  let staging = fx.data_dir().join(RESTORE_STAGING_FILENAME);
  if !create_dir_junction(&staging, &outside) {
    return;
  }
  let _junction = JunctionGuard(staging);

  let settlement = run_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    DEADLINE,
  )
  .await;
  match &settlement {
    RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail, ..
    })) => assert!(detail.contains("reparse point"), "{detail}"),
    other => panic!("expected a staging refusal: {other:?}"),
  }
  assert!(
    std::fs::read_dir(&outside)
      .expect("outside")
      .next()
      .is_none(),
    "nothing was written through the reparse point"
  );
  assert!(!fx.worker.is_shutdown());
}
