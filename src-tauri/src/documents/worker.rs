//! Worker-process hard timeout (plan §6.3/§6.4 exit gate).
//!
//! A started `spawn_blocking` task cannot be cancelled, so `tokio::time::
//! timeout` alone is not evidence of a parser deadline. Instead the parent
//! spawns this same executable with [`WORKER_FLAG`], writes one framed
//! request (parser id + format + limits + bytes) to its stdin, and reads
//! one framed JSON response from its stdout — with a deadline. On expiry
//! the parent kills the child and reaps it with `wait()`, returning a
//! timeout refusal. The integration test in `tests/parser_worker.rs`
//! proves both the normal round-trip and the kill-on-deadline path.
//!
//! Framing: `u64 LE header_len | header JSON | raw bytes` in;
//! `u64 LE payload_len | JSON` out. Images travel base64 inside the JSON
//! (see `ExtractedImage`'s serde impl).

use crate::documents::trait_api::{
  DocumentFormat, DocumentParseError, ExtractedDocument, ParseLimits, RefusalDetail,
};
use serde::{Deserialize, Serialize};
use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// CLI flag selecting worker mode. Checked in `main.rs` before the Tauri
/// run starts.
pub const WORKER_FLAG: &str = "--rtwiki-parser-worker";

/// Default parser-worker concurrency. Bun has no equivalent constant (its
/// single-threaded server serializes parses implicitly); this named Rust
/// constant bounds simultaneous worker processes for the one-desktop-user
/// budget. Configurable via [`ParserWorkerPool::new`].
pub const DEFAULT_PARSER_WORKER_CONCURRENCY: usize = 2;

/// Parser id of the documented test hook: sleeps instead of parsing so the
/// kill-on-deadline path can be proven deterministically. Recognized only
/// when `RTWIKI_PARSER_WORKER_ALLOW_SLOW_TEST=1` is set in the worker's
/// environment (the integration test sets it on the child it spawns);
/// production never sets it and never requests this id.
pub const SLOW_TEST_PARSER_ID: &str = "test-slow";
const SLOW_TEST_ENV: &str = "RTWIKI_PARSER_WORKER_ALLOW_SLOW_TEST";

const MAX_HEADER_BYTES: u64 = 1024 * 1024;
const MAX_RESPONSE_BYTES: u64 = 512 * 1024 * 1024;
const EXIT_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Serialize, Deserialize)]
struct WorkerRequest {
  parser_id: String,
  format: DocumentFormat,
  byte_len: u64,
  limits: ParseLimits,
}

#[derive(Debug, Serialize, Deserialize)]
struct WorkerResponse {
  ok: bool,
  #[serde(default)]
  document: Option<ExtractedDocument>,
  #[serde(default)]
  error: Option<WireError>,
}

#[derive(Debug, Serialize, Deserialize)]
struct WireError {
  reason: String,
  #[serde(default)]
  detail: Option<String>,
  #[serde(default)]
  parser_id: Option<String>,
  #[serde(default)]
  message: Option<String>,
}

fn error_to_wire(err: &DocumentParseError) -> WireError {
  WireError {
    reason: err.rejection_reason().to_string(),
    detail: err.refusal_detail().map(|d| d.as_str().to_string()),
    parser_id: match err {
      DocumentParseError::UnsupportedParser { parser_id } => Some(parser_id.clone()),
      _ => None,
    },
    message: match err {
      DocumentParseError::WorkerFailed(message) => Some(message.clone()),
      _ => None,
    },
  }
}

fn error_from_wire(wire: WireError) -> DocumentParseError {
  let detail = wire.detail.as_deref().and_then(|d| match d {
    "limit_exceeded" => Some(RefusalDetail::LimitExceeded),
    "timeout" => Some(RefusalDetail::Timeout),
    _ => Some(RefusalDetail::Malformed),
  });
  match wire.reason.as_str() {
    "empty" => DocumentParseError::Empty,
    // UnsupportedParser rides the unsupported_type code on the wire; the
    // parser_id field distinguishes it from a genuine unsupported_type.
    "unsupported_type" => match wire.parser_id {
      Some(parser_id) => DocumentParseError::UnsupportedParser { parser_id },
      None => DocumentParseError::UnsupportedType,
    },
    "legacy_office" => DocumentParseError::LegacyOffice,
    "password_protected" => DocumentParseError::PasswordProtected,
    "conversion_failed" => DocumentParseError::ConversionFailed,
    "extract_failed" => DocumentParseError::ExtractFailed {
      detail: detail.unwrap_or(RefusalDetail::Malformed),
    },
    _ => DocumentParseError::WorkerFailed(format!(
      "unrecognised worker refusal: {}",
      wire.reason
    )),
  }
}

// ---------------------------------------------------------------------------
// Worker mode (child side)
// ---------------------------------------------------------------------------

