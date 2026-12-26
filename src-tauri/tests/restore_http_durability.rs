//! F6 integration test: real HTTP `POST /api/backup/restore` 202 durability
//! with a deterministic preservation barrier.
//!
//! Boots the real embedded backend on a loopback socket with a
//! `RestoreFileOps` barrier wrapping `RealRestoreFileOps`, creates a real
//! backup, fetches the shutdown token over HTTP, submits
//! `POST /api/backup/restore`, and proves deterministically (zero race):
//! 1. The HTTP response is `202 Accepted` with the matching `operationId`.
//! 2. While the restore is held deterministically at `open_maintenance` before
//!    preservation writes the pre-restore file, the on-disk SQLite
//!    `ControlLedger` ALREADY holds `LedgerStage::Staged` (committed after
//!    durable `Accepted` + HTTP `202`) and a valid `planned_preserved_filename`,
//!    with `preserved_filename == None` and the planned file not yet created on
//!    disk.
//! 3. After releasing the barrier, the restore completes through the production
//!    shutdown coordinator, closes the database, records
//!    `LedgerStage::Succeeded`, and writes the preserved pre-restore copy at
//!    the exact planned filename.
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
use rtwiki_lib::shell::lifecycle::Lifecycle;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const HOST: &str = "127.0.0.1";
const INDEX_HTML: &str =
  "<!DOCTYPE html><html><head><title>RTWiki</title></head><body><div id=\"root\"></div></body></html>";
const DEFAULT_THEME: &str =
  r#"{"schemaVersion":1,"id":"default","name":"Test","primaryColor":"blue"}"#;

/// Deterministic barrier on the official `RestoreFileOps::open_maintenance`
/// seam: pauses the restore after durable `Accepted` + HTTP `202` + `Staged`
/// and before preservation writes the pre-restore file, then delegates to
/// [`RealRestoreFileOps`].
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
async fn http_202_restore_is_durably_persisted_before_preservation_barrier_releases() {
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

  let op_id = uuid::Uuid::new_v4().to_string();
  let body = serde_json::json!({
    "file": "rtwiki-backup-daily",
    "operationId": op_id,
  })
  .to_string();
  let restore_res = http_request(
    port,
    &format!(
      "POST /api/backup/restore HTTP/1.1\r\n\
       Host: {HOST}:{port}\r\n\
       Content-Type: application/json\r\n\
       x-rtwiki-shutdown-token: {token}\r\n\
       Content-Length: {}\r\n\
       Connection: close\r\n\r\n\
       {body}",
      body.len()
    ),
  );
  assert!(
    restore_res.starts_with("HTTP/1.1 202"),
    "expected 202 Accepted, got: {restore_res}"
  );
  let accepted_json: serde_json::Value =
    serde_json::from_str(response_body(&restore_res).trim()).expect("202 JSON");
  assert_eq!(accepted_json["ok"], true);
  assert_eq!(accepted_json["operationId"], op_id);
  assert_eq!(accepted_json["stage"], "accepted");

  // Wait deterministically until the restore task reaches the pre-preservation
  // barrier inside `open_maintenance`: the HTTP 202 has already been sent, and
  // preservation has NOT written the pre-restore file yet.
  entered_rx
    .recv_timeout(Duration::from_secs(10))
    .expect("restore reaches deterministic pre-preservation barrier");

  let planned_name = match inspect_control_ledger(&paths.data_dir) {
    ControlLedgerRead::Ready(snapshot) => {
      let row = snapshot
        .operations
        .iter()
        .find(|row| row.operation_id == op_id)
        .expect("operation durably present in on-disk control ledger while paused at barrier");
      assert_eq!(
        row.stage,
        LedgerStage::Staged,
        "durable stage must be Staged before preservation runs"
      );
      assert_eq!(
        row.candidate_filename.as_deref(),
        Some("rtwiki-backup-daily")
      );
      assert_eq!(
        row.preserved_filename, None,
        "preserved_filename must still be None before preservation barrier releases"
      );
      let planned = row
        .planned_preserved_filename
        .clone()
        .expect("planned_preserved_filename persisted before HTTP 202");
      assert!(
        planned.starts_with("rtwiki.pre-restore-") && planned.ends_with("rtwiki.sqlite"),
        "unexpected planned preservation filename: {planned}"
      );
      planned
    }
    other => panic!("expected Ready control ledger at barrier, got {other:?}"),
  };
  assert!(
    !paths.data_dir.join(&planned_name).exists(),
    "planned pre-restore file must not exist on disk before preservation barrier releases"
  );

  // Release the barrier so real preservation and restore swap proceed to completion.
  release_tx
    .send(())
    .expect("release deterministic preservation barrier");

  let outcome = tokio::time::timeout(
    Lifecycle::default_shutdown_deadline(),
    backend.wait_for_shutdown(),
  )
  .await
  .expect("restore-triggered shutdown completes");
  assert_eq!(outcome.action, ShutdownAction::StopServer, "{outcome:?}");
  assert!(backend.database_is_closed());

  // Final durable state on disk matches the planned preservation filename.
  match inspect_control_ledger(&paths.data_dir) {
    ControlLedgerRead::Ready(snapshot) => {
      let row = snapshot
        .operations
        .iter()
        .find(|row| row.operation_id == op_id)
        .expect("completed operation present in control ledger");
      assert_eq!(row.stage, LedgerStage::Succeeded);
      assert_eq!(
        row.preserved_filename.as_deref(),
        Some(planned_name.as_str()),
        "preserved filename must match the planned filename committed before HTTP 202"
      );
    }
    other => panic!("expected Ready control ledger after restore completion, got {other:?}"),
  }
  assert!(
    paths.data_dir.join(&planned_name).is_file(),
    "preserved pre-restore copy must exist on disk at {planned_name}"
  );
}
