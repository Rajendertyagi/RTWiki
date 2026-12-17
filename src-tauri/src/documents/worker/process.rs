//! Worker mode (child side): read one framed request from stdin, parse,
//! write the framed response to stdout.

use std::io::{Read as _, Write as _};
use std::time::Duration;

use crate::documents::trait_api::{DocumentParseError, ExtractionWants};

use super::wire::{error_to_wire, WorkerRequest, WorkerResponse};
use super::{SLOW_TEST_ENV, SLOW_TEST_PARSER_ID};

pub(super) const EXIT_GRACE: Duration = Duration::from_secs(2);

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
  if header_len > super::wire::MAX_HEADER_BYTES {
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
  let wants = ExtractionWants {
    markdown: request.want_markdown,
    images: request.want_images,
  };
  match parser.extract_with(bytes, request.format, &request.limits, wants) {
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
