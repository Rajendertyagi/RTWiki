//! Migration runner — semantic port of `src/server/database/migrations.ts`.
//!
//! All 17 migrations (001–017) are ported with their SQL preserved
//! verbatim where possible, including the two that run *outside*
//! `applyMigration`:
//!
//! - `007_attachment_blobs` / `008_drop_stored_name` via
//!   [`migrate_attachment_bytes_to_blobs`] / `drop_stored_name`, with
//!   stand-down semantics: an incomplete backfill logs and does not
//!   throw, `008` is recorded only when the drop commits, and
//!   `stored_name` is made nullable (values preserved) while pending so
//!   inserts that omit it succeed. No file is ever deleted.
//! - `011_signatureless_attachment_bytes` stands down (returns `false`)
//!   while `stored_name` still exists: `applyMigration` commits the
//!   idempotent work (`bytes_stored` ensured first) without recording
//!   the migration, so the next boot retries it.
//!
//! `applyMigration` itself: `BEGIN IMMEDIATE`, create `_migrations` if
//! absent, populate the required set on **both** paths (already-applied
//! and newly applied), record only on completion, stand-down commits
//! without recording, error → `ROLLBACK` + log + propagate.
//!
//! The required set is *derived from the calls* (populated as
//! `run_migrations` walks them, cleared per run), never a hand-written
//! second list — see [`required_migration_names`].

use crate::core::config::{
  backup_default_interval_hours, BACKUP_SLOTS, DEFAULT_PORT, SETTINGS_KEY_BACKUP_SLOTS,
  SETTINGS_KEY_CLOSE_BEHAVIOR, SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, SETTINGS_KEY_SERVER_PORT,
};
use crate::core::db::pragmas::ensure_storage_pragmas;
use crate::core::error::{CoreError, Result};
use crate::core::logging::Logger;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Required-migration set (derived from the calls, as in TypeScript)
// ---------------------------------------------------------------------------

fn required_set() -> &'static Mutex<Vec<String>> {
  static REQUIRED: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
  REQUIRED.get_or_init(|| Mutex::new(Vec::new()))
}

fn required_add(name: &str) {
  if let Ok(mut set) = required_set().lock() {
    if !set.iter().any(|n| n == name) {
      set.push(name.to_string());
    }
  }
}

fn clear_required() {
  if let Ok(mut set) = required_set().lock() {
    set.clear();
  }
}

/// Migration names this build requires, in application order. Populated
/// by [`run_migrations`] as it walks the migrations (including 007/008 at
/// entry to the blob backfill), so it reflects what this build insists
/// on rather than what a list claims — it cannot drift from the calls.
pub fn required_migration_names() -> Vec<String> {
  required_set()
    .lock()
    .map(|set| set.clone())
    .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// attachments table introspection / rebuild helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct AttachmentColumn {
  name: String,
  #[allow(dead_code)]
  col_type: String,
  notnull: i64,
  dflt_value: Option<String>,
  pk: i64,
}

fn attachment_columns(conn: &Connection) -> Result<Vec<AttachmentColumn>> {
  let mut stmt = conn.prepare("PRAGMA table_info(attachments)")?;
  let mapped = stmt.query_map([], |row| {
    Ok(AttachmentColumn {
      name: row.get(1)?,
      col_type: row.get(2)?,
      notnull: row.get(3)?,
      dflt_value: row.get(4)?,
      pk: row.get(5)?,
    })
  })?;
  let mut out = Vec::new();
  for col in mapped {
    out.push(col?);
  }
  Ok(out)
}

fn has_attachment_column(conn: &Connection, name: &str) -> Result<bool> {
  Ok(attachment_columns(conn)?.iter().any(|c| c.name == name))
}

/// Adds `bytes_stored` when absent, idempotently. Runs on every boot (via
/// the backfill retry) as well as inside 011, so a database the old code
/// left with 011 recorded but the column absent heals on the next boot.
/// Existing rows get DEFAULT 1; a NULL-data row with a `stored_name` is
/// awaiting bytes and must read as 1, while one with no `stored_name`
/// can only be a deliberate absence and reads as 0.
fn ensure_bytes_stored_column(conn: &Connection) -> Result<()> {
  let columns = attachment_columns(conn)?;
  if columns.is_empty() || columns.iter().any(|c| c.name == "bytes_stored") {
    return Ok(());
  }
  conn.execute_batch(
    "ALTER TABLE attachments ADD COLUMN bytes_stored INTEGER NOT NULL DEFAULT 1",
  )?;
  if columns.iter().any(|c| c.name == "data")
    && columns.iter().any(|c| c.name == "stored_name")
  {
    conn.execute_batch(
      "UPDATE attachments SET bytes_stored = 0 WHERE data IS NULL AND stored_name IS NULL",
    )?;
  }
  Ok(())
}

