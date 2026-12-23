//! Restore validation (Phase 8 Round A) — port of
//! `src/server/backup/validation.ts` (`docs/BACKUP_PLAN.md` §7.1,
//! `docs/SECURITY.md` §8).
//!
//! A restore replaces a live wiki, so this is the one place where a wrong
//! answer destroys data. Every check exists because a weaker one was
//! measured to pass on a file that should have been refused. The steps run
//! in order and stop at the first failure, returning a classified reason
//! rather than a message; the UI resolves the reason through its own text
//! dictionary.
//!
//! Nothing here writes, and nothing here touches the live connection: a
//! candidate is opened through its own **read-only** handle, so validating
//! a file can never corrupt the database a restore would replace.
//!
//! The required-migration set is derived from the build's migration calls
//! (`core/db/migrations.rs::required_migration_names`), never a second
//! hand-written list. Tests that cannot rely on the process-wide set use
//! [`validate_backup_file_with_required`].

use super::models::{BackupCandidate, BackupValidationReason, ValidationOutcome};
use crate::core::db::migrations::{check_against_reference, required_migration_names};
use crate::core::logging::Logger;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::json;
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

/// Bytes 0-15 of every SQLite file: "SQLite format 3" plus a NUL
/// terminator (`SQLITE_HEADER`, `validation.ts:24-26`).
pub const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

fn refuse(
  reason: BackupValidationReason,
  detail: Option<&str>,
  logger: &dyn Logger,
) -> ValidationOutcome {
  // Detail is a SQLite message or a file stat, never user content and
  // never a path -- the backup directory carries the user's name
  // (SECURITY.md §10).
  let mut context = vec![
    ("event", json!("backup_validate")),
    ("reason", json!(reason.as_str())),
  ];
  if let Some(detail) = detail {
    context.push(("detail", json!(detail)));
  }
  logger.warn("Backup file refused", &context);
  ValidationOutcome::Err(reason)
}

/// Step 1: the 16-byte header (`hasSqliteHeader`, `validation.ts:49-72`).
///
/// Checked before opening so that selecting a photograph gets "this is not
/// a database" rather than SQLite's own "file is not a database" -- the
/// same distinction, in words chosen for this application.
pub(crate) fn has_sqlite_header(path: &Path) -> bool {
  let Ok(mut file) = std::fs::File::open(path) else {
    return false;
  };
  let mut header = [0u8; 16];
  match file.read_exact(&mut header) {
    Ok(()) => header == *SQLITE_HEADER,
    Err(_) => false,
  }
}

/// Steps 3 and 4: `PRAGMA integrity_check`, where a throw is a failure
/// (`passesIntegrityCheck`, `validation.ts:74-96`).
///
/// `integrity_check` does not always answer -- it throws. Measured on
/// SQLite 3.53.2: a database truncated to 60% raises `database disk image
/// is malformed` and a file that is not a database raises `file is not a
/// database`. Both are corruption. A validator that only inspected
/// returned rows would read the throw as "no rows returned" and could
/// report a wrecked file as merely unverified.
fn passes_integrity_check(conn: &Connection, logger: &dyn Logger) -> bool {
  let rows: rusqlite::Result<Vec<String>> = (|| {
    let mut stmt = conn.prepare("PRAGMA integrity_check")?;
    let mapped = stmt.query_map([], |row| row.get::<_, String>(0))?;
    mapped.collect()
  })();
  match rows {
    Ok(rows) => rows.len() == 1 && rows[0] == "ok",
    Err(err) => {
      logger.error(
        "Backup integrity check threw",
        &[
          ("event", json!("backup_validate")),
          ("detail", json!(err.to_string())),
        ],
      );
      false
    }
  }
}

/// Step 5: `PRAGMA foreign_key_check`, which must return zero rows
/// (`hasForeignKeyViolations`, `validation.ts:98-108`).
///
/// Separate from `integrity_check` because SQLite documents that
/// `integrity_check` "does not find FOREIGN KEY errors". An orphaned row
/// passes every other check and would be restored into a database whose own
/// `PRAGMA foreign_keys = ON` then rejects writes against it.
fn has_foreign_key_violations(conn: &Connection) -> rusqlite::Result<bool> {
  let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
  let mut rows = stmt.query([])?;
  Ok(rows.next()?.is_some())
}

