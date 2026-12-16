//! Bun server sidecar lifecycle (ADR-011).
//!
//! The shell spawns `RTWikiServer.exe --no-open --port <port>` from its own
//! directory with an explicit argument array (never a shell string), polls
//! `GET /health` over plain TCP until the server answers 200, and shuts it
//! down gracefully through the token-protected `/api/shutdown` endpoint with
//! a child-kill fallback. Raw TCP is used deliberately so this module needs
//! no HTTP client dependency.
//!
//! The listening port and window close behavior live in the SQLite `settings`
//! table owned by the RTWiki backend (Bun, or the embedded Rust backend after
//! the Phase 9 cutover). The shell reads them fresh at point of use
//! with a short busy timeout, falling back to the last-known in-memory value on
//! any failure (missing DB, mid-restore swap, busy, corrupt value). Window
//! geometry is the one setting the shell writes, best-effort.
//!
//! Ownership is a process relationship, not a file: the shell puts the sidecar
//! in a Windows Job Object with KILL_ON_JOB_CLOSE (see `job.rs`), so the OS
//! terminates the server when the shell exits. There are no owner markers or
//! handshake flags. Restart is a direct shell command that stops its own child
//! and spawns a new one. The shutdown token is fetched per launch from
//! `GET /api/shutdown/token` — it is held in memory only and never logged.

use rusqlite::{Connection, OpenFlags};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Fallback when the settings table is missing or corrupt. Must match
/// DEFAULT_PORT in src/shared/constants/index.ts.
pub const DEFAULT_PORT: u16 = 8080;
/// Sidecar executable name beside the shell. Must match COMPILED_EXE_BASENAMES.
pub const SIDECAR_FILENAME: &str = "RTWikiServer.exe";
/// Database filename inside data/. Must match DATABASE_FILENAME in shared constants.
pub const DATABASE_FILENAME: &str = "rtwiki.sqlite";
// Setting keys. Must match SETTINGS_KEY_* in src/shared/constants/index.ts.
// The port key and `configured_port` remain for the sidecar rollback path and
// its unit tests; the embedded shell reads the port through
// `shell::startup::probe_port` (the same read-only probe).
#[allow(dead_code)]
pub const SETTINGS_KEY_SERVER_PORT: &str = "server.port";
pub const SETTINGS_KEY_CLOSE_BEHAVIOR: &str = "desktop.closeBehavior";
pub const SETTINGS_KEY_WINDOW_GEOMETRY: &str = "window.geometry";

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
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);
/// Short timeout for the shell's settings reads/writes. A busy DB must never
/// make the close button feel slow — the remembered value is used instead.
pub const SETTINGS_BUSY_TIMEOUT: Duration = Duration::from_millis(250);

/// Win32 CREATE_NO_WINDOW: keeps the sidecar fully headless on launch.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Window close behavior (mirrors CloseBehavior in shared constants).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseBehavior {
  Ask,
  Minimize,
  Quit,
}

/// Path to the settings database.
pub fn database_path(exe_dir: &Path) -> PathBuf {
  exe_dir.join("data").join(DATABASE_FILENAME)
}

/// Reads one raw setting value from the SQLite settings table. Returns None on
/// ANY failure — missing DB (first launch or mid-restore swap), missing table,
/// busy/locked DB, or a malformed row. Callers fall back to a remembered value.
/// A read-only connection with a short busy timeout keeps this off the close
/// path's critical section and never panics.
pub fn read_setting(exe_dir: &Path, key: &str) -> Option<String> {
  let path = database_path(exe_dir);
  // Restore swaps the DB file out from under us; check existence first so an
  // absent file is a clean fallback, not an error we have to unwrap around.
  if !path.exists() {
    return None;
  }
  let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
  conn.busy_timeout(SETTINGS_BUSY_TIMEOUT).ok()?;
  let value: String = conn
    .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0))
    .ok()?;
  Some(value)
}

/// Writes one setting value (upsert). Best-effort: returns false on any error
/// so callers can skip quietly. Used only for window geometry by the shell.
pub fn write_setting(exe_dir: &Path, key: &str, value: &str) -> bool {
  let path = database_path(exe_dir);
  if !path.exists() {
    return false;
  }
  let conn = match Connection::open(&path) {
    Ok(conn) => conn,
    Err(_) => return false,
  };
  if conn.busy_timeout(SETTINGS_BUSY_TIMEOUT).is_err() {
    return false;
  }
  conn
    .execute(
      "INSERT INTO settings (key, value) VALUES (?1, ?2) \
       ON CONFLICT(key) DO UPDATE SET value = excluded.value",
      [key, value],
    )
    .is_ok()
}

