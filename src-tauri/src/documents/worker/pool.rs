//! Parent side: the bounded worker pool and its process lifecycle.

use crate::documents::trait_api::{
  DocumentFormat, DocumentParseError, ExtractedDocument, ExtractionWants, ParseLimits,
};
use std::io::Read as _;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::process::EXIT_GRACE;
use super::wire::{error_from_wire, WorkerRequest, WorkerResponse, MAX_RESPONSE_BYTES};
use super::WORKER_FLAG;

/// How much of a refused worker's stderr is kept for the log line. Bounded so
/// a chatty child cannot grow the parent's memory.
const MAX_WORKER_STDERR_BYTES: usize = 8 * 1024;

/// Outcome of one worker run, including the observability the timeout
/// proof needs: whether the child was reaped (`wait()` collected) and how
/// long the run took.
#[derive(Debug)]
pub struct WorkerReport {
  pub result: Result<ExtractedDocument, DocumentParseError>,
  pub pid: u32,
  pub reaped: bool,
  pub timed_out: bool,
  pub elapsed: Duration,
}

/// Keeps the in-flight gauge accurate for the whole duration of a parse and
/// releases the semaphore permit on drop (including unwind).
struct InFlight {
  _permit: OwnedSemaphorePermit,
  in_flight: Arc<AtomicUsize>,
}

impl Drop for InFlight {
  fn drop(&mut self) {
    self.in_flight.fetch_sub(1, Ordering::SeqCst);
  }
}

/// Parent-side pool: spawns the current executable in worker mode per
/// parse, bounded by an async semaphore.
pub struct ParserWorkerPool {
  exe: PathBuf,
  /// Acquired *before* the request bytes are copied or a process spawned,
  /// so a queued parse holds no memory and no blocking thread.
  semaphore: Arc<Semaphore>,
  envs: Vec<(String, String)>,
  in_flight: Arc<AtomicUsize>,
  max_in_flight: Arc<AtomicUsize>,
}

impl ParserWorkerPool {
  /// Pool spawning the current executable with `permits` concurrent parses.
  pub fn new(permits: usize) -> Self {
    let exe = std::env::current_exe().unwrap_or_default();
    Self::with_exe(exe, permits)
  }

  pub fn with_exe(exe: PathBuf, permits: usize) -> Self {
    ParserWorkerPool {
      exe,
      semaphore: Arc::new(Semaphore::new(permits.max(1))),
      envs: Vec::new(),
      in_flight: Arc::new(AtomicUsize::new(0)),
      max_in_flight: Arc::new(AtomicUsize::new(0)),
    }
  }

  /// High-water mark of concurrent worker parses. Exposed so the
  /// concurrency-bound test can prove the semaphore is actually enforced
  /// on the one path every parse goes through.
  pub fn max_in_flight(&self) -> usize {
    self.max_in_flight.load(Ordering::SeqCst)
  }

  /// Set an environment variable on spawned workers (tests use this for
  /// the slow-test hook).
  pub fn with_env(mut self, key: &str, value: &str) -> Self {
    self.envs.push((key.to_string(), value.to_string()));
    self
  }

  /// Waits for one concurrency permit. Only the permit is awaited; no
  /// request bytes are copied and no process is spawned until it is held.
  pub(super) async fn acquire_permit(&self) -> Option<OwnedSemaphorePermit> {
    self.semaphore.clone().acquire_owned().await.ok()
  }

  /// Parse through a worker process, acquiring a concurrency permit first.
  pub async fn parse(
    self: &Arc<Self>,
    parser_id: &str,
    format: DocumentFormat,
    bytes: &[u8],
    limits: &ParseLimits,
    wants: ExtractionWants,
  ) -> Result<ExtractedDocument, DocumentParseError> {
    self
      .parse_report(parser_id, format, bytes, limits, wants)
      .await
      .result
  }

