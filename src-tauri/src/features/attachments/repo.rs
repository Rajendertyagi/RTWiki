//! Attachment repository: parameterised SQL over the single DB worker
//! (Phase 5 Round B) — port of `src/server/attachments/attachment-repository.ts`
//! (read/operation half) and the read half of
//! `src/server/ingest/provenance-repository.ts`.
//!
//! Bun functions take a synchronous `Database`; the Rust split mirrors
//! the pages slice: `*_core` functions take `&mut Connection` and run on
//! the DB worker thread inside a submitted closure, and the async
//! wrappers in `service.rs` submit one closure each. SQL text —
//! including every `ORDER BY` and the `rowid` tie-break — is copied
//! verbatim from Bun. The metadata column list deliberately excludes
//! `data`, so listing never pulls a document's bytes into memory.
//!
//! Deferred to Phase 7 (the ingest write path): `insertAttachment` and
//! `insertImportSource`. Nothing here writes a new attachment row.

use super::models::{
  AttachmentError, AttachmentKind, AttachmentRecord, AttachmentResult, AttachmentVisibility,
  ImportSourceRecord,
};
use crate::core::db::DbWorker;
use crate::core::error::CoreError;
use bytes::Bytes;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashSet;

/// The columns a metadata read needs (`METADATA_COLUMNS`).
const METADATA_COLUMNS: &str =
  "id, mime_type, byte_size, kind, extracted_text, original_name, checksum, created_at, deleted_at";

/// Import-provenance columns (`COLUMNS` in `provenance-repository.ts`).
const IMPORT_SOURCE_COLUMNS: &str =
  "id, page_id, attachment_id, source_kind, original_name, byte_size, checksum, mime_type, created_at";

/// Runs `f` on the DB worker thread, flattening the worker's
/// `CoreError` channel into [`AttachmentError::Database`].
pub(crate) async fn run<T, F>(worker: &DbWorker, f: F) -> AttachmentResult<T>
where
  F: FnOnce(&mut Connection) -> AttachmentResult<T> + Send + 'static,
  T: Send + 'static,
{
  let inner = worker
    .submit(move |conn| Ok::<AttachmentResult<T>, CoreError>(f(conn)))
    .await
    .map_err(AttachmentError::Database)?;
  inner
}

/// `BEGIN IMMEDIATE`, run `f`, `COMMIT` on success, `ROLLBACK` on any
/// error — Bun's transactional-wrapper shape verbatim (see the pages
/// repository's identical helper for the commit-failure rationale).
pub(crate) fn with_immediate_tx<T>(
  conn: &mut Connection,
  f: impl FnOnce(&mut Connection) -> AttachmentResult<T>,
) -> AttachmentResult<T> {
  conn.execute_batch("BEGIN IMMEDIATE")?;
  match f(conn) {
    Ok(value) => match conn.execute_batch("COMMIT") {
      Ok(()) => Ok(value),
      Err(commit_err) => {
        let _ = conn.execute_batch("ROLLBACK");
        Err(commit_err.into())
      }
    },
    Err(err) => {
      let _ = conn.execute_batch("ROLLBACK");
      Err(err)
    }
  }
}

/// Bun `toRecord`, including its kind mapping (unknown stored kinds
/// read as `image`).
fn row_to_record(row: &rusqlite::Row) -> rusqlite::Result<AttachmentRecord> {
  let kind_raw: String = row.get(3)?;
  Ok(AttachmentRecord {
    id: row.get(0)?,
    mime_type: row.get(1)?,
    byte_size: row.get(2)?,
    kind: AttachmentKind::from_stored(&kind_raw),
    extracted_text: row.get(4)?,
    original_name: row.get(5)?,
    checksum: row.get(6)?,
    created_at: row.get(7)?,
    deleted_at: row.get(8)?,
  })
}

/// One attachment's metadata by id within a visibility set, or `None`
/// (`getAttachment`; default visibility is `living`).
pub fn get_attachment_core(
  conn: &mut Connection,
  id: &str,
  visibility: AttachmentVisibility,
) -> AttachmentResult<Option<AttachmentRecord>> {
  let sql = format!(
    "SELECT {METADATA_COLUMNS} FROM attachments WHERE id = ? AND {}",
    visibility.where_clause()
  );
  let row = conn
    .query_row(&sql, params![id], row_to_record)
    .optional()?;
  Ok(row)
}

/// Every attachment in a visibility set, newest first
/// (`listAttachments`: `ORDER BY created_at DESC`, no tie-break).
pub fn list_attachments_core(
  conn: &mut Connection,
  visibility: AttachmentVisibility,
) -> AttachmentResult<Vec<AttachmentRecord>> {
  let sql = format!(
    "SELECT {METADATA_COLUMNS} FROM attachments WHERE {} ORDER BY created_at DESC",
    visibility.where_clause()
  );
  let mut stmt = conn.prepare(&sql)?;
  let mapped = stmt.query_map([], row_to_record)?;
  let mut out = Vec::new();
  for row in mapped {
    out.push(row?);
  }
  Ok(out)
}