/// Step 6: the backup's `_migrations` against the running build's required
/// set (`schemaMatchesBuild`, `validation.ts:110-153`), then its real schema
/// against the schema this build's migrations create
/// (`core::db::migrations::check_against_reference`).
///
/// Rejects in both directions. A backup carrying a migration this build has
/// never heard of was written by a newer RTWiki, and restoring it would run
/// this build against a schema it does not understand. A backup missing one
/// the build expects would leave the schema half-migrated -- pages present,
/// columns absent, with nothing failing loudly.
///
/// The migration names are only the version gate: a backup can carry every
/// name and still be missing a table, column, constraint, index or trigger.
/// The reference schema is generated from the same migrations in an isolated
/// in-memory database, so the check follows the real migration list rather
/// than a hand-maintained copy of it.
///
/// `user_version` is deliberately not consulted: nothing reads it, so
/// `_migrations` is the only authority that reflects what this build
/// actually did.
fn schema_matches_build(
  conn: &Connection,
  required: &[String],
  logger: &dyn Logger,
) -> rusqlite::Result<Option<BackupValidationReason>> {
  let table: Option<String> = conn
    .query_row(
      "SELECT name FROM sqlite_master WHERE type = 'table' AND name = '_migrations'",
      [],
      |row| row.get(0),
    )
    .optional()?;
  if table.is_none() {
    // A valid SQLite file that is not an RTWiki database. It is missing
    // every migration, including the one that creates `_migrations`.
    return Ok(Some(BackupValidationReason::SchemaMissingMigration));
  }

  let mut stmt = conn.prepare("SELECT name FROM _migrations")?;
  let mapped = stmt.query_map([], |row| row.get::<_, String>(0))?;
  let mut present: HashSet<String> = HashSet::new();
  for name in mapped {
    present.insert(name?);
  }

  if required.is_empty() {
    // A programming error, not a bad file: migrations have not run in
    // this process, so there is no correct set to compare against.
    // Refusing is the safe direction -- a restore that cannot be
    // validated must not proceed.
    logger.error(
      "Cannot validate backup schema: no migrations required by this build",
      &[],
    );
    return Ok(Some(BackupValidationReason::SchemaMissingMigration));
  }

  if required.iter().any(|name| !present.contains(name)) {
    return Ok(Some(BackupValidationReason::SchemaMissingMigration));
  }
  if present.iter().any(|name| !required.contains(name)) {
    return Ok(Some(BackupValidationReason::SchemaTooNew));
  }

  // The version gate passed; now every required object must really exist and
  // be defined as this build defines it (columns from `table_xinfo`,
  // constraints from the table SQL, indexes and triggers by name and SQL).
  match check_against_reference(conn) {
    Ok(None) => Ok(None),
    Ok(Some(mismatch)) => {
      logger.warn(
        "Backup schema does not match this build",
        &[
          ("event", json!("backup_validate")),
          (
            "reason",
            json!(BackupValidationReason::SchemaMissingMigration.as_str()),
          ),
          ("detail", json!(mismatch.to_string())),
        ],
      );
      Ok(Some(BackupValidationReason::SchemaMissingMigration))
    }
    // A schema that cannot be compared (this build's own reference failed to
    // generate, or the candidate cannot be described) is refused: never pass.
    Err(detail) => {
      logger.error(
        "Cannot validate backup schema against this build",
        &[
          ("event", json!("backup_validate")),
          ("detail", json!(detail)),
        ],
      );
      Ok(Some(BackupValidationReason::SchemaMissingMigration))
    }
  }
}

/// Runs the file-level validation steps against a candidate backup, in
/// order (`validateBackupFile`, `validation.ts:162-212`), using this
/// process's required-migration set.
pub fn validate_backup_file(path: &Path, logger: &dyn Logger) -> ValidationOutcome {
  validate_backup_file_with_required(path, &required_migration_names(), logger)
}

/// [`validate_backup_file`] with the build's required migration names
/// supplied explicitly. This is the testable core: the process-wide set is
/// populated by `run_migrations`, which a unit test may not have run.
pub fn validate_backup_file_with_required(
  path: &Path,
  required: &[String],
  logger: &dyn Logger,
) -> ValidationOutcome {
  // Existence and size, which the confirmation dialog also reports.
  let (byte_size, modified_ms) = match std::fs::metadata(path) {
    Ok(stat) if stat.is_file() => {
      let modified = stat
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
      (stat.len(), modified)
    }
    Ok(_) => return refuse(BackupValidationReason::NotAFile, None, logger),
    Err(err) => {
      return refuse(
        BackupValidationReason::NotAFile,
        Some(&err.to_string()),
        logger,
      )
    }
  };

  if !has_sqlite_header(path) {
    return refuse(BackupValidationReason::NotADatabase, None, logger);
  }

  // Its own read-only connection, never the live one.
  let conn = match Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
    Ok(conn) => conn,
    Err(err) => {
      return refuse(
        BackupValidationReason::NotADatabase,
        Some(&err.to_string()),
        logger,
      )
    }
  };

  let verdict = validate_connection_with_required(&conn, required, logger);

  // Drop before returning: a read-only handle that will not close is not
  // worth failing a validation over, so the close error is ignored, as
  // Bun's empty catch does.
  drop(conn);

  match verdict {
    Ok(None) => {
      let modified_at = chrono::DateTime::<chrono::Utc>::from(
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(modified_ms.max(0) as u64),
      )
      .format("%Y-%m-%dT%H:%M:%S%.3fZ")
      .to_string();
      ValidationOutcome::Ok(BackupCandidate {
        path: path.to_path_buf(),
        byte_size,
        modified_at,
      })
    }
    Ok(Some(reason)) => refuse(reason, None, logger),
    // A throw from any step is a refusal, never a pass. Same rule as
    // `integrity_check` itself, applied to the whole sequence.
    Err(err) => refuse(
      BackupValidationReason::Corrupt,
      Some(&err.to_string()),
      logger,
    ),
  }
}

