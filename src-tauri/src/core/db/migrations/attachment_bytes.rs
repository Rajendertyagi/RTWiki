use super::attachments::{
  attachment_columns, drop_stored_name, ensure_auto_vacuum, ensure_bytes_stored_column,
  ensure_stored_name_nullable, has_attachment_column,
};
use super::registry::record_required;
use crate::core::error::Result;
use crate::core::logging::Logger;
use rusqlite::{params, Connection};
use serde_json::json;
use std::path::Path;

/// Moves attachment bytes from files into the `attachments` row
/// (ADR-014). Deliberately outside `applyMigration`: it reads files from
/// disk and runs `VACUUM`, neither of which belongs inside a synchronous
/// schema transaction, and its safety depends on being able to stop and
/// report rather than roll back. No file is deleted at any point.
pub(super) fn migrate_attachment_bytes_to_blobs(
  conn: &Connection,
  attachments_dir: &Path,
  required: &mut Vec<String>,
  logger: &dyn Logger,
) -> Result<()> {
  let name = "007_attachment_blobs";
  let drop_name = "008_drop_stored_name";
  // Both migrations this function owns are added to this run's local
  // required list at entry, unconditionally. They are recorded in
  // `_migrations` only when their work is done, so a mid-migration
  // database is refused by backup validation and retried on the next
  // boot.
  record_required(required, name)?;
  record_required(required, drop_name)?;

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
    conn.execute(
      "INSERT OR IGNORE INTO _migrations (name) VALUES (?1)",
      params![name],
    )?;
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
  conn.execute(
    "INSERT OR IGNORE INTO _migrations (name) VALUES (?1)",
    params![name],
  )?;

  // Step 3: copy the bytes, checking each against its recorded size.
  // Pending = legacy row still pointing at a file. A signature-less row
  // (no `stored_name`, NULL data deliberately) must not count here.
  let pending: Vec<(String, String, i64)> = {
    let mut stmt = conn.prepare(
      "SELECT id, stored_name, byte_size FROM attachments WHERE data IS NULL AND stored_name IS NOT NULL",
    )?;
    let mapped = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    let mut out = Vec::new();
    for row in mapped {
      out.push(row?);
    }
    out
  };

  if pending.is_empty() {
    return drop_stored_name(conn, required, logger);
  }

  let mut failures: Vec<String> = Vec::new();
  let mut copied: i64 = 0;
  for (id, stored_name, byte_size) in &pending {
    // Per-row failures record only the id and a generic error name —
    // no filenames, no paths, no user content in the log (as in TS).
    let path = attachments_dir.join(stored_name);
    // Size first, so a mismatch is reported without allocating the read.
    // A metadata failure keeps the old read-error outcome ("Error"), so a
    // missing file still stands the backfill down instead of aborting
    // startup.
    match std::fs::metadata(&path) {
      Ok(meta) if meta.len() as i64 != *byte_size => {
        failures.push(format!(
          "{id}: {} bytes on disk, {byte_size} recorded",
          meta.len()
        ));
        continue;
      }
      Ok(_) => {}
      Err(_) => {
        failures.push(format!("{id}: Error"));
        continue;
      }
    }
    match std::fs::read(&path) {
      Ok(bytes) => {
        // Still checked after the read: the file can change between the
        // two calls.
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
          json!(failures
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("; ")),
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
  drop_stored_name(conn, required, logger)
}
