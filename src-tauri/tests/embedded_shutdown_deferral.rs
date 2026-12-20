//! A shutdown attempt that a restore defers must leave the embedded backend
//! exactly as it was: still serving, still restartable, and with a later
//! attempt able to complete the sequence.
//!
//! This target is deliberately one test: it holds the process-wide restore
//! gate, so it must not share a process with other tests that shut a backend
//! down (they would be deferred too).

mod common;

use rtwiki_lib::core::config::RuntimePaths;
use rtwiki_lib::features::backup::{restore_gate, RestoreAdmission};
use rtwiki_lib::shell::backend::{
  start_backend, BackendOptions, BackendStart, LISTENER_DRAIN_TIMEOUT,
};
use rtwiki_lib::shell::lifecycle::{Lifecycle, ShutdownOutcome};
use std::net::TcpListener;
use std::time::Duration;

const HOST: &str = "127.0.0.1";
const INDEX_HTML: &str =
  "<!DOCTYPE html><html><head><title>RTWiki</title></head><body><div id=\"root\"></div></body></html>";
const DEFAULT_THEME: &str =
  r#"{"schemaVersion":1,"id":"default","name":"Test","primaryColor":"blue"}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restore_deferred_shutdown_leaves_the_backend_restartable_and_a_later_attempt_completes()
{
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
    flush_shell_settings: None,
    desktop_settings_observer: None,
  };
  let backend = match start_backend(&paths, options)
    .await
    .expect("backend starts")
  {
    BackendStart::Running(backend) => backend,
    BackendStart::ExistingInstance { url } => panic!("nothing should be running: {url}"),
  };

  // Hold the gate exactly as a restore mid-swap does. A short deadline keeps
  // the deferral bounded; the gate never becomes idle.
  let held = restore_gate().acquire().await.expect("held restore gate");
  let outcome = backend.shutdown(Duration::from_millis(100)).await;
  assert_eq!(
    outcome,
    ShutdownOutcome::Deferred {
      restore_in_progress: true
    },
    "a held restore gate defers the shutdown"
  );
  assert!(
    !backend.database_is_closed(),
    "a deferred shutdown closes nothing"
  );
  assert!(backend.is_listening(), "a deferred shutdown keeps serving");
  // Admission was reopened: the deferred attempt did no work, and a later
  // quit must be able to retry (the desktop quit latch is reset to match).
  // The admitted restore keeps its permit meanwhile.
  assert_eq!(restore_gate().admission(), RestoreAdmission::Running);
  assert!(restore_gate().is_restore_in_progress());

  // `stopped` must not have been latched by the deferred attempt: a port
  // change still rebinds instead of refusing with "reopen RTWiki".
  let new_port = {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free port");
    listener.local_addr().expect("addr").port()
  };
  let bound = backend
    .restart_on_port(new_port, LISTENER_DRAIN_TIMEOUT)
    .await
    .expect("a deferred shutdown leaves the backend restartable");
  assert_eq!(bound, new_port);
  assert_eq!(backend.current_port(), new_port);

  drop(held);
  let outcome = backend
    .shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(
    matches!(outcome, ShutdownOutcome::Ok { .. }),
    "a later attempt completes: {outcome:?}"
  );
  assert!(backend.database_is_closed());
  assert!(!backend.is_listening());
  // Once the sequence has begun, admission is terminal: no restore can enter
  // the process again.
  assert_eq!(restore_gate().admission(), RestoreAdmission::Stopped);
  let refused = restore_gate()
    .acquire()
    .await
    .expect_err("a stopped gate refuses restores forever");
  assert_eq!(refused.admission, RestoreAdmission::Stopped);
}
