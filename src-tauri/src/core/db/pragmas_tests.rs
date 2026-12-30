use super::*;

#[test]
fn apply_pragmas_preserves_durability_and_sqlite_defaults() {
  let path = std::env::temp_dir().join(format!(
    "rtwiki-pragmas-apply-{}.sqlite",
    uuid::Uuid::new_v4()
  ));
  let conn = Connection::open(&path).expect("open file db");
  let report = apply_pragmas(&conn).expect("apply pragmas");
  assert!(report.storage_stale.is_empty(), "{report:?}");
  assert!(report.connection_mismatches.is_empty(), "{report:?}");
  assert_eq!(read_pragma(&conn, "page_size"), Some(PAGE_SIZE));
  assert_eq!(
    read_pragma(&conn, "auto_vacuum"),
    Some(AUTO_VACUUM_INCREMENTAL)
  );
  let journal_mode: String = conn
    .pragma_query_value(None, "journal_mode", |row| row.get(0))
    .expect("read journal_mode");
  assert!(
    journal_mode.eq_ignore_ascii_case("wal"),
    "expected WAL journal mode, got {journal_mode}"
  );
  assert_eq!(read_pragma(&conn, "foreign_keys"), Some(1));
  assert_eq!(read_pragma(&conn, "busy_timeout"), Some(BUSY_TIMEOUT_MS));
  assert_eq!(read_pragma(&conn, "synchronous"), Some(SYNCHRONOUS_FULL));
  // Bundled SQLite defaults remain untouched (no speculative tuning overrides).
  assert_eq!(read_pragma(&conn, "cache_size"), Some(-2000));
  assert_eq!(read_pragma(&conn, "temp_store"), Some(0));
  assert_eq!(read_pragma(&conn, "mmap_size"), Some(0));
  drop(conn);
  for suffix in ["", "-wal", "-shm"] {
    let _ = std::fs::remove_file(format!("{}{}", path.display(), suffix));
  }
}
