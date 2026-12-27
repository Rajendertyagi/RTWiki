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
    let _ =
      stream.write_all(b"HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{\"app\":\"RTWi");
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

  {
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
    #[cfg(windows)]
    assert_eq!(
      probe_port(&dir, None),
      DEFAULT_PORT,
      "Windows write-exclusion refuses to inspect while a writable connection is open"
    );
  }
  assert_eq!(probe_port(&dir, None), 8123);

  for invalid in ["\"8123\"", "80", "70000", "null"] {
    {
      let conn = Connection::open(dir.join(DATABASE_FILENAME)).expect("db");
      conn
        .execute(
          "UPDATE settings SET value = ?1 WHERE key = ?2",
          rusqlite::params![invalid, SETTINGS_KEY_SERVER_PORT],
        )
        .expect("update");
    }
    assert_eq!(probe_port(&dir, None), DEFAULT_PORT, "{invalid}");
  }
  let _ = std::fs::remove_dir_all(&dir);
}