/// Run one framed parse request from stdin and write the framed response
/// to stdout. Returns the process exit code.
pub fn run_worker() -> i32 {
  match run_worker_inner() {
    Ok(()) => 0,
    Err(_) => 1,
  }
}

fn run_worker_inner() -> Result<(), Box<dyn std::error::Error>> {
  let mut stdin = std::io::stdin().lock();
  let mut header_len_buf = [0u8; 8];
  stdin.read_exact(&mut header_len_buf)?;
  let header_len = u64::from_le_bytes(header_len_buf);
  if header_len > MAX_HEADER_BYTES {
    return Err("worker header too large".into());
  }
  let mut header_buf = vec![0u8; header_len as usize];
  stdin.read_exact(&mut header_buf)?;
  let request: WorkerRequest = serde_json::from_slice(&header_buf)?;
  if request.byte_len > request.limits.max_input_bytes {
    write_response(&WorkerResponse {
      ok: false,
      document: None,
      error: Some(error_to_wire(&DocumentParseError::limit_exceeded())),
    })?;
    return Ok(());
  }
  let mut bytes = vec![0u8; request.byte_len as usize];
  stdin.read_exact(&mut bytes)?;

  // Documented test hook (see SLOW_TEST_PARSER_ID): sleep past any test
  // deadline so the parent's kill path is exercised. Env-gated.
  if request.parser_id == SLOW_TEST_PARSER_ID
    && std::env::var(SLOW_TEST_ENV).as_deref() == Ok("1")
  {
    std::thread::sleep(Duration::from_secs(60));
  }

  let response = dispatch(&request, &bytes);
  write_response(&response)
}

fn dispatch(request: &WorkerRequest, bytes: &[u8]) -> WorkerResponse {
  let Some(parser) = crate::documents::parser_by_id(&request.parser_id) else {
    return WorkerResponse {
      ok: false,
      document: None,
      error: Some(error_to_wire(&DocumentParseError::UnsupportedParser {
        parser_id: request.parser_id.clone(),
      })),
    };
  };
  if !parser.supports(request.format) {
    return WorkerResponse {
      ok: false,
      document: None,
      error: Some(error_to_wire(&DocumentParseError::UnsupportedParser {
        parser_id: request.parser_id.clone(),
      })),
    };
  }
  match parser.extract(bytes, request.format, &request.limits) {
    Ok(document) => WorkerResponse {
      ok: true,
      document: Some(document),
      error: None,
    },
    Err(err) => WorkerResponse {
      ok: false,
      document: None,
      error: Some(error_to_wire(&err)),
    },
  }
}

fn write_response(response: &WorkerResponse) -> Result<(), Box<dyn std::error::Error>> {
  let payload = serde_json::to_vec(response)?;
  let mut stdout = std::io::stdout().lock();
  stdout.write_all(&(payload.len() as u64).to_le_bytes())?;
  stdout.write_all(&payload)?;
  stdout.flush()?;
  Ok(())
}

// ---------------------------------------------------------------------------
// Parent side
// ---------------------------------------------------------------------------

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

/// A counting semaphore over worker processes (std has none). Permits are
/// released when the guard drops, including on panic unwind.
struct CountingSemaphore {
  state: std::sync::Mutex<usize>,
  available: std::sync::Condvar,
}

struct Permit<'a> {
  semaphore: &'a CountingSemaphore,
}

impl Drop for Permit<'_> {
  fn drop(&mut self) {
    let mut permits = self.semaphore.state.lock().unwrap_or_else(|e| e.into_inner());
    *permits += 1;
    self.semaphore.available.notify_one();
  }
}

/// Keeps the in-flight gauge accurate for the whole duration of a parse,
/// including every early return, and releases the semaphore permit on drop.
struct InFlight<'a> {
  pool: &'a ParserWorkerPool,
  _permit: Permit<'a>,
}

impl Drop for InFlight<'_> {
  fn drop(&mut self) {
    self
      .pool
      .in_flight
      .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
  }
}