fn is_expression_default(value: &str) -> bool {
  // `/^[A-Za-z_][\w]*\s*\(/` from the TypeScript: a bare function call is
  // not a valid DEFAULT and must be re-wrapped in parentheses.
  let trimmed = value.trim_start();
  let mut chars = trimmed.chars();
  match chars.next() {
    Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
    _ => return false,
  }
  for c in chars {
    if c.is_ascii_alphanumeric() || c == '_' {
      continue;
    }
    if c == '(' {
      return true;
    }
    if c.is_whitespace() {
      // Allow whitespace before '('; keep scanning for it.
      continue;
    }
    return false;
  }
  false
}

/// Rebuilds `attachments` preserving every column present now, optionally
/// dropping one column or relaxing NOT NULL on named columns. The caller
/// owns the transaction. A dynamic column list is required: a retry on a
/// later boot runs after 009/011/014 added columns, and an explicit list
/// from an earlier shape would silently drop them. Row count is verified
/// before the old table is dropped. Implicit UNIQUE constraints are not
/// preserved (derived from `PRAGMA table_info`, which carries no UNIQUE
/// information) — acceptable while `stored_name` is pending, as in the
/// TypeScript original.
fn rebuild_attachments(
  conn: &Connection,
  drop_column: Option<&str>,
  nullable_columns: &[&str],
) -> Result<()> {
  let columns = attachment_columns(conn)?;
  if columns.is_empty() {
    return Err(CoreError::Migration(
      "attachments table does not exist".to_string(),
    ));
  }
  let kept: Vec<&AttachmentColumn> = columns
    .iter()
    .filter(|c| Some(c.name.as_str()) != drop_column)
    .collect();
  let nullable: HashSet<&str> = nullable_columns.iter().copied().collect();
  let definitions: Vec<String> = kept
    .iter()
    .map(|c| {
      let mut parts = vec![
        c.name.clone(),
        if c.col_type.is_empty() {
          "TEXT".to_string()
        } else {
          c.col_type.clone()
        },
      ];
      if c.pk != 0 {
        parts.push("PRIMARY KEY".to_string());
      } else if c.notnull == 1 && !nullable.contains(c.name.as_str()) {
        parts.push("NOT NULL".to_string());
      }
      if let Some(default) = &c.dflt_value {
        if is_expression_default(default) {
          parts.push(format!("DEFAULT ({default})"));
        } else {
          parts.push(format!("DEFAULT {default}"));
        }
      }
      parts.join(" ")
    })
    .collect();
  let indexes: Vec<String> = {
    let mut stmt = conn.prepare(
      "SELECT sql FROM sqlite_master WHERE type = 'index' AND tbl_name = 'attachments' AND sql IS NOT NULL",
    )?;
    let mapped = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut out = Vec::new();
    for sql in mapped {
      out.push(sql?);
    }
    out
  };
  let column_list = kept
    .iter()
    .map(|c| c.name.as_str())
    .collect::<Vec<_>>()
    .join(", ");
  conn.execute_batch(&format!(
    "CREATE TABLE attachments_rebuilt ({})",
    definitions.join(", ")
  ))?;
  conn.execute_batch(&format!(
    "INSERT INTO attachments_rebuilt ({column_list}) SELECT {column_list} FROM attachments"
  ))?;
  let moved: i64 = conn.query_row("SELECT count(*) FROM attachments_rebuilt", [], |r| r.get(0))?;
  let before: i64 = conn.query_row("SELECT count(*) FROM attachments", [], |r| r.get(0))?;
  if moved != before {
    return Err(CoreError::Migration(format!(
      "row count changed during the copy: {before} became {moved}"
    )));
  }
  conn.execute_batch("DROP TABLE attachments")?;
  conn.execute_batch("ALTER TABLE attachments_rebuilt RENAME TO attachments")?;
  for index_sql in &indexes {
    conn.execute_batch(index_sql)?;
  }
  Ok(())
}

