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

fn backup_test_mig_002(db: &mut Connection) -> crate::core::error::Result<()> {
  db.execute_batch("ALTER TABLE pages ADD COLUMN test_preview TEXT NOT NULL DEFAULT '';")?;
  db.execute("UPDATE pages SET test_preview = substr(title, 1, 20)", [])?;
  Ok(())
}

fn backup_test_mig_002_fail(db: &mut Connection) -> crate::core::error::Result<()> {
  db.execute_batch(
    "ALTER TABLE pages ADD COLUMN broken_col TEXT NOT NULL DEFAULT '';\n\
     UPDATE pages SET title = 'BROKEN';",
  )?;
  Err(crate::core::error::CoreError::Migration(
    "simulated backup candidate migration failure".to_string(),
  ))
}

#[test]
fn historical_backup_validates_without_modifying_original_and_rejects_mismatched_historical() {
  use crate::core::db::migrations::{run_migrations_up_to, MigrationDef, MIGRATIONS};
  use crate::features::backup::restore_service::file_size_and_sha256;

  let registry = vec![
    MIGRATIONS[0],
    MigrationDef {
      name: "002_test_preview",
      up: backup_test_mig_002,
    },
  ];

  let dir = temp_dir("historical-backup");
  let hist_path = dir.join("historical.sqlite");
  {
    let mut conn = Connection::open(&hist_path).expect("create historical backup");
    run_migrations_up_to(&mut conn, &registry, 1, logger().as_ref()).expect("seed prefix 1");
    conn
      .execute(
        "INSERT INTO pages (id, title, content) VALUES ('p1', 'Historical Page', 'body')",
        [],
      )
      .expect("insert page");
  }

  let (size_before, sha_before) = file_size_and_sha256(&hist_path).expect("hash before");
  let outcome = validate_backup_file_with_migrations(&hist_path, &registry, logger().as_ref());
  assert!(
    matches!(outcome, ValidationOutcome::Ok(_)),
    "verified historical backup must pass read-only validation: {outcome:?}"
  );
  let (size_after, sha_after) = file_size_and_sha256(&hist_path).expect("hash after");
  assert_eq!(size_before, size_after, "original backup size unchanged");
  assert_eq!(sha_before, sha_after, "original backup SHA-256 unchanged");

  // Unmigrated historical connection must be refused under `SchemaValidationPolicy::LatestOnly` (live/restore proof).
  {
    let conn = Connection::open(&hist_path).expect("open historical");
    let proof = validate_connection_with_migrations(
      &conn,
      &registry,
      SchemaValidationPolicy::LatestOnly,
      logger().as_ref(),
    )
    .expect("proof check");
    assert_eq!(
      proof,
      Some(BackupValidationReason::SchemaMissingMigration),
      "unmigrated historical DB must not pass latest-schema proof"
    );
  }

  // Historical backup with a schema mismatch must be refused even under `SchemaValidationPolicy::CurrentOrHistorical`.
  {
    let conn = Connection::open(&hist_path).expect("open historical");
    conn
      .execute_batch("DROP INDEX idx_pages_parent_position;")
      .expect("drop index");
  }
  let bad_outcome = validate_backup_file_with_migrations(&hist_path, &registry, logger().as_ref());
  assert_eq!(
    bad_outcome,
    ValidationOutcome::Err(BackupValidationReason::SchemaMissingMigration)
  );

  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prepare_staged_candidate_migrates_verifies_and_rolls_back_on_failure() {
  use crate::core::db::migrations::{run_migrations_up_to, MigrationDef, MIGRATIONS};
  use crate::features::backup::restore_service::{
    file_size_and_sha256, prepare_staged_candidate_with_migrations, read_generation_file,
    GenerationState,
  };
  use crate::features::settings::repo::new_generation;

  let registry_ok = vec![
    MIGRATIONS[0],
    MigrationDef {
      name: "002_test_preview",
      up: backup_test_mig_002,
    },
  ];
  let registry_fail = vec![
    MIGRATIONS[0],
    MigrationDef {
      name: "002_test_fail",
      up: backup_test_mig_002_fail,
    },
  ];

  let dir = temp_dir("candidate-migrate");
  let original_backup = dir.join("backup-v1.sqlite");
  {
    let mut conn = Connection::open(&original_backup).expect("create backup");
    run_migrations_up_to(&mut conn, &registry_ok, 1, logger().as_ref()).expect("seed v1");
    conn
      .execute(
        "INSERT INTO pages (id, title, content) VALUES ('p1', 'Restored Page', 'hello')",
        [],
      )
      .expect("seed page");
  }
  let (orig_size, orig_sha) = file_size_and_sha256(&original_backup).expect("hash original");

  // 1. Successful migration of staged copy -> upgraded to latest, generation written, original untouched.
  let staged_ok = dir.join("staged-ok.sqlite");
  std::fs::copy(&original_backup, &staged_ok).expect("stage copy");
  let gen_ok = new_generation();
  prepare_staged_candidate_with_migrations(&staged_ok, &gen_ok, &registry_ok, logger().as_ref())
    .expect("historical staged candidate must migrate and verify");

  assert_eq!(
    read_generation_file(&staged_ok),
    GenerationState::Value(gen_ok)
  );
  {
    let conn = Connection::open(&staged_ok).expect("open migrated candidate");
    assert_eq!(
      validate_connection_with_migrations(
        &conn,
        &registry_ok,
        SchemaValidationPolicy::LatestOnly,
        logger().as_ref()
      )
      .expect("verify latest"),
      None,
      "migrated candidate must pass strict latest-schema verification"
    );
    let preview: String = conn
      .query_row("SELECT test_preview FROM pages WHERE id = 'p1'", [], |r| {
        r.get(0)
      })
      .expect("read migrated column");
    assert_eq!(preview, "Restored Page");
  }

  // Original backup was never modified.
  let (after_size, after_sha) = file_size_and_sha256(&original_backup).expect("hash original");
  assert_eq!(
    (orig_size, orig_sha.as_str()),
    (after_size, after_sha.as_str())
  );

  // 2. Failing migration on staged copy -> error returned, candidate rolled back, no generation committed.
  let staged_fail = dir.join("staged-fail.sqlite");
  std::fs::copy(&original_backup, &staged_fail).expect("stage failing copy");
  let gen_fail = new_generation();
  let err = prepare_staged_candidate_with_migrations(
    &staged_fail,
    &gen_fail,
    &registry_fail,
    logger().as_ref(),
  )
  .expect_err("failing candidate migration must refuse before activation");
  assert!(err.contains("could not be migrated"));
  assert_eq!(
    read_generation_file(&staged_fail),
    GenerationState::Baseline,
    "generation must not be written when migration fails"
  );
  {
    let conn = Connection::open(&staged_fail).expect("open rolled-back candidate");
    let title: String = conn
      .query_row("SELECT title FROM pages WHERE id = 'p1'", [], |r| r.get(0))
      .expect("original data preserved");
    assert_eq!(title, "Restored Page");
  }

  let _ = std::fs::remove_dir_all(&dir);
}
