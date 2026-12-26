//! Mandatory Package 2 integration test: HTTP client disconnection BEFORE
//! durable restore acceptance (`202 Accepted`).
//!
//! Proves deterministically over real loopback TCP:
//! 1. Severing an incomplete `POST /api/backup/restore` request before handler
//!    dispatch leaves `restore_gate()` idle, writes no control-ledger row, and
//!    keeps the backend healthy.
//! 2. Severing the TCP connection after sending a full `POST /api/backup/restore`
//!    request while `native_restore_task` is parked on `backup_gate()` strictly
//!    BEFORE durable acceptance (and before any HTTP response is written) does
//!    not strand `restore_gate()` or `backup_gate()`: once the backup lease is
//!    released, the detached task completes durable acceptance and restore
//!    settlement cleanly (`LedgerStage::Succeeded`, preserved file on disk) and
//!    triggers `StopServer` shutdown.
//!
//! Kept in its own test binary because the process-wide `restore_gate()`
//! becomes terminal after the restore-triggered shutdown.

mod common;

use rtwiki_lib::core::config::RuntimePaths;
use rtwiki_lib::core::shutdown_intent::ShutdownAction;
use rtwiki_lib::features::backup::restore_service::{
  inspect_control_ledger, restore_gate, ControlLedgerRead, LedgerStage,
};
use rtwiki_lib::features::backup::{backup_gate, run_backup, BackupSlot};
use rtwiki_lib::shell::backend::{start_backend, BackendOptions, BackendStart};
use rtwiki_lib::shell::lifecycle::Lifecycle;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::time::Duration;

const HOST: &str = "127.0.0.1";
const INDEX_HTML: &str =
  "<!DOCTYPE html><html><head><title>RTWiki</title></head><body><div id=\"root\"></div></body></html>";
const DEFAULT_THEME: &str =
  r#"{"schemaVersion":1,"id":"default","name":"Test","primaryColor":"blue"}"#;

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

fn ledger_has_no_operations(data_dir: &std::path::Path) -> bool {
  match inspect_control_ledger(data_dir) {
    ControlLedgerRead::Absent => true,
    ControlLedgerRead::Ready(snapshot) => snapshot.operations.is_empty(),
    _ => false,
  }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn http_client_disconnect_before_acceptance_leaves_no_stranded_ownership_and_settles_cleanly()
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

  // Phase A: Client severs TCP mid-body before handler dispatch.
  {
    let mut stream = TcpStream::connect((HOST, port)).expect("connect truncated restore");
    let raw = format!(
      "POST /api/backup/restore HTTP/1.1\r\n\
       Host: {HOST}:{port}\r\n\
       Content-Type: application/json\r\n\
       x-rtwiki-shutdown-token: {token}\r\n\
       Content-Length: 120\r\n\
       Connection: close\r\n\r\n\
       {{\"file\":\"rtwiki-backup-daily\""
    );
    stream.write_all(raw.as_bytes()).expect("write partial");
    let _ = stream.shutdown(Shutdown::Both);
  }
  // Confirm server stays healthy and no restore or ledger entry was started.
  let health_res = http_request(
    port,
    &format!(
      "GET /api/shutdown/token HTTP/1.1\r\nHost: {HOST}:{port}\r\nConnection: close\r\n\r\n"
    ),
  );
  assert!(health_res.starts_with("HTTP/1.1 200"), "{health_res}");
  assert!(!restore_gate().is_restore_in_progress());
  assert!(ledger_has_no_operations(&paths.data_dir));

  // Phase B: Hold the backup gate so `native_restore_task` parks strictly
  // BEFORE durable acceptance, then disconnect the HTTP client BEFORE `202`.
  let held_backup = backup_gate()
    .lock_after_interrupt(Duration::from_secs(5))
    .await
    .expect("acquire backup gate before restore");

  let op_id = uuid::Uuid::new_v4().to_string();
  let body = serde_json::json!({
    "file": "rtwiki-backup-daily",
    "operationId": op_id,
  })
  .to_string();

  let mut stream = TcpStream::connect((HOST, port)).expect("connect restore");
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
  stream.flush().expect("flush restore");

  // Wait deterministically until `native_restore_task` claims restore_gate
  // and parks awaiting `backup_gate()`.
  let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  while restore_gate().active_operation_id().as_deref() != Some(op_id.as_str()) {
    assert!(
      tokio::time::Instant::now() < wait_deadline,
      "expected native_restore_task to acquire restore_gate before acceptance"
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
  }

  // Confirm no durable `accepted` record exists yet, then sever the HTTP
  // client socket strictly before any HTTP `202` response is written.
  assert!(
    ledger_has_no_operations(&paths.data_dir),
    "no durable accepted row may exist while parked on backup_gate()"
  );
  let _ = stream.shutdown(Shutdown::Both);
  drop(stream);

  // Release the backup gate: the detached task proceeds through durable
  // acceptance and settlement cleanly without stranding ownership.
  drop(held_backup);

  let outcome = tokio::time::timeout(
    Lifecycle::default_shutdown_deadline(),
    backend.wait_for_shutdown(),
  )
  .await
  .expect("shutdown completes cleanly after pre-acceptance client disconnect");
  assert_eq!(outcome.action, ShutdownAction::StopServer, "{outcome:?}");
  assert!(backend.database_is_closed());
  assert!(!restore_gate().is_restore_in_progress());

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
