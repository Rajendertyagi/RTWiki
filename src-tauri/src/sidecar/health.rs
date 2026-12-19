use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// Fast initial poll for the first 2 seconds, then back off to save power if
/// something is genuinely slow. The server normally exits/becomes healthy in
/// tens of milliseconds, so a fixed 250ms wait added ~220ms to every close.
const FAST_POLL: Duration = Duration::from_millis(10);
const SLOW_POLL: Duration = Duration::from_millis(100);
const FAST_POLL_WINDOW: Duration = Duration::from_secs(2);
const BOOT_TIMEOUT: Duration = Duration::from_secs(30);
const IO_TIMEOUT: Duration = Duration::from_secs(3);
/// Short connect timeout for health probes. A dead loopback port can stall a
/// connect for ~2s on Windows; the server, once started, answers in <10ms, so a
/// 150ms bound is ample and removes that stall from the startup path.
pub const HEALTH_CONNECT_TIMEOUT: Duration = Duration::from_millis(150);
/// Reply timeout for a health probe — deliberately much longer than the connect
/// timeout so a slow-but-live server is not misread as absent.
#[cfg(test)]
pub const IO_TIMEOUT_FOR_TEST: Duration = IO_TIMEOUT;
/// Hard cap on a buffered health/token reply, matching the Phase 8 `/health`
/// probe cap (`shell::startup`): the status line and a short JSON body fit
/// easily, and a hostile or broken server cannot make the read allocate
/// without bound.
pub(super) const MAX_REPLY_BYTES: u64 = 64 * 1024;
pub fn base_url(port: u16) -> String {
  format!("http://127.0.0.1:{port}")
}

fn server_addr(port: u16) -> SocketAddr {
  SocketAddr::from(([127, 0, 0, 1], port))
}
/// Minimal blocking HTTP exchange over loopback. Returns the full response
/// (headers + body) on success. `connect_timeout` bounds the connect; on Windows
/// a connect to a dead loopback port can otherwise stall for ~2s, so callers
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

pub(super) fn http_exchange(port: u16, request: &str) -> Option<String> {
  http_exchange_with_timeout(port, request, IO_TIMEOUT)
}

pub(super) fn status_ok(response: &str) -> bool {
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

/// Sleeps fast at first (10ms) then backs off (100ms) after a short window, so
/// the common fast path is snappy without burning CPU if something is slow.
pub(super) fn adaptive_sleep(started: Instant) {
  let sleep = if started.elapsed() < FAST_POLL_WINDOW {
    FAST_POLL
  } else {
    SLOW_POLL
  };
  std::thread::sleep(sleep);
}

/// Blocks until the server is healthy or the boot timeout elapses.
/// Kept for the sidecar rollback path; the shell's readiness wait also
/// consults the embedded backend slot.
#[allow(dead_code)]
pub fn wait_for_healthy(port: u16, timeout: Duration) -> bool {
  let started = Instant::now();
  let deadline = started + timeout;
  while Instant::now() < deadline {
    if health_ok(port) {
      return true;
    }
    adaptive_sleep(started);
  }
  health_ok(port)
}

pub fn boot_timeout() -> Duration {
  BOOT_TIMEOUT
}
