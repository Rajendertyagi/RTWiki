use super::*;

// ---------------------------------------------------------------------------
// Native maintenance failure & panic supervision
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

/// Fault-injecting maintenance seam for native restore tests.
pub(crate) struct MaintenanceFaultOps {
  pub(crate) corrupt_live: bool,
  pub(crate) panic_in_maintenance: bool,
}

impl MaintenanceFaultOps {
  pub(crate) fn refused() -> Self {
    Self {
      corrupt_live: false,
      panic_in_maintenance: false,
    }
  }

  pub(crate) fn corrupt_and_fail() -> Self {
    Self {
      corrupt_live: true,
      panic_in_maintenance: false,
    }
  }

  pub(crate) fn panicking() -> Self {
    Self {
      corrupt_live: false,
      panic_in_maintenance: true,
    }
  }
}

impl RestoreFileOps for MaintenanceFaultOps {
  fn open_maintenance(&self, path: &Path) -> Result<MaintenanceConnection, MaintenanceError> {
    if self.panic_in_maintenance {
      panic!("injected panic inside native restore maintenance");
    }
    if self.corrupt_live {
      let bytes = std::fs::read(path).expect("read live db");
      std::fs::write(path, &bytes[..200.min(bytes.len())]).expect("truncate live db");
    }
    Err(MaintenanceError::NotVerified(
      "injected maintenance connection refusal".to_string(),
    ))
  }
}

/// A maintenance refusal before any copy modifies the database proves the
/// original, keeps the backup intact, and reopens the worker so RTWiki keeps
/// serving.
#[tokio::test]
async fn a_maintenance_refusal_keeps_the_backup_and_reopens_the_database() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  let backup = take_backup(&fx).await;
  let backup_bytes = std::fs::read(&backup).expect("backup bytes");
  insert_page(&fx.worker, "p2", "After").await;

  let settlement = run_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(MaintenanceFaultOps::refused()),
    DEADLINE,
  )
  .await;
  match &settlement {
    RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail,
      reopen_error,
    })) => {
      assert!(detail.contains("injected maintenance"), "{detail}");
      assert_eq!(*reopen_error, None);
    }
    other => panic!("expected ordinary failure with clean reopen: {other:?}"),
  }

  assert_eq!(page_titles(&fx.database_path()), ["After", "Before"]);
  assert!(!fx.worker.is_shutdown());
  fx.worker
    .submit(|conn| {
      conn.query_row("SELECT count(*) FROM pages", [], |row| row.get::<_, i64>(0))?;
      Ok(())
    })
    .await
    .expect("worker usable after failed maintenance");
  assert_eq!(std::fs::read(&backup).expect("backup"), backup_bytes);
}

/// A panic inside the native maintenance blocking step drops the backup lease
/// on unwind and routes through fail-closed recovery: the worker stays closed,
/// the control ledger records `NeedsRecovery`, and shutdown is requested.
#[tokio::test]
async fn a_panic_during_maintenance_needs_recovery_and_requests_shutdown() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  let shutdown = Arc::new(ShutdownIntent::new());

  let operation = spawn_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    Arc::clone(&shutdown),
    chrono::Utc::now(),
    Arc::new(MaintenanceFaultOps::panicking()),
    DEADLINE,
  );
  let settlement = operation.wait().await;
  let _ = restore_gate().join_restore_task(DEADLINE).await;
  assert!(
    matches!(settlement, RestoreSettlement::NeedsRecovery { .. }),
    "{settlement:?}"
  );
  assert!(
    shutdown.is_requested(),
    "a recovery state requests controlled shutdown"
  );
  assert!(
    fx.worker.is_shutdown(),
    "the worker is never reopened onto an uncertain state"
  );
  let status = ledger_restore_status(&fx.data_dir(), Some(operation.id())).expect("ledger status");
  assert_eq!(status.stage, RestoreStage::NeedsRecovery);
  assert_eq!(status.operation_id, operation.id());
  assert_eq!(fx.logger.count("error", "restore_needs_recovery"), 1);
}
