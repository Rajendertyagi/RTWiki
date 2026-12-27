-- RTWiki baseline schema (001_initial).
-- DDL only: default settings rows are seeded from Rust config constants in
-- `core/db/migrations/runner.rs` within the same atomic transaction.

CREATE TABLE pages (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL DEFAULT '',
  content TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  deleted_at TEXT,
  version INTEGER NOT NULL DEFAULT 0,
  page_type TEXT NOT NULL DEFAULT 'rich',
  parent_id TEXT REFERENCES pages(id) ON DELETE SET NULL,
  position INTEGER NOT NULL DEFAULT 0,
  structure_version INTEGER NOT NULL DEFAULT 0,
  icon TEXT,
  color TEXT,
  is_template INTEGER NOT NULL DEFAULT 0,
  is_snippet INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_pages_parent_position
  ON pages(parent_id, position)
  WHERE deleted_at IS NULL;

CREATE TABLE search_index (
  page_id TEXT PRIMARY KEY,
  title TEXT NOT NULL DEFAULT '',
  content TEXT NOT NULL DEFAULT '',
  FOREIGN KEY (page_id) REFERENCES pages(id) ON DELETE CASCADE
);

CREATE VIRTUAL TABLE search_index_fts USING fts5(
  title,
  content,
  content='search_index',
  content_rowid='page_id'
);

CREATE TABLE page_links (
  source_id TEXT NOT NULL,
  target_id TEXT NOT NULL,
  PRIMARY KEY (source_id, target_id)
);

CREATE INDEX idx_page_links_target
  ON page_links(target_id);

CREATE TABLE schedule_entries (
  id TEXT PRIMARY KEY,
  recurrence_kind TEXT NOT NULL CHECK (recurrence_kind IN ('weekly', 'oneoff')),
  title TEXT NOT NULL,
  weekdays TEXT,
  date TEXT,
  start_time TEXT NOT NULL,
  end_time TEXT NOT NULL,
  linked_page_id TEXT,
  category TEXT,
  color TEXT,
  notes TEXT,
  notifications TEXT NOT NULL DEFAULT '{"enabled":true,"start":true,"fiveMinBefore":true,"customOffsets":[]}',
  enabled INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX idx_schedule_entries_enabled
  ON schedule_entries(enabled);

CREATE TABLE reminders (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  due_datetime TEXT NOT NULL,
  linked_page_id TEXT,
  message TEXT,
  notifications TEXT NOT NULL DEFAULT '{"enabled":true,"customOffsets":[]}',
  enabled INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX idx_reminders_enabled
  ON reminders(enabled);

CREATE TABLE schedule_presets (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  data TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE attachments (
  id TEXT PRIMARY KEY,
  mime_type TEXT NOT NULL,
  byte_size INTEGER NOT NULL,
  original_name TEXT,
  checksum TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  bytes_stored INTEGER NOT NULL DEFAULT 1,
  data BLOB,
  kind TEXT NOT NULL DEFAULT 'image',
  extracted_text TEXT,
  deleted_at TEXT
);

CREATE INDEX idx_attachments_created_at
  ON attachments(created_at);

CREATE INDEX idx_attachments_deleted_at
  ON attachments(deleted_at);

CREATE TABLE settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE import_sources (
  id TEXT PRIMARY KEY,
  page_id TEXT NOT NULL,
  attachment_id TEXT NOT NULL,
  source_kind TEXT NOT NULL CHECK(source_kind IN ('file')),
  original_name TEXT NOT NULL,
  byte_size INTEGER NOT NULL,
  checksum TEXT NOT NULL,
  mime_type TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

CREATE INDEX idx_import_sources_page
  ON import_sources(page_id);

CREATE TABLE page_revisions (
  id TEXT PRIMARY KEY,
  page_id TEXT NOT NULL,
  version INTEGER NOT NULL,
  title TEXT NOT NULL,
  content TEXT NOT NULL,
  page_type TEXT NOT NULL,
  parent_id TEXT,
  position INTEGER NOT NULL,
  search_content TEXT,
  children_snapshot TEXT,
  links_snapshot TEXT,
  capture_kind TEXT NOT NULL,
  actor TEXT,
  captured_at TEXT NOT NULL,
  created_at TEXT NOT NULL,
  icon TEXT,
  color TEXT,
  is_template INTEGER NOT NULL DEFAULT 0,
  is_snippet INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_page_revisions_page_version
  ON page_revisions(page_id, version DESC);

CREATE INDEX idx_page_revisions_captured_at
  ON page_revisions(captured_at);

CREATE TABLE operation_log (
  id TEXT PRIMARY KEY,
  operation_kind TEXT NOT NULL,
  target_page_id TEXT,
  target_attachment_id TEXT,
  before_revision_id TEXT,
  after_revision_id TEXT,
  actor TEXT,
  status TEXT NOT NULL,
  created_at TEXT NOT NULL
);

CREATE INDEX idx_operation_log_created_at
  ON operation_log(created_at);
