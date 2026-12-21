//! Running-copy detection and the startup port probe (Phase 8 Round B) —
//! headless port of the first step of `src/server/bootstrap.ts:127-166,
//! 228-262, 287-345`.
//!
//! Before any file or directory is created, RTWiki asks whether another copy
//! is already answering on `/health`. The decision is kept separate from the
//! probe ([`decide_startup`]) so it can be tested without a network, and the
//! probe itself touches no files: it runs before the log directory exists.
//!
//! Opening the browser on an existing instance is the shell's job and is not
//! ported here (Phase 9); the decision carries the URL it would open.
//!
//! The second launch behaviour in the Tauri shell is Phase 9's
//! (`tauri_plugin_single_instance`); this is the backend-side equivalent the
//! embedded backend needs, and it is what the tests exercise: a second
//! instance detects the first through `/health` and does not start a second
//! server.

use crate::core::config::{
  DATABASE_FILENAME, DEFAULT_PORT, MAX_USER_PORT, MIN_USER_PORT, SETTINGS_KEY_SERVER_PORT,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration, Instant};

/// Overall bound on the `/health` probe. Bun aborts the fetch after 2000 ms
/// (`bootstrap.ts:148-151`); the same bound covers connect and reply here.
pub const HEALTH_PROBE_TIMEOUT_MS: u64 = 2_000;

/// Hard cap on the buffered `/health` reply, so a hostile server cannot make
/// the probe allocate without bound.
const MAX_HEALTH_RESPONSE_BYTES: usize = 64 * 1024;

/// What the `/health` probe found (`ExistingInstanceProbe`,
/// `bootstrap.ts:132-137`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExistingInstanceProbe {
  /// `/health` answered 2xx with `{"app":"RTWiki"}`.
  Detected { url: String },
  /// Something answered, but it is not RTWiki.
  OccupiedByOther { status: u16 },
  /// No response: the port is free or refused.
  Free,
}

/// What startup does with a probe result
/// (`bootstrap.ts:298-345, 387-395`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupDecision {
  /// Another RTWiki answers: open it (the shell's job) and exit without
  /// creating anything.
  ExitExistingInstance { url: String },
  /// A different application holds the port: warn and continue. The
  /// listener bind later refuses with the clear port-in-use message
  /// (`bootstrap.ts:388-395, 619-626`).
  WarnPortOccupied { status: u16 },
  /// No RTWiki running: start normally.
  Continue,
}

/// The pure decision (`probe.detected` / `probe.occupiedByOther` branches).
pub fn decide_startup(probe: &ExistingInstanceProbe) -> StartupDecision {
  match probe {
    ExistingInstanceProbe::Detected { url } => {
      StartupDecision::ExitExistingInstance { url: url.clone() }
    }
    ExistingInstanceProbe::OccupiedByOther { status } => {
      StartupDecision::WarnPortOccupied { status: *status }
    }
    ExistingInstanceProbe::Free => StartupDecision::Continue,
  }
}

fn status_of(response: &str) -> Option<u16> {
  response
    .lines()
    .next()?
    .split_whitespace()
    .nth(1)?
    .parse()
    .ok()
}

fn body_of(response: &str) -> &str {
  response
    .split_once("\r\n\r\n")
    .map(|(_, body)| body)
    .unwrap_or("")
}

/// Probes `GET /health` on `host:port` (`probeExistingInstance`,
/// `bootstrap.ts:145-166`).
///
/// A connection that never establishes is [`ExistingInstanceProbe::Free`];
/// a response of any status is [`ExistingInstanceProbe::OccupiedByOther`]
/// unless it is 2xx and names RTWiki. Matches `fetch` semantics: only a
/// thrown fetch (no response) takes the catch branch.
pub fn probe_existing_instance(host: &str, port: u16) -> ExistingInstanceProbe {
  probe_addresses(
    &resolve_addresses(host, port),
    host,
    port,
    Duration::from_millis(HEALTH_PROBE_TIMEOUT_MS),
  )
}

/// Every address `host` resolves to, IPv4 first: `localhost` can resolve to
/// `::1` before `127.0.0.1`, and a server may listen on only one family, so
/// the first address alone is not the answer.
fn resolve_addresses(host: &str, port: u16) -> Vec<SocketAddr> {
  let mut addresses: Vec<SocketAddr> = (host, port)
    .to_socket_addrs()
    .map(|addresses| addresses.collect())
    .unwrap_or_default();
  addresses.sort_by_key(|address| !address.is_ipv4());
  addresses
}

