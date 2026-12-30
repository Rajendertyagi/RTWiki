use super::*;

#[test]
fn apply_pragmas_preserves_durability_and_sets_bounded_cache_size() {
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
  assert_eq!(read_pragma(&conn, "foreign_keys"), Some(1));
  assert_eq!(read_pragma(&conn, "busy_timeout"), Some(BUSY_TIMEOUT_MS));
  assert_eq!(read_pragma(&conn, "synchronous"), Some(SYNCHRONOUS_FULL));
  assert_eq!(read_pragma(&conn, "cache_size"), Some(CACHE_SIZE_KIB));
  drop(conn);
  for suffix in ["", "-wal", "-shm"] {
    let _ = std::fs::remove_file(format!("{}{}", path.display(), suffix));
  }
}
