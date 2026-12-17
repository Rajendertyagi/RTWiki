use super::*;

#[tokio::test]
async fn a_second_instance_detects_the_first_through_health_and_starts_nothing() {
  let fx = make_fixture();
  let (port, server) = serve_once(
    "200 OK",
    r#"{"status":"ok","app":"RTWiki","version":"0.1.0"}"#,
  );
  let outcome = Lifecycle::start(fx.options(port)).await.expect("start");
  server.join().expect("health responder");
  match outcome {
    StartupOutcome::ExistingInstance { url } => {
      assert_eq!(url, format!("http://127.0.0.1:{port}/"));
    }
    StartupOutcome::Started { .. } => panic!("a second instance must not start"),
  }
  assert!(!fx.marker().exists(), "nothing is created when exiting");
  assert_eq!(fx.logger.count("|single_instance|"), 2);
}

#[tokio::test]
async fn a_precomputed_probe_is_reused_instead_of_probing_again() {
  let fx = make_fixture();
  // Nothing listens on this port: only the supplied probe can say RTWiki is
  // there. If Lifecycle::start probed again it would see Free and start.
  let port = free_port();
  let mut options = fx.options(port);
  options.existing_instance_probe = Some(ExistingInstanceProbe::Detected {
    url: format!("http://127.0.0.1:{port}/"),
  });
  let outcome = Lifecycle::start(options).await.expect("start");
  match outcome {
    StartupOutcome::ExistingInstance { url } => {
      assert_eq!(url, format!("http://127.0.0.1:{port}/"));
    }
    StartupOutcome::Started { .. } => panic!("the supplied probe must be reused"),
  }
}

#[tokio::test]
async fn a_port_held_by_another_application_warns_and_continues() {
  let fx = make_fixture();
  let (port, server) = serve_once("418 I'm a teapot", r#"{"app":"Something else"}"#);
  let outcome = Lifecycle::start(fx.options(port)).await.expect("start");
  server.join().expect("responder");
  assert!(matches!(outcome, StartupOutcome::Started { .. }));
  assert!(fx
    .logger
    .lines()
    .iter()
    .any(|line| line.contains("warn|single_instance|") && line.contains("Port occupied")));
}

#[tokio::test]
async fn a_free_port_continues_to_start() {
  let fx = make_fixture();
  let probe = shell_startup::probe_existing_instance("127.0.0.1", free_port());
  assert_eq!(probe, ExistingInstanceProbe::Free);
  assert_eq!(
    shell_startup::decide_startup(&probe),
    StartupDecision::Continue
  );
  let outcome = Lifecycle::start(fx.options(free_port()))
    .await
    .expect("start");
  assert!(matches!(outcome, StartupOutcome::Started { .. }));
}

#[tokio::test]
async fn a_failed_startup_directory_check_aborts_before_the_marker_can_be_created() {
  let fx = make_fixture();
  // A file where the backups directory belongs makes readdir fail.
  std::fs::write(fx.data_dir().join("backups"), "not a directory").expect("backups as file");
  let error = Lifecycle::start(fx.options(free_port()))
    .await
    .expect_err("sweep failure aborts startup");
  assert!(error.to_string().contains("io error"), "{error}");
  assert!(!fx.marker().exists());
}

#[tokio::test]
async fn empty_data_dir_writes_no_marker_and_starts_no_schedule() {
  let fx = make_fixture();
  let mut options = fx.options(free_port());
  options.data_dir = PathBuf::new();
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, report } = outcome else {
    panic!("expected start");
  };
  assert!(!report.schedule_started);
  assert!(!lifecycle.mark_listener_ready());
  assert!(!markers::previous_run_was_unclean(Path::new("")));
}
