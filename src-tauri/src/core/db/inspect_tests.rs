use super::*;

#[test]
fn uri_encoding_handles_special_chars_unicode_drives_and_unc() {
  let drive = build_sqlite_readonly_immutable_uri(Path::new(
    r"C:\Users\Test User\docs#1\100% ?\日本語\rtwiki.sqlite",
  ))
  .expect("drive uri");
  assert_eq!(
    drive,
    "file:///C:/Users/Test%20User/docs%231/100%25%20%3F/%E6%97%A5%E6%9C%AC%E8%AA%9E/rtwiki.sqlite?mode=ro&immutable=1"
  );

  let verbatim =
    build_sqlite_readonly_immutable_uri(Path::new(r"\\?\D:\Temp\RTWiki\rtwiki.sqlite"))
      .expect("verbatim uri");
  assert_eq!(
    verbatim,
    "file:///D:/Temp/RTWiki/rtwiki.sqlite?mode=ro&immutable=1"
  );

  let unc =
    build_sqlite_readonly_immutable_uri(Path::new(r"\\fileserver\wiki share\rtwiki.sqlite"))
      .expect("unc uri");
  assert_eq!(
    unc,
    "file://fileserver/wiki%20share/rtwiki.sqlite?mode=ro&immutable=1"
  );

  let verbatim_unc =
    build_sqlite_readonly_immutable_uri(Path::new(r"\\?\UNC\fileserver\share#1\rtwiki.sqlite"))
      .expect("verbatim unc uri");
  assert_eq!(
    verbatim_unc,
    "file://fileserver/share%231/rtwiki.sqlite?mode=ro&immutable=1"
  );
}

#[test]
fn parse_inspect_dir_pid_only_matches_our_prefix() {
  assert_eq!(
    inspect_uri::parse_inspect_dir_pid("rtwiki-inspect-12345-abc-def"),
    Some(12345)
  );
  assert_eq!(inspect_uri::parse_inspect_dir_pid("other-dir-12345"), None);
  assert_eq!(
    inspect_uri::parse_inspect_dir_pid("rtwiki-inspect-notapid-abc"),
    None
  );
}

#[test]
fn real_filesystem_opens_with_spaces_unicode_hash_and_percent() {
  let base = std::env::temp_dir().join(format!(
    "rtwiki inspect #1 100% 日本語 {}",
    uuid::Uuid::new_v4()
  ));
  fs::create_dir_all(&base).expect("create special dir");
  let db_path = base.join("wiki #2 50%.sqlite");

  {
    let conn = Connection::open(&db_path).expect("create db");
    conn
      .execute_batch("CREATE TABLE probe (id INTEGER PRIMARY KEY); INSERT INTO probe VALUES (42);")
      .expect("seed db");
  }

  match open_for_inspection(&db_path) {
    InspectOpen::Ready(insp) => {
      let val: i64 = insp
        .conn()
        .query_row("SELECT id FROM probe", [], |r| r.get(0))
        .expect("query probe");
      assert_eq!(val, 42);
      #[cfg(windows)]
      assert!(
        !insp.copied_main_db(),
        "quiescent Windows open must use zero-copy immutable URI"
      );
    }
    _ => panic!("expected Ready for quiescent db with special path chars"),
  }

  // Must not have created -wal or -shm sidecars on a quiescent DB.
  assert!(!sidecar_path(&db_path, "-wal").exists());
  assert!(!sidecar_path(&db_path, "-shm").exists());

  let _ = fs::remove_dir_all(&base);
}

