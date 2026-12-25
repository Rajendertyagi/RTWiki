use super::io::*;
use super::stage_hooks::*;
use super::*;
use crate::core::logging::{LogContext, Logger};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Captures every event as `level|message|key=value â€¦`.
#[derive(Clone, Default)]
struct CapturingLogger {
  events: Arc<Mutex<Vec<String>>>,
}

impl CapturingLogger {
  fn events(&self) -> Vec<String> {
    self.events.lock().expect("log lock").clone()
  }
}

impl Logger for CapturingLogger {
  fn info(&self, _message: &str, _context: LogContext<'_>) {}
  fn warn(&self, _message: &str, _context: LogContext<'_>) {}
  fn error(&self, message: &str, context: LogContext<'_>) {
    let fields = context
      .iter()
      .map(|(key, value)| format!("{key}={value}"))
      .collect::<Vec<_>>()
      .join(" ");
    self
      .events
      .lock()
      .expect("log lock")
      .push(format!("error|{message}|{fields}"));
  }
}

#[test]
fn quick_check_failure_carries_the_detail_of_each_failure() {
  assert_eq!(quick_check_failure(Ok(true)), None);

  let (detail, code) = quick_check_failure(Ok(false)).expect("a non-ok row fails");
  assert!(detail.contains("quick_check"), "{detail}");
  assert_eq!(code, None);

  let (detail, code) =
    quick_check_failure(Err(rusqlite::Error::InvalidQuery)).expect("a throw fails");
  assert!(!detail.is_empty(), "the SQLite message is the detail");
  assert_eq!(code, None);

  let disk_full =
    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL), None);
  let (_, code) = quick_check_failure(Err(disk_full)).expect("a full disk fails");
  assert_eq!(code, Some("SQLITE_FULL"));
}

#[test]
fn a_quick_check_failure_is_logged_with_its_detail() {
  let logger = CapturingLogger::default();
  let (detail, code) = quick_check_failure(Ok(false)).expect("fails");
  log_backup_failure(&logger, BackupSlot::Daily, &detail, code);
  let events = logger.events();
  assert_eq!(events.len(), 1, "{events:?}");
  assert!(events[0].contains("error|Backup failed|"), "{events:?}");
  assert!(events[0].contains("event=\"backup_failed\""), "{events:?}");
  assert!(events[0].contains("quick_check"), "{events:?}");
}

#[test]
fn a_rename_failure_is_logged_with_its_detail() {
  let logger = CapturingLogger::default();
  let outcome = rename_failure(
    &logger,
    BackupSlot::Weekly,
    std::io::Error::new(std::io::ErrorKind::PermissionDenied, "sharing violation"),
  );
  match outcome {
    BackupOutcome::Err { reason, detail } => {
      assert_eq!(reason, BackupFailure::WriteFailed);
      let detail = detail.expect("detail");
      assert!(detail.contains("sharing violation"), "{detail}");
    }
    other => panic!("expected a write failure: {other:?}"),
  }
  let events = logger.events();
  assert_eq!(events.len(), 1, "{events:?}");
  assert!(events[0].contains("error|Backup failed|"), "{events:?}");
  assert!(events[0].contains("event=\"backup_failed\""), "{events:?}");
  assert!(events[0].contains("sharing violation"), "{events:?}");
}

#[test]
fn transient_rename_errors_are_only_sharing_violations_and_access_denials() {
  use std::io::{Error, ErrorKind};

  assert!(is_transient_rename_error(&Error::from(
    ErrorKind::PermissionDenied
  )));
  assert!(!is_transient_rename_error(&Error::from(
    ErrorKind::NotFound
  )));
  assert!(!is_transient_rename_error(&Error::from(
    ErrorKind::InvalidInput
  )));

  #[cfg(windows)]
  {
    // Access denied, sharing violation, lock violation: a held-open target.
    for code in [5, 32, 33] {
      assert!(
        is_transient_rename_error(&Error::from_raw_os_error(code)),
        "os error {code} is transient"
      );
    }
    // A permanent code: file not found and invalid parameter are never
    // retried.
    for code in [2, 87] {
      assert!(
        !is_transient_rename_error(&Error::from_raw_os_error(code)),
        "os error {code} is permanent"
      );
    }
  }
}

