//! Phase 9 shell/backend integration tests, headless and against real
//! loopback sockets (never port 8080):
//!
//! - occupied port: Bun's clear message, no clean-exit marker, database closed;
//! - missing web assets: named path, no database opened;
//! - an existing RTWiki instance is borrowed and nothing is created;
//! - configured-port change: the listener is rebound in place, the old port is
//!   closed and the new one serves;
//! - a failed rebind keeps the old listener;
//! - clean shutdown: listener stops, database checkpoints and closes, marker
//!   removed;
//! - the HTTP shutdown route cancels the signal the shell watches.
//!
//! The Tauri window itself is owner-GUI-only and is not automated here.

mod common;

use axum::http::StatusCode;
use axum::Router;
use rtwiki_lib::core::config::{RuntimePaths, CLEAN_EXIT_MARKER_FILENAME};
use rtwiki_lib::core::shutdown_intent::ShutdownAction;
use rtwiki_lib::features::backup::restore_service::{
  ControlLedger, LedgerStage, RestoreOperationRecord,
};
use rtwiki_lib::features::backup::{restore_gate, RestoreAdmission, RESTORE_STAGING_FILENAME};
use rtwiki_lib::shell::backend::{
  start_backend, BackendError, BackendOptions, BackendStart, EmbeddedBackend,
  LISTENER_DRAIN_TIMEOUT,
};
use rtwiki_lib::shell::lifecycle::{Lifecycle, ShutdownExitClass, ShutdownWait};
use rtwiki_lib::shell::startup::{probe_existing_instance, ExistingInstanceProbe};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const HOST: &str = "127.0.0.1";
const INDEX_HTML: &str =
  "<!DOCTYPE html><html><head><title>RTWiki</title></head><body><div id=\"root\"></div></body></html>";
const DEFAULT_THEME: &str =
  r#"{"schemaVersion":1,"id":"default","name":"Test","primaryColor":"blue"}"#;

struct Fixture {
  _temp: common::TempDir,
  paths: RuntimePaths,
}

impl Fixture {
  fn new(with_web: bool) -> Self {
    let temp = common::TempDir::new();
    let base = temp.join("app");
    std::fs::create_dir_all(base.join("data")).expect("data dir");
    let paths = RuntimePaths::from_base(&base, true);
    if with_web {
      std::fs::create_dir_all(paths.frontend_dist_dir.join("themes")).expect("themes dir");
      std::fs::write(paths.frontend_dist_dir.join("index.html"), INDEX_HTML).expect("index");
      std::fs::write(
        paths.frontend_dist_dir.join("themes").join("default.json"),
        DEFAULT_THEME,
      )
      .expect("theme");
    }
    Self { _temp: temp, paths }
  }

  fn marker(&self) -> PathBuf {
    self.paths.data_dir.join(CLEAN_EXIT_MARKER_FILENAME)
  }

  fn options(&self, port: u16) -> BackendOptions {
    BackendOptions {
      host: HOST.to_string(),
      port,
      // Keep the backup timers out of the way; shutdown still stops them.
      schedule_check_interval: Some(Duration::from_secs(60)),
      schedule_kickoff: Some(Duration::from_secs(60)),
      ..BackendOptions::default()
    }
  }
}

/// A real loopback HTTP server that answers until it is explicitly shut
/// down. Used both as "another RTWiki" and as "a foreign app".
///
/// It is a real `axum::serve` rather than a hand-rolled accept loop: on
/// Windows an accepted stream inherits the listener's non-blocking mode, so a
/// hand-rolled loop ignores read timeouts, and closing with unread request
/// bytes sends a TCP RST that makes the probe misread the port as free.
struct HeldPort {
  port: u16,
  stop: Option<tokio::sync::oneshot::Sender<()>>,
  serving: Option<tokio::task::JoinHandle<()>>,
}

impl HeldPort {
  async fn start(status: StatusCode, body: &'static str) -> Self {
    let listener = tokio::net::TcpListener::bind((HOST, 0))
      .await
      .expect("bind held port");
    let port = listener.local_addr().expect("addr").port();
    let app = Router::new().fallback(move || async move { (status, body) });
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(async move {
      axum::serve(listener, app)
        .with_graceful_shutdown(async move {
          let _ = stopped.await;
        })
        .await
        .expect("serve held port");
    });
    Self {
      port,
      stop: Some(stop),
      serving: Some(serving),
    }
  }