/// One bounded window of the attachment list (`listAttachmentsPage`):
/// `ORDER BY created_at DESC, rowid DESC LIMIT ? OFFSET ?`.
pub fn list_attachments_page_core(
  conn: &mut Connection,
  limit: i64,
  offset: i64,
  visibility: AttachmentVisibility,
) -> AttachmentResult<Vec<AttachmentRecord>> {
  let sql = format!(
    "SELECT {METADATA_COLUMNS} FROM attachments WHERE {} ORDER BY created_at DESC, rowid DESC LIMIT ? OFFSET ?",
    visibility.where_clause()
  );
  let mut stmt = conn.prepare(&sql)?;
  let mapped = stmt.query_map(params![limit, offset], row_to_record)?;
  let mut out = Vec::new();
  for row in mapped {
    out.push(row?);
  }
  Ok(out)
}

/// Metadata for several ids at once (`getAttachmentsByIds`), de-duplicated
/// and chunked at 500 bound variables. Row order is the database's; the
/// caller reorders to reference order, as Bun's page route does.
pub fn get_attachments_by_ids_core(
  conn: &mut Connection,
  ids: &[String],
  visibility: AttachmentVisibility,
) -> AttachmentResult<Vec<AttachmentRecord>> {
  if ids.is_empty() {
    return Ok(Vec::new());
  }
  let mut seen: HashSet<&str> = HashSet::new();
  let unique: Vec<&String> = ids.iter().filter(|id| seen.insert(id.as_str())).collect();
  let mut out = Vec::new();
  for chunk in unique.chunks(500) {
    let placeholders = vec!["?"; chunk.len()].join(",");
    let sql = format!(
      "SELECT {METADATA_COLUMNS} FROM attachments WHERE id IN ({placeholders}) AND {}",
      visibility.where_clause()
    );
    let mut stmt = conn.prepare(&sql)?;
    let mapped = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), row_to_record)?;
    for row in mapped {
      out.push(row?);
    }
  }
  Ok(out)
}

/// The full matching count for the paginated window's `total`
/// (`countAttachments`).
pub fn count_attachments_core(
  conn: &mut Connection,
  visibility: AttachmentVisibility,
) -> AttachmentResult<i64> {
  let sql = format!(
    "SELECT COUNT(*) FROM attachments WHERE {}",
    visibility.where_clause()
  );
  let count: i64 = conn.query_row(&sql, [], |row| row.get(0))?;
  Ok(count)
}

/// One attachment's stored bytes plus `length(data)`, living-only.
/// `None` covers a missing row; `blob_len: None` covers a legacy
/// signature-less row whose `data` column is NULL (ADR-023) — Bun's
/// `streamAttachmentBytes` answers `null` for exactly that shape, and
/// the serving routes turn it into a 404. An empty (zero-length) blob
/// is `Some(0)` with empty bytes, matching Bun's immediately-closed
/// stream. (Bun streams in 512 KiB `substr()` slices to bound memory;
/// the observable bytes and headers are identical when read whole.)
pub struct AttachmentBytes {
  pub blob_len: Option<i64>,
  pub bytes: Vec<u8>,
}

/// Reads one row's bytes and blob length in a single statement.
pub fn get_attachment_bytes_core(
  conn: &mut Connection,
  id: &str,
  visibility: AttachmentVisibility,
) -> AttachmentResult<Option<AttachmentBytes>> {
  let sql = format!(
    "SELECT length(data), data FROM attachments WHERE id = ? AND {}",
    visibility.where_clause()
  );
  let row = conn
    .query_row(&sql, params![id], |row| {
      Ok((
        row.get::<_, Option<i64>>(0)?,
        row.get::<_, Option<Vec<u8>>>(1)?,
      ))
    })
    .optional()?;
  Ok(row.map(|(blob_len, data)| AttachmentBytes {
    blob_len,
    bytes: data.unwrap_or_default(),
  }))
}

/// Moves a living attachment into the trash. The bytes and every
/// metadata column are left untouched — only `deleted_at` changes — so
/// a restore is lossless. The caller owns the transaction
/// (`softDeleteAttachment`).
pub fn soft_delete_attachment_core(conn: &mut Connection, id: &str) -> AttachmentResult<bool> {
  let now = crate::features::pages::repo::now_iso();
  let changed = conn.execute(
    "UPDATE attachments SET deleted_at = ? WHERE id = ? AND deleted_at IS NULL",
    params![now, id],
  )?;
  Ok(changed > 0)
}

/// Returns a trashed attachment to the living set. Caller owns the
/// transaction (`restoreAttachment`).
pub fn restore_attachment_core(conn: &mut Connection, id: &str) -> AttachmentResult<bool> {
  let changed = conn.execute(
    "UPDATE attachments SET deleted_at = NULL WHERE id = ? AND deleted_at IS NOT NULL",
    params![id],
  )?;
  Ok(changed > 0)
}