/// Makes `stored_name` nullable (preserving its values) when it still
/// exists and is NOT NULL. The caller owns the transaction.
fn ensure_stored_name_nullable(conn: &Connection) -> Result<()> {
  let column = attachment_columns(conn)?
    .into_iter()
    .find(|c| c.name == "stored_name");
  match column {
    Some(c) if c.notnull == 1 => rebuild_attachments(conn, None, &["stored_name"]),
    _ => Ok(()),
  }
}

/// Applies `auto_vacuum` and runs the `VACUUM` an existing database needs
/// for the pragma to take effect. Page size is deliberately not chased
/// here (in WAL mode it cannot be changed at all).
fn ensure_auto_vacuum(conn: &Connection, logger: &dyn Logger) -> Result<()> {
  let stale = ensure_storage_pragmas(conn)?;
  if !stale.iter().any(|s| s == "auto_vacuum") {
    return Ok(());
  }
  match conn.execute_batch("VACUUM") {
    Ok(()) => {
      if ensure_storage_pragmas(conn)?
        .iter()
        .any(|s| s == "auto_vacuum")
      {
        logger.warn(
          "auto_vacuum could not be enabled; deleted images will not reclaim space",
          &[
            ("event", json!("db_storage_pragmas_stale")),
            ("pragmas", json!("auto_vacuum")),
          ],
        );
      }
      Ok(())
    }
    Err(err) => {
      logger.warn(
        "auto_vacuum could not be enabled; deleted images will not reclaim space",
        &[
          ("event", json!("db_storage_pragmas_stale")),
          ("pragmas", json!("auto_vacuum")),
          ("error", json!(err.to_string())),
        ],
      );
      Ok(())
    }
  }
}

// ---------------------------------------------------------------------------
// 007 / 008 — attachment bytes to BLOBs (outside applyMigration)
// ---------------------------------------------------------------------------

/// Drops `stored_name` once every legacy row is known to hold its bytes.
/// Recorded in `_migrations` only when the drop actually commits. A
/// failure inside the rebuild transaction is logged, not thrown: the
/// database is still correct and the application still works.
fn drop_stored_name(conn: &Connection, logger: &dyn Logger) -> Result<()> {
  let name = "008_drop_stored_name";
  required_add(name);
  if !has_attachment_column(conn, "stored_name")? {
    conn.execute("INSERT OR IGNORE INTO _migrations (name) VALUES (?1)", params![name])?;
    return Ok(());
  }
  // Recorded only on a committed drop, so a record here with the column
  // still present means fall through and drop it rather than trusting
  // the record over the schema (the has-column check above already
  // returned when the column is gone).

  let still_missing: i64 = if has_attachment_column(conn, "data")? {
    conn.query_row(
      "SELECT count(*) FROM attachments WHERE data IS NULL AND stored_name IS NOT NULL",
      [],
      |r| r.get(0),
    )?
  } else {
    0
  };
  if still_missing > 0 {
    logger.warn(
      "stored_name retained: some attachments have no bytes yet",
      &[
        ("event", json!("attachment_backfill_incomplete")),
        ("pending", json!(still_missing.to_string())),
      ],
    );
    return Ok(());
  }

  conn.execute_batch("BEGIN IMMEDIATE")?;
  let result: Result<i64> = (|| {
    let before: i64 = conn.query_row("SELECT count(*) FROM attachments", [], |r| r.get(0))?;
    rebuild_attachments(conn, Some("stored_name"), &[])?;
    conn.execute("INSERT OR IGNORE INTO _migrations (name) VALUES (?1)", params![name])?;
    conn.execute_batch("COMMIT")?;
    Ok(before)
  })();
  match result {
    Ok(before) => {
      logger.info(
        "Attachment filename column removed",
        &[
          ("event", json!("migration")),
          ("name", json!(name)),
          ("rows", json!(before.to_string())),
        ],
      );
      Ok(())
    }
    Err(err) => {
      let _ = conn.execute_batch("ROLLBACK");
      logger.error(
        "Could not remove the attachment filename column",
        &[
          ("event", json!("migration")),
          ("name", json!(name)),
          ("error", json!(err.to_string())),
        ],
      );
      Ok(())
    }
  }
}