#[test]
fn retry_rename_retries_a_transient_error_until_it_succeeds() {
  let calls = std::cell::Cell::new(0);
  retry_rename(5, Duration::ZERO, || {
    calls.set(calls.get() + 1);
    if calls.get() < 3 {
      Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
    } else {
      Ok(())
    }
  })
  .expect("the third attempt succeeds");
  assert_eq!(calls.get(), 3);
}

#[test]
fn retry_rename_fails_at_once_on_not_found() {
  let calls = std::cell::Cell::new(0);
  let started = std::time::Instant::now();
  let error = retry_rename(5, Duration::from_secs(1), || {
    calls.set(calls.get() + 1);
    Err(std::io::Error::from(std::io::ErrorKind::NotFound))
  })
  .expect_err("not found is permanent");
  assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
  assert_eq!(calls.get(), 1, "a single attempt");
  assert!(
    started.elapsed() < Duration::from_secs(1),
    "no retry delay was slept"
  );
}

#[test]
fn retry_rename_does_not_retry_a_permanent_error() {
  let calls = std::cell::Cell::new(0);
  let error = retry_rename(5, Duration::ZERO, || {
    calls.set(calls.get() + 1);
    Err(std::io::Error::from(std::io::ErrorKind::InvalidInput))
  })
  .expect_err("invalid input is permanent");
  assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
  assert_eq!(calls.get(), 1);
}

async fn stage_test_lock() -> tokio::sync::MutexGuard<'static, ()> {
  static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
  LOCK
    .get_or_init(|| tokio::sync::Mutex::new(()))
    .lock()
    .await
}