/// Physically removes the row and its BLOB in one statement
/// (`deleteAttachment`).
pub fn delete_attachment_core(conn: &mut Connection, id: &str) -> AttachmentResult<bool> {
  let changed = conn.execute("DELETE FROM attachments WHERE id = ?", params![id])?;
  Ok(changed > 0)
}

/// The stored blob length of a living attachment (`getAttachmentByteSize`),
/// or `None` when the row is missing or its `data` is NULL (a legacy
/// signature-less row, ADR-023).
pub fn get_attachment_byte_size_core(
  conn: &mut Connection,
  id: &str,
) -> AttachmentResult<Option<i64>> {
  let len: Option<Option<i64>> = conn
    .query_row(
      "SELECT length(data) FROM attachments WHERE id = ? AND deleted_at IS NULL",
      params![id],
      |row| row.get(0),
    )
    .optional()?;
  Ok(len.flatten())
}

// ---------------------------------------------------------------------------
// Import provenance reads (`provenance-repository.ts`, read half)
// ---------------------------------------------------------------------------

fn import_source_row_to_record(row: &rusqlite::Row) -> rusqlite::Result<ImportSourceRecord> {
  Ok(ImportSourceRecord {
    id: row.get(0)?,
    page_id: row.get(1)?,
    attachment_id: row.get(2)?,
    source_kind: row.get(3)?,
    original_name: row.get(4)?,
    byte_size: row.get(5)?,
    checksum: row.get(6)?,
    mime_type: row.get(7)?,
    created_at: row.get(8)?,
  })
}

/// Reads a provenance snapshot by its own id (`getImportSource`).
pub fn get_import_source_core(
  conn: &mut Connection,
  id: &str,
) -> AttachmentResult<Option<ImportSourceRecord>> {
  let sql = format!("SELECT {IMPORT_SOURCE_COLUMNS} FROM import_sources WHERE id = ?");
  let row = conn
    .query_row(&sql, params![id], import_source_row_to_record)
    .optional()?;
  Ok(row)
}

/// Reads the snapshot describing the import that created a page, if any
/// (`getImportSourceByPage`).
pub fn get_import_source_by_page_core(
  conn: &mut Connection,
  page_id: &str,
) -> AttachmentResult<Option<ImportSourceRecord>> {
  let sql = format!("SELECT {IMPORT_SOURCE_COLUMNS} FROM import_sources WHERE page_id = ?");
  let row = conn
    .query_row(&sql, params![page_id], import_source_row_to_record)
    .optional()?;
  Ok(row)
}

// ---------------------------------------------------------------------------
// Ingest write path (Phase 7): `insertAttachment` / `insertImportSource`
// ---------------------------------------------------------------------------

/// One new attachment row (`insertAttachment`'s record argument,
/// `attachment-repository.ts:92-99`), with the bytes always present on the
/// ingest path (ADR-023 D1-A).
pub struct NewAttachment {
  pub id: String,
  pub mime_type: String,
  pub byte_size: i64,
  pub kind: String,
  pub extracted_text: Option<String>,
  pub original_name: Option<String>,
  pub checksum: Option<String>,
  /// Shared upload bytes: the ingest path moves one buffer here instead of
  /// copying the file again.
  pub data: Option<Bytes>,
  /// New rows are living unless a caller explicitly seeds a trashed fixture.
  pub deleted_at: Option<String>,
}

/// Inserts one attachment: bytes and metadata in one statement, so an
/// attachment can never exist as one without the other. `bytes_stored` is
/// derived from `data`, never trusted from the caller.
pub fn insert_attachment_core(
  conn: &mut Connection,
  record: &NewAttachment,
) -> AttachmentResult<()> {
  let bytes_stored: i64 = if record.data.is_none() { 0 } else { 1 };
  conn.execute(
    "INSERT INTO attachments (id, mime_type, byte_size, kind, extracted_text, original_name, checksum, data, bytes_stored, deleted_at) \
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    params![
      record.id,
      record.mime_type,
      record.byte_size,
      record.kind,
      record.extracted_text,
      record.original_name,
      record.checksum,
      // rusqlite binds slices; `Bytes` derefs to `&[u8]` without copying.
      record.data.as_deref(),
      bytes_stored,
      record.deleted_at,
    ],
  )?;
  Ok(())
}

/// One new provenance snapshot (`insertImportSource`'s record,
/// `provenance-repository.ts:53-75`).
pub struct NewImportSource {
  pub id: String,
  pub page_id: String,
  pub attachment_id: String,
  pub source_kind: String,
  pub original_name: String,
  pub byte_size: i64,
  pub checksum: String,
  pub mime_type: String,
}

/// Writes one provenance snapshot. All values are bound parameters.
pub fn insert_import_source_core(
  conn: &mut Connection,
  record: &NewImportSource,
) -> AttachmentResult<()> {
  conn.execute(
    "INSERT INTO import_sources
       (id, page_id, attachment_id, source_kind, original_name, byte_size, checksum, mime_type)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    params![
      record.id,
      record.page_id,
      record.attachment_id,
      record.source_kind,
      record.original_name,
      record.byte_size,
      record.checksum,
      record.mime_type,
    ],
  )?;
  Ok(())
}
