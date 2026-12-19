//! The desktop shell's loopback `/health` probe.
//!
//! Moved here when sidecar mode was retired (Phase 0b): the shell still uses
//! it to confirm the embedded backend answers after its startup slot is
//! published, and the reveal fallback uses it before force-showing a window.
//! Raw TCP is used deliberately so this module needs no HTTP client
//! dependency.
//!
//! `shell::startup::probe_existing_instance` is the richer probe (it parses
//! the body and names the application); this one only answers "is something
//! serving 200 on /health right now", which is all the readiness checks need.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// Short connect timeout for health probes. A dead loopback port can stall a
/// connect for ~2s on Windows; the server, once started, answers in <10ms, so a
/// 150ms bound is ample and removes that stall from the startup path.
const HEALTH_CONNECT_TIMEOUT: Duration = Duration::from_millis(150);
/// Reply timeout for a health probe - deliberately much longer than the
/// connect timeout so a slow-but-live server is not misread as absent.
const IO_TIMEOUT: Duration = Duration::from_secs(3);
/// Hard cap on a buffered health reply, matching the Phase 8 `/health` probe
/// cap (`shell::startup`): the status line and a short JSON body fit easily,
/// and a hostile or broken server cannot make the read allocate without bound.
const MAX_REPLY_BYTES: u64 = 64 * 1024;

/// The loopback origin of the running backend, without a trailing slash.
pub fn base_url(port: u16) -> String {
  format!("http://127.0.0.1:{port}")
}

fn server_addr(port: u16) -> SocketAddr {
  SocketAddr::from(([127, 0, 0, 1], port))
}

/// Minimal blocking HTTP exchange over loopback. Returns the full response
/// (headers + body) on success. `connect` bounds the connect; on Windows a
/// connect to a dead loopback port can otherwise stall for ~2s, so callers
/// that probe for a not-yet-started server pass a short timeout.
fn http_exchange_with_timeout(port: u16, request: &str, connect: Duration) -> Option<String> {
  let mut stream = TcpStream::connect_timeout(&server_addr(port), connect).ok()?;
  stream.set_read_timeout(Some(IO_TIMEOUT)).ok()?;
  stream.set_write_timeout(Some(IO_TIMEOUT)).ok()?;
  stream.write_all(request.as_bytes()).ok()?;
  // Bounded read: `take` stops at the cap even if the peer never stops
  // sending, while the read timeout still bounds a slow peer.
  let mut raw = Vec::new();
  stream.take(MAX_REPLY_BYTES).read_to_end(&mut raw).ok()?;
  String::from_utf8(raw).ok()
}

fn status_ok(response: &str) -> bool {
  response
    .lines()
    .next()
    .is_some_and(|status| status.contains(" 200 "))
}

/// True when the server answers `GET /health` with 200.
pub fn health_ok(port: u16) -> bool {
  let request =
    format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
  http_exchange_with_timeout(port, &request, HEALTH_CONNECT_TIMEOUT)
    .is_some_and(|res| status_ok(&res))
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::net::TcpListener;

  /// Serves one canned HTTP reply on an ephemeral loopback port, then closes.
  /// The request is drained first so the client's write never races the reply.
  fn serve_once(reply: Vec<u8>) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
      if let Ok((mut stream, _)) = listener.accept() {
        let mut request = [0u8; 1024];
        let _ = stream.read(&mut request);
        let _ = stream.write_all(&reply);
      }
    });
    port
  }

  #[test]
  fn the_health_probe_bounds_connect_short_but_allows_a_slow_reply() {
    // The fast connect timeout must be much shorter than the reply timeout: a
    // dead port fails fast, but a running server that is slow to answer still
    // gets the full IO_TIMEOUT to reply. This is the guard against the 150ms
    // probe wrongly declaring a slow-but-live server absent.
    assert!(HEALTH_CONNECT_TIMEOUT < IO_TIMEOUT);
  }

  #[test]
  fn a_normal_health_reply_is_healthy() {
    let reply = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"app\":\"RTWiki\"}".to_vec();
    let port = serve_once(reply);
    assert!(health_ok(port));
  }

  #[test]
  fn an_oversized_health_reply_is_truncated_at_the_probe_cap() {
    // The probe reads through `take(MAX_REPLY_BYTES)`: a huge reply is capped,
    // never buffered unbounded.
    let mut reply = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
    reply.resize(MAX_REPLY_BYTES as usize + 1024, b'A');
    let port = serve_once(reply);
    let response = http_exchange_with_timeout(
      port,
      "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
      HEALTH_CONNECT_TIMEOUT,
    )
    .expect("the capped reply is readable");
    assert_eq!(response.len(), MAX_REPLY_BYTES as usize);
    assert!(status_ok(&response));
  }
}
