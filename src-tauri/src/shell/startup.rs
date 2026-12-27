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
use crate::core::db::inspect::{open_for_inspection, InspectOpen};
use crate::features::backup::restore_service::{
  has_unresolved_restore_evidence, inspect_control_ledger_offline, ControlLedgerRead,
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

/// Parses the persisted listening port from an already-open read-only
/// inspection connection. Falls back to [`DEFAULT_PORT`] when the `settings`
/// table, row, or JSON port value is missing or invalid.
pub fn probe_port_from_connection(conn: &Connection) -> u16 {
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

/// Returns `true` when unresolved restore artifacts or control-ledger state
/// indicate that the live database must not be touched for port probing before
/// full reconciliation runs (`A05`, `F12`, `R1`).
pub(crate) fn should_skip_live_db_port_probe(data_dir: &Path) -> bool {
  if data_dir.as_os_str().is_empty() {
    return true;
  }
  match has_unresolved_restore_evidence(data_dir) {
    Ok(true) | Err(_) => return true,
    Ok(false) => {}
  }
  match inspect_control_ledger_offline(data_dir) {
    ControlLedgerRead::Ready(snapshot) => snapshot
      .operations
      .iter()
      .any(|op| op.stage.is_unresolved()),
    ControlLedgerRead::Unusable(_) | ControlLedgerRead::Uninitialized(_) => true,
    ControlLedgerRead::Absent => false,
  }
}

/// Bounded read-only port lookup used solely for existing-instance `/health`
/// discovery when `open_for_inspection` reports `IoOrLockError` because a
/// running RTWiki instance already holds a writable handle on `rtwiki.sqlite`
/// (`A06`). Never creates files or writes; returns `fallback` on any error.
pub(crate) fn probe_port_from_locked_db_readonly(db_path: &Path, fallback: u16) -> u16 {
  let Ok(conn) = Connection::open_with_flags(
    db_path,
    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
  ) else {
    return fallback;
  };
  let _ = conn.busy_timeout(Duration::from_millis(250));
  if conn.execute_batch("PRAGMA query_only = ON;").is_err() {
    return fallback;
  }
  probe_port_from_connection(&conn)
}

/// The persisted port, read through the unified non-mutating offline inspector
/// (`core::db::inspect`) without mutating the database or creating sidecars.
/// An explicit port wins; unresolved restore state or an unreadable database
/// falls back to [`DEFAULT_PORT`].
pub fn probe_port(data_dir: &Path, explicit_port: Option<u16>) -> u16 {
  if let Some(port) = explicit_port {
    return port;
  }
  if should_skip_live_db_port_probe(data_dir) {
    return DEFAULT_PORT;
  }
  let path = data_dir.join(DATABASE_FILENAME);
  match open_for_inspection(&path) {
    InspectOpen::Ready(inspect) => probe_port_from_connection(inspect.conn()),
    InspectOpen::Missing
    | InspectOpen::EmptyFile
    | InspectOpen::CorruptHeader(_)
    | InspectOpen::IoOrLockError(_) => DEFAULT_PORT,
  }
}

#[cfg(test)]
#[path = "startup_tests.rs"]
mod tests;