#[cfg(windows)]
#[test]
fn windows_write_exclusion_blocks_concurrent_writer_and_fails_closed() {
  let base = std::env::temp_dir().join(format!("rtwiki-win-lock-{}", uuid::Uuid::new_v4()));
  fs::create_dir_all(&base).expect("create dir");
  let db_path = base.join("rtwiki.sqlite");

  {
    let conn = Connection::open(&db_path).expect("create db");
    conn
      .execute_batch("CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (1);")
      .expect("seed");
  }

  // 1. Existing open writable SQLite connection -> inspection fails closed with IoOrLockError.
  {
    let writer = Connection::open(&db_path).expect("open writer");
    writer
      .execute("INSERT INTO t VALUES (2)", [])
      .expect("write");
    match open_for_inspection(&db_path) {
      InspectOpen::IoOrLockError(_) => {}
      _ => panic!("expected IoOrLockError while writer holds writable handle"),
    }
  }

  // 2. While InspectConnection is held, a new writable open is blocked by FILE_SHARE_READ.
  {
    let insp = match open_for_inspection(&db_path) {
      InspectOpen::Ready(i) => i,
      _ => panic!("expected Ready once writer closed"),
    };
    let blocked = OpenOptions::new().write(true).open(&db_path);
    assert!(
      blocked.is_err(),
      "FILE_SHARE_READ must block concurrent writable open"
    );
    drop(insp);
  }

  // 3. After dropping InspectConnection, writable open succeeds again.
  let reopened = OpenOptions::new().write(true).open(&db_path);
  assert!(reopened.is_ok());

  let _ = fs::remove_dir_all(&base);
}

#[test]
fn hot_wal_recovers_on_private_copy_without_touching_originals() {
  let base = std::env::temp_dir().join(format!("rtwiki-wal-copy-{}", uuid::Uuid::new_v4()));
  fs::create_dir_all(&base).expect("create dir");
  let db_path = base.join("wal.sqlite");

  // Create a WAL database with committed frames still in -wal (disable auto-checkpoint).
  {
    let conn = Connection::open(&db_path).expect("open wal db");
    conn
      .execute_batch(
        "PRAGMA journal_mode = WAL;\n\
         PRAGMA wal_autocheckpoint = 0;\n\
         CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);\n\
         INSERT INTO notes VALUES (1, 'in-wal');",
      )
      .expect("seed wal");
  }
  let crashed_dir = base.join("crashed");
  fs::create_dir_all(&crashed_dir).expect("crashed dir");
  let crashed_db = crashed_dir.join("rtwiki.sqlite");
  let crashed_wal = sidecar_path(&crashed_db, "-wal");
  {
    let conn = Connection::open(&db_path).expect("open");
    conn
      .execute_batch(
        "PRAGMA wal_autocheckpoint = 0; INSERT INTO notes VALUES (2, 'uncheckpointed');",
      )
      .expect("insert");
    fs::copy(&db_path, &crashed_db).expect("copy main");
    fs::copy(sidecar_path(&db_path, "-wal"), &crashed_wal).expect("copy wal");
  }

  let orig_main_bytes = fs::read(&crashed_db).expect("read orig main");
  let orig_wal_bytes = fs::read(&crashed_wal).expect("read orig wal");
  assert!(
    !orig_wal_bytes.is_empty(),
    "simulated crash has non-empty -wal"
  );

  match open_for_inspection(&crashed_db) {
    InspectOpen::Ready(insp) => {
      assert!(insp.copied_main_db(), "hot -wal must use private copy");
      let body: String = insp
        .conn()
        .query_row("SELECT body FROM notes WHERE id = 2", [], |r| r.get(0))
        .expect("recovered row visible on private copy");
      assert_eq!(body, "uncheckpointed");
    }
    _ => panic!("expected Ready for hot-WAL database"),
  }

  assert_eq!(
    fs::read(&crashed_db).unwrap(),
    orig_main_bytes,
    "original main untouched"
  );
  assert_eq!(
    fs::read(&crashed_wal).unwrap(),
    orig_wal_bytes,
    "original -wal untouched"
  );
  assert!(
    !sidecar_path(&crashed_db, "-shm").exists(),
    "no -shm created next to original"
  );

  let _ = fs::remove_dir_all(&base);
}

