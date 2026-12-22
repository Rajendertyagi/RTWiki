use super::attachment_bytes::migrate_attachment_bytes_to_blobs;
use super::attachments::{attachment_columns, ensure_bytes_stored_column, rebuild_attachments};
use super::registry::apply_migration;
use crate::core::config::{
  backup_default_interval_hours, BACKUP_SLOTS, DEFAULT_PORT, SETTINGS_KEY_BACKUP_SLOTS,
  SETTINGS_KEY_CLOSE_BEHAVIOR, SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, SETTINGS_KEY_SERVER_PORT,
};
use crate::core::error::Result;
use crate::core::logging::Logger;
use rusqlite::{params, Connection};
use std::path::Path;

// ---------------------------------------------------------------------------
// runMigrations — the full 001..017 walk
// ---------------------------------------------------------------------------

/// Runs every migration in order. Returns the required migration names
/// in application order (also available afterwards via
/// [`super::required_migration_names`], which keeps the first completed
/// run's list).
pub fn run_migrations(
  conn: &mut Connection,
  attachments_dir: &Path,
  logger: &dyn Logger,
) -> Result<Vec<String>> {
  // Local to this run: concurrent runs on separate databases cannot
  // observe or clear each other's progress. Published once, only when
  // the run completes, so a reader never sees a partial list.
  let mut required: Vec<String> = Vec::new();

  apply_migration(conn, "001_create_pages", &mut required, logger, |db| {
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

  apply_migration(conn, "002_add_page_type", &mut required, logger, |db| {
    db.execute_batch("ALTER TABLE pages ADD COLUMN page_type TEXT NOT NULL DEFAULT 'rich'")?;
    Ok(true)
  })?;

  apply_migration(conn, "003_page_hierarchy", &mut required, logger, |db| {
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

  apply_migration(conn, "004_page_links", &mut required, logger, |db| {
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

  apply_migration(conn, "005_schedule", &mut required, logger, |db| {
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

  apply_migration(conn, "006_attachments", &mut required, logger, |db| {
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
  migrate_attachment_bytes_to_blobs(conn, attachments_dir, &mut required, logger)?;

  apply_migration(
    conn,
    "009_document_attachments",
    &mut required,
    logger,
    |db| {
      db.execute_batch("ALTER TABLE attachments ADD COLUMN kind TEXT NOT NULL DEFAULT 'image'")?;
      db.execute_batch("ALTER TABLE attachments ADD COLUMN extracted_text TEXT")?;
      Ok(true)
    },
  )?;

  apply_migration(
    conn,
    "010_mindmap_pages_to_diagram",
    &mut required,
    logger,
    |db| {
      db.execute_batch("UPDATE pages SET page_type = 'diagram' WHERE page_type = 'mindmap'")?;
      Ok(true)
    },
  )?;

  apply_migration(
    conn,
    "011_signatureless_attachment_bytes",
    &mut required,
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

  apply_migration(conn, "012_create_settings", &mut required, logger, |db| {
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

  apply_migration(
    conn,
    "013_create_import_sources",
    &mut required,
    logger,
    |db| {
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
    },
  )?;

  apply_migration(
    conn,
    "014_soft_delete_attachments",
    &mut required,
    logger,
    |db| {
      db.execute_batch("ALTER TABLE attachments ADD COLUMN deleted_at TEXT")?;
      db.execute_batch("CREATE INDEX idx_attachments_deleted_at ON attachments(deleted_at)")?;
      Ok(true)
    },
  )?;

  apply_migration(conn, "015_recovery_data", &mut required, logger, |db| {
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
    db.execute_batch("ALTER TABLE pages ADD COLUMN structure_version INTEGER NOT NULL DEFAULT 0")?;
    Ok(true)
  })?;

  apply_migration(conn, "016_note_identity", &mut required, logger, |db| {
    db.execute_batch("ALTER TABLE pages ADD COLUMN icon TEXT")?;
    db.execute_batch("ALTER TABLE pages ADD COLUMN color TEXT")?;
    db.execute_batch("ALTER TABLE page_revisions ADD COLUMN icon TEXT")?;
    db.execute_batch("ALTER TABLE page_revisions ADD COLUMN color TEXT")?;
    Ok(true)
  })?;

  apply_migration(
    conn,
    "017_template_snippet_flags",
    &mut required,
    logger,
    |db| {
      db.execute_batch("ALTER TABLE pages ADD COLUMN is_template INTEGER NOT NULL DEFAULT 0")?;
      db.execute_batch("ALTER TABLE pages ADD COLUMN is_snippet INTEGER NOT NULL DEFAULT 0")?;
      db.execute_batch(
        "ALTER TABLE page_revisions ADD COLUMN is_template INTEGER NOT NULL DEFAULT 0",
      )?;
      db.execute_batch(
        "ALTER TABLE page_revisions ADD COLUMN is_snippet INTEGER NOT NULL DEFAULT 0",
      )?;
      Ok(true)
    },
  )?;

  // The run really applied the whole authoritative list, in its order. A
  // short list would mean a migration was silently skipped.
  if required != super::required_migration_names() {
    return Err(crate::core::error::CoreError::Migration(
      "the migration run did not match the authoritative migration list".to_string(),
    ));
  }
  Ok(required)
}
