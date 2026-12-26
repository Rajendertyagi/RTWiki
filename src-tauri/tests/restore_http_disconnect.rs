//! Mandatory Package 2 integration test: HTTP client disconnection immediately
//! after `202 Accepted` + concurrent `POST /api/shutdown` while restore is held
//! at a deterministic pre-preservation barrier.
//!
//! Proves deterministically over real loopback TCP:
//! 1. Disconnecting the HTTP client immediately after `POST /api/backup/restore`
//!    returns `202 Accepted` does NOT cancel or interrupt the restore task.
//! 2. A concurrent `POST /api/shutdown` arriving while the restore is paused at
//!    `open_maintenance` stays `Pending(RestoreSettling)` without closing the
//!    database.
//! 3. Releasing the barrier completes the restore durably
//!    (`LedgerStage::Succeeded`, preserved file on disk at the planned name)
//!    and then lets the concurrent shutdown finish cleanly.
//!
//! Kept in its own test binary because the process-wide `restore_gate()`
//! becomes terminal after the restore-triggered shutdown.

mod common;

use rtwiki_lib::core::config::RuntimePaths;
use rtwiki_lib::core::shutdown_intent::ShutdownAction;
use rtwiki_lib::features::backup::restore_service::{
  inspect_control_ledger, ControlLedgerRead, LedgerStage, MaintenanceConnection, MaintenanceError,
  RealRestoreFileOps, RestoreFileOps,
};
use rtwiki_lib::features::backup::{run_backup, BackupSlot};
use rtwiki_lib::shell::backend::{start_backend, BackendOptions, BackendStart};
use rtwiki_lib::shell::lifecycle::{Lifecycle, PendingReason, ShutdownState};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const HOST: &str = "127.0.0.1";
const INDEX_HTML: &str =
  "<!DOCTYPE html><html><head><title>RTWiki</title></head><body><div id=\"root\"></div></body></html>";
const DEFAULT_THEME: &str =
  r#"{"schemaVersion":1,"id":"default","name":"Test","primaryColor":"blue"}"#;

struct BarrierRestoreFileOps {
  entered_tx: Mutex<Option<mpsc::SyncSender<()>>>,
  release_rx: Mutex<Option<mpsc::Receiver<()>>>,
}

impl BarrierRestoreFileOps {
  fn new() -> (Self, mpsc::Receiver<()>, mpsc::SyncSender<()>) {
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::sync_channel(1);
    (
      Self {
        entered_tx: Mutex::new(Some(entered_tx)),
        release_rx: Mutex::new(Some(release_rx)),
      },
      entered_rx,
      release_tx,
    )
  }
}

impl RestoreFileOps for BarrierRestoreFileOps {
  fn open_maintenance(&self, path: &Path) -> Result<MaintenanceConnection, MaintenanceError> {
    if let Some(tx) = self.entered_tx.lock().expect("entered lock").take() {
      let _ = tx.send(());
    }
    if let Some(rx) = self.release_rx.lock().expect("release lock").take() {
      let _ = rx.recv_timeout(Duration::from_secs(10));
    }
    RealRestoreFileOps.open_maintenance(path)
  }
}

fn http_request(port: u16, raw: &str) -> String {
  let mut stream = TcpStream::connect((HOST, port)).expect("connect loopback");
  stream
    .set_read_timeout(Some(Duration::from_secs(10)))
    .expect("read timeout");
  stream.write_all(raw.as_bytes()).expect("write request");
  let mut response = String::new();
  stream.read_to_string(&mut response).expect("read response");
  response
}

