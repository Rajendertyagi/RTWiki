use super::start::ensure_writable_dir;
use super::*;
use std::time::Duration;

#[test]
fn backend_mode_defaults_to_embedded_and_only_sidecar_rolls_back() {
  assert_eq!(BackendMode::from_env_value(None), BackendMode::Embedded);
  assert_eq!(BackendMode::from_env_value(Some("")), BackendMode::Embedded);
  assert_eq!(
    BackendMode::from_env_value(Some("rust")),
    BackendMode::Embedded
  );
  assert_eq!(
    BackendMode::from_env_value(Some("sidecar")),
    BackendMode::Sidecar
  );
  assert_eq!(
    BackendMode::from_env_value(Some("  SIDECAR ")),
    BackendMode::Sidecar
  );
  assert!(BackendMode::Sidecar.uses_sidecar());
  assert!(!BackendMode::Embedded.uses_sidecar());
}

#[test]
fn unwritable_directory_is_reported_with_its_path() {
  // A file where the directory belongs makes create_dir_all fail.
  let base = std::env::temp_dir().join(format!("rtwiki-writable-test-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&base).expect("base");
  let blocked = base.join("data");
  std::fs::write(&blocked, "not a directory").expect("file");
  let error = ensure_writable_dir(&blocked).expect_err("must refuse");
  match error {
    BackendError::Unwritable { path, .. } => assert_eq!(path, blocked),
    other => panic!("expected Unwritable, got {other}"),
  }
  let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn writable_directory_is_accepted_and_the_probe_is_removed() {
  let dir = std::env::temp_dir().join(format!("rtwiki-writable-ok-{}", uuid::Uuid::new_v4()));
  ensure_writable_dir(&dir).expect("writable");
  assert!(dir.is_dir());
  let leftovers: Vec<_> = std::fs::read_dir(&dir)
    .expect("read")
    .filter_map(Result::ok)
    .map(|entry| entry.file_name())
    .collect();
  assert!(
    leftovers.is_empty(),
    "probe file must be removed: {leftovers:?}"
  );
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn port_in_use_message_is_buns_exact_text() {
  let message = BackendError::PortInUse { port: 8080 }.to_string();
  assert!(message.starts_with("Failed to start server: port 8080 is already in use."));
  assert!(message.contains("RTWiki.exe --port <other-port>"));
  assert!(message.contains("If another copy of RTWiki is already running, close it first."));
  assert!(message.ends_with("RTWiki has stopped."));
}

#[tokio::test]
async fn the_listener_stop_drains_asynchronously_and_is_idempotent() {
  use super::listener::ListenerControl;

  let control = ListenerControl::new("127.0.0.1");
  let router = axum::Router::new().route("/health", axum::routing::get(|| async { "ok" }));
  let port = control.start(0, router).await.expect("bind");
  assert!(control.is_listening());
  assert_eq!(control.current_port(), Some(port));

  assert!(
    control.stop(Duration::from_secs(5)).await,
    "the serve task drains and signals completion"
  );
  assert!(!control.is_listening());
  // Stopping again is a no-op success.
  assert!(control.stop(Duration::from_secs(5)).await);
}

/// The bind goes through tokio's `(host, port)` resolution now: a taken port
/// must still surface as `AddrInUse`, which is exactly what `start_backend`
/// maps to Bun's "port is already in use" message.
#[tokio::test]
async fn an_occupied_port_is_reported_as_addr_in_use() {
  use super::listener::ListenerControl;

  let first = ListenerControl::new("127.0.0.1");
  let router = axum::Router::new().route("/health", axum::routing::get(|| async { "ok" }));
  let port = first.start(0, router.clone()).await.expect("first bind");

  let second = ListenerControl::new("127.0.0.1");
  let error = second
    .start(port, router)
    .await
    .expect_err("the port is taken by the first listener");
  assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);

  assert!(first.stop(Duration::from_secs(5)).await);
}
