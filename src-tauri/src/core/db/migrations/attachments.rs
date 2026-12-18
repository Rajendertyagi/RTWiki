use super::registry::record_required;
use crate::core::db::pragmas::ensure_storage_pragmas;
use crate::core::error::{CoreError, Result};
use crate::core::logging::Logger;
use rusqlite::{params, Connection};
use serde_json::json;
use std::collections::HashSet;

// ---------------------------------------------------------------------------
// attachments table introspection / rebuild helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct AttachmentColumn {
  pub(super) name: String,
  #[allow(dead_code)]
  col_type: String,
  pub(super) notnull: i64,
  dflt_value: Option<String>,
  pk: i64,
}

pub(super) fn attachment_columns(conn: &Connection) -> Result<Vec<AttachmentColumn>> {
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

pub(super) fn has_attachment_column(conn: &Connection, name: &str) -> Result<bool> {
  Ok(attachment_columns(conn)?.iter().any(|c| c.name == name))
}

/// Adds `bytes_stored` when absent, idempotently. Runs on every boot (via
/// the backfill retry) as well as inside 011, so a database the old code
/// left with 011 recorded but the column absent heals on the next boot.
/// Existing rows get DEFAULT 1; a NULL-data row with a `stored_name` is
/// awaiting bytes and must read as 1, while one with no `stored_name`
/// can only be a deliberate absence and reads as 0.
pub(super) fn ensure_bytes_stored_column(conn: &Connection) -> Result<()> {
  let columns = attachment_columns(conn)?;
  if columns.is_empty() || columns.iter().any(|c| c.name == "bytes_stored") {
    return Ok(());
  }
  conn
    .execute_batch("ALTER TABLE attachments ADD COLUMN bytes_stored INTEGER NOT NULL DEFAULT 1")?;
  if columns.iter().any(|c| c.name == "data") && columns.iter().any(|c| c.name == "stored_name") {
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
pub(super) fn rebuild_attachments(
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
pub(super) fn ensure_stored_name_nullable(conn: &Connection) -> Result<()> {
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
pub(super) fn ensure_auto_vacuum(conn: &Connection, logger: &dyn Logger) -> Result<()> {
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
pub(super) fn drop_stored_name(
  conn: &Connection,
  required: &mut Vec<String>,
  logger: &dyn Logger,
) -> Result<()> {
  let name = "008_drop_stored_name";
  record_required(required, name);
  if !has_attachment_column(conn, "stored_name")? {
    conn.execute(
      "INSERT OR IGNORE INTO _migrations (name) VALUES (?1)",
      params![name],
    )?;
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
    conn.execute(
      "INSERT OR IGNORE INTO _migrations (name) VALUES (?1)",
      params![name],
    )?;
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
