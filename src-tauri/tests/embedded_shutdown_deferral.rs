//! A shutdown requested while a restore holds the restore gate stays
//! `Pending(RestoreSettling)` without closing the database or listener, keeps
//! restore admission closed so no new restore can enter, refuses racing port
//! rebinds (`GC-H4`), and automatically settles once the restore releases its
//! permit.
//!
//! This target is deliberately one test: it holds the process-wide restore
//! gate, so it must not share a process with other tests that shut a backend
//! down.

mod common;

use rtwiki_lib::core::config::RuntimePaths;
use rtwiki_lib::features::backup::{restore_gate, RestoreAdmission};
use rtwiki_lib::shell::backend::{
  start_backend, BackendOptions, BackendStart, LISTENER_DRAIN_TIMEOUT,
};
use rtwiki_lib::shell::lifecycle::{
  Lifecycle, PendingReason, ShutdownExitClass, ShutdownState, ShutdownWait,
};
use std::net::TcpListener;
use std::time::Duration;

const HOST: &str = "127.0.0.1";
const INDEX_HTML: &str =
  "<!DOCTYPE html><html><head><title>RTWiki</title></head><body><div id=\"root\"></div></body></html>";
const DEFAULT_THEME: &str =
  r#"{"schemaVersion":1,"id":"default","name":"Test","primaryColor":"blue"}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restore_pending_shutdown_waits_without_closing_and_auto_resumes_when_released() {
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

  // Hold the gate exactly as a restore mid-swap does. A short caller wait
  // times out while the persistent coordinator stays `Pending(RestoreSettling)`.
  let held = restore_gate().acquire().await.expect("held restore gate");
  let wait = backend.shutdown(Duration::from_millis(100)).await;
  assert_eq!(
    wait,
    ShutdownWait::TimedOut,
    "a held restore gate keeps shutdown pending"
  );
  assert_eq!(
    backend.shutdown_state(),
    ShutdownState::Pending(PendingReason::RestoreSettling)
  );
  assert!(
    !backend.database_is_closed(),
    "a pending shutdown closes nothing under an active restore"
  );
  assert!(backend.is_listening(), "a pending shutdown keeps serving");
  // Admission stays closed once shutdown intent is requested (`GC-H4`), while
  // the already-admitted restore keeps its permit.
  assert_eq!(restore_gate().admission(), RestoreAdmission::Stopped);
  assert!(restore_gate().is_restore_in_progress());

  // `GC-H4`: a racing port rebind must refuse once shutdown intent is requested.
  let new_port = {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free port");
    listener.local_addr().expect("addr").port()
  };
  assert!(
    backend
      .restart_on_port(new_port, LISTENER_DRAIN_TIMEOUT)
      .await
      .is_err(),
    "port rebind must refuse while shutdown is pending"
  );

  // Releasing the restore permit automatically resumes the persistent coordinator.
  drop(held);
  let outcome = tokio::time::timeout(
    Lifecycle::default_shutdown_deadline(),
    backend.wait_for_shutdown(),
  )
  .await
  .expect("shutdown finishes after restore release");
  assert_eq!(outcome.exit_class, ShutdownExitClass::Clean, "{outcome:?}");
  assert_eq!(outcome.full_save_ok, Some(true), "{outcome:?}");
  assert!(backend.database_is_closed());
  assert!(!backend.is_listening());
  assert_eq!(restore_gate().admission(), RestoreAdmission::Stopped);
  let refused = restore_gate()
    .acquire()
    .await
    .expect_err("a stopped gate refuses restores forever");
  assert_eq!(refused.admission, RestoreAdmission::Stopped);
}
