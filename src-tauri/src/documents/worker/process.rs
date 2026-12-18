//! Worker mode (child side): serve framed requests from stdin until the
//! parent closes it, parsing each and writing the framed response to stdout.
//! An idle worker retires itself after a timeout so an unused worker does not
//! sit in memory for the app's lifetime.

use std::io::Read;
use std::sync::mpsc;
use std::time::Duration;

use crate::documents::trait_api::{DocumentParseError, ExtractionWants};

use super::wire::{
  error_to_wire, write_response_frame, WorkerRequest, WorkerResponse, MAX_HEADER_BYTES,
};
use super::{SLOW_TEST_ENV, SLOW_TEST_PARSER_ID};

pub(super) const EXIT_GRACE: Duration = Duration::from_secs(2);

/// Environment variable carrying the parent's idle timeout to a worker.
pub(super) const IDLE_TIMEOUT_ENV: &str = "RTWIKI_PARSER_WORKER_IDLE_MS";

/// How long a worker waits for its next request before exiting.
pub(super) const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Serves framed requests until stdin closes (parent retired this worker) or
/// the idle timeout expires. Returns the process exit code.
pub fn run_worker() -> i32 {
  match run_worker_inner() {
    Ok(()) => 0,
    Err(_) => 1,
  }
}

fn run_worker_inner() -> Result<(), Box<dyn std::error::Error>> {
  let idle_timeout = idle_timeout();
  let mut stdout = std::io::stdout();
  loop {
    let Some(incoming) = read_next_request(idle_timeout)? else {
      // EOF or idle timeout: retire cleanly.
      return Ok(());
    };
    if incoming.too_large {
      let response = WorkerResponse::refusal(error_to_wire(&DocumentParseError::limit_exceeded()));
      write_response_frame(response, incoming.request.response_protocol, &mut stdout)?;
      // The body was deliberately not read, so the stream is out of sync;
      // retire instead of serving a misparsed next frame.
      return Ok(());
    }

    // Documented test hook (see SLOW_TEST_PARSER_ID): sleep past any test
    // deadline so the parent's kill path is exercised. Env-gated.
    if incoming.request.parser_id == SLOW_TEST_PARSER_ID
      && std::env::var(SLOW_TEST_ENV).as_deref() == Ok("1")
    {
      std::thread::sleep(Duration::from_secs(60));
    }

    let response = dispatch(&incoming.request, &incoming.bytes);
    write_response_frame(response, incoming.request.response_protocol, &mut stdout)?;
  }
}

/// One framed request read from stdin.
struct Incoming {
  request: WorkerRequest,
  bytes: Vec<u8>,
  /// The declared body exceeds the request's input limit and was not read.
  too_large: bool,
}

/// Reads the next request, giving up (returning `None`) after `idle_timeout`.
///
/// The blocking read runs on a scoped-lifetime thread and is awaited through
/// a channel because std has no read timeout on pipes. On timeout the process
/// is about to exit, which ends the blocked reader.
fn read_next_request(
  idle_timeout: Duration,
) -> Result<Option<Incoming>, Box<dyn std::error::Error>> {
  let (tx, rx) = mpsc::channel();
  std::thread::spawn(move || {
    let mut stdin = std::io::stdin().lock();
    let _ = tx.send(read_request_frame(&mut stdin));
  });
  match rx.recv_timeout(idle_timeout) {
    Ok(result) => Ok(result?),
    Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
    Err(mpsc::RecvTimeoutError::Disconnected) => {
      Err("worker stdin reader stopped without a result".into())
    }
  }
}

/// Reads one request frame. `Ok(None)` is a clean EOF between frames.
fn read_request_frame(input: &mut impl Read) -> std::io::Result<Option<Incoming>> {
  let Some(header_len) = read_frame_len(input)? else {
    return Ok(None);
  };
  if header_len > MAX_HEADER_BYTES {
    return Err(std::io::Error::new(
      std::io::ErrorKind::InvalidData,
      "worker header too large",
    ));
  }
  let mut header = vec![0u8; header_len as usize];
  input.read_exact(&mut header)?;
  let request: WorkerRequest = serde_json::from_slice(&header)
    .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
  if request.byte_len > request.limits.max_input_bytes {
    return Ok(Some(Incoming {
      request,
      bytes: Vec::new(),
      too_large: true,
    }));
  }
  let mut bytes = vec![0u8; request.byte_len as usize];
  input.read_exact(&mut bytes)?;
  Ok(Some(Incoming {
    request,
    bytes,
    too_large: false,
  }))
}

/// Reads a `u64 LE` length prefix, distinguishing a clean EOF (`None`) from a
/// truncated one (error).
fn read_frame_len(input: &mut impl Read) -> std::io::Result<Option<u64>> {
  let mut buf = [0u8; 8];
  let mut filled = 0;
  while filled < buf.len() {
    match input.read(&mut buf[filled..]) {
      Ok(0) if filled == 0 => return Ok(None),
      Ok(0) => {
        return Err(std::io::Error::new(
          std::io::ErrorKind::UnexpectedEof,
          "truncated frame length",
        ))
      }
      Ok(read) => filled += read,
      Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
      Err(err) => return Err(err),
    }
  }
  Ok(Some(u64::from_le_bytes(buf)))
}

fn dispatch(request: &WorkerRequest, bytes: &[u8]) -> WorkerResponse {
  let Some(parser) = crate::documents::parser_by_id(&request.parser_id) else {
    return WorkerResponse::refusal(error_to_wire(&DocumentParseError::UnsupportedParser {
      parser_id: request.parser_id.clone(),
    }));
  };
  if !parser.supports(request.format) {
    return WorkerResponse::refusal(error_to_wire(&DocumentParseError::UnsupportedParser {
      parser_id: request.parser_id.clone(),
    }));
  }
  let wants = ExtractionWants {
    markdown: request.want_markdown,
    images: request.want_images,
  };
  match parser.extract_with(bytes, request.format, &request.limits, wants) {
    Ok(document) => WorkerResponse::success(document),
    Err(err) => WorkerResponse::refusal(error_to_wire(&err)),
  }
}

fn idle_timeout() -> Duration {
  std::env::var(IDLE_TIMEOUT_ENV)
    .ok()
    .and_then(|value| value.trim().parse::<u64>().ok())
    .filter(|millis| *millis > 0)
    .map(Duration::from_millis)
    .unwrap_or(DEFAULT_IDLE_TIMEOUT)
}