/// Runs integrity, foreign-key, and required-migration checks on an already
/// opened read-only (or `query_only`) connection.
pub(crate) fn validate_connection_with_required(
  conn: &Connection,
  required: &[String],
  logger: &dyn Logger,
) -> rusqlite::Result<Option<BackupValidationReason>> {
  if !passes_integrity_check(conn, logger) {
    return Ok(Some(BackupValidationReason::Corrupt));
  }
  if has_foreign_key_violations(conn)? {
    return Ok(Some(BackupValidationReason::ForeignKeyViolation));
  }
  schema_matches_build(conn, required, logger)
}

/// `PRAGMA quick_check` on a finished backup file, through its own read-only
/// connection (rusqlite 0.43's [`Connection::pragma_query_value`]).
///
/// `quick_check` is the cheap counterpart of `integrity_check`: it verifies
/// the b-tree structure but skips the index-order checks. It is enough to
/// stop a corrupted `VACUUM INTO` output from replacing a good slot. A throw
/// is a failure, exactly as in [`passes_integrity_check`].
pub fn quick_check_file(path: &Path) -> rusqlite::Result<bool> {
  let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
  let first_row: String = conn.pragma_query_value(None, "quick_check", |row| row.get(0))?;
  Ok(first_row == "ok")
}

/// Whether the live database is mid-migration, in which case a one-file
/// backup would silently omit attachment bytes that still live in
/// `data/attachments/` (`countAttachmentsAwaitingBytes`,
/// `validation.ts:214-262`).
///
/// `bytes_stored` is part of the condition. `data IS NULL` alone stopped
/// meaning "missing bytes" once migration 011 made the column nullable:
/// legacy signature-less rows deliberately have no bytes and
/// `bytes_stored = 0`, while `1` with no bytes still means "bytes were
/// never migrated" and still refuses a backup.
///
/// A missing `bytes_stored` column falls back to the pre-011 condition
/// (`data IS NULL`): on that schema every NULL-data row is a row whose
/// bytes are still on disk, so the broader check is exactly right for the
/// one moment the refusal matters most -- a database mid-upgrade.
pub fn count_attachments_awaiting_bytes(conn: &Connection) -> i64 {
  let condition = if column_exists(conn, "attachments", "bytes_stored") {
    "data IS NULL AND bytes_stored = 1"
  } else {
    "data IS NULL"
  };
  let sql = format!("SELECT count(*) AS n FROM attachments WHERE {condition}");
  conn
    .query_row(&sql, [], |row| row.get::<_, i64>(0))
    .unwrap_or(0)
}

/// Whether `table` has a column named `column`, without assuming the table
/// exists (`columnExists`, `validation.ts:264-272`).
fn column_exists(conn: &Connection, table: &str, column: &str) -> bool {
  let sql = format!("PRAGMA table_info({table})");
  let Ok(mut stmt) = conn.prepare(&sql) else {
    return false;
  };
  let Ok(mapped) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
    return false;
  };
  for name in mapped.flatten() {
    if name == column {
      return true;
    }
  }
  false
}

#[cfg(test)]
mod tests {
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
  fn count_attachments_falls_back_to_the_pre_011_condition() {
    // Pre-011 shape: nullable data, no bytes_stored. A NULL-data row is a
    // row awaiting bytes.
    let conn = Connection::open_in_memory().expect("memory db");
    conn
      .execute_batch(
        "CREATE TABLE attachments (id TEXT PRIMARY KEY, data BLOB);
         INSERT INTO attachments (id, data) VALUES ('a', NULL);",
      )
      .expect("pre-011 fixture");
    assert_eq!(count_attachments_awaiting_bytes(&conn), 1);

    // Post-011: a NULL-data row with bytes_stored = 0 is a deliberate
    // absence and must not refuse; = 1 still refuses.
    let conn = Connection::open_in_memory().expect("memory db");
    conn
      .execute_batch(
        "CREATE TABLE attachments (id TEXT PRIMARY KEY, data BLOB, bytes_stored INTEGER NOT NULL DEFAULT 1);
         INSERT INTO attachments (id, data, bytes_stored) VALUES ('legacy', NULL, 0);
         INSERT INTO attachments (id, data, bytes_stored) VALUES ('pending', NULL, 1);
         INSERT INTO attachments (id, data) VALUES ('stored', x'0102');",
      )
      .expect("post-011 fixture");
    assert_eq!(count_attachments_awaiting_bytes(&conn), 1);

    // No attachments table at all: nothing is mid-migration.
    let conn = Connection::open_in_memory().expect("memory db");
    assert_eq!(count_attachments_awaiting_bytes(&conn), 0);
  }

  /// Writes a database migrated exactly like the application's, the shape a
  /// genuine backup has.
  fn migrated_database(dir: &Path, name: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    let mut conn = Connection::open(&path).expect("database");
    crate::core::db::migrations::run_migrations(
      &mut conn,
      &dir.join("attachments"),
      logger().as_ref(),
    )
    .expect("migrations");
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
}