async fn assert_caller_cancellation_holds_lease_at_stage(stage: BackupStageHook) {
  use crate::core::logging::create_console_logger;

  let _serial = stage_test_lock().await;
  let dir = std::env::temp_dir().join(format!("rtwiki-cancel-stage-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&dir).expect("data dir");
  let worker = Arc::new(
    DbWorker::start_blocking(
      dir.join("rtwiki.sqlite"),
      dir.join("attachments"),
      create_console_logger(),
    )
    .expect("worker"),
  );
  let gate = BackupGate::new();
  let slot = BackupSlot::Daily;
  let target = slot_path(&dir, slot);
  let partial = partial_path_for(&dir, slot);

  if stage == BackupStageHook::PartialCleanup {
    // Force rename_with_retry to fail deterministically so execution enters
    // synchronous partial-file cleanup under the exclusive lease.
    std::fs::create_dir_all(&target).expect("blocking target dir");
  }

  let (reached, release) = install_stage_barrier(stage, dir.clone());
  let caller = tokio::spawn(run_backup_on(
    gate.clone(),
    Arc::clone(&worker),
    dir.clone(),
    slot,
    create_console_logger(),
  ));

  tokio::time::timeout(Duration::from_secs(10), reached)
    .await
    .expect("blocking task reached stage")
    .expect("stage signal");

  // Cancel the caller future while the blocking body is mid-stage.
  caller.abort();
  let _ = caller.await;

  assert_eq!(
    gate.admitted_owners(),
    1,
    "caller cancellation mid-stage must not release admitted owner"
  );
  assert!(
    !gate.wait_idle(Duration::from_millis(20)).await,
    "caller cancellation mid-stage must not release the exclusive backup lease"
  );
  if stage == BackupStageHook::PartialCleanup {
    assert!(
      partial.exists(),
      "partial file must still exist while paused before cleanup"
    );
  }

  release.send(()).expect("release stage barrier");
  assert!(
    gate.wait_owners_idle_passive(Duration::from_secs(10)).await,
    "independent owner must finish cleanly after release"
  );
  assert!(
    gate.wait_idle(Duration::from_millis(50)).await,
    "exclusive lease must be released once the blocking body completes"
  );
  assert!(
    !partial.exists(),
    "partial file must not remain after completion"
  );
  if stage == BackupStageHook::PartialCleanup {
    assert!(target.is_dir(), "failed rename leaves target untouched");
  } else {
    assert!(target.is_file(), "completed backup slot file must exist");
  }

  let _ = worker.close(Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn caller_cancellation_during_vacuum_retains_lease_until_completion() {
  assert_caller_cancellation_holds_lease_at_stage(BackupStageHook::Vacuum).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn caller_cancellation_during_quick_check_retains_lease_until_completion() {
  assert_caller_cancellation_holds_lease_at_stage(BackupStageHook::QuickCheck).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn caller_cancellation_during_rename_retains_lease_until_completion() {
  assert_caller_cancellation_holds_lease_at_stage(BackupStageHook::Rename).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn caller_cancellation_during_partial_cleanup_retains_lease_until_cleanup_finishes() {
  assert_caller_cancellation_holds_lease_at_stage(BackupStageHook::PartialCleanup).await;
}

/// F4: prove caller cancellation after SQLite starts `VACUUM INTO` and
/// creates `.partial` still retains the exclusive lease and owner count
/// until the blocking task finishes cleanly. A post-VACUUM `QuickCheck`
/// barrier deterministically holds the blocking task before publication so
/// mid-flight assertions remain race-free regardless of disk speed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn caller_cancellation_after_vacuum_starts_retains_lease_until_completion() {
  use crate::core::logging::create_console_logger;

  let _serial = stage_test_lock().await;
  let dir = std::env::temp_dir().join(format!("rtwiki-cancel-live-vac-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&dir).expect("data dir");
  let worker = Arc::new(
    DbWorker::start_blocking(
      dir.join("rtwiki.sqlite"),
      dir.join("attachments"),
      create_console_logger(),
    )
    .expect("worker"),
  );
  // Seed ~64 MB of filler rows so SQLite's `VACUUM INTO` stays actively
  // executing after creating `.partial`.
  worker
    .submit(|conn| {
      conn.execute_batch(
        "CREATE TABLE filler (id INTEGER PRIMARY KEY, blob BLOB);
         INSERT INTO filler(blob)
         SELECT zeroblob(65536) FROM (
           WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1024)
           SELECT x FROM c
         );",
      )?;
      Ok(())
    })
    .await
    .expect("seed filler");

  let gate = BackupGate::new();
  let slot = BackupSlot::Daily;
  let target = slot_path(&dir, slot);
  let partial = partial_path_for(&dir, slot);
  let (reached_post_vacuum, release_post_vacuum) =
    install_stage_barrier(BackupStageHook::QuickCheck, dir.clone());

  let caller = tokio::spawn(run_backup_on(
    gate.clone(),
    Arc::clone(&worker),
    dir.clone(),
    slot,
    create_console_logger(),
  ));

  // Wait until SQLite has created `.partial` inside `VACUUM INTO`.
  let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
  while !partial.exists() {
    assert!(
      tokio::time::Instant::now() < deadline,
      "SQLite VACUUM INTO never created .partial"
    );
    tokio::time::sleep(Duration::from_millis(2)).await;
  }

  // Cancel the caller future while SQLite is executing VACUUM INTO.
  caller.abort();
  let _ = caller.await;

  assert_eq!(
    gate.admitted_owners(),
    1,
    "caller cancellation during active VACUUM INTO must not release owner"
  );
  assert!(
    !gate.wait_idle(Duration::from_millis(20)).await,
    "caller cancellation during active VACUUM INTO must not release the exclusive lease"
  );

  // Confirm VACUUM INTO finishes and reaches post-VACUUM validation despite
  // caller cancellation, then release it to publish the slot.
  tokio::time::timeout(Duration::from_secs(30), reached_post_vacuum)
    .await
    .expect("VACUUM INTO completed and reached quick_check")
    .expect("post-vacuum signal");
  release_post_vacuum
    .send(())
    .expect("release post-vacuum barrier");

  assert!(
    gate.wait_owners_idle_passive(Duration::from_secs(30)).await,
    "independent owner must finish cleanly after caller disconnect"
  );
  assert!(gate.wait_idle(Duration::from_millis(50)).await);
  assert!(target.is_file(), "completed backup slot file must exist");
  assert!(!partial.exists(), "partial file must be cleaned up");

  let _ = worker.close(Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&dir);
}
