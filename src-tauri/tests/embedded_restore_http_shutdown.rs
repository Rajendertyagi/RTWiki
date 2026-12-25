//! P1.4 end-to-end, HTTP path: a restore that panics after closing the
//! database keeps its settlement permit through fail-closed recovery, and a
//! shutdown triggered while it does so (the watched signal the shell runs for
//! `POST /api/shutdown` and for a restore-triggered shutdown) waits for that
//! settlement before it closes anything.
//!
//! Deliberately one test: it ends with a committed shutdown, and the
//! process-wide restore gate is terminal afterwards (same reason as
//! `embedded_shutdown_deferral.rs`).

mod common;

use rtwiki_lib::core::config::RuntimePaths;
use rtwiki_lib::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
use rtwiki_lib::features::backup::{
  ledger_restore_status, run_backup, spawn_native_restore_with, BackupSlot, RestoreSettlement,
  RestoreStage,
};
use rtwiki_lib::shell::backend::{start_backend, BackendOptions, BackendStart};
use rtwiki_lib::shell::lifecycle::Lifecycle;
use std::sync::Arc;
use std::time::Duration;

const HOST: &str = "127.0.0.1";
const INDEX_HTML: &str =
  "<!DOCTYPE html><html><head><title>RTWiki</title></head><body><div id=\"root\"></div></body></html>";
const DEFAULT_THEME: &str =
  r#"{"schemaVersion":1,"id":"default","name":"Test","primaryColor":"blue"}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_panicking_restore_defers_the_http_shutdown_until_settlement() {
  let temp = common::TempDir::new();
  let base = temp.join("app");
  std::fs::create_dir_all(base.join("data")).expect("data dir");
  let paths = RuntimePaths::from_base(&base, true);
  std::fs::create_dir_all(paths.frontend_dist_dir.join("themes")).expect("themes dir");
  std::fs::write(paths.frontend_dist_dir.join("index.html"), INDEX_HTML).expect("index");
  std::fs::write(
    paths.frontend_dist_dir.join("themes").join("default.json"),
    DEFAULT_THEME,
  )
  .expect("theme");

  let options = BackendOptions {
    host: HOST.to_string(),
    port: 0,
    schedule_check_interval: Some(Duration::from_secs(60)),
    schedule_kickoff: Some(Duration::from_secs(60)),
    ..BackendOptions::default()
  };
  let backend = match start_backend(&paths, options)
    .await
    .expect("backend starts")
  {
    BackendStart::Running(backend) => backend,
    BackendStart::ExistingInstance { url } => panic!("nothing should be running: {url}"),
  };
  let worker = backend.database();
  run_backup(
    Arc::clone(&worker),
    paths.data_dir.clone(),
    BackupSlot::Daily,
    common::test_logger(),
  )
  .await
  .expect("backup");

  // Paused inside maintenance after the worker closed, then panics: proves
  // the native restore keeps its settlement permit through fail-closed recovery.
  let (ops, entered, release) = common::PausedPanicOps::new();
  let operation = spawn_native_restore_with(
    worker,
    paths.data_dir.clone(),
    "rtwiki-backup-daily".to_string(),
    common::test_logger(),
    Arc::new(ShutdownIntent::new()),
    chrono::Utc::now(),
    Arc::new(ops),
    Duration::from_secs(10),
  );
  entered.await.expect("the restore reached maintenance");

  // The HTTP path: request `StopServer` on `ShutdownIntent` while the restore
  // still holds its permit, so the persistent coordinator waits for settlement.
  backend
    .shutdown_intent()
    .request(ShutdownAction::StopServer);
  let shutdown = {
    let backend = backend.clone();
    tokio::spawn(async move {
      tokio::time::timeout(
        Lifecycle::default_shutdown_deadline(),
        backend.wait_for_shutdown(),
      )
      .await
      .expect("shutdown finishes")
    })
  };
  common::wait_for_shutdown_to_quiesce().await;
  assert!(
    !shutdown.is_finished(),
    "the shutdown waits for the restore's settlement"
  );
  assert!(
    operation.settlement().is_none(),
    "nothing settled yet: the restore still holds the permit"
  );

  release.send(()).expect("release the panicking copy");
  let outcome = shutdown.await.expect("shutdown task");
  assert_eq!(outcome.action, ShutdownAction::StopServer, "{outcome:?}");
  // The settlement is recorded before the shutdown could proceed -- the
  // supervisor is joined, not dropped with the runtime.
  assert!(
    matches!(
      operation.settlement(),
      Some(RestoreSettlement::NeedsRecovery { .. })
    ),
    "{:?}",
    operation.settlement()
  );
  assert!(backend.database_is_closed());
  let status = ledger_restore_status(&paths.data_dir, Some(operation.id())).expect("ledger status");
  assert_eq!(status.stage, RestoreStage::NeedsRecovery);
}