  /// Parse through a worker process, returning the full report. Every
  /// caller goes through the semaphore here, so there is no unguarded
  /// path around the concurrency bound. The deadline covers the permit
  /// wait as well as the parse itself.
  pub async fn parse_report(
    self: &Arc<Self>,
    parser_id: &str,
    format: DocumentFormat,
    bytes: &[u8],
    limits: &ParseLimits,
    wants: ExtractionWants,
  ) -> WorkerReport {
    let started = Instant::now();
    let deadline = limits.deadline;
    let permit = match tokio::time::timeout(deadline, self.acquire_permit()).await {
      Ok(Some(permit)) => permit,
      Ok(None) => {
        return WorkerReport {
          result: Err(DocumentParseError::WorkerFailed(
            "parser worker pool closed".to_string(),
          )),
          pid: 0,
          reaped: false,
          timed_out: false,
          elapsed: started.elapsed(),
        }
      }
      Err(_) => {
        // The permit wait is part of the parse deadline: no process was
        // spawned and none needs killing.
        return WorkerReport {
          result: Err(DocumentParseError::WorkerTimeout),
          pid: 0,
          reaped: false,
          timed_out: true,
          elapsed: started.elapsed(),
        };
      }
    };
    let remaining = deadline.saturating_sub(started.elapsed());
    let pool = Arc::clone(self);
    let parser_id = parser_id.to_string();
    let bytes = bytes.to_vec();
    let limits = limits.clone();
    tokio::task::spawn_blocking(move || {
      pool.run_blocking(
        permit, started, remaining, &parser_id, format, &bytes, &limits, wants,
      )
    })
    .await
    .unwrap_or_else(|err| WorkerReport {
      result: Err(DocumentParseError::WorkerFailed(format!(
        "parser worker task failed: {err}"
      ))),
      pid: 0,
      reaped: false,
      timed_out: false,
      elapsed: started.elapsed(),
    })
  }

  /// The blocking half: spawn the child, write the request, wait for the
  /// framed response within `deadline_left`, then kill/reap.
  #[allow(clippy::too_many_arguments)]
  fn run_blocking(
    &self,
    permit: OwnedSemaphorePermit,
    started: Instant,
    deadline_left: Duration,
    parser_id: &str,
    format: DocumentFormat,
    bytes: &[u8],
    limits: &ParseLimits,
    wants: ExtractionWants,
  ) -> WorkerReport {
    let _in_flight = {
      let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
      self.max_in_flight.fetch_max(now, Ordering::SeqCst);
      InFlight {
        _permit: permit,
        in_flight: Arc::clone(&self.in_flight),
      }
    };

    let request = WorkerRequest {
      parser_id: parser_id.to_string(),
      format,
      byte_len: bytes.len() as u64,
      limits: limits.clone(),
      want_markdown: wants.markdown,
      want_images: wants.images,
    };
    let header = match serde_json::to_vec(&request) {
      Ok(header) => header,
      Err(err) => {
        return WorkerReport {
          result: Err(DocumentParseError::WorkerFailed(format!(
            "serialise request: {err}"
          ))),
          pid: 0,
          reaped: false,
          timed_out: false,
          elapsed: started.elapsed(),
        }
      }
    };

    let mut command = Command::new(&self.exe);
    command
      .arg(WORKER_FLAG)
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      // Captured so a worker panic or library diagnostic is not silently
      // discarded; drained concurrently and logged only on refusal.
      .stderr(Stdio::piped());
    for (key, value) in &self.envs {
      command.env(key, value);
    }
    let child: Child = match command.spawn() {
      Ok(child) => child,
      Err(err) => {
        return WorkerReport {
          result: Err(DocumentParseError::WorkerFailed(format!(
            "spawn worker: {err}"
          ))),
          pid: 0,
          reaped: false,
          timed_out: false,
          elapsed: started.elapsed(),
        }
      }
    };
    let pid = child.id();
    // std has no `Command::kill_on_drop`; the guard gives the same
    // guarantee: if the parent unwinds between spawn and kill/reap, dropping
    // still terminates and reaps the child.
    let mut child = ChildGuard::new(child);

    // Writer thread: header + bytes, then close stdin so the worker's
    // read_exact completes. Reader thread: framed response. The calling
    // thread only waits on the channel with the deadline — no pipe can
    // deadlock against a full buffer. `thread::scope` borrows the request
    // bytes instead of copying the whole document for the writer.
    let mut stdin = child.stdin.take().expect("stdin piped");
    let mut stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take();
    let (tx, rx) = mpsc::channel::<Result<Vec<u8>, String>>();

    let (result, timed_out, reaped, stderr_text) = std::thread::scope(|scope| {
      let header = &header;
      scope.spawn(move || {
        let _ = stdin.write_all(&(header.len() as u64).to_le_bytes());
        let _ = stdin.write_all(header);
        let _ = stdin.write_all(bytes);
        let _ = stdin.flush();
        // stdin drops here, signalling EOF to the worker.
      });

      scope.spawn(move || {
        let send = |value: Result<Vec<u8>, String>| {
          let _ = tx.send(value);
        };
        let mut len_buf = [0u8; 8];
        if let Err(err) = stdout.read_exact(&mut len_buf) {
          send(Err(format!("read response length: {err}")));
          return;
        }
        let len = u64::from_le_bytes(len_buf);
        if len > MAX_RESPONSE_BYTES {
          send(Err("worker response too large".to_string()));
          return;
        }
        let mut payload = vec![0u8; len as usize];
        match stdout.read_exact(&mut payload) {
          Ok(()) => send(Ok(payload)),
          Err(err) => send(Err(format!("read response payload: {err}"))),
        }
      });

      let stderr_handle = stderr.map(|stderr| scope.spawn(move || read_bounded_stderr(stderr)));

      let (result, timed_out) = match rx.recv_timeout(deadline_left) {
        Ok(Ok(payload)) => match serde_json::from_slice::<WorkerResponse>(&payload) {
          Ok(response) if response.ok => match response.document {
            Some(document) => (Ok(document), false),
            None => (
              Err(DocumentParseError::WorkerFailed(
                "worker replied ok without a document".to_string(),
              )),
              false,
            ),
          },
          Ok(response) => (
            Err(
              response
                .error
                .map(error_from_wire)
                .unwrap_or_else(|| DocumentParseError::WorkerFailed("empty error".to_string())),
            ),
            false,
          ),
          Err(err) => (
            Err(DocumentParseError::WorkerFailed(format!(
              "decode response: {err}"
            ))),
            false,
          ),
        },
        Ok(Err(message)) => (Err(DocumentParseError::WorkerFailed(message)), false),
        Err(mpsc::RecvTimeoutError::Timeout) => {
          // Hard deadline: kill the child and reap it. This is the proof
          // tokio::time::timeout around spawn_blocking cannot give.
          let _ = child.kill();
          (Err(DocumentParseError::WorkerTimeout), true)
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => (
          Err(DocumentParseError::WorkerFailed(
            "worker closed stdout without responding".to_string(),
          )),
          false,
        ),
      };

      // Reap before joining: wait() collects the status (bounded grace,
      // killing a lingering worker) and closes the pipes the reader and
      // stderr threads may still be blocked on.
      let reaped = reap(&mut child);
      let stderr_text = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
      (result, timed_out, reaped, stderr_text)
    });

    if result.is_err() && !stderr_text.is_empty() {
      log::warn!(
        "parser worker {pid} refused a parse; stderr: {}",
        stderr_text.trim_end()
      );
    }

    WorkerReport {
      result,
      pid,
      reaped,
      timed_out,
      elapsed: started.elapsed(),
    }
  }
}

/// Owns the worker child: kills and reaps it on drop unless it was already
/// reaped. The std equivalent of tokio's `Command::kill_on_drop(true)`.
struct ChildGuard(Option<Child>);

impl ChildGuard {
  fn new(child: Child) -> Self {
    ChildGuard(Some(child))
  }
}

impl std::ops::Deref for ChildGuard {
  type Target = Child;