  /// Stops serving and waits for the server task, so no listener or
  /// connection outlives the test.
  async fn shutdown(mut self) {
    if let Some(stop) = self.stop.take() {
      let _ = stop.send(());
    }
    if let Some(serving) = self.serving.take() {
      serving.await.expect("held port task");
    }
  }
}

fn database_is_openable(path: &PathBuf) -> bool {
  rusqlite::Connection::open(path)
    .and_then(|conn| conn.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0)))
    .map(|result| result == "ok")
    .unwrap_or(false)
}

fn http_request(port: u16, request: &str) -> String {
  let mut stream = TcpStream::connect((HOST, port)).expect("connect to backend");
  stream
    .set_read_timeout(Some(Duration::from_secs(5)))
    .expect("read timeout");
  stream.write_all(request.as_bytes()).expect("write request");
  let mut raw = Vec::new();
  stream.read_to_end(&mut raw).expect("read response");
  String::from_utf8_lossy(&raw).into_owned()
}

fn http_get(port: u16, path: &str) -> String {
  http_request(
    port,
    &format!("GET {path} HTTP/1.1\r\nHost: {HOST}:{port}\r\nConnection: close\r\n\r\n"),
  )
}

fn response_body(response: &str) -> &str {
  response
    .split_once("\r\n\r\n")
    .map(|(_, body)| body)
    .unwrap_or("")
}

