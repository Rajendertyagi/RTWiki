//! Shared test helpers (plan Phase 2 task 12): unique temp directories
//! per test via `std::env::temp_dir` + uuid, with best-effort cleanup.
//!
//! Included from integration tests with `mod common;`.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rtwiki_lib::core::logging::{create_console_logger, LogContext, Logger, SharedLogger};

/// A unique temporary directory, removed (best-effort) on drop.
pub struct TempDir {
  path: PathBuf,
}

impl TempDir {
  pub fn new() -> Self {
    let path = std::env::temp_dir().join(format!("rtwiki-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&path).expect("create unique temp dir");
    Self { path }
  }

  pub fn join(&self, relative: impl AsRef<Path>) -> PathBuf {
    self.path.join(relative)
  }
}

impl Default for TempDir {
  fn default() -> Self {
    Self::new()
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    // Best-effort: a leaked DB handle on Windows can make removal fail;
    // the unique name means a leftover never affects another test.
    let _ = std::fs::remove_dir_all(&self.path);
  }
}

/// Console logger for tests: JSONL to stdout (captured by the test
/// harness), no filesystem side effects.
///
/// Each integration-test target compiles its own copy of this module, so
/// targets that never log see this helper as dead code; it is used by most
/// of the others.
#[allow(dead_code)]
pub fn test_logger() -> SharedLogger {
  create_console_logger()
}

/// Captures logger events as `level|message|key=value …`, so route tests can
/// assert what reached the server log without touching a log file. Pass a
/// clone's [`shared`](Self::shared) handle to `AppState::new` and keep the
/// original to read the events afterwards.
#[derive(Clone, Default)]
pub struct CapturingLogger {
  events: Arc<Mutex<Vec<String>>>,
}

impl CapturingLogger {
  pub fn events(&self) -> Vec<String> {
    self.events.lock().expect("log lock").clone()
  }

  pub fn shared(&self) -> SharedLogger {
    Arc::new(self.clone())
  }
}

impl Logger for CapturingLogger {
  fn info(&self, _message: &str, _context: LogContext<'_>) {}
  fn warn(&self, _message: &str, _context: LogContext<'_>) {}
  fn error(&self, message: &str, context: LogContext<'_>) {
    let fields = context
      .iter()
      .map(|(key, value)| format!("{key}={value}"))
      .collect::<Vec<_>>()
      .join(" ");
    self
      .events
      .lock()
      .expect("log lock")
      .push(format!("error|{message}|{fields}"));
  }
}

// ---------------------------------------------------------------------------
// HTTP route-test harness shared by the import and attachment suites
// (plan Phase 6): multipart builders, response wrapper and request helpers,
// moved here unchanged. Every integration-test target compiles its own copy,
// so the whole module allows dead code for targets that do not use it.
// ---------------------------------------------------------------------------

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use serde_json::Value;
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

pub(crate) const TIMEOUT: Duration = Duration::from_secs(120);

/// Waits until a shutdown has parked on an in-progress restore's permit.
/// Admission has no `Quiescing` phase (only `Running`/`Stopped`), so the
/// observable signal is the barrier waiting: the gate reports the restore in
/// progress. This is exactly what the embedded restore tests assert before
/// releasing the restore; the gate's own state is the barrier, no sleep
/// guesses how long the shutdown needs.
pub async fn wait_for_shutdown_to_quiesce() {
  use rtwiki_lib::features::backup::{restore_gate, RestoreAdmission};
  let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
  loop {
    if restore_gate().admission() == RestoreAdmission::Stopped
      && restore_gate().is_restore_in_progress()
    {
      return;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "the shutdown never closed admission while the restore was active"
    );
    tokio::task::yield_now().await;
  }
}

pub(crate) const HOST: &str = "127.0.0.1:8080";

pub(crate) const ORIGIN: &str = "http://127.0.0.1:8080";

// ---------------------------------------------------------------------------
// Multipart builder + request helpers
// ---------------------------------------------------------------------------

pub(crate) enum Part {
  File {
    name: &'static str,
    filename: String,
    content_type: Option<String>,
    bytes: Vec<u8>,
  },
  Text {
    name: &'static str,
    value: String,
  },
}

pub(crate) fn file_part(
  name: &'static str,
  filename: &str,
  content_type: &str,
  bytes: &[u8],
) -> Part {
  Part::File {
    name,
    filename: filename.to_string(),
    content_type: Some(content_type.to_string()),
    bytes: bytes.to_vec(),
  }
}

pub(crate) fn text_part(name: &'static str, value: impl Into<String>) -> Part {
  Part::Text {
    name,
    value: value.into(),
  }
}

pub(crate) const BOUNDARY: &str = "rtwiki-test-boundary-7d3a";

pub(crate) fn multipart_body(parts: &[Part]) -> Vec<u8> {
  let mut body: Vec<u8> = Vec::new();
  for part in parts {
    body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
    match part {
      Part::File {
        name,
        filename,
        content_type,
        bytes,
      } => {
        body.extend_from_slice(
          format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\n")
            .as_bytes(),
        );
        if let Some(content_type) = content_type {
          body.extend_from_slice(format!("Content-Type: {content_type}\r\n").as_bytes());
        }
        body.extend_from_slice(b"\r\n");
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
      }
      Part::Text { name, value } => {
        body.extend_from_slice(
          format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(value.as_bytes());
        body.extend_from_slice(b"\r\n");
      }
    }
  }
  body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
  body
}

pub(crate) fn multipart_content_type() -> String {
  format!("multipart/form-data; boundary={BOUNDARY}")
}

pub(crate) struct Response {
  pub(crate) status: StatusCode,
  pub(crate) headers: HeaderMap,
  pub(crate) body: Vec<u8>,
}

impl Response {
  pub(crate) fn json(&self) -> Value {
    serde_json::from_slice(&self.body).unwrap_or_else(|err| {
      panic!(
        "body must be JSON: {err}; body: {}",
        String::from_utf8_lossy(&self.body)
      )
    })
  }

  pub(crate) fn header(&self, name: &str) -> Option<&str> {
    self.headers.get(name).and_then(|value| value.to_str().ok())
  }
}

pub(crate) async fn send(
  router: &axum::Router,
  method: Method,
  path: &str,
  content_type: Option<&str>,
  body: Vec<u8>,
) -> Response {
  let mut builder = Request::builder()
    .method(method)
    .uri(format!("{ORIGIN}{path}"))
    .header("host", HOST);
  if let Some(content_type) = content_type {
    builder = builder.header("content-type", content_type);
  }
  let request = builder.body(Body::from(body)).expect("build request");
  let response = timeout(TIMEOUT, router.clone().oneshot(request))
    .await
    .expect("oneshot must not time out")
    .expect("oneshot must succeed");
  let status = response.status();
  let headers = response.headers().clone();
  let bytes = timeout(
    TIMEOUT,
    axum::body::to_bytes(response.into_body(), 512 * 1024 * 1024),
  )
  .await
  .expect("collect must not time out")
  .expect("collect body");
  Response {
    status,
    headers,
    body: bytes.to_vec(),
  }
}

pub(crate) async fn post_multipart(router: &axum::Router, path: &str, parts: &[Part]) -> Response {
  send(
    router,
    Method::POST,
    path,
    Some(&multipart_content_type()),
    multipart_body(parts),
  )
  .await
}

pub(crate) async fn post_json(router: &axum::Router, path: &str, body: Value) -> Response {
  send(
    router,
    Method::POST,
    path,
    Some("application/json"),
    body.to_string().into_bytes(),
  )
  .await
}

pub(crate) async fn get(router: &axum::Router, path: &str) -> Response {
  send(router, Method::GET, path, None, Vec::new()).await
}

pub(crate) async fn delete(router: &axum::Router, path: &str) -> Response {
  send(router, Method::DELETE, path, None, Vec::new()).await
}

// ---------------------------------------------------------------------------
// String-bodied HTTP helpers for the route suites. They assert on text
// bodies, while the attachment/import suites above compare exact bytes.
// ---------------------------------------------------------------------------

/// A route response whose body is decoded as UTF-8 text.
pub(crate) struct TextResponse {
  pub(crate) status: StatusCode,
  pub(crate) headers: HeaderMap,
  pub(crate) body: String,
}

impl TextResponse {
  pub(crate) fn json(&self) -> Value {
    serde_json::from_str(&self.body)
      .unwrap_or_else(|err| panic!("body must be JSON: {err}; body: {}", self.body))
  }
}

/// Runs one request against the router and collects a text response.
///
/// The caller supplies the full URI, every request header (including
/// `host`), the body, the response body cap and the timeout, so each suite
/// keeps its exact host/origin/limit semantics while sharing the request
/// execution and response collection.
pub(crate) async fn send_text(
  router: &axum::Router,
  method: Method,
  uri: &str,
  headers: &[(&str, &str)],
  body: &str,
  body_limit: usize,
  request_timeout: Duration,
) -> TextResponse {
  let mut builder = Request::builder().method(method).uri(uri);
  for (name, value) in headers {
    builder = builder.header(*name, *value);
  }
  let request = builder
    .body(Body::from(body.to_string()))
    .expect("build request");
  let response = timeout(request_timeout, router.clone().oneshot(request))
    .await
    .expect("oneshot must not time out")
    .expect("oneshot must succeed");
  let status = response.status();
  let headers = response.headers().clone();
  let bytes = timeout(
    request_timeout,
    axum::body::to_bytes(response.into_body(), body_limit),
  )
  .await
  .expect("collect must not time out")
  .expect("collect body");
  TextResponse {
    status,
    headers,
    body: String::from_utf8_lossy(&bytes).into_owned(),
  }
}

// ---------------------------------------------------------------------------
// Restore fault injection (shared by the backup_restore and shell_backend
// suites): the file-operation seam a restore runs through.
// ---------------------------------------------------------------------------

use rtwiki_lib::features::backup::{RealRestoreFileOps, RestoreFileOps};

/// Where [`PanickingOps`] panics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanicAt {
  /// In the first `exists` after the worker closed, before any rename.
  AfterClose,
  /// On the `-wal` rename: the main database is already moved aside.
  AfterMainRename,
  /// On the `-shm` rename: the main file and `-wal` are moved aside.
  AfterWalRename,
  /// Inside the candidate copy, after half the bytes were written.
  DuringCopy,
  /// In the rollback, before the preserved main database is renamed back
  /// (the half-written live file is already removed).
  DuringRollback,
}

/// Real file operations that panic at one chosen transition. Pretends the
/// sidecars exist so every rename in the swap runs.
pub struct PanickingOps {
  inner: RealRestoreFileOps,
  panic_at: PanicAt,
  renames: std::sync::atomic::AtomicUsize,
  exists_calls: std::sync::atomic::AtomicUsize,
}

impl PanickingOps {
  pub fn new(panic_at: PanicAt) -> Self {
    Self {
      inner: RealRestoreFileOps,
      panic_at,
      renames: std::sync::atomic::AtomicUsize::new(0),
      exists_calls: std::sync::atomic::AtomicUsize::new(0),
    }
  }

  fn is_sidecar(path: &Path) -> bool {
    let text = path.to_string_lossy();
    text.ends_with("-wal") || text.ends_with("-shm")
  }
}

impl RestoreFileOps for PanickingOps {
  fn exists(&self, path: &Path) -> bool {
    if self.panic_at == PanicAt::AfterClose
      && self
        .exists_calls
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        == 0
    {
      panic!("injected panic after the worker closed");
    }
    if Self::is_sidecar(path) {
      return true;
    }
    self.inner.exists(path)
  }

  fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
    let n = self
      .renames
      .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    match self.panic_at {
      PanicAt::AfterMainRename if n == 1 => {
        panic!("injected panic after the live database was moved aside")
      }
      PanicAt::AfterWalRename if n == 2 => {
        panic!("injected panic after the WAL sidecar was moved aside")
      }
      PanicAt::DuringRollback
        if from
          .file_name()
          .map(|name| name.to_string_lossy().starts_with("rtwiki.pre-restore-"))
          .unwrap_or(false)
          && !Self::is_sidecar(from) =>
      {
        panic!("injected panic during the rollback")
      }
      _ => {}
    }
    if Self::is_sidecar(from) {
      std::fs::write(to, b"sidecar")?;
      return Ok(());
    }
    self.inner.rename(from, to)
  }

  fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64> {
    match self.panic_at {
      PanicAt::DuringCopy => {
        // Half the backup reaches the live path before the task dies.
        let bytes = std::fs::read(from)?;
        std::fs::write(to, &bytes[..bytes.len() / 2])?;
        panic!("injected panic during the candidate copy");
      }
      // A copy failure is what puts the restore into its rollback, which the
      // panic then interrupts.
      PanicAt::DuringRollback => return Err(std::io::Error::other("injected copy failure")),
      _ => {}
    }
    self.inner.copy(from, to)
  }

  fn remove_file(&self, path: &Path) -> std::io::Result<()> {
    self.inner.remove_file(path)
  }
}
/// Filesystem operations that pause inside the candidate copy and panic when
/// released. Lets a test act while a restore still holds its settlement
/// permit (worker closed, live database moved aside).
pub struct PausedPanicOps {
  entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
  release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl PausedPanicOps {
  #[allow(clippy::type_complexity)]
  pub fn new() -> (
    Self,
    tokio::sync::oneshot::Receiver<()>,
    std::sync::mpsc::Sender<()>,
  ) {
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    (
      Self {
        entered: Mutex::new(Some(entered_tx)),
        release: Mutex::new(Some(release_rx)),
      },
      entered_rx,
      release_tx,
    )
  }

  fn is_sidecar(path: &Path) -> bool {
    let text = path.to_string_lossy();
    text.ends_with("-wal") || text.ends_with("-shm")
  }
}

impl RestoreFileOps for PausedPanicOps {
  fn exists(&self, path: &Path) -> bool {
    if Self::is_sidecar(path) {
      return true;
    }
    path.exists()
  }

  fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
    if Self::is_sidecar(from) {
      std::fs::write(to, b"sidecar")?;
      return Ok(());
    }
    std::fs::rename(from, to)
  }

  fn copy(&self, _from: &Path, _to: &Path) -> std::io::Result<u64> {
    if let Some(entered) = self.entered.lock().expect("entered").take() {
      let _ = entered.send(());
      if let Some(release) = self.release.lock().expect("release").take() {
        let _ = release.recv();
      }
    }
    panic!("injected panic during the candidate copy");
  }

  fn remove_file(&self, path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
      Ok(()) => Ok(()),
      Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
      Err(err) => Err(err),
    }
  }
}