#[test]
fn hot_rollback_journal_recovers_on_private_copy_without_touching_originals() {
  let base = std::env::temp_dir().join(format!("rtwiki-rollback-copy-{}", uuid::Uuid::new_v4()));
  fs::create_dir_all(&base).expect("create dir");
  let db_path = base.join("rollback.sqlite");

  // Seed a DELETE-mode database with committed state.
  {
    let conn = Connection::open(&db_path).expect("open rollback db");
    conn
      .execute_batch(
        "PRAGMA journal_mode = DELETE;\n\
         CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);\n\
         INSERT INTO notes VALUES (1, 'committed');",
      )
      .expect("seed rollback db");
  }

  let crashed_dir = base.join("crashed");
  fs::create_dir_all(&crashed_dir).expect("crashed dir");
  let crashed_db = crashed_dir.join("rtwiki.sqlite");
  let crashed_journal = sidecar_path(&crashed_db, "-journal");

  // Open an uncommitted transaction with tiny cache so SQLite writes original
  // pages into `-journal` and spills dirty pages into the main DB file, then
  // snapshot both files before rolling back (simulating a mid-write crash).
  {
    let conn = Connection::open(&db_path).expect("open for uncommitted write");
    conn
      .execute_batch(
        "PRAGMA journal_mode = DELETE;\n\
         PRAGMA cache_size = 1;\n\
         BEGIN IMMEDIATE;\n\
         UPDATE notes SET body = 'uncommitted-dirty' WHERE id = 1;",
      )
      .expect("start dirty tx");
    let pad = "x".repeat(4096);
    for idx in 2..=40 {
      conn
        .execute(
          "INSERT INTO notes VALUES (?1, ?2)",
          rusqlite::params![idx, &pad],
        )
        .expect("spill dirty pages");
    }
    let src_journal = sidecar_path(&db_path, "-journal");
    assert!(
      src_journal.exists() && fs::metadata(&src_journal).unwrap().len() > 0,
      "active rollback -journal must be non-empty before snapshot"
    );
    fs::copy(&db_path, &crashed_db).expect("copy main with dirty pages");
    fs::copy(&src_journal, &crashed_journal).expect("copy hot -journal");
    conn.execute_batch("ROLLBACK;").expect("rollback source tx");
  }

  let orig_main_bytes = fs::read(&crashed_db).expect("read orig main");
  let orig_journal_bytes = fs::read(&crashed_journal).expect("read orig journal");
  assert!(
    !orig_journal_bytes.is_empty(),
    "simulated crash has non-empty -journal"
  );

  match open_for_inspection(&crashed_db) {
    InspectOpen::Ready(insp) => {
      assert!(insp.copied_main_db(), "hot -journal must use private copy");
      let body: String = insp
        .conn()
        .query_row("SELECT body FROM notes WHERE id = 1", [], |r| r.get(0))
        .expect("query rolled-back row on private copy");
      assert_eq!(
        body, "committed",
        "hot rollback journal must roll back uncommitted dirty write on private copy"
      );
      let count: i64 = insp
        .conn()
        .query_row("SELECT count(*) FROM notes", [], |r| r.get(0))
        .expect("count notes");
      assert_eq!(count, 1, "uncommitted spilled rows must be rolled back");
    }
    _ => panic!("expected Ready for hot rollback-journal database"),
  }

  assert_eq!(
    fs::read(&crashed_db).unwrap(),
    orig_main_bytes,
    "original main untouched after rollback-journal inspection"
  );
  assert_eq!(
    fs::read(&crashed_journal).unwrap(),
    orig_journal_bytes,
    "original -journal untouched after rollback-journal inspection"
  );
  assert!(!sidecar_path(&crashed_db, "-wal").exists());
  assert!(!sidecar_path(&crashed_db, "-shm").exists());

  let _ = fs::remove_dir_all(&base);
}
