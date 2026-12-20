//! P1.4 end-to-end, Tauri quit/exit path: `EmbeddedBackend::shutdown` is the
//! exact function `desktop/lifecycle.rs::graceful_shutdown` runs for window
//! close, the quit menu, tray quit and `ExitRequested`. A restore that panics
//! after closing the database keeps its settlement permit through fail-closed
//! recovery, so the shutdown waits for it and joins the supervisor instead of
//! dropping it with the runtime.
//!
//! Deliberately one test: it ends with a committed shutdown, and the
//! process-wide restore gate is terminal afterwards (same reason as
//! `embedded_shutdown_deferral.rs`).

mod common;

use rtwiki_lib::core::config::RuntimePaths;
use rtwiki_lib::features::backup::{
  create_backup, spawn_restore_with, BackupSlot, RestoreSettlement,
};
use rtwiki_lib::shell::backend::{start_backend, BackendOptions, BackendStart};
use rtwiki_lib::shell::lifecycle::{Lifecycle, ShutdownOutcome};
use std::sync::Arc;
use std::time::Duration;

const HOST: &str = "127.0.0.1";
const INDEX_HTML: &str =
  "<!DOCTYPE html><html><head><title>RTWiki</title></head><body><div id=\"root\"></div></body></html>";
const DEFAULT_THEME: &str =
  r#"{"schemaVersion":1,"id":"default","name":"Test","primaryColor":"blue"}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_panicking_restore_defers_the_quit_shutdown_until_settlement() {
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
  create_backup(
    &worker,
    &paths.data_dir,
    BackupSlot::Daily,
    common::test_logger().as_ref(),
  )
  .await
  .expect("backup");

  let (ops, entered, release) = common::PausedPanicOps::new();
  let operation = spawn_restore_with(
    worker,
    paths.data_dir.clone(),
    "rtwiki-backup-daily".to_string(),
    common::test_logger(),
    backend.shutdown_signal(),
    chrono::Utc::now(),
    Arc::new(ops),
    Duration::from_secs(10),
  );
  entered.await.expect("the restore reached the swap");

  // Exactly what the Tauri quit path calls (`graceful_shutdown`), started
  // while the restore still holds its permit.
  let shutdown = {
    let backend = backend.clone();
    tokio::spawn(async move {
      backend
        .shutdown(Lifecycle::default_shutdown_deadline())
        .await
    })
  };
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert!(
    !shutdown.is_finished(),
    "the quit shutdown waits for the restore's settlement"
  );
  assert!(operation.settlement().is_none(), "nothing settled yet");

  release.send(()).expect("release the panicking copy");
  let outcome = shutdown.await.expect("shutdown task");
  assert!(matches!(outcome, ShutdownOutcome::Ok { .. }), "{outcome:?}");
  assert!(
    matches!(
      operation.settlement(),
      Some(RestoreSettlement::NeedsRecovery { .. })
    ),
    "{:?}",
    operation.settlement()
  );
  assert!(backend.database_is_closed());
  assert!(
    !paths.database_path.exists(),
    "recovery never reopened an empty database"
  );
}