async fn start_running(fixture: &Fixture) -> Arc<EmbeddedBackend> {
  match start_backend(&fixture.paths, fixture.options(0))
    .await
    .expect("backend starts")
  {
    BackendStart::Running(backend) => backend,
    BackendStart::ExistingInstance { url } => panic!("nothing should be running: {url}"),
  }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_interrupted_restore_refuses_to_create_an_empty_database() {
  let fixture = Fixture::new(true);
  // A restore crashed after moving the old database aside and before the new
  // one landed: no live database, but a preserved copy.
  std::fs::write(
    fixture
      .paths
      .data_dir
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
    b"previous wiki",
  )
  .expect("pre-restore file");

  let failure = start_backend(&fixture.paths, fixture.options(0))
    .await
    .expect_err("an interrupted restore must refuse startup");
  assert!(
    matches!(failure.error, BackendError::InterruptedRestore(_)),
    "{failure}"
  );
  assert!(failure.to_string().contains("did not finish"), "{failure}");
  assert!(
    !fixture.paths.database_path.exists(),
    "refusing must not create (and later migrate) an empty database"
  );
  assert!(!fixture.marker().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kept_pre_restore_files_from_a_completed_restore_do_not_block_startup() {
  let fixture = Fixture::new(true);
  // A completed restore keeps its previous database; the live one exists and
  // the control ledger records the completed operation.
  let pre_restore = fixture
    .paths
    .data_dir
    .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
  std::fs::write(&pre_restore, b"previous wiki").expect("pre-restore file");
  let preserved_name = pre_restore
    .file_name()
    .map(|name| name.to_string_lossy().into_owned())
    .expect("preserved name");
  let (preserved_size, preserved_sha256) =
    rtwiki_lib::features::backup::restore_service::file_size_and_sha256(&pre_restore)
      .expect("preserved identity");
  // The history follows the ledger's own progression contract: a success
  // always carries the preserved identity recovery restores from.
  let ledger = ControlLedger::init_new(&fixture.paths.data_dir).expect("control ledger");
  let rec = RestoreOperationRecord::accepted(
    "11111111-1111-4111-8111-111111111111".to_string(),
    "baseline".to_string(),
    "gen-completed".to_string(),
    None,
    Some(preserved_name.clone()),
    "2026-01-01T00:00:00.000Z",
  );
  ledger.record_accepted(&rec).expect("accepted");
  ledger
    .update_stage(
      &rec.operation_id,
      LedgerStage::Staged,
      None,
      "2026-01-01T00:00:00.500Z",
    )
    .expect("staged");
  ledger
    .record_preservation(
      &rec.operation_id,
      &preserved_name,
      &preserved_sha256,
      preserved_size,
      "2026-01-01T00:00:00.700Z",
    )
    .expect("preservation");
  ledger
    .update_stage(
      &rec.operation_id,
      LedgerStage::Verifying,
      None,
      "2026-01-01T00:00:00.900Z",
    )
    .expect("verifying");
  ledger
    .record_terminal(
      &rec.operation_id,
      LedgerStage::Succeeded,
      None,
      "2026-01-01T00:00:01.000Z",
    )
    .expect("succeeded");
  let mut conn = rusqlite::Connection::open(&fixture.paths.database_path).expect("live database");
  std::fs::create_dir_all(&fixture.paths.attachments_dir).expect("attachments dir");
  rtwiki_lib::core::db::migrations::run_migrations(&mut conn, common::test_logger().as_ref())
    .expect("migrations");
  rtwiki_lib::features::settings::repo::write_generation_core(&conn, "gen-completed")
    .expect("write generation");
  drop(conn);

  let backend = start_running(&fixture).await;
  let outcome = backend
    .shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(matches!(outcome, ShutdownWait::Finished(_)), "{outcome:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_interrupted_staged_restore_refuses_to_create_an_empty_database() {
  let fixture = Fixture::new(true);
  // A restore crashed after staging the candidate but before anything landed:
  // no live database, a staged candidate.
  std::fs::write(
    fixture.paths.data_dir.join(RESTORE_STAGING_FILENAME),
    b"staged candidate",
  )
  .expect("staged file");

  let failure = start_backend(&fixture.paths, fixture.options(0))
    .await
    .expect_err("an interrupted restore must refuse startup");
  assert!(
    matches!(failure.error, BackendError::InterruptedRestore(_)),
    "{failure}"
  );
  assert!(failure.to_string().contains("did not finish"), "{failure}");
  assert!(
    !fixture.paths.database_path.exists(),
    "refusing must not create (and later migrate) an empty database"
  );
  assert!(!fixture.marker().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stale_staged_candidate_with_a_live_database_does_not_block_startup() {
  let fixture = Fixture::new(true);
  ControlLedger::init_new(&fixture.paths.data_dir).expect("control ledger");
  let mut conn = rusqlite::Connection::open(&fixture.paths.database_path).expect("live database");
  std::fs::create_dir_all(&fixture.paths.attachments_dir).expect("attachments dir");
  rtwiki_lib::core::db::migrations::run_migrations(&mut conn, common::test_logger().as_ref())
    .expect("migrations");
  drop(conn);
  std::fs::write(
    fixture.paths.data_dir.join(RESTORE_STAGING_FILENAME),
    b"stale staged candidate",
  )
  .expect("staged file");

  let backend = start_running(&fixture).await;
  let outcome = backend
    .shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(matches!(outcome, ShutdownWait::Finished(_)), "{outcome:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_watched_signal_runs_the_bounded_shutdown() {
  let fixture = Fixture::new(true);
  let backend = start_running(&fixture).await;
  let intent = backend.shutdown_intent();

  let waiter = {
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
  tokio::time::sleep(Duration::from_millis(50)).await;
  assert!(
    !waiter.is_finished(),
    "the coordinator waits for ShutdownIntent"
  );

  intent.request(ShutdownAction::StopServer);
  let outcome = waiter.await.expect("shutdown task");
  assert_eq!(outcome.action, ShutdownAction::StopServer, "{outcome:?}");
  assert!(backend.database_is_closed());
  assert!(
    !fixture.marker().exists(),
    "a clean shutdown removes the marker"
  );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn occupied_port_uses_buns_message_and_leaves_no_marker() {
  let fixture = Fixture::new(true);
  let foreign = HeldPort::start(StatusCode::IM_A_TEAPOT, r#"{"app":"Something else"}"#).await;
  let failure = start_backend(&fixture.paths, fixture.options(foreign.port))
    .await
    .expect_err("an occupied port must refuse to start");
  match &failure.error {
    BackendError::PortInUse { port } => assert_eq!(*port, foreign.port),
    other => panic!("expected PortInUse, got {other}"),
  }
  // Post-Lifecycle bind failure preserves coordinator ownership after
  // `Finished(StopServer)` until `Quit` closes the logger (`F3`).
  let message = failure.to_string();
  match failure.ownership {
    rtwiki_lib::shell::backend::StartupFailureOwnership::CoordinatorOwned(lifecycle) => {
      let quit = lifecycle
        .request_shutdown(ShutdownAction::Quit, Lifecycle::default_shutdown_deadline())
        .await;
      assert!(
        matches!(quit, ShutdownWait::Finished(ref o) if o.action == ShutdownAction::Quit),
        "{quit:?}"
      );
    }
    _ => panic!("expected CoordinatorOwned after post-Lifecycle port-in-use failure"),
  }
  assert!(message.contains(&format!("port {} is already in use", foreign.port)));
  assert!(message.contains("RTWiki has stopped."));
  assert!(
    !fixture.marker().exists(),
    "the marker is never created on failure"
  );
  // Every failure path closes the worker: the database is not left locked.
  assert!(
    database_is_openable(&fixture.paths.database_path),
    "the database must be closed and reopenable after a refused start"
  );
  foreign.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn missing_web_assets_is_reported_before_the_database_opens() {
  let fixture = Fixture::new(false);
  let failure = start_backend(&fixture.paths, fixture.options(0))
    .await
    .expect_err("missing assets must refuse to start");
  assert!(
    matches!(failure.error, BackendError::MissingWebAssets(_)),
    "{failure}"
  );
  assert!(failure.to_string().contains("web assets are missing"));
  assert!(
    !fixture.paths.database_path.exists(),
    "the web check runs before any database file is created"
  );
  assert!(!fixture.marker().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_existing_rtwiki_instance_is_borrowed_and_nothing_is_created() {
  let fixture = Fixture::new(true);
  let other = HeldPort::start(
    StatusCode::OK,
    r#"{"status":"ok","app":"RTWiki","version":"0.1.0"}"#,
  )
  .await;
  match start_backend(&fixture.paths, fixture.options(other.port))
    .await
    .expect("existing instance is not an error")
  {
    BackendStart::ExistingInstance { url } => {
      assert_eq!(url, format!("http://{HOST}:{}/", other.port));
    }
    BackendStart::Running(_) => panic!("a second backend must not start"),
  }
  assert!(!fixture.paths.database_path.exists(), "nothing is created");
  assert!(!fixture.marker().exists());
  other.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn configured_port_change_rebinds_in_process_and_closes_the_old_listener() {
  let fixture = Fixture::new(true);
  let backend = start_running(&fixture).await;
  let old_port = backend.current_port();
  assert!(backend.is_listening());
  assert_eq!(
    probe_existing_instance(HOST, old_port),
    ExistingInstanceProbe::Detected {
      url: format!("http://{HOST}:{old_port}/")
    }
  );
  assert!(
    fixture.marker().exists(),
    "started backend marks a clean run"
  );

  // A port that is free right now, chosen without touching 8080.
  let new_port = {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("addr").port()
  };
  let bound = backend
    .restart_on_port(new_port, LISTENER_DRAIN_TIMEOUT)
    .await
    .expect("rebind succeeds");
  assert_eq!(bound, new_port);
  assert_eq!(backend.current_port(), new_port);

  // Old listener closed, new one serving the same router/database.
  assert_eq!(
    probe_existing_instance(HOST, old_port),
    ExistingInstanceProbe::Free,
    "the old listener must be closed"
  );
  assert_eq!(
    probe_existing_instance(HOST, new_port),
    ExistingInstanceProbe::Detected {
      url: format!("http://{HOST}:{new_port}/")
    },
    "the new listener must serve /health"
  );
  assert!(
    fixture.marker().exists(),
    "a rebind is not a restart of the run"
  );

  // The settings API reports the live port, exactly as Bun's `getCurrentPort`.
  let settings_response = http_get(new_port, "/api/settings/server");
  assert!(
    settings_response.starts_with("HTTP/1.1 200"),
    "{settings_response}"
  );
  let settings: serde_json::Value =
    serde_json::from_str(response_body(&settings_response).trim()).expect("settings JSON");
  assert_eq!(settings["port"], serde_json::json!(new_port));
  assert_eq!(settings["restartRequired"], serde_json::json!(false));

  let outcome = backend
    .shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(matches!(outcome, ShutdownWait::Finished(_)), "{outcome:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_rebind_keeps_the_old_listener_serving() {
  let fixture = Fixture::new(true);
  let backend = start_running(&fixture).await;
  let old_port = backend.current_port();
  let foreign = HeldPort::start(StatusCode::IM_A_TEAPOT, r#"{"app":"Something else"}"#).await;

  let error = backend
    .restart_on_port(foreign.port, LISTENER_DRAIN_TIMEOUT)
    .await
    .expect_err("an occupied new port must fail");
  match &error {
    BackendError::RestartRefused {
      port,
      old_port: kept,
      ..
    } => {
      assert_eq!(*port, foreign.port);
      assert_eq!(*kept, old_port);
    }
    other => panic!("expected RestartRefused, got {other}"),
  }
  let message = error.to_string();
  assert!(message.contains(&format!("still running on port {old_port}")));
  // The replacement was bound first and failed, so the working server was
  // never stopped: it still answers on the old port.
  assert_eq!(
    probe_existing_instance(HOST, old_port),
    ExistingInstanceProbe::Detected {
      url: format!("http://{HOST}:{old_port}/")
    },
    "an occupied destination leaves the existing server serving"
  );

  let outcome = backend
    .shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(matches!(outcome, ShutdownWait::Finished(_)), "{outcome:?}");
  foreign.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restarting_on_the_same_port_is_a_no_op() {
  let fixture = Fixture::new(true);
  let backend = start_running(&fixture).await;
  let port = backend.current_port();

  let bound = backend
    .restart_on_port(port, LISTENER_DRAIN_TIMEOUT)
    .await
    .expect("the same healthy port is a no-op");
  assert_eq!(bound, port);
  assert_eq!(
    probe_existing_instance(HOST, port),
    ExistingInstanceProbe::Detected {
      url: format!("http://{HOST}:{port}/")
    },
    "the listener was not disturbed"
  );

  let outcome = backend
    .shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(matches!(outcome, ShutdownWait::Finished(_)), "{outcome:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clean_shutdown_stops_the_listener_checkpoints_and_removes_the_marker() {
  let fixture = Fixture::new(true);
  let backend = start_running(&fixture).await;
  let port = backend.current_port();
  assert!(fixture.marker().exists());
  assert!(!backend.database_is_closed());

  let outcome = backend
    .shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(
    matches!(
      outcome,
      ShutdownWait::Finished(ref o)
        if o.full_save_ok == Some(true) && o.exit_class == ShutdownExitClass::Clean
    ),
    "{outcome:?}"
  );
  assert!(
    !fixture.marker().exists(),
    "a clean exit removes the marker"
  );
  assert!(backend.database_is_closed());
  assert_eq!(
    probe_existing_instance(HOST, port),
    ExistingInstanceProbe::Free,
    "the listener is gone"
  );
  let wal = PathBuf::from(format!("{}-wal", fixture.paths.database_path.display()));
  let wal_len = std::fs::metadata(&wal).map(|meta| meta.len()).unwrap_or(0);
  assert_eq!(wal_len, 0, "no non-empty -wal survives a clean shutdown");
  assert!(database_is_openable(&fixture.paths.database_path));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_http_shutdown_route_cancels_the_signal_the_shell_watches() {
  let fixture = Fixture::new(true);
  let backend = start_running(&fixture).await;
  let port = backend.current_port();

  let token_response = http_get(port, "/api/shutdown/token");
  assert!(
    token_response.starts_with("HTTP/1.1 200"),
    "{token_response}"
  );
  let token_json: serde_json::Value =
    serde_json::from_str(response_body(&token_response).trim()).expect("token JSON");
  let token = token_json
    .get("token")
    .and_then(|value| value.as_str())
    .expect("token string")
    .to_string();

  let intent = backend.shutdown_intent();
  assert!(!intent.is_requested());
  let response = http_request(
    port,
    &format!(
      "POST /api/shutdown HTTP/1.1\r\nHost: {HOST}:{port}\r\nx-rtwiki-shutdown-token: {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    ),
  );
  assert!(response.starts_with("HTTP/1.1 202"), "{response}");
  assert!(response_body(&response).contains("shutting_down"));
  assert_eq!(
    intent.snapshot().action,
    Some(ShutdownAction::StopServer),
    "POST /api/shutdown requests StopServer on ShutdownIntent"
  );

  // The persistent coordinator automatically runs shutdown after the intent.
  let outcome = tokio::time::timeout(
    Lifecycle::default_shutdown_deadline(),
    backend.wait_for_shutdown(),
  )
  .await
  .expect("shutdown finishes");
  assert_eq!(outcome.action, ShutdownAction::StopServer, "{outcome:?}");
  // The shutdown closed admission for good: a restore that arrives after the
  // HTTP request is refused instead of entering a stopped backend.
  assert_eq!(restore_gate().admission(), RestoreAdmission::Stopped);
  let refused = restore_gate()
    .acquire()
    .await
    .expect_err("a stopped backend admits no restore");
  assert_eq!(refused.admission, RestoreAdmission::Stopped);
}