fn response_body(response: &str) -> &str {
  response
    .split_once("\r\n\r\n")
    .map(|(_, body)| body)
    .unwrap_or("")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn http_client_disconnect_and_concurrent_shutdown_do_not_interrupt_restore_settlement() {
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

  let (barrier_ops, entered_rx, release_tx) = BarrierRestoreFileOps::new();
  let options = BackendOptions {
    host: HOST.to_string(),
    port: 0,
    schedule_check_interval: Some(Duration::from_secs(60)),
    schedule_kickoff: Some(Duration::from_secs(60)),
    restore_file_ops: Some(Arc::new(barrier_ops)),
    ..BackendOptions::default()
  };
  let backend = match start_backend(&paths, options)
    .await
    .expect("backend starts")
  {
    BackendStart::Running(backend) => backend,
    BackendStart::ExistingInstance { url } => panic!("nothing should be running: {url}"),
  };
  let port = backend.current_port();

  run_backup(
    Arc::clone(&backend.database()),
    paths.data_dir.clone(),
    BackupSlot::Daily,
    common::test_logger(),
  )
  .await
  .expect("create daily backup");

  let token_res = http_request(
    port,
    &format!(
      "GET /api/shutdown/token HTTP/1.1\r\nHost: {HOST}:{port}\r\nConnection: close\r\n\r\n"
    ),
  );
  assert!(token_res.starts_with("HTTP/1.1 200"), "{token_res}");
  let token_json: serde_json::Value =
    serde_json::from_str(response_body(&token_res).trim()).expect("token JSON");
  let token = token_json["token"].as_str().expect("token string");

  // Send POST /api/backup/restore over raw TCP, read the 202 response, and
  // immediately sever the client socket.
  let op_id = uuid::Uuid::new_v4().to_string();
  let body = serde_json::json!({
    "file": "rtwiki-backup-daily",
    "operationId": op_id,
  })
  .to_string();
  {
    let mut stream = TcpStream::connect((HOST, port)).expect("connect restore");
    stream
      .set_read_timeout(Some(Duration::from_secs(10)))
      .expect("read timeout");
    let raw = format!(
      "POST /api/backup/restore HTTP/1.1\r\n\
       Host: {HOST}:{port}\r\n\
       Content-Type: application/json\r\n\
       x-rtwiki-shutdown-token: {token}\r\n\
       Content-Length: {}\r\n\
       Connection: close\r\n\r\n\
       {body}",
      body.len()
    );
    stream.write_all(raw.as_bytes()).expect("write restore");
    let mut response = String::new();
    stream
      .read_to_string(&mut response)
      .expect("read 202 response");
    assert!(
      response.starts_with("HTTP/1.1 202"),
      "expected 202 Accepted, got: {response}"
    );
    let _ = stream.shutdown(Shutdown::Both);
  }

  // Wait deterministically until the restore reaches the pre-preservation barrier.
  entered_rx
    .recv_timeout(Duration::from_secs(10))
    .expect("restore reaches pre-preservation barrier after client disconnect");

  // Spawn the backend's shutdown watcher (same as production main.rs) before
  // issuing the concurrent HTTP `POST /api/shutdown`.
  let shutdown = {
    let backend = backend.clone();
    tokio::spawn(async move {
      tokio::time::timeout(
        Lifecycle::default_shutdown_deadline(),
        backend.wait_for_shutdown(),
      )
      .await
      .expect("shutdown completes after restore settles")
    })
  };

  // Issue a concurrent HTTP POST /api/shutdown while the restore is paused.
  let shutdown_res = http_request(
    port,
    &format!(
      "POST /api/shutdown HTTP/1.1\r\n\
       Host: {HOST}:{port}\r\n\
       x-rtwiki-shutdown-token: {token}\r\n\
       Content-Length: 0\r\n\
       Connection: close\r\n\r\n"
    ),
  );
  assert!(
    shutdown_res.starts_with("HTTP/1.1 200") || shutdown_res.starts_with("HTTP/1.1 202"),
    "expected accepted shutdown response, got: {shutdown_res}"
  );

  // Wait for the coordinator to enter Pending(RestoreSettling) and verify it
  // does NOT finish or close the database under the active restore.
  let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  while backend.shutdown_state() != ShutdownState::Pending(PendingReason::RestoreSettling) {
    assert!(
      tokio::time::Instant::now() < wait_deadline,
      "expected Pending(RestoreSettling), got {:?}",
      backend.shutdown_state()
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
  }
  assert!(
    !shutdown.is_finished(),
    "concurrent HTTP shutdown must stay pending while restore is in flight"
  );
  assert!(
    backend.is_listening(),
    "listener must remain up while shutdown is deferred in Pending(RestoreSettling)"
  );

  // Release the barrier: restore completes durably and concurrent shutdown finishes.
  release_tx
    .send(())
    .expect("release deterministic preservation barrier");

  let outcome = shutdown.await.expect("shutdown task");
  assert_eq!(outcome.action, ShutdownAction::StopServer, "{outcome:?}");
  assert!(backend.database_is_closed());

  match inspect_control_ledger(&paths.data_dir) {
    ControlLedgerRead::Ready(snapshot) => {
      let row = snapshot
        .operations
        .iter()
        .find(|row| row.operation_id == op_id)
        .expect("completed operation present in control ledger");
      assert_eq!(row.stage, LedgerStage::Succeeded);
      let planned = row
        .planned_preserved_filename
        .as_deref()
        .expect("planned preservation filename");
      assert_eq!(row.preserved_filename.as_deref(), Some(planned));
      assert!(paths.data_dir.join(planned).is_file());
    }
    other => panic!("expected Ready control ledger after restore completion, got {other:?}"),
  }
}
