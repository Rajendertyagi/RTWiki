use super::*;
use tokio_util::sync::CancellationToken;

// ---------------------------------------------------------------------------
// Injected filesystem failures (Bun's mock.module seam)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CopyFailure {
  /// The destination is never created.
  BeforeCreating,
  /// The destination is created and partly written, as a full disk does.
  AfterPartialWrite,
}

pub(crate) struct FaultyOps {
  inner: RealRestoreFileOps,
  copy_failure: Option<CopyFailure>,
  fail_rollback: bool,
  pub(crate) corrupt_after_rollback: bool,
}

impl FaultyOps {
  pub(crate) fn new(copy_failure: Option<CopyFailure>) -> Self {
    Self {
      inner: RealRestoreFileOps,
      copy_failure,
      fail_rollback: false,
      corrupt_after_rollback: false,
    }
  }
}

impl RestoreFileOps for FaultyOps {
  fn exists(&self, path: &Path) -> bool {
    self.inner.exists(path)
  }

  fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
    let is_preserved = from
      .file_name()
      .map(|name| name.to_string_lossy().starts_with("rtwiki.pre-restore-"))
      .unwrap_or(false);
    if is_preserved && self.fail_rollback {
      return Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "forced rollback rename failure",
      ));
    }
    self.inner.rename(from, to)?;
    if is_preserved && self.corrupt_after_rollback {
      // A rename that "succeeds" but leaves an unusable file: the reopen must
      // be reported, never swallowed.
      let truncated = std::fs::read(to).expect("read rolled-back db");
      std::fs::write(to, &truncated[..200.min(truncated.len())]).expect("truncate");
    }
    Ok(())
  }

  fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
    match self.copy_failure {
      None => self.inner.copy(from, to),
      Some(CopyFailure::BeforeCreating) => Err(io::Error::other("ENOSPC: no space left on device")),
      Some(CopyFailure::AfterPartialWrite) => {
        self.inner.copy(from, to)?;
        let written = std::fs::read(to).expect("read copy");
        std::fs::write(to, &written[..200.min(written.len())]).expect("truncate copy");
        Err(io::Error::other("ENOSPC: no space left on device"))
      }
    }
  }

  fn remove_file(&self, path: &Path) -> io::Result<()> {
    self.inner.remove_file(path)
  }
}

/// Records sidecar renames and pretends `-wal`/`-shm` exist, so the defensive
/// sidecar move is exercised even though SQLite deletes them on clean close.
pub(crate) struct RecordingOps {
  inner: RealRestoreFileOps,
  pub(crate) renamed: Mutex<Vec<(PathBuf, PathBuf)>>,
}

impl RecordingOps {
  pub(crate) fn new() -> Self {
    Self {
      inner: RealRestoreFileOps,
      renamed: Mutex::new(Vec::new()),
    }
  }

  fn is_sidecar(path: &Path) -> bool {
    let text = path.to_string_lossy();
    text.ends_with("-wal") || text.ends_with("-shm")
  }
}

impl RestoreFileOps for RecordingOps {
  fn exists(&self, path: &Path) -> bool {
    if Self::is_sidecar(path) {
      return true;
    }
    self.inner.exists(path)
  }

  fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
    self
      .renamed
      .lock()
      .expect("rename lock")
      .push((from.to_path_buf(), to.to_path_buf()));
    if Self::is_sidecar(from) {
      std::fs::write(to, b"sidecar")?;
      return Ok(());
    }
    self.inner.rename(from, to)
  }

  fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
    self.inner.copy(from, to)
  }

  fn remove_file(&self, path: &Path) -> io::Result<()> {
    self.inner.remove_file(path)
  }
}

#[tokio::test]
async fn a_partial_copy_rolls_back_keeps_the_backup_and_reopens_the_database() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  let backup = take_backup(&fx).await;
  let backup_bytes = std::fs::read(&backup).expect("backup bytes");
  insert_page(&fx.worker, "p2", "After").await;

  let ops = Arc::new(FaultyOps::new(Some(CopyFailure::AfterPartialWrite)));
  let outcome = perform_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    ops,
    DEADLINE,
  )
  .await;
  match &outcome {
    RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail,
      reopen_error,
    }) => {
      assert!(detail.contains("ENOSPC"), "{detail}");
      assert_eq!(*reopen_error, None);
    }
    other => panic!("expected swap-failed: {other:?}"),
  }

  // The live database is the previous one (truncated copy gone) and usable
  // through the same handle -- the service reopened it itself.
  assert_eq!(page_titles(&fx.database_path()), ["After", "Before"]);
  assert!(!fx.worker.is_shutdown());
  fx.worker
    .submit(|conn| {
      conn.query_row("SELECT count(*) FROM pages", [], |row| row.get::<_, i64>(0))?;
      Ok(())
    })
    .await
    .expect("worker usable after rollback");

  // The backup was never consumed.
  assert_eq!(std::fs::read(&backup).expect("backup"), backup_bytes);
  assert_eq!(fx.logger.count("error", "restore_rollback"), 1);
}