/// Probes each address in order under **one** shared deadline, as Bun's
/// AbortController bounds the whole fetch rather than each attempt. A
/// connection or read failure moves on to the next address; a definitive
/// HTTP answer returns at once. Exhausting the addresses (or the budget) is
/// [`ExistingInstanceProbe::Free`].
///
/// The address list is a parameter so tests can pin it instead of relying on
/// this machine's resolution order.
fn probe_addresses(
  addresses: &[SocketAddr],
  host: &str,
  port: u16,
  timeout: Duration,
) -> ExistingInstanceProbe {
  let deadline = Instant::now() + timeout;
  for address in addresses {
    if let Some(probe) = attempt_address(*address, host, port, deadline) {
      return probe;
    }
  }
  ExistingInstanceProbe::Free
}

/// The budget left before `deadline`, or `None` when it is spent. A spent
/// budget must return without blocking; it must never arm a zero timeout.
fn remaining_budget(deadline: Instant) -> Option<Duration> {
  deadline
    .checked_duration_since(Instant::now())
    .filter(|remaining| !remaining.is_zero())
}

/// The complete HTTP response held in `raw`, if there is one.
///
/// Complete means the header block is terminated (`\r\n\r\n`), a valid
/// `Content-Length` is declared, and every declared body byte has arrived.
/// Extra bytes past the declared body are not part of the response and are
/// trimmed. `None` for a truncated or malformed buffer.
///
/// This exists because a connection reset can arrive *after* the reply was
/// fully delivered: Windows resets a socket whose peer closed it with unread
/// request bytes, and the reset must not turn a real answer into "free port".
fn complete_http_response(raw: &[u8]) -> Option<&str> {
  let separator = raw.windows(4).position(|window| window == b"\r\n\r\n")?;
  let headers = std::str::from_utf8(&raw[..separator]).ok()?;
  let mut content_length: Option<usize> = None;
  for line in headers.split("\r\n").skip(1) {
    let Some((name, value)) = line.split_once(':') else {
      continue;
    };
    if !name.eq_ignore_ascii_case("content-length") {
      continue;
    }
    let length: usize = value.trim().parse().ok()?;
    if content_length.is_some_and(|known| known != length) {
      // Conflicting duplicate headers: not a response we can trust.
      return None;
    }
    content_length = Some(length);
  }
  let end = separator.checked_add(4)?.checked_add(content_length?)?;
  if raw.len() < end {
    return None;
  }
  std::str::from_utf8(&raw[..end]).ok()
}