  fn deref(&self) -> &Child {
    self.0.as_ref().expect("worker child present until drop")
  }
}

impl std::ops::DerefMut for ChildGuard {
  fn deref_mut(&mut self) -> &mut Child {
    self.0.as_mut().expect("worker child present until drop")
  }
}

impl Drop for ChildGuard {
  fn drop(&mut self) {
    if let Some(mut child) = self.0.take() {
      let _ = child.kill();
      let _ = child.wait();
    }
  }
}

/// Drains a child's stderr, keeping only the last [`MAX_WORKER_STDERR_BYTES`]
/// so a chatty worker cannot grow the parent's memory.
fn read_bounded_stderr(mut stderr: impl std::io::Read) -> String {
  let mut kept: Vec<u8> = Vec::new();
  let mut buffer = [0u8; 4096];
  loop {
    match stderr.read(&mut buffer) {
      Ok(0) | Err(_) => break,
      Ok(read) => {
        kept.extend_from_slice(&buffer[..read]);
        if kept.len() > MAX_WORKER_STDERR_BYTES {
          let excess = kept.len() - MAX_WORKER_STDERR_BYTES;
          kept.drain(..excess);
        }
      }
    }
  }
  String::from_utf8_lossy(&kept).into_owned()
}

fn reap(child: &mut Child) -> bool {
  let deadline = Instant::now() + EXIT_GRACE;
  loop {
    match child.try_wait() {
      Ok(Some(_status)) => return true,
      Ok(None) => {
        if Instant::now() >= deadline {
          let _ = child.kill();
          return child.wait().is_ok();
        }
        std::thread::sleep(Duration::from_millis(5));
      }
      Err(_) => return false,
    }
  }
}