#[tokio::test]
async fn a_copy_that_never_creates_the_destination_also_rolls_back() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  take_backup(&fx).await;
  insert_page(&fx.worker, "p2", "After").await;

  let ops = Arc::new(FaultyOps::new(Some(CopyFailure::BeforeCreating)));
  let outcome = perform_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    ops,
    DEADLINE,
  )
  .await;
  assert!(matches!(
    outcome,
    RestoreOutcome::Err(RestoreFailure::SwapFailed { .. })
  ));
  assert_eq!(page_titles(&fx.database_path()), ["After", "Before"]);
  assert!(!fx.worker.is_shutdown());
}

#[tokio::test]
async fn a_failed_rollback_leaves_the_database_closed_and_says_so() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  take_backup(&fx).await;
  insert_page(&fx.worker, "p2", "After").await;

  let mut ops = FaultyOps::new(Some(CopyFailure::BeforeCreating));
  ops.fail_rollback = true;
  let outcome = perform_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(ops),
    DEADLINE,
  )
  .await;
  match &outcome {
    RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail,
      reopen_error,
    }) => {
      assert!(detail.contains("Rollback failed"), "{detail}");
      assert!(detail.contains("Database left closed"), "{detail}");
      assert_eq!(*reopen_error, None);
    }
    other => panic!("expected swap-failed: {other:?}"),
  }
  // Deliberately left closed: reopening could create an empty database over
  // the preserved copy.
  assert!(fx.worker.is_shutdown());
  assert!(fx
    .worker
    .submit(|_| Ok(()))
    .await
    .expect_err("closed")
    .to_string()
    .contains("shut down"));
  assert_eq!(fx.logger.count("error", "restore_rollback_failed"), 1);
}

// ---------------------------------------------------------------------------
// Panic supervision (P1.4)
// ---------------------------------------------------------------------------

/// The preserved main-database copies in `dir`.
pub(crate) fn preserved_main_databases(dir: &Path) -> Vec<PathBuf> {
  std::fs::read_dir(dir)
    .expect("data dir")
    .filter_map(|entry| entry.ok())
    .map(|entry| entry.path())
    .filter(|path| {
      path
        .file_name()
        .map(|name| {
          let name = name.to_string_lossy();
          name.starts_with("rtwiki.pre-restore-") && name.ends_with("rtwiki.sqlite")
        })
        .unwrap_or(false)
    })
    .collect()
}

/// A panic after the worker closed but before any file moved is an ordinary
/// failure: the database is untouched, so the supervisor reopens it and
/// RTWiki keeps serving.
#[tokio::test]
async fn a_panic_after_the_worker_close_reopens_an_untouched_database() {
  use tokio_util::sync::CancellationToken;

  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  let shutdown = CancellationToken::new();

  let operation = spawn_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    shutdown.clone(),
    chrono::Utc::now(),
    Arc::new(common::PanickingOps::new(common::PanicAt::AfterClose)),
    DEADLINE,
  );
  let settlement = operation.wait().await;
  assert!(
    matches!(
      &settlement,
      RestoreSettlement::Finished(RestoreOutcome::Err(_))
    ),
    "{settlement:?}"
  );
  // The worker was closed by the restore and reopened by the supervisor.
  fx.worker
    .submit(|conn| {
      conn.query_row("SELECT count(*) FROM pages", [], |row| row.get::<_, i64>(0))?;
      Ok(())
    })
    .await
    .expect("the worker serves again");
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
  assert_eq!(
    read_restore_journal(&fx.data_dir()),
    RestoreJournalRead::Absent,
    "a settled operation leaves no journal"
  );
  assert!(
    !shutdown.is_cancelled(),
    "a recovered failure does not request shutdown"
  );
  assert_eq!(fx.logger.count("error", "restore_task_failed"), 1);
}

