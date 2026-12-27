use super::*;
use crate::core::logging::create_console_logger;

fn logger() -> crate::core::logging::SharedLogger {
  create_console_logger()
}

#[test]
fn missing_file_is_not_a_file() {
  let outcome = validate_backup_file_with_required(
    Path::new("C:/definitely/not/here.sqlite"),
    &["001_create_pages".to_string()],
    logger().as_ref(),
  );
  assert_eq!(
    outcome,
    ValidationOutcome::Err(BackupValidationReason::NotAFile)
  );
}

#[test]
fn non_database_header_is_refused_before_opening() {
  let dir = std::env::temp_dir().join(format!("rtwiki-validate-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&dir).expect("temp dir");
  let photo = dir.join("holiday.png");
  std::fs::write(
    &photo,
    [
      0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
  )
  .expect("write png header");
  assert_eq!(
    validate_backup_file_with_required(&photo, &[], logger().as_ref()),
    ValidationOutcome::Err(BackupValidationReason::NotADatabase)
  );

  let empty = dir.join("empty.sqlite");
  std::fs::write(&empty, "").expect("write empty");
  assert_eq!(
    validate_backup_file_with_required(&empty, &[], logger().as_ref()),
    ValidationOutcome::Err(BackupValidationReason::NotADatabase)
  );
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn quick_check_accepts_a_valid_database_and_refuses_corruption() {
  let dir = std::env::temp_dir().join(format!("rtwiki-quickcheck-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&dir).expect("temp dir");
  let good = dir.join("good.sqlite");
  {
    let conn = Connection::open(&good).expect("db");
    conn
      .execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);")
      .expect("schema");
  }
  assert_eq!(quick_check_file(&good), Ok(true));

  // Truncated past the header: the pragma throws, and a throw is a failure.
  let bytes = std::fs::read(&good).expect("read");
  let truncated = dir.join("truncated.sqlite");
  std::fs::write(&truncated, &bytes[..bytes.len() / 2]).expect("truncate");
  assert!(
    !matches!(quick_check_file(&truncated), Ok(true)),
    "a truncated database never passes"
  );

  // Not a database at all: an error, never a pass.
  let garbage = dir.join("garbage.sqlite");
  std::fs::write(&garbage, b"not a database at all").expect("garbage");
  assert!(quick_check_file(&garbage).is_err());

  // Missing file: an error too.
  assert!(quick_check_file(&dir.join("missing.sqlite")).is_err());
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn count_attachments_counts_null_data_rows_with_bytes_stored_flag() {
  // A NULL-data row with bytes_stored = 0 is a deliberate absence and must
  // not refuse; bytes_stored = 1 with NULL data still refuses.
  let conn = Connection::open_in_memory().expect("memory db");
  conn
    .execute_batch(
      "CREATE TABLE attachments (id TEXT PRIMARY KEY, data BLOB, bytes_stored INTEGER NOT NULL DEFAULT 1);
       INSERT INTO attachments (id, data, bytes_stored) VALUES ('legacy', NULL, 0);
       INSERT INTO attachments (id, data, bytes_stored) VALUES ('pending', NULL, 1);
       INSERT INTO attachments (id, data) VALUES ('stored', x'0102');",
    )
    .expect("attachments fixture");
  assert_eq!(count_attachments_awaiting_bytes(&conn), 1);

  // No attachments table at all: returns 0.
  let conn = Connection::open_in_memory().expect("memory db");
  assert_eq!(count_attachments_awaiting_bytes(&conn), 0);
}

/// Writes a database migrated exactly like the application's, the shape a
/// genuine backup has.
fn migrated_database(dir: &Path, name: &str) -> std::path::PathBuf {
  let path = dir.join(name);
  let mut conn = Connection::open(&path).expect("database");
  crate::core::db::migrations::run_migrations(&mut conn, logger().as_ref()).expect("migrations");
  path
}

fn temp_dir(label: &str) -> std::path::PathBuf {
  let dir = std::env::temp_dir().join(format!("rtwiki-r5-{label}-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&dir).expect("temp dir");
  dir
}

/// R5: a genuine backup of this build's schema passes.
#[test]
fn r5_a_genuine_migrated_database_passes_validation() {
  let dir = temp_dir("genuine");
  let path = migrated_database(&dir, "genuine.sqlite");
  let outcome = validate_backup_file_with_required(
    &path,
    &crate::core::db::migrations::required_migration_names(),
    logger().as_ref(),
  );
  assert!(
    matches!(outcome, ValidationOutcome::Ok(_)),
    "a genuine backup must validate: {outcome:?}"
  );
  let _ = std::fs::remove_dir_all(&dir);
}

/// R5: every migration row present but one real object dropped is refused -
/// the names alone were not proof of the schema.
#[test]
fn r5_all_migration_rows_but_a_dropped_object_is_refused() {
  let dir = temp_dir("dropped");
  let required = crate::core::db::migrations::required_migration_names();
  let cases = [
    ("table", "DROP TABLE page_links"),
    ("column", "ALTER TABLE pages DROP COLUMN icon"),
    ("index", "DROP INDEX idx_pages_parent_position"),
  ];
  for (label, sql) in cases {
    let path = migrated_database(&dir, &format!("dropped-{label}.sqlite"));
    {
      let conn = Connection::open(&path).expect("database");
      conn.execute_batch(sql).expect(sql);
    }
    let outcome = validate_backup_file_with_required(&path, &required, logger().as_ref());
    assert!(
      matches!(
        outcome,
        ValidationOutcome::Err(BackupValidationReason::SchemaMissingMigration)
      ),
      "a dropped {label} must be refused: {outcome:?}"
    );
  }
  let _ = std::fs::remove_dir_all(&dir);
}