/// Parent-side pool: spawns the current executable in worker mode per
/// parse, bounded by a semaphore.
pub struct ParserWorkerPool {
  exe: PathBuf,
  semaphore: CountingSemaphore,
  envs: Vec<(String, String)>,
  in_flight: std::sync::atomic::AtomicUsize,
  max_in_flight: std::sync::atomic::AtomicUsize,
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
      semaphore: CountingSemaphore {
        state: std::sync::Mutex::new(permits.max(1)),
        available: std::sync::Condvar::new(),
      },
      envs: Vec::new(),
      in_flight: std::sync::atomic::AtomicUsize::new(0),
      max_in_flight: std::sync::atomic::AtomicUsize::new(0),
    }
  }

  /// High-water mark of concurrent worker parses. Exposed so the
  /// concurrency-bound test can prove the semaphore is actually enforced
  /// on the one path every parse goes through.
  pub fn max_in_flight(&self) -> usize {
    self.max_in_flight.load(std::sync::atomic::Ordering::SeqCst)
  }

  /// Set an environment variable on spawned workers (tests use this for
  /// the slow-test hook).
  pub fn with_env(mut self, key: &str, value: &str) -> Self {
    self.envs.push((key.to_string(), value.to_string()));
    self
  }

  /// Parse through a worker process, acquiring a concurrency permit first.
  pub fn parse(
    &self,
    parser_id: &str,
    format: DocumentFormat,
    bytes: &[u8],
    limits: &ParseLimits,
  ) -> Result<ExtractedDocument, DocumentParseError> {
    self.parse_report(parser_id, format, bytes, limits).result
  }

  fn acquire(&self) -> Permit<'_> {
    let mut permits = self.semaphore.state.lock().unwrap_or_else(|e| e.into_inner());
    while *permits == 0 {
      permits = self
        .semaphore
        .available
        .wait(permits)
        .unwrap_or_else(|e| e.into_inner());
    }
    *permits -= 1;
    Permit {
      semaphore: &self.semaphore,
    }
  }

  /// Parse through a worker process, returning the full report. Every
  /// caller goes through the semaphore here, so there is no unguarded
  /// path around the concurrency bound.
  pub fn parse_report(
    &self,
    parser_id: &str,
    format: DocumentFormat,
    bytes: &[u8],
    limits: &ParseLimits,
  ) -> WorkerReport {
    use std::sync::atomic::Ordering;
    let _in_flight = {
      let permit = self.acquire();
      let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
      self.max_in_flight.fetch_max(now, Ordering::SeqCst);
      InFlight {
        pool: self,
        _permit: permit,
      }
    };
    let started = Instant::now();
    let request = WorkerRequest {
      parser_id: parser_id.to_string(),
      format,
      byte_len: bytes.len() as u64,
      limits: limits.clone(),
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
      .stderr(Stdio::null());
    for (key, value) in &self.envs {
      command.env(key, value);
    }
    let mut child: Child = match command.spawn() {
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

    // Writer thread: header + bytes, then close stdin so the worker's
    // read_exact completes. Reader thread: framed response. The calling
    // thread only waits on the channel with the deadline — no pipe can
    // deadlock against a full buffer.
    let mut stdin = child.stdin.take().expect("stdin piped");
    let bytes_owned = bytes.to_vec();
    let writer = std::thread::spawn(move || {
      let _ = stdin.write_all(&(header.len() as u64).to_le_bytes());
      let _ = stdin.write_all(&header);
      let _ = stdin.write_all(&bytes_owned);
      let _ = stdin.flush();
      // stdin drops here, signalling EOF to the worker.
    });

    let mut stdout = child.stdout.take().expect("stdout piped");
    let (tx, rx) = mpsc::channel::<Result<Vec<u8>, String>>();
    let reader = std::thread::spawn(move || {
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

    let deadline = limits.deadline;
    let (result, timed_out) = match rx.recv_timeout(deadline) {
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
          Err(response
            .error
            .map(error_from_wire)
            .unwrap_or_else(|| DocumentParseError::WorkerFailed("empty error".to_string()))),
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

    // Reap: wait for exit (bounded grace), killing if the worker lingers
    // after answering. `reaped` records that wait() collected a status.
    let reaped = reap(&mut child);
    let _ = writer.join();
    let _ = reader.join();

    WorkerReport {
      result,
      pid,
      reaped,
      timed_out,
      elapsed: started.elapsed(),
    }
  }
}

fn reap(child: &mut Child) -> bool {
  let deadline = Instant::now() + EXIT_GRACE;
  loop {
    match child.try_wait() {
      Ok(Some(_status)) => return true,
      Ok(None) => {
        if Instant::now() >= deadline {
          let _ = child.kill();
          return matches!(child.wait(), Ok(_));
        }
        std::thread::sleep(Duration::from_millis(5));
      }
      Err(_) => return false,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn wire_round_trip_preserves_bun_codes() {
    for err in [
      DocumentParseError::Empty,
      DocumentParseError::UnsupportedType,
      DocumentParseError::LegacyOffice,
      DocumentParseError::PasswordProtected,
      DocumentParseError::limit_exceeded(),
      DocumentParseError::malformed(),
      DocumentParseError::ConversionFailed,
    ] {
      let wire = error_to_wire(&err);
      assert_eq!(error_from_wire(wire), err);
    }
    let timeout = error_to_wire(&DocumentParseError::WorkerTimeout);
    assert_eq!(timeout.reason, "extract_failed");
    assert_eq!(timeout.detail.as_deref(), Some("timeout"));
  }

  #[test]
  fn semaphore_permits_are_bounded_and_released() {
    let pool = ParserWorkerPool::with_exe(PathBuf::from("unused"), 1);
    let permit = pool.acquire();
    drop(permit);
    let _permit2 = pool.acquire();
  }
}