pub fn base_url(port: u16) -> String {
  format!("http://127.0.0.1:{port}")
}

fn server_addr(port: u16) -> SocketAddr {
  SocketAddr::from(([127, 0, 0, 1], port))
}

/// Effective listening port: the settings-table value when valid, else the
/// remembered value. A missing/corrupt/busy DB can never block startup.
/// Kept for the sidecar rollback path; the embedded shell uses
/// `shell::startup::probe_port`.
#[allow(dead_code)]
pub fn configured_port(exe_dir: &Path, remembered: u16) -> u16 {
  match read_setting(exe_dir, SETTINGS_KEY_SERVER_PORT) {
    Some(raw) => match serde_json::from_str::<u16>(&raw) {
      Ok(port) if (1024..=65535).contains(&port) => port,
      _ => remembered,
    },
    None => remembered,
  }
}

/// Window close behavior, read fresh on every close so Settings changes apply
/// immediately. Any failure falls back to the remembered value.
pub fn close_behavior(exe_dir: &Path, remembered: CloseBehavior) -> CloseBehavior {
  match read_setting(exe_dir, SETTINGS_KEY_CLOSE_BEHAVIOR) {
    Some(raw) => match serde_json::from_str::<String>(&raw).as_deref() {
      Ok("minimize") => CloseBehavior::Minimize,
      Ok("quit") => CloseBehavior::Quit,
      Ok("ask") => CloseBehavior::Ask,
      _ => remembered,
    },
    None => remembered,
  }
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
  let mut raw = Vec::new();
  stream.read_to_end(&mut raw).ok()?;
  String::from_utf8(raw).ok()
}

fn http_exchange(port: u16, request: &str) -> Option<String> {
  http_exchange_with_timeout(port, request, IO_TIMEOUT)
}

fn status_ok(response: &str) -> bool {
  response
    .lines()
    .next()
    .is_some_and(|status| status.contains(" 200 "))
}

/// True when the server answers `GET /health` with 200.
pub fn health_ok(port: u16) -> bool {
  let request = format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
  http_exchange_with_timeout(port, &request, HEALTH_CONNECT_TIMEOUT).is_some_and(|res| status_ok(&res))
}

/// Sleeps fast at first (10ms) then backs off (100ms) after a short window, so
/// the common fast path is snappy without burning CPU if something is slow.
fn adaptive_sleep(started: Instant) {
  let sleep = if started.elapsed() < FAST_POLL_WINDOW { FAST_POLL } else { SLOW_POLL };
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

/// Spawns the sidecar with stdio detached. On Windows the child gets no
/// console window so no terminal flashes on launch.
pub fn spawn_sidecar(exe_dir: &Path, port: u16) -> std::io::Result<Child> {
    let exe: PathBuf = exe_dir.join(SIDECAR_FILENAME);
    if !exe.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("sidecar not found: {}", exe.display()),
        ));
    }
    let _ = std::fs::create_dir_all(exe_dir.join("logs"));
    let stderr_target = exe_dir.join("logs").join("sidecar.stderr.log");
    let mut cmd = Command::new(&exe);
    cmd.args(["--no-open", "--port", &port.to_string()]);
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    match std::fs::File::create(&stderr_target) {
        Ok(f) => { cmd.stderr(std::process::Stdio::from(f)); }
        Err(_) => { cmd.stderr(Stdio::null()); }
    }
  #[cfg(windows)]
  {
    use std::os::windows::process::CommandExt;
    // Keep the sidecar fully headless.
    cmd.creation_flags(CREATE_NO_WINDOW);
  }
  cmd.spawn()
}

/// Fetches the per-launch shutdown token. Returns None when the server is
/// unreachable or refuses the request.
fn fetch_shutdown_token(port: u16) -> Option<String> {
  let request = format!(
    "GET /api/shutdown/token HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
  );
  let response = http_exchange(port, &request)?;
  if !status_ok(&response) {
    return None;
  }
  // Parse the JSON body properly instead of scanning for a quoted key: the
  // endpoint returns `{"token": "..."}` and a hand-rolled scan breaks on
  // escaped characters or a different key order.
  let body = response.split_once("\r\n\r\n")?.1;
  let parsed: serde_json::Value = serde_json::from_str(body).ok()?;
  let token = parsed.get("token")?.as_str()?;
  (!token.is_empty()).then(|| token.to_string())
}

