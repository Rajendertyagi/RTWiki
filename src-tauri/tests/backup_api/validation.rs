use super::*;

// ---------------------------------------------------------------------------
// Validation (tests/backup-validation.test.ts)
// ---------------------------------------------------------------------------

struct ValidationFixture {
  fx: Fixture,
  good_backup: PathBuf,
}

async fn validation_fixture() -> ValidationFixture {
  let fx = make_fixture();
  set_marker(&fx.worker, "test.marker", "\"valid\"").await;
  let (good_backup, _) = take_backup(&fx, BackupSlot::Daily).await;
  ValidationFixture { fx, good_backup }
}

#[tokio::test]
async fn a_valid_backup_is_accepted_with_the_size_and_date_the_dialog_needs() {
  let _guard = test_guard().await;
  let fixture = validation_fixture().await;
  let outcome = validate_backup_file(
    &fixture.good_backup,
    shared_logger(&fixture.fx.logger).as_ref(),
  );
  match outcome {
    rtwiki_lib::features::backup::ValidationOutcome::Ok(candidate) => {
      assert!(candidate.byte_size > 0);
      assert!(chrono::DateTime::parse_from_rfc3339(&candidate.modified_at).is_ok());
      assert_eq!(candidate.path, fixture.good_backup);
    }
    other => panic!("expected a valid backup: {other:?}"),
  }
}

#[tokio::test]
async fn a_freshly_migrated_backup_records_every_required_migration() {
  let _guard = test_guard().await;
  let fixture = validation_fixture().await;
  let conn = Connection::open_with_flags(&fixture.good_backup, OpenFlags::SQLITE_OPEN_READ_ONLY)
    .expect("open backup");
  let names = migration_names(&conn);
  drop(conn);
  assert!(names.contains(&"013_create_import_sources".to_string()));
  assert!(names.contains(&"017_template_snippet_flags".to_string()));
  assert!(validate_backup_file(
    &fixture.good_backup,
    shared_logger(&fixture.fx.logger).as_ref()
  )
  .is_ok());
}

#[tokio::test]
async fn not_a_file_and_not_a_database_are_refused() {
  let _guard = test_guard().await;
  let fixture = validation_fixture().await;
  let logger = shared_logger(&fixture.fx.logger);

  let missing = fixture.fx.backups_dir().join("nope.sqlite");
  assert_eq!(
    validate_backup_file(&missing, logger.as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::NotAFile
    )
  );

  let directory = fixture.fx.backups_dir().join("a-directory");
  std::fs::create_dir_all(&directory).expect("directory");
  assert_eq!(
    validate_backup_file(&directory, logger.as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::NotAFile
    )
  );

  let photo = fixture.fx.backups_dir().join("holiday.png");
  std::fs::write(
    &photo,
    [
      0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
  )
  .expect("photo");
  assert_eq!(
    validate_backup_file(&photo, logger.as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::NotADatabase
    )
  );
}

#[tokio::test]
async fn corrupt_files_are_refused_where_integrity_check_throws_or_disagrees() {
  let _guard = test_guard().await;
  let fixture = validation_fixture().await;
  let logger = shared_logger(&fixture.fx.logger);
  let full = std::fs::read(&fixture.good_backup).expect("good bytes");
  for (label, fraction) in [("gentle", 0.6), ("aggressive", 0.3)] {
    let path = fixture.fx.backups_dir().join(format!("{label}.sqlite"));
    std::fs::write(&path, &full[..(full.len() as f64 * fraction) as usize]).expect("truncated");
    assert_eq!(
      validate_backup_file(&path, logger.as_ref()),
      rtwiki_lib::features::backup::ValidationOutcome::Err(
        rtwiki_lib::features::backup::BackupValidationReason::Corrupt
      ),
      "{label} truncation"
    );
  }
}

#[tokio::test]
async fn an_orphaned_foreign_key_is_refused_even_when_integrity_is_ok() {
  let _guard = test_guard().await;
  let fixture = validation_fixture().await;
  let path = fixture.fx.backups_dir().join("orphan.sqlite");
  corrupt_into(&fixture.good_backup, &path, |target| {
    // `search_index.page_id` references `pages(id)`. Enforcement is turned
    // off so the orphan can exist at all (the bundled SQLite defaults it on).
    target
      .execute_batch("PRAGMA foreign_keys = OFF")
      .expect("disable fk");
    target
      .execute(
        "INSERT INTO search_index (page_id, title, content) VALUES ('no-such-page', 'Ghost', 'x')",
        [],
      )
      .expect("orphan insert");
  });

  // The orphan is real, and integrity_check alone does not see it.
  let target = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
  let integrity: String = target
    .query_row("PRAGMA integrity_check", [], |row| row.get(0))
    .expect("integrity");
  assert_eq!(integrity, "ok");
  let violations = {
    let mut stmt = target.prepare("PRAGMA foreign_key_check").expect("prepare");
    let mut rows = stmt.query([]).expect("query");
    let mut count = 0;
    while rows.next().expect("row").is_some() {
      count += 1;
    }
    count
  };
  assert_eq!(violations, 1);
  drop(target);

  assert_eq!(
    validate_backup_file(&path, shared_logger(&fixture.fx.logger).as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::ForeignKeyViolation
    )
  );
}

#[tokio::test]
async fn the_schema_must_match_the_build_in_both_directions() {
  let _guard = test_guard().await;
  let fixture = validation_fixture().await;
  let logger = shared_logger(&fixture.fx.logger);

  let newer = fixture.fx.backups_dir().join("newer.sqlite");
  corrupt_into(&fixture.good_backup, &newer, |target| {
    target
      .execute(
        "INSERT INTO _migrations (name) VALUES ('999_from_the_future')",
        [],
      )
      .expect("insert future migration");
  });
  assert_eq!(
    validate_backup_file(&newer, logger.as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::SchemaTooNew
    )
  );

  let behind = fixture.fx.backups_dir().join("behind.sqlite");
  corrupt_into(&fixture.good_backup, &behind, |target| {
    target
      .execute(
        "DELETE FROM _migrations WHERE name = '003_page_hierarchy'",
        [],
      )
      .expect("delete migration");
  });
  assert_eq!(
    validate_backup_file(&behind, logger.as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::SchemaMissingMigration
    )
  );

  // A sound SQLite database that is not an RTWiki one: only the migration
  // check can tell, and it refuses.
  let other = fixture.fx.backups_dir().join("other.sqlite");
  let conn = Connection::open(&other).expect("create other db");
  conn
    .execute("CREATE TABLE something_else (id INTEGER PRIMARY KEY)", [])
    .expect("other table");
  drop(conn);
  assert_eq!(
    validate_backup_file(&other, logger.as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::SchemaMissingMigration
    )
  );
}