/// Moves attachment bytes from files into the `attachments` row
/// (ADR-014). Deliberately outside `applyMigration`: it reads files from
/// disk and runs `VACUUM`, neither of which belongs inside a synchronous
/// schema transaction, and its safety depends on being able to stop and
/// report rather than roll back. No file is deleted at any point.
fn migrate_attachment_bytes_to_blobs(
  conn: &Connection,
  attachments_dir: &Path,
  logger: &dyn Logger,
) -> Result<()> {
  let name = "007_attachment_blobs";
  let drop_name = "008_drop_stored_name";
  // Both migrations this function owns are added to the required set at
  // entry, unconditionally. They are recorded in `_migrations` only when
  // their work is done, so a mid-migration database is refused by backup
  // validation and retried on the next boot.
  required_add(name);
  required_add(drop_name);

  // Step 1: the pragma, then the VACUUM that makes it stick. Every boot.
  ensure_auto_vacuum(conn, logger)?;

  if attachment_columns(conn)?.is_empty() {
    return Ok(());
  }

  // `bytes_stored` must exist before any insert can run, on every boot.
  ensure_bytes_stored_column(conn)?;

  if !has_attachment_column(conn, "stored_name")? {
    // Backfill already finished on an earlier boot.
    if !has_attachment_column(conn, "data")? {
      conn.execute_batch("ALTER TABLE attachments ADD COLUMN data BLOB")?;
    }
    conn.execute("INSERT OR IGNORE INTO _migrations (name) VALUES (?1)", params![name])?;
    conn.execute(
      "INSERT OR IGNORE INTO _migrations (name) VALUES (?1)",
      params![drop_name],
    )?;
    return Ok(());
  }

  // `stored_name` still exists: retry the backfill on this boot, even
  // when 007 is already recorded. Idempotent: only rows still awaiting
  // bytes are copied.
  if !has_attachment_column(conn, "data")? {
    conn.execute_batch("ALTER TABLE attachments ADD COLUMN data BLOB")?;
    logger.info(
      "Attachment blob column added",
      &[("event", json!("migration")), ("name", json!(name))],
    );
  }
  conn.execute("INSERT OR IGNORE INTO _migrations (name) VALUES (?1)", params![name])?;

  // Step 3: copy the bytes, checking each against its recorded size.
  // Pending = legacy row still pointing at a file. A signature-less row
  // (no `stored_name`, NULL data deliberately) must not count here.
  let pending: Vec<(String, String, i64)> = {
    let mut stmt = conn.prepare(
      "SELECT id, stored_name, byte_size FROM attachments WHERE data IS NULL AND stored_name IS NOT NULL",
    )?;
    let mapped = stmt.query_map([], |row| {
      Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    let mut out = Vec::new();
    for row in mapped {
      out.push(row?);
    }
    out
  };

  if pending.is_empty() {
    return drop_stored_name(conn, logger);
  }

  let mut failures: Vec<String> = Vec::new();
  let mut copied: i64 = 0;
  for (id, stored_name, byte_size) in &pending {
    // Per-row failures record only the id and a generic error name —
    // no filenames, no paths, no user content in the log (as in TS).
    match std::fs::read(attachments_dir.join(stored_name)) {
      Ok(bytes) => {
        if bytes.len() as i64 != *byte_size {
          failures.push(format!(
            "{id}: {} bytes on disk, {byte_size} recorded",
            bytes.len()
          ));
          continue;
        }
        match conn.execute(
          "UPDATE attachments SET data = ?1 WHERE id = ?2",
          params![bytes, id],
        ) {
          Ok(_) => copied += 1,
          Err(_) => failures.push(format!("{id}: Error")),
        }
      }
      Err(_) => failures.push(format!("{id}: Error")),
    }
  }

  // Step 4: verify from the database, not from the loop's own count.
  let still_missing: i64 = conn.query_row(
    "SELECT count(*) FROM attachments WHERE data IS NULL AND stored_name IS NOT NULL",
    [],
    |r| r.get(0),
  )?;

  if still_missing > 0 {
    // Deliberately does not throw. 008 is not recorded, so the next boot
    // retries this copy.
    logger.error(
      "Attachment backfill incomplete; no files were removed",
      &[
        ("event", json!("attachment_backfill_incomplete")),
        ("migrated", json!(copied.to_string())),
        ("pending", json!(still_missing.to_string())),
        (
          "failures",
          json!(failures.iter().take(10).cloned().collect::<Vec<_>>().join("; ")),
        ),
      ],
    );
    // Uploads must work while incomplete: make `stored_name` nullable
    // (values preserved). Logged, not thrown, on failure.
    let relax: Result<()> = (|| {
      conn.execute_batch("BEGIN IMMEDIATE")?;
      ensure_stored_name_nullable(conn)?;
      conn.execute_batch("COMMIT")?;
      Ok(())
    })();
    if let Err(err) = relax {
      let _ = conn.execute_batch("ROLLBACK");
      logger.error(
        "Could not relax stored_name while the backfill is incomplete",
        &[
          ("event", json!("attachment_backfill_incomplete")),
          ("error", json!(err.to_string())),
        ],
      );
    }
    return Ok(());
  }

  let (total_n, total_bytes): (i64, Option<i64>) = conn.query_row(
    "SELECT count(*), sum(length(data)) FROM attachments",
    [],
    |r| Ok((r.get(0)?, r.get(1)?)),
  )?;
  logger.info(
    "Attachment bytes moved into the database",
    &[
      ("event", json!("attachment_backfill_complete")),
      ("attachments", json!(total_n.to_string())),
      ("bytes", json!(total_bytes.unwrap_or(0).to_string())),
    ],
  );

  // Only now, with every row proven to hold its bytes.
  drop_stored_name(conn, logger)
}

// ---------------------------------------------------------------------------
// applyMigration
// ---------------------------------------------------------------------------

/// Applies one migration in a transaction and records it only when its
/// work is done. An `up` returning `false` stands down: idempotent work
/// commits, but no `_migrations` row is written, so the next boot
/// retries it. Error → rollback + log + propagate.
fn apply_migration<F>(
  conn: &mut Connection,
  name: &str,
  logger: &dyn Logger,
  up: F,
) -> Result<()>
where
  F: FnOnce(&mut Connection) -> Result<bool>,
{
  conn.execute_batch("BEGIN IMMEDIATE")?;
  let result: Result<()> = (|| {
    conn.execute_batch(
      "CREATE TABLE IF NOT EXISTS _migrations (\n\
         id INTEGER PRIMARY KEY AUTOINCREMENT,\n\
         name TEXT NOT NULL UNIQUE,\n\
         applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))\n\
       )",
    )?;
    let existing: Option<i64> = conn
      .query_row(
        "SELECT id FROM _migrations WHERE name = ?1",
        params![name],
        |r| r.get(0),
      )
      .optional()?;
    // Recorded on both paths: an already-applied migration is just as
    // much part of the required set as one applied a moment ago.
    required_add(name);
    if existing.is_some() {
      conn.execute_batch("COMMIT")?;
      logger.info(
        "Migration already applied",
        &[
          ("event", json!("migration")),
          ("name", json!(name)),
          ("skipped", json!(true)),
        ],
      );
      return Ok(());
    }
    let completed = up(conn)?;
    if !completed {
      conn.execute_batch("COMMIT")?;
      logger.warn(
        "Migration stood down; will retry on next boot",
        &[
          ("event", json!("migration")),
          ("name", json!(name)),
          ("stoodDown", json!(true)),
        ],
      );
      return Ok(());
    }
    conn.execute("INSERT INTO _migrations (name) VALUES (?1)", params![name])?;
    conn.execute_batch("COMMIT")?;
    logger.info(
      "Migration applied",
      &[("event", json!("migration")), ("name", json!(name))],
    );
    Ok(())
  })();
  match result {
    Ok(()) => Ok(()),
    Err(err) => {
      let _ = conn.execute_batch("ROLLBACK");
      logger.error(
        "Migration failed",
        &[
          ("event", json!("migration")),
          ("name", json!(name)),
          ("error", json!(err.to_string())),
        ],
      );
      Err(err)
    }
  }
}

// ---------------------------------------------------------------------------
// runMigrations — the full 001..017 walk
// ---------------------------------------------------------------------------

/// Runs every migration in order. Returns the required migration names
/// in application order (also available afterwards via
/// [`required_migration_names`]).
pub fn run_migrations(
  conn: &mut Connection,
  attachments_dir: &Path,
  logger: &dyn Logger,
) -> Result<Vec<String>> {
  // Recomputed per run so a second bootstrap in one process reports its
  // own migrations, not the previous instance's.
  clear_required();

  apply_migration(conn, "001_create_pages", logger, |db| {
    db.execute_batch(
      "CREATE TABLE IF NOT EXISTS _migrations (\n\
         id INTEGER PRIMARY KEY AUTOINCREMENT,\n\
         name TEXT NOT NULL UNIQUE,\n\
         applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))\n\
       )",
    )?;
    db.execute_batch(
      "CREATE TABLE IF NOT EXISTS pages (\n\
         id TEXT PRIMARY KEY,\n\
         title TEXT NOT NULL DEFAULT '',\n\
         content TEXT NOT NULL DEFAULT '',\n\
         created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),\n\
         updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),\n\
         deleted_at TEXT,\n\
         version INTEGER NOT NULL DEFAULT 0\n\
       )",
    )?;
    db.execute_batch(
      "CREATE TABLE IF NOT EXISTS search_index (\n\
         page_id TEXT PRIMARY KEY,\n\
         title TEXT NOT NULL DEFAULT '',\n\
         content TEXT NOT NULL DEFAULT '',\n\
         FOREIGN KEY (page_id) REFERENCES pages(id) ON DELETE CASCADE\n\
       )",
    )?;
    db.execute_batch(
      "CREATE VIRTUAL TABLE IF NOT EXISTS search_index_fts USING fts5(\n\
         title, content,\n\
         content='search_index',\n\
         content_rowid='page_id'\n\
       )",
    )?;
    Ok(true)
  })?;

  apply_migration(conn, "002_add_page_type", logger, |db| {
    db.execute_batch("ALTER TABLE pages ADD COLUMN page_type TEXT NOT NULL DEFAULT 'rich'")?;
    Ok(true)
  })?;

  apply_migration(conn, "003_page_hierarchy", logger, |db| {
    db.execute_batch(
      "ALTER TABLE pages ADD COLUMN parent_id TEXT REFERENCES pages(id) ON DELETE SET NULL",
    )?;
    db.execute_batch("ALTER TABLE pages ADD COLUMN position INTEGER NOT NULL DEFAULT 0")?;
    // Deterministic backfill: every living page becomes a root positioned
    // to mirror the previous flat display order (updated_at DESC,
    // rowid DESC). Soft-deleted rows are excluded.
    db.execute_batch(
      "UPDATE pages\n\
       SET position = (\n\
         SELECT COUNT(*)\n\
         FROM pages AS p2\n\
         WHERE p2.parent_id IS NULL\n\
           AND p2.deleted_at IS NULL\n\
           AND (\n\
             p2.updated_at > pages.updated_at\n\
             OR (p2.updated_at = pages.updated_at AND p2.rowid > pages.rowid)\n\
           )\n\
       )\n\
       WHERE parent_id IS NULL AND deleted_at IS NULL",
    )?;
    db.execute_batch(
      "CREATE INDEX idx_pages_parent_position ON pages(parent_id, position) WHERE deleted_at IS NULL",
    )?;
    Ok(true)
  })?;

  apply_migration(conn, "004_page_links", logger, |db| {
    db.execute_batch(
      "CREATE TABLE IF NOT EXISTS page_links (\n\
         source_id TEXT NOT NULL,\n\
         target_id TEXT NOT NULL,\n\
         PRIMARY KEY (source_id, target_id)\n\
       )",
    )?;
    db.execute_batch("CREATE INDEX idx_page_links_target ON page_links(target_id)")?;
    Ok(true)
  })?;

  apply_migration(conn, "005_schedule", logger, |db| {
    db.execute_batch(
      "CREATE TABLE IF NOT EXISTS schedule_entries (\n\
         id TEXT PRIMARY KEY,\n\
         recurrence_kind TEXT NOT NULL CHECK (recurrence_kind IN ('weekly', 'oneoff')),\n\
         title TEXT NOT NULL,\n\
         weekdays TEXT,\n\
         date TEXT,\n\
         start_time TEXT NOT NULL,\n\
         end_time TEXT NOT NULL,\n\
         linked_page_id TEXT,\n\
         category TEXT,\n\
         color TEXT,\n\
         notes TEXT,\n\
         notifications TEXT NOT NULL DEFAULT '{\"enabled\":true,\"start\":true,\"fiveMinBefore\":true,\"customOffsets\":[]}',\n\
         enabled INTEGER NOT NULL DEFAULT 1,\n\
         created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),\n\
         updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))\n\
       )",
    )?;
    db.execute_batch(
      "CREATE TABLE IF NOT EXISTS reminders (\n\
         id TEXT PRIMARY KEY,\n\
         title TEXT NOT NULL,\n\
         due_datetime TEXT NOT NULL,\n\
         linked_page_id TEXT,\n\
         message TEXT,\n\
         notifications TEXT NOT NULL DEFAULT '{\"enabled\":true,\"customOffsets\":[]}',\n\
         enabled INTEGER NOT NULL DEFAULT 1,\n\
         created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),\n\
         updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))\n\
       )",
    )?;
    db.execute_batch(
      "CREATE TABLE IF NOT EXISTS schedule_presets (\n\
         id TEXT PRIMARY KEY,\n\
         name TEXT NOT NULL,\n\
         data TEXT NOT NULL,\n\
         created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),\n\
         updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))\n\
       )",
    )?;
    db.execute_batch("CREATE INDEX idx_schedule_entries_enabled ON schedule_entries(enabled)")?;
    db.execute_batch("CREATE INDEX idx_reminders_enabled ON reminders(enabled)")?;
    Ok(true)
  })?;

  apply_migration(conn, "006_attachments", logger, |db| {
    db.execute_batch(
      "CREATE TABLE IF NOT EXISTS attachments (\n\
         id TEXT PRIMARY KEY,\n\
         stored_name TEXT NOT NULL UNIQUE,\n\
         mime_type TEXT NOT NULL,\n\
         byte_size INTEGER NOT NULL,\n\
         original_name TEXT,\n\
         checksum TEXT,\n\
         created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))\n\
       )",
    )?;
    db.execute_batch("CREATE INDEX idx_attachments_created_at ON attachments(created_at)")?;
    Ok(true)
  })?;

  // 007/008: outside applyMigration (see migrate_attachment_bytes_to_blobs).
  migrate_attachment_bytes_to_blobs(conn, attachments_dir, logger)?;

  apply_migration(conn, "009_document_attachments", logger, |db| {
    db.execute_batch("ALTER TABLE attachments ADD COLUMN kind TEXT NOT NULL DEFAULT 'image'")?;
    db.execute_batch("ALTER TABLE attachments ADD COLUMN extracted_text TEXT")?;
    Ok(true)
  })?;

  apply_migration(conn, "010_mindmap_pages_to_diagram", logger, |db| {
    db.execute_batch("UPDATE pages SET page_type = 'diagram' WHERE page_type = 'mindmap'")?;
    Ok(true)
  })?;

  apply_migration(
    conn,
    "011_signatureless_attachment_bytes",
    logger,
    |db| {
      // `bytes_stored` is added unconditionally and idempotently *before*
      // the stand-down check, and `stored_name` is made nullable
      // (preserving values) so an insert omitting it can succeed while
      // the backfill is still pending.
      ensure_bytes_stored_column(db)?;
      let stored_name_column = attachment_columns(db)?
        .into_iter()
        .find(|c| c.name == "stored_name");
      if let Some(column) = stored_name_column {
        if column.notnull == 1 {
          rebuild_attachments(db, None, &["stored_name"])?;
        }
        // Stand down: commit idempotent work, record nothing.
        return Ok(false);
      }
      // `stored_name` is gone. Make `data` nullable when 008 left it
      // NOT NULL, preserving every column present now.
      let data_column = attachment_columns(db)?
        .into_iter()
        .find(|c| c.name == "data");
      if let Some(column) = data_column {
        if column.notnull == 1 {
          rebuild_attachments(db, None, &["data"])?;
        }
      }
      Ok(true)
    },
  )?;

  apply_migration(conn, "012_create_settings", logger, |db| {
    db.execute_batch(
      "CREATE TABLE IF NOT EXISTS settings (\n\
         key TEXT PRIMARY KEY,\n\
         value TEXT NOT NULL\n\
       )",
    )?;
    // Seeded exactly as the TypeScript builds it: slot order daily,
    // weekly, monthly; each slot {enabled, intervalHours, lastRunAt}.
    let slots_json = BACKUP_SLOTS
      .iter()
      .map(|slot| {
        format!(
          "\"{slot}\":{{\"enabled\":true,\"intervalHours\":{},\"lastRunAt\":null}}",
          backup_default_interval_hours(slot)
        )
      })
      .collect::<Vec<_>>()
      .join(",");
    let backup_slots_value = format!("{{\"slots\":{{{slots_json}}}}}");
    let defaults: [(&str, String); 4] = [
      (SETTINGS_KEY_SERVER_PORT, DEFAULT_PORT.to_string()),
      (SETTINGS_KEY_CLOSE_BEHAVIOR, "\"ask\"".to_string()),
      (SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, "false".to_string()),
      (SETTINGS_KEY_BACKUP_SLOTS, backup_slots_value),
    ];
    for (key, value) in &defaults {
      db.execute(
        "INSERT OR IGNORE INTO settings (key, value) VALUES (?1, ?2)",
        params![key, value],
      )?;
    }
    Ok(true)
  })?;

  apply_migration(conn, "013_create_import_sources", logger, |db| {
    db.execute_batch(
      "CREATE TABLE IF NOT EXISTS import_sources (\n\
         id TEXT PRIMARY KEY,\n\
         page_id TEXT NOT NULL,\n\
         attachment_id TEXT NOT NULL,\n\
         source_kind TEXT NOT NULL CHECK(source_kind IN ('file')),\n\
         original_name TEXT NOT NULL,\n\
         byte_size INTEGER NOT NULL,\n\
         checksum TEXT NOT NULL,\n\
         mime_type TEXT NOT NULL,\n\
         created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))\n\
       )",
    )?;
    db.execute_batch(
      "CREATE INDEX IF NOT EXISTS idx_import_sources_page ON import_sources(page_id)",
    )?;
    Ok(true)
  })?;

  apply_migration(conn, "014_soft_delete_attachments", logger, |db| {
    db.execute_batch("ALTER TABLE attachments ADD COLUMN deleted_at TEXT")?;
    db.execute_batch("CREATE INDEX idx_attachments_deleted_at ON attachments(deleted_at)")?;
    Ok(true)
  })?;

  apply_migration(conn, "015_recovery_data", logger, |db| {
    db.execute_batch(
      "CREATE TABLE page_revisions (\n\
         id TEXT PRIMARY KEY,\n\
         page_id TEXT NOT NULL,\n\
         version INTEGER NOT NULL,\n\
         title TEXT NOT NULL,\n\
         content TEXT NOT NULL,\n\
         page_type TEXT NOT NULL,\n\
         parent_id TEXT,\n\
         position INTEGER NOT NULL,\n\
         search_content TEXT,\n\
         children_snapshot TEXT,\n\
         links_snapshot TEXT,\n\
         capture_kind TEXT NOT NULL,\n\
         actor TEXT,\n\
         captured_at TEXT NOT NULL,\n\
         created_at TEXT NOT NULL\n\
       )",
    )?;
    db.execute_batch(
      "CREATE INDEX idx_page_revisions_page_version ON page_revisions(page_id, version DESC)",
    )?;
    db.execute_batch("CREATE INDEX idx_page_revisions_captured_at ON page_revisions(captured_at)")?;
    db.execute_batch(
      "CREATE TABLE operation_log (\n\
         id TEXT PRIMARY KEY,\n\
         operation_kind TEXT NOT NULL,\n\
         target_page_id TEXT,\n\
         target_attachment_id TEXT,\n\
         before_revision_id TEXT,\n\
         after_revision_id TEXT,\n\
         actor TEXT,\n\
         status TEXT NOT NULL,\n\
         created_at TEXT NOT NULL\n\
       )",
    )?;
    db.execute_batch("CREATE INDEX idx_operation_log_created_at ON operation_log(created_at)")?;
    db.execute_batch(
      "ALTER TABLE pages ADD COLUMN structure_version INTEGER NOT NULL DEFAULT 0",
    )?;
    Ok(true)
  })?;

  apply_migration(conn, "016_note_identity", logger, |db| {
    db.execute_batch("ALTER TABLE pages ADD COLUMN icon TEXT")?;
    db.execute_batch("ALTER TABLE pages ADD COLUMN color TEXT")?;
    db.execute_batch("ALTER TABLE page_revisions ADD COLUMN icon TEXT")?;
    db.execute_batch("ALTER TABLE page_revisions ADD COLUMN color TEXT")?;
    Ok(true)
  })?;

  apply_migration(conn, "017_template_snippet_flags", logger, |db| {
    db.execute_batch("ALTER TABLE pages ADD COLUMN is_template INTEGER NOT NULL DEFAULT 0")?;
    db.execute_batch("ALTER TABLE pages ADD COLUMN is_snippet INTEGER NOT NULL DEFAULT 0")?;
    db.execute_batch(
      "ALTER TABLE page_revisions ADD COLUMN is_template INTEGER NOT NULL DEFAULT 0",
    )?;
    db.execute_batch(
      "ALTER TABLE page_revisions ADD COLUMN is_snippet INTEGER NOT NULL DEFAULT 0",
    )?;
    Ok(true)
  })?;

  Ok(required_migration_names())
}
