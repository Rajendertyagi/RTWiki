use super::*;
use rusqlite::Connection;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDb {
  dir: PathBuf,
}

impl TestDb {
  /// A test directory with `data/` created but no database file, as on first
  /// launch or while a restore has the database swapped out.
  fn without_db() -> Self {
    let dir = std::env::temp_dir().join(format!(
      "rtwiki-shell-settings-test-{}-{}",
      std::process::id(),
      TEST_COUNTER.fetch_add(1, AtomicOrdering::SeqCst)
    ));
    fs::create_dir_all(dir.join("data")).unwrap();
    Self { dir }
  }

  fn new() -> Self {
    let db = Self::without_db();
    let conn = Connection::open(database_path(&db.dir)).unwrap();
    conn
      .execute(
        "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
        [],
      )
      .unwrap();
    drop(conn);
    db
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
  assert_eq!(
    close_behavior(&db.dir, CloseBehavior::Ask),
    CloseBehavior::Quit
  );
}

#[test]
fn falls_back_to_remembered_value_when_db_missing() {
  // First launch / mid-restore swap: no DB file at all.
  let dir = std::env::temp_dir().join(format!("rtwiki-shell-nodb-{}", std::process::id()));
  let _ = fs::remove_dir_all(&dir);
  fs::create_dir_all(dir.join("data")).unwrap();
  assert_eq!(configured_port(&dir, 7777), 7777);
  assert_eq!(
    close_behavior(&dir, CloseBehavior::Minimize),
    CloseBehavior::Minimize
  );
  let _ = fs::remove_dir_all(&dir);
}

#[test]
fn falls_back_when_value_is_corrupt() {
  let db = TestDb::new();
  db.set(SETTINGS_KEY_SERVER_PORT, "not-a-number");
  db.set(SETTINGS_KEY_CLOSE_BEHAVIOR, "\"bogus\"");
  assert_eq!(configured_port(&db.dir, 8080), 8080);
  assert_eq!(
    close_behavior(&db.dir, CloseBehavior::Ask),
    CloseBehavior::Ask
  );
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
  assert!(
    elapsed < Duration::from_secs(2),
    "close read took too long: {elapsed:?}"
  );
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
  assert!(write_setting(
    &db.dir,
    SETTINGS_KEY_WINDOW_GEOMETRY,
    "{\"x\":10}"
  ));
  let raw = read_setting(&db.dir, SETTINGS_KEY_WINDOW_GEOMETRY).unwrap();
  assert_eq!(raw, "{\"x\":10}");
  // The port row is untouched by the geometry write.
  assert_eq!(configured_port(&db.dir, DEFAULT_PORT), 8090);
}

#[test]
fn a_write_does_not_create_a_missing_database() {
  // A restore can remove the database between the existence check and the
  // open. The write opens read-write without CREATE, so it must skip instead
  // of leaving an empty 0-byte database behind.
  let db = TestDb::without_db();
  let gate = crate::features::backup::RestoreGate::new();
  assert!(!write_setting_with_gate(
    &db.dir,
    SETTINGS_KEY_WINDOW_GEOMETRY,
    "{\"x\":1}",
    &gate
  ));
  assert!(
    !database_path(&db.dir).exists(),
    "the write attempt created the database"
  );
}

#[test]
fn a_write_succeeds_under_the_gate() {
  let db = TestDb::new();
  let gate = crate::features::backup::RestoreGate::new();
  assert!(write_setting_with_gate(
    &db.dir,
    SETTINGS_KEY_WINDOW_GEOMETRY,
    "{\"x\":1}",
    &gate
  ));
  assert_eq!(
    read_setting_with_gate(&db.dir, SETTINGS_KEY_WINDOW_GEOMETRY, &gate).as_deref(),
    Some("{\"x\":1}")
  );
}

#[test]
fn settings_fail_fast_while_a_restore_is_swapping() {
  // The shell's synchronous settings access must not open the database file
  // while a restore is moving/copying it. An isolated gate keeps this test
  // independent of the process-wide one.
  let db = TestDb::new();
  db.set(SETTINGS_KEY_WINDOW_GEOMETRY, "{\"x\":10}");
  let gate = crate::features::backup::RestoreGate::new();
  let swap = gate.begin_swap();
  assert_eq!(
    read_setting_with_gate(&db.dir, SETTINGS_KEY_WINDOW_GEOMETRY, &gate),
    None
  );
  assert!(!write_setting_with_gate(
    &db.dir,
    SETTINGS_KEY_WINDOW_GEOMETRY,
    "{\"x\":20}",
    &gate
  ));
  // Nothing was written during the swap.
  assert_eq!(
    read_setting(&db.dir, SETTINGS_KEY_WINDOW_GEOMETRY).as_deref(),
    Some("{\"x\":10}")
  );
  drop(swap);
  // Once the swap ends both work again.
  assert!(write_setting_with_gate(
    &db.dir,
    SETTINGS_KEY_WINDOW_GEOMETRY,
    "{\"x\":20}",
    &gate
  ));
  assert_eq!(
    read_setting_with_gate(&db.dir, SETTINGS_KEY_WINDOW_GEOMETRY, &gate).as_deref(),
    Some("{\"x\":20}")
  );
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
  assert!(
    !observed.is_empty(),
    "rusqlite never observed a value while bun wrote"
  );
  assert!(
    observed.iter().all(|p| (8100..=8219).contains(p)),
    "torn read observed: {observed:?}"
  );
  // The final value is the last one bun wrote.
  assert_eq!(configured_port(&db.dir, DEFAULT_PORT), 8219);
}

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
  reply.resize(super::health::MAX_REPLY_BYTES as usize + 1024, b'A');
  let port = serve_once(reply);
  let response = super::health::http_exchange(
    port,
    "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
  )
  .expect("the capped reply is readable");
  assert_eq!(response.len(), super::health::MAX_REPLY_BYTES as usize);
  assert!(super::health::status_ok(&response));
}