/// Asks the server to shut itself down, then waits for the child to exit within
/// ONE total budget. The server's own internal limits (2s drain + 3s full save)
/// stay inside it; 8s leaves margin. The child's exit is the proof of completion
/// — there is no log-string polling. If the budget expires the child is force
/// killed and a warning is logged. Returns true when the child exited on its own.
pub fn shutdown_sidecar(child: &mut Child, port: u16) -> bool {
  if let Some(token) = fetch_shutdown_token(port) {
    let request = format!(
      "POST /api/shutdown HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
       x-rtwiki-shutdown-token: {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let _ = http_exchange(port, &request);
  }
  let started = Instant::now();
  let deadline = started + SHUTDOWN_TIMEOUT;
  loop {
    match child.try_wait() {
      Ok(Some(_)) => return true,
      Ok(None) => {
        if Instant::now() >= deadline {
          log::warn!("Server did not exit within the {SHUTDOWN_TIMEOUT:?} budget; force-stopping it");
          let _ = child.kill();
          return false;
        }
        adaptive_sleep(started);
      }
      Err(_) => return false,
    }
  }
}

/// Opens the running server in the default browser (browser-mode fallback).
pub fn open_in_browser(port: u16) {
  let _ = opener::open_browser(base_url(port));
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::fs;
  use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
  use std::time::Instant;

  static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

  struct TestDb {
    dir: PathBuf,
  }

  impl TestDb {
    fn new() -> Self {
      let dir = std::env::temp_dir().join(format!(
        "rtwiki-shell-settings-test-{}-{}",
        std::process::id(),
        TEST_COUNTER.fetch_add(1, AtomicOrdering::SeqCst)
      ));
      fs::create_dir_all(dir.join("data")).unwrap();
      let conn = Connection::open(database_path(&dir)).unwrap();
      conn
        .execute("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)", [])
        .unwrap();
      drop(conn);
      Self { dir }
    }

    fn set(&self, key: &str, value: &str) {
      let conn = Connection::open(database_path(&self.dir)).unwrap();
      conn
        .execute(
          "INSERT INTO settings (key, value) VALUES (?1, ?2) \
           ON CONFLICT(key) DO UPDATE SET value = excluded.value",
          [key, value],
        )
        .unwrap();
    }
  }

  impl Drop for TestDb {
    fn drop(&mut self) {
      let _ = fs::remove_dir_all(&self.dir);
    }
  }

  #[test]
  fn reads_port_and_close_behavior_from_db() {
    let db = TestDb::new();
    db.set(SETTINGS_KEY_SERVER_PORT, "8090");
    db.set(SETTINGS_KEY_CLOSE_BEHAVIOR, "\"quit\"");
    assert_eq!(configured_port(&db.dir, DEFAULT_PORT), 8090);
    assert_eq!(close_behavior(&db.dir, CloseBehavior::Ask), CloseBehavior::Quit);
  }

  #[test]
  fn falls_back_to_remembered_value_when_db_missing() {
    // First launch / mid-restore swap: no DB file at all.
    let dir = std::env::temp_dir().join(format!("rtwiki-shell-nodb-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("data")).unwrap();
    assert_eq!(configured_port(&dir, 7777), 7777);
    assert_eq!(close_behavior(&dir, CloseBehavior::Minimize), CloseBehavior::Minimize);
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn falls_back_when_value_is_corrupt() {
    let db = TestDb::new();
    db.set(SETTINGS_KEY_SERVER_PORT, "not-a-number");
    db.set(SETTINGS_KEY_CLOSE_BEHAVIOR, "\"bogus\"");
    assert_eq!(configured_port(&db.dir, 8080), 8080);
    assert_eq!(close_behavior(&db.dir, CloseBehavior::Ask), CloseBehavior::Ask);
  }

  #[test]
  fn restore_swap_read_falls_back_without_panic() {
    // Simulate a restore: DB present, then removed mid-read. The read must
    // return the remembered value, never panic.
    let db = TestDb::new();
    db.set(SETTINGS_KEY_SERVER_PORT, "8090");
    // Remove the DB file (restore swap) — read_setting checks existence first.
    let _ = fs::remove_file(database_path(&db.dir));
    let result = std::panic::catch_unwind(|| configured_port(&db.dir, 8080));
    assert!(result.is_ok(), "settings read panicked during restore swap");
    assert_eq!(result.unwrap(), 8080);
  }

  #[test]
  fn close_path_is_bounded_when_db_is_busy() {
    // Hold a write lock on the DB, then read with the short busy timeout. The
    // read must return within a bounded time using the remembered value.
    let db = TestDb::new();
    db.set(SETTINGS_KEY_CLOSE_BEHAVIOR, "\"quit\"");
    let conn = Connection::open(database_path(&db.dir)).unwrap();
    conn.execute("BEGIN IMMEDIATE", []).unwrap(); // hold the write lock
    let start = Instant::now();
    let behavior = close_behavior(&db.dir, CloseBehavior::Ask);
    let elapsed = start.elapsed();
    drop(conn);
    // The short busy timeout (250ms) bounds this well under a second.
    assert!(elapsed < Duration::from_secs(2), "close read took too long: {elapsed:?}");
    // With the lock held the read may fail and fall back, or succeed — either
    // is fine; the point is it returned promptly and did not panic.
    let _ = behavior;
  }

  #[test]
  fn interop_shell_reads_and_writes_same_db() {
    // Shell half of the interop test: write geometry via the shell's write
    // helper, read it back, and confirm the server-style settings row coexists.
    let db = TestDb::new();
    db.set(SETTINGS_KEY_SERVER_PORT, "8090");
    assert!(write_setting(&db.dir, SETTINGS_KEY_WINDOW_GEOMETRY, "{\"x\":10}"));
    let raw = read_setting(&db.dir, SETTINGS_KEY_WINDOW_GEOMETRY).unwrap();
    assert_eq!(raw, "{\"x\":10}");
    // The port row is untouched by the geometry write.
    assert_eq!(configured_port(&db.dir, DEFAULT_PORT), 8090);
  }

  #[test]
  fn cross_build_interop_bun_writes_rusqlite_reads() {
    // Real cross-build proof (plan §6.4): the server's bun:sqlite writes the
    // settings table while the shell's rusqlite reads the SAME file at the same
    // time. Both link their own SQLite (bun 3.54.x, rusqlite bundled 3.54.1);
    // this test proves they interoperate on one WAL database without torn reads.
    let db = TestDb::new();
    db.set(SETTINGS_KEY_SERVER_PORT, "8080");

    let script = r#"
      const { Database } = await import('bun:sqlite');
      const { writeFileSync } = await import('node:fs');
      const [dbPath, startMarker, doneMarker] = process.argv.slice(2);
      const db = new Database(dbPath);
      db.exec('PRAGMA busy_timeout = 250');
      for (let i = 0; i < 120; i++) {
        db.run(
          'INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value',
          ['server.port', String(8100 + i)]
        );
        // Signal start only after the first upsert has committed, so
        // the reader can never observe the seeded 8080 value.
        if (i === 0) writeFileSync(startMarker, 'start');
        await Bun.sleep(4);
      }
      db.close();
      writeFileSync(doneMarker, 'done');
    "#;
    let script_path = db.dir.join("writer.mjs");
    let start_marker = db.dir.join("start.marker");
    let done_marker = db.dir.join("done.marker");
    fs::write(&script_path, script).unwrap();

    let mut child = Command::new("bun")
      .arg(&script_path)
      .arg(database_path(&db.dir))
      .arg(&start_marker)
      .arg(&done_marker)
      .spawn()
      .expect("bun must be on PATH for the cross-build interop test");

    // Wait (bounded) for the writer to signal it has started.
    let wait_start = Instant::now();
    while !start_marker.exists() && wait_start.elapsed() < Duration::from_secs(5) {
      std::thread::sleep(Duration::from_millis(10));
    }
    assert!(start_marker.exists(), "bun writer did not start");

    // While bun writes, rusqlite reads the same file. Every observed value must
    // be a complete, valid port — no torn reads or corruption.
    let mut observed: Vec<u16> = Vec::new();
    let read_deadline = Instant::now() + Duration::from_secs(10);
    while !done_marker.exists() && Instant::now() < read_deadline {
      if let Some(raw) = read_setting(&db.dir, SETTINGS_KEY_SERVER_PORT) {
        if let Ok(port) = serde_json::from_str::<u16>(&raw) {
          observed.push(port);
        }
      }
      std::thread::sleep(Duration::from_millis(2));
    }
    let status = child.wait().unwrap();
    assert!(status.success(), "bun writer failed");
    assert!(done_marker.exists(), "bun writer did not finish in time");
    assert!(!observed.is_empty(), "rusqlite never observed a value while bun wrote");
    assert!(
      observed.iter().all(|p| (8100..=8219).contains(p)),
      "torn read observed: {observed:?}"
    );
    // The final value is the last one bun wrote.
    assert_eq!(configured_port(&db.dir, DEFAULT_PORT), 8219);
  }

}
