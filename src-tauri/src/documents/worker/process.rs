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
  // One reader thread for the whole worker lifetime, not one per request: a
  // blocked pipe read cannot be cancelled, so a per-request thread would leak
  // one blocked thread on every idle timeout. The rendezvous channel
  // (capacity 0) means the reader's send completes only when this loop
  // receives the frame, so the reader never runs ahead of the loop, and it
  // stops after an over-limit frame instead of reading the unread body as the
  // next frame.
  let (tx, rx) = mpsc::sync_channel::<std::io::Result<Option<Incoming>>>(0);
  std::thread::spawn(move || {
    let mut stdin = std::io::stdin().lock();
    read_requests_until_stop(&mut stdin, tx);
  });
  loop {
    let incoming = match rx.recv_timeout(idle_timeout) {
      Ok(Ok(Some(incoming))) => incoming,
      // EOF or idle timeout: retire cleanly. On timeout the reader may still
      // be blocked in its read; process exit ends it.
      Ok(Ok(None)) | Err(mpsc::RecvTimeoutError::Timeout) => return Ok(()),
      Ok(Err(err)) => return Err(err.into()),
      Err(mpsc::RecvTimeoutError::Disconnected) => {
        return Err("worker stdin reader stopped without a result".into())
      }
    };
    if incoming.too_large {
      let response = WorkerResponse::refusal(error_to_wire(&DocumentParseError::limit_exceeded()));
      write_response_frame(response, incoming.request.response_protocol, &mut stdout)?;
      // The body was deliberately not read, so the stream is out of sync;
      // retire instead of serving a misparsed next frame. The reader already
      // stopped without reading another frame.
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

/// Feeds frames from `input` into `tx` until EOF, a read error, or an
/// over-limit frame. The over-limit frame's body is deliberately left unread
/// (the stream is out of sync), so the reader stops instead of parsing it as
/// the next frame; the rendezvous channel makes the last send complete only
/// once the main loop has received it.
fn read_requests_until_stop(
  input: &mut impl Read,
  tx: mpsc::SyncSender<std::io::Result<Option<Incoming>>>,
) {
  loop {
    let frame = read_request_frame(input);
    let stop = match &frame {
      Ok(Some(incoming)) => incoming.too_large,
      Ok(None) | Err(_) => true,
    };
    if tx.send(frame).is_err() || stop {
      return;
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

#[cfg(test)]
mod tests {
  use super::*;
  use crate::documents::trait_api::{DocumentFormat, ParseLimits};

  fn header(
    parser_id: &str,
    format: DocumentFormat,
    byte_len: u64,
    limits: &ParseLimits,
  ) -> serde_json::Value {
    serde_json::json!({
      "parser_id": parser_id,
      "format": format,
      "byte_len": byte_len,
      "limits": limits,
      "want_markdown": true,
      "want_images": true,
      "response_protocol": 2,
    })
  }

  fn frame(header: &serde_json::Value, body: &[u8]) -> Vec<u8> {
    let header = serde_json::to_vec(header).unwrap();
    let mut frame = (header.len() as u64).to_le_bytes().to_vec();
    frame.extend_from_slice(&header);
    frame.extend_from_slice(body);
    frame
  }

  #[test]
  fn over_limit_frame_stops_the_reader_before_the_next_frame() {
    // The first frame declares more bytes than its limits allow, so its body
    // is never read; a second, otherwise valid frame follows it on the
    // stream. The reader must offer the over-limit frame and then stop, not
    // mistake the second frame for the first one's body.
    let limits = ParseLimits {
      max_input_bytes: 64,
      ..Default::default()
    };
    let first = frame(&header("anydoc", DocumentFormat::Docx, 65, &limits), b"");
    let second = frame(
      &header("text-csv", DocumentFormat::Txt, 2, &ParseLimits::default()),
      b"hi",
    );
    let mut input = std::io::Cursor::new([first.clone(), second].concat());

    let (tx, rx) = mpsc::sync_channel::<std::io::Result<Option<Incoming>>>(0);
    let consumer = std::thread::spawn(move || {
      let first = rx.recv().expect("first frame");
      assert!(matches!(&first, Ok(Some(incoming)) if incoming.too_large));
      assert!(
        rx.recv().is_err(),
        "the reader must not offer another frame after an over-limit one"
      );
    });
    read_requests_until_stop(&mut input, tx);
    consumer.join().unwrap();
    assert_eq!(
      input.position(),
      first.len() as u64,
      "the second frame was never read"
    );
  }

  #[test]
  fn reader_forwards_a_frame_then_reports_eof() {
    let request = frame(
      &header("text-csv", DocumentFormat::Txt, 2, &ParseLimits::default()),
      b"hi",
    );
    let mut input = std::io::Cursor::new(request);

    let (tx, rx) = mpsc::sync_channel::<std::io::Result<Option<Incoming>>>(0);
    let consumer = std::thread::spawn(move || {
      assert!(matches!(rx.recv(), Ok(Ok(Some(incoming))) if !incoming.too_large));
      assert!(matches!(rx.recv(), Ok(Ok(None))), "EOF reported once");
    });
    read_requests_until_stop(&mut input, tx);
    consumer.join().unwrap();
  }
}