/// A panic after the live database was moved aside fails closed: the worker
/// stays closed, no empty database is created, the journal records the
/// recovery state and the controlled shutdown is requested.
#[tokio::test]
async fn a_panic_after_the_live_database_moved_needs_recovery_and_keeps_the_journal() {
  use tokio_util::sync::CancellationToken;

  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  let shutdown = CancellationToken::new();

  let operation = spawn_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    shutdown.clone(),
    chrono::Utc::now(),
    Arc::new(common::PanickingOps::new(common::PanicAt::AfterMainRename)),
    DEADLINE,
  );
  let settlement = operation.wait().await;
  assert!(
    matches!(settlement, RestoreSettlement::NeedsRecovery { .. }),
    "{settlement:?}"
  );
  assert!(
    shutdown.is_cancelled(),
    "a recovery state requests the controlled shutdown"
  );
  assert!(
    fx.worker.is_shutdown(),
    "the worker is never reopened onto an uncertain state"
  );
  assert!(
    !fx.database_path().exists(),
    "no empty database was created at the live path"
  );
  assert_eq!(
    preserved_main_databases(&fx.data_dir()).len(),
    1,
    "the previous wiki is preserved"
  );

  // The journal and the files agree: startup refuses instead of serving.
  let leftover = assess_restore_leftovers(&fx.data_dir()).expect("leftover detected");
  assert!(leftover.refuses_startup());
  assert!(matches!(leftover, RestoreLeftover::Interrupted { .. }));
  match &leftover {
    RestoreLeftover::Interrupted {
      journal: Some(journal),
      ..
    } => {
      assert_eq!(journal.stage, RestoreStage::NeedsRecovery);
      assert_eq!(journal.operation_id, operation.id());
    }
    other => panic!("expected the recovery journal: {other:?}"),
  }
  assert!(interrupted_restore_message(&leftover).contains("will not start on an empty database"));
}

/// Every point inside the move-aside window fails closed, not only the first
/// rename: a panic after a WAL sidecar moved is the same uncertain state.
#[tokio::test]
async fn a_panic_after_a_wal_sidecar_moved_also_needs_recovery() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let operation = spawn_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    CancellationToken::new(),
    chrono::Utc::now(),
    Arc::new(common::PanickingOps::new(common::PanicAt::AfterWalRename)),
    DEADLINE,
  );
  let settlement = operation.wait().await;
  assert!(
    matches!(settlement, RestoreSettlement::NeedsRecovery { .. }),
    "{settlement:?}"
  );
  assert!(fx.worker.is_shutdown());
  assert!(!fx.database_path().exists(), "never reopened empty");
  assert_eq!(preserved_main_databases(&fx.data_dir()).len(), 1);
}

/// A panic in the middle of the candidate copy also fails closed: the
/// half-written live file is never treated as a database.
#[tokio::test]
async fn a_panic_during_the_copy_needs_recovery() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let operation = spawn_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    CancellationToken::new(),
    chrono::Utc::now(),
    Arc::new(common::PanickingOps::new(common::PanicAt::DuringCopy)),
    DEADLINE,
  );
  let settlement = operation.wait().await;
  assert!(
    matches!(settlement, RestoreSettlement::NeedsRecovery { .. }),
    "{settlement:?}"
  );
  assert!(fx.worker.is_shutdown());
  assert_eq!(preserved_main_databases(&fx.data_dir()).len(), 1);
}

/// A panic during the rollback (after the half-written live file was removed)
/// leaves the previous wiki only under its preserved name: recovery, not a
/// silent empty database.
#[tokio::test]
async fn a_panic_during_the_rollback_needs_recovery() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let operation = spawn_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    CancellationToken::new(),
    chrono::Utc::now(),
    Arc::new(common::PanickingOps::new(common::PanicAt::DuringRollback)),
    DEADLINE,
  );
  let settlement = operation.wait().await;
  assert!(
    matches!(settlement, RestoreSettlement::NeedsRecovery { .. }),
    "{settlement:?}"
  );
  assert!(fx.worker.is_shutdown());
  assert!(!fx.database_path().exists(), "never reopened empty");
  assert_eq!(preserved_main_databases(&fx.data_dir()).len(), 1);
  assert!(assess_restore_leftovers(&fx.data_dir())
    .expect("leftover")
    .refuses_startup());
}
