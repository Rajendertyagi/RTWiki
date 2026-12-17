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
use std::time::Duration;

/// Overall bound on the `/health` probe. Bun aborts the fetch after 2000 ms
/// (`bootstrap.ts:148-151`); the same bound covers connect and reply here.
pub const HEALTH_PROBE_TIMEOUT_MS: u64 = 2_000;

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
  // One overall bound, as Bun's AbortController gives the whole fetch --
  // not a fresh 2 s for each of connect and read.
  let timeout = Duration::from_millis(HEALTH_PROBE_TIMEOUT_MS);
  let started = std::time::Instant::now();
  let remaining = || {
    timeout
      .saturating_sub(started.elapsed())
      .max(Duration::from_millis(1))
  };
  let Some(address) = resolve_address(host, port) else {
    return ExistingInstanceProbe::Free;
  };
  let Ok(mut stream) = TcpStream::connect_timeout(&address, remaining()) else {
    return ExistingInstanceProbe::Free;
  };
  let _ = stream.set_read_timeout(Some(remaining()));
  let _ = stream.set_write_timeout(Some(remaining()));
  let request = format!("GET /health HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
  if stream.write_all(request.as_bytes()).is_err() {
    return ExistingInstanceProbe::Free;
  }

  // Read to EOF (the request asked for `Connection: close`), tolerating a
  // reply timeout once some bytes have arrived, and never buffering an
  // unbounded response.
  let mut raw = Vec::new();
  let mut buffer = [0u8; 4096];
  loop {
    if started.elapsed() >= timeout {
      break;
    }
    match stream.read(&mut buffer) {
      Ok(0) => break,
      Ok(read) => {
        raw.extend_from_slice(&buffer[..read]);
        if raw.len() >= 64 * 1024 {
          break;
        }
      }
      Err(err)
        if matches!(
          err.kind(),
          std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ) =>
      {
        break;
      }
      Err(_) => break,
    }
  }
  let response = String::from_utf8_lossy(&raw);
  let Some(status) = status_of(&response) else {
    return ExistingInstanceProbe::Free;
  };
  if (200..=299).contains(&status) {
    match serde_json::from_str::<serde_json::Value>(body_of(&response)) {
      Ok(body) => {
        if body.get("app").and_then(|app| app.as_str()) == Some("RTWiki") {
          return ExistingInstanceProbe::Detected {
            url: format!("http://{host}:{port}/"),
          };
        }
        // A real HTTP answer that is not RTWiki.
        return ExistingInstanceProbe::OccupiedByOther { status };
      }
      // Bun's `res.json()` throw is caught by the fetch catch, which
      // reports no response -- so an unparseable 2xx body is "free".
      Err(_) => return ExistingInstanceProbe::Free,
    }
  }
  ExistingInstanceProbe::OccupiedByOther { status }
}

fn resolve_address(host: &str, port: u16) -> Option<SocketAddr> {
  (host, port)
    .to_socket_addrs()
    .ok()?
    .find(|address| address.is_ipv4() || address.is_ipv6())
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