/// One connection attempt. `Some` is a definitive HTTP answer; `None` is a
/// refused connection, a spent budget or a truncated reply, which the caller
/// may retry on the next address.
fn attempt_address(
  address: SocketAddr,
  host: &str,
  port: u16,
  deadline: Instant,
) -> Option<ExistingInstanceProbe> {
  let mut stream = TcpStream::connect_timeout(&address, remaining_budget(deadline)?).ok()?;
  let _ = stream.set_write_timeout(Some(remaining_budget(deadline)?));
  // HTTP/1.0 asks for no chunked framing, so the body is plain JSON and
  // reading to EOF is the whole reply.
  let request = format!("GET /health HTTP/1.0\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
  stream.write_all(request.as_bytes()).ok()?;

  let mut raw = Vec::new();
  let mut buffer = [0u8; 4096];
  let complete = loop {
    // Refresh per read with what is *left*: a slow server cannot stretch the
    // total past the deadline one read at a time, and a spent budget returns
    // without blocking.
    let remaining = remaining_budget(deadline)?;
    let _ = stream.set_read_timeout(Some(remaining));
    match stream.read(&mut buffer) {
      // The request asked for `Connection: close`: EOF ends the reply.
      Ok(0) => break true,
      Ok(read) => {
        raw.extend_from_slice(&buffer[..read]);
        if raw.len() >= MAX_HEALTH_RESPONSE_BYTES {
          break false;
        }
      }
      Err(err)
        if matches!(
          err.kind(),
          std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ) =>
      {
        break false;
      }
      Err(err)
        if matches!(
          err.kind(),
          std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
        ) =>
      {
        // The peer may have reset the connection after delivering a whole
        // reply (a socket closed with unread request bytes does exactly
        // that). Judge the buffered bytes, not the socket error.
        break complete_http_response(&raw).is_some();
      }
      Err(_) => break false,
    }
  };
  // A truncated reply is no answer: its JSON may be incomplete.
  if !complete {
    return None;
  }
  // Classify exactly the complete response when the bytes hold one; an
  // HTTP/1.0 reply without Content-Length ends at EOF and is classified whole.
  match complete_http_response(&raw) {
    Some(response) => classify_response(response, host, port),
    None => classify_response(&String::from_utf8_lossy(&raw), host, port),
  }
}

fn classify_response(response: &str, host: &str, port: u16) -> Option<ExistingInstanceProbe> {
  let status = status_of(response)?;
  if (200..=299).contains(&status) {
    match serde_json::from_str::<serde_json::Value>(body_of(response)) {
      Ok(body) => {
        if body.get("app").and_then(|app| app.as_str()) == Some("RTWiki") {
          return Some(ExistingInstanceProbe::Detected {
            url: format!("http://{host}:{port}/"),
          });
        }
        // A real HTTP answer that is not RTWiki.
        return Some(ExistingInstanceProbe::OccupiedByOther { status });
      }
      // Bun's `res.json()` throw is caught by the fetch catch, which
      // reports no response -- so an unparseable 2xx body is "free".
      Err(_) => return None,
    }
  }
  Some(ExistingInstanceProbe::OccupiedByOther { status })
}

/// The persisted port, read **without opening the managed database or
/// running migrations** (`probePort`, `bootstrap.ts:235-262`): a
/// short-lived read-only connection is enough. An explicit port wins; a
/// missing database, missing row or invalid value falls back to
/// [`DEFAULT_PORT`].
pub fn probe_port(data_dir: &Path, explicit_port: Option<u16>) -> u16 {
  if let Some(port) = explicit_port {
    return port;
  }
  // The empty test instance must never resolve a path against the cwd.
  if data_dir.as_os_str().is_empty() {
    return DEFAULT_PORT;
  }
  let path = data_dir.join(DATABASE_FILENAME);
  if !path.exists() {
    return DEFAULT_PORT;
  }
  let Ok(conn) = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
    return DEFAULT_PORT;
  };
  let raw: Option<String> = conn
    .query_row(
      "SELECT value FROM settings WHERE key = ?1",
      [SETTINGS_KEY_SERVER_PORT],
      |row| row.get(0),
    )
    .optional()
    .ok()
    .flatten();
  // JS: `typeof parsed === 'number' && Number.isInteger(parsed)` and the
  // unprivileged-port range. `Number.isInteger` accepts integral floats
  // such as `1e3`, so the check is on the numeric value, not the JSON form.
  match raw
    .and_then(|value| serde_json::from_str::<serde_json::Value>(&value).ok())
    .and_then(|value| value.as_f64())
  {
    Some(port)
      if port.is_finite()
        && port.fract() == 0.0
        && (MIN_USER_PORT as f64..=MAX_USER_PORT as f64).contains(&port) =>
    {
      port as u16
    }
    _ => DEFAULT_PORT,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::net::TcpListener;

  /// A one-shot HTTP responder on an ephemeral port.
  fn serve_once(status: &'static str, body: &'static str) -> (u16, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let handle = std::thread::spawn(move || {
      let (mut stream, _) = listener.accept().expect("accept");
      let mut request = [0u8; 1024];
      let _ = stream.read(&mut request);
      let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
      );
      let _ = stream.write_all(response.as_bytes());
    });
    (port, handle)
  }

  /// A one-shot HTTP/1.0 responder (no chunked framing, no Content-Length:
  /// the body ends at connection close); returns the request it received.
  fn serve_http_1_0(body: &str) -> (u16, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let body = body.to_owned();
    let handle = std::thread::spawn(move || {
      let (mut stream, _) = listener.accept().expect("accept");
      let mut request = [0u8; 1024];
      let read = stream.read(&mut request).expect("request");
      let response = format!("HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{body}");
      let _ = stream.write_all(response.as_bytes());
      String::from_utf8_lossy(&request[..read]).into_owned()
    });
    (port, handle)
  }

  #[test]
  fn the_probe_asks_for_http_1_0_and_reads_a_plain_json_body() {
    let (port, server) = serve_http_1_0(r#"{"app":"RTWiki"}"#);
    assert_eq!(
      probe_existing_instance("127.0.0.1", port),
      ExistingInstanceProbe::Detected {
        url: format!("http://127.0.0.1:{port}/")
      }
    );
    let request = server.join().expect("server");
    assert!(request.starts_with("GET /health HTTP/1.0\r\n"), "{request}");
    assert!(
      request.contains(&format!("Host: 127.0.0.1:{port}\r\n")),
      "{request}"
    );
    assert!(request.contains("Connection: close\r\n"), "{request}");
  }

  #[test]
  fn an_oversized_reply_is_never_classified() {
    // Even a 2xx body that starts like RTWiki's is not trusted past the cap:
    // the reply is truncated, and a truncated reply is never parsed.
    let body = format!(
      "{{\"app\":\"RTWiki\",\"padding\":\"{}\"}}",
      "x".repeat(MAX_HEALTH_RESPONSE_BYTES)
    );
    let (port, server) = serve_http_1_0(&body);

    let timeout = Duration::from_millis(300);
    let started = Instant::now();
    let probe = probe_addresses(
      &[SocketAddr::from(([127, 0, 0, 1], port))],
      "127.0.0.1",
      port,
      timeout,
    );
    let elapsed = started.elapsed();
    assert_eq!(probe, ExistingInstanceProbe::Free);
    assert!(elapsed < timeout + Duration::from_secs(1), "{elapsed:?}");
    server.join().expect("server");
  }

  #[test]
  fn a_failing_first_address_falls_through_to_a_working_one() {
    // `[::1]:0` can never be listened on, so the connect fails at once. A
    // closed `::1` port is not used: on some machines the SYN is dropped and
    // the connect would spend the whole shared budget instead of failing.
    let failing_address = SocketAddr::from(([0u16, 0, 0, 0, 0, 0, 0, 1], 0));

    let (port, server) = serve_once("200 OK", r#"{"app":"RTWiki","status":"ok"}"#);
    let addresses = [failing_address, SocketAddr::from(([127, 0, 0, 1], port))];
    assert_eq!(
      probe_addresses(
        &addresses,
        "127.0.0.1",
        port,
        Duration::from_millis(HEALTH_PROBE_TIMEOUT_MS)
      ),
      ExistingInstanceProbe::Detected {
        url: format!("http://127.0.0.1:{port}/")
      }
    );
    server.join().expect("responder");
  }

  #[test]
  fn a_reply_stalled_mid_body_stays_within_the_total_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
      let (mut stream, _) = listener.accept().expect("accept");
      let mut request = [0u8; 1024];
      let _ = stream.read(&mut request);
      let _ = stream
        .write_all(b"HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{\"app\":\"RTWi");
      // Hold the connection open, mid-body, until the probe gives up.
      let _ = held.recv();
    });

    let timeout = Duration::from_millis(300);
    let started = Instant::now();
    let probe = probe_addresses(
      &[SocketAddr::from(([127, 0, 0, 1], port))],
      "127.0.0.1",
      port,
      timeout,
    );
    let elapsed = started.elapsed();
    assert_eq!(probe, ExistingInstanceProbe::Free);
    assert!(elapsed < timeout + Duration::from_secs(1), "{elapsed:?}");
    drop(release);
    server.join().expect("server");
  }

  #[test]
  fn responses_are_classified_like_bun() {
    let (port, server) = serve_once("200 OK", r#"{"app":"RTWiki","status":"ok"}"#);
    assert_eq!(
      probe_existing_instance("127.0.0.1", port),
      ExistingInstanceProbe::Detected {
        url: format!("http://127.0.0.1:{port}/")
      }
    );
    server.join().expect("responder");

    let (port, server) = serve_once("200 OK", r#"{"app":"Something else"}"#);
    assert_eq!(
      probe_existing_instance("127.0.0.1", port),
      ExistingInstanceProbe::OccupiedByOther { status: 200 }
    );
    server.join().expect("responder");

    // Bun's `res.json()` throw is caught by the fetch catch: free.
    let (port, server) = serve_once("200 OK", "not json");
    assert_eq!(
      probe_existing_instance("127.0.0.1", port),
      ExistingInstanceProbe::Free
    );
    server.join().expect("responder");

    let (port, server) = serve_once("418 I'm a teapot", r#"{"app":"RTWiki"}"#);
    assert_eq!(
      probe_existing_instance("127.0.0.1", port),
      ExistingInstanceProbe::OccupiedByOther { status: 418 }
    );
    server.join().expect("responder");
  }

  #[test]
  fn a_complete_http_response_is_recognised_by_its_content_length() {
    assert_eq!(
      complete_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello"),
      Some("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello")
    );

    // The header name is case-insensitive, its value tolerates whitespace,
    // and bytes past the declared body are trimmed off.
    assert_eq!(
      complete_http_response(b"HTTP/1.1 200 OK\r\ncontent-length:  2 \r\n\r\nokTRAILER"),
      Some("HTTP/1.1 200 OK\r\ncontent-length:  2 \r\n\r\nok")
    );

    // A zero-length body is complete as soon as the headers end.
    assert_eq!(
      complete_http_response(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n"),
      Some("HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
    );
  }

  #[test]
  fn a_truncated_http_response_is_not_complete() {
    // Headers cut before the separator.
    assert_eq!(
      complete_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n"),
      None
    );
    // Declared body longer than what arrived.
    assert_eq!(
      complete_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort"),
      None
    );
    assert_eq!(
      complete_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n"),
      None
    );
  }

  #[test]
  fn a_malformed_http_response_is_not_complete() {
    // No Content-Length: the body only ends at EOF, so the buffer alone
    // cannot be a complete response.
    assert_eq!(
      complete_http_response(b"HTTP/1.1 200 OK\r\n\r\nno length"),
      None
    );
    assert_eq!(
      complete_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: nope\r\n\r\nhello"),
      None
    );
    // Conflicting duplicate headers cannot be trusted.
    assert_eq!(
      complete_http_response(
        b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nhello"
      ),
      None
    );
    // An absurd length is rejected, not overflowed.
    assert_eq!(
      complete_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 99999999999999999999999\r\n\r\n"),
      None
    );
  }

  #[test]
  fn decision_matches_bootstrap() {
    assert_eq!(
      decide_startup(&ExistingInstanceProbe::Detected {
        url: "http://127.0.0.1:8080/".to_string()
      }),
      StartupDecision::ExitExistingInstance {
        url: "http://127.0.0.1:8080/".to_string()
      }
    );
    assert_eq!(
      decide_startup(&ExistingInstanceProbe::OccupiedByOther { status: 404 }),
      StartupDecision::WarnPortOccupied { status: 404 }
    );
    assert_eq!(
      decide_startup(&ExistingInstanceProbe::Free),
      StartupDecision::Continue
    );
  }

  #[test]
  fn nothing_listening_is_free() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    assert_eq!(
      probe_existing_instance("127.0.0.1", port),
      ExistingInstanceProbe::Free
    );
  }

  #[test]
  fn port_probe_reads_the_stored_setting_or_the_default() {
    // Empty test instance: never resolves a path against the cwd.
    assert_eq!(probe_port(Path::new(""), None), DEFAULT_PORT);
    let dir = std::env::temp_dir().join(format!("rtwiki-probe-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("dir");
    assert_eq!(probe_port(&dir, None), DEFAULT_PORT, "no database yet");
    assert_eq!(probe_port(&dir, Some(9999)), 9999, "explicit wins");

    let conn = Connection::open(dir.join(DATABASE_FILENAME)).expect("db");
    conn
      .execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
      .expect("settings");
    conn
      .execute(
        "INSERT INTO settings (key, value) VALUES (?1, '8123')",
        [SETTINGS_KEY_SERVER_PORT],
      )
      .expect("row");
    assert_eq!(probe_port(&dir, None), 8123);

    for invalid in ["\"8123\"", "80", "70000", "null"] {
      conn
        .execute(
          "UPDATE settings SET value = ?1 WHERE key = ?2",
          rusqlite::params![invalid, SETTINGS_KEY_SERVER_PORT],
        )
        .expect("update");
      assert_eq!(probe_port(&dir, None), DEFAULT_PORT, "{invalid}");
    }
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
  }
}
