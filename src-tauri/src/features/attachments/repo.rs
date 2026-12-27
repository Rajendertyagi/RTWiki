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
//! verbatim from Bun. The metadata column lists deliberately exclude
//! `data`, so listing never pulls a document's bytes into memory, and the
//! list projections also exclude the extracted text its consumers never
//! read (only `get_attachment_core` loads it).
//!
//! Deferred to Phase 7 (the ingest write path): `insertAttachment` and
//! `insertImportSource`. Nothing here writes a new attachment row.

use super::models::{
  AiAttachmentSummary, AttachmentDownload, AttachmentError, AttachmentKind, AttachmentRecord,
  AttachmentResult, AttachmentVisibility, ImportSourceRecord,
};
use crate::core::db::DbWorker;
use crate::core::error::CoreError;
use bytes::Bytes;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashSet;

// Column lists are macros rather than `const`s so `concat!` can compose them
// into `&'static str` SQL at compile time (`concat!` accepts literals and
// macros expanding to literals, never a `const`). Each list still has exactly
// one definition.

/// The full metadata read (`METADATA_COLUMNS` in Bun): the only projection
/// that loads `extracted_text`, for [`get_attachment_core`] and the
/// consumers that need one attachment's text (`/text`, restore, trash
/// operations).
macro_rules! metadata_columns {
  () => {
    "id, mime_type, byte_size, kind, extracted_text, original_name, checksum, created_at, deleted_at"
  };
}

/// The AI summary list projection: consumers serialise only whether text
/// exists, never the text itself (up to ~100k chars per row). The
/// predicate is `models::record::has_extracted_text` in SQL form; the two
/// definitions must stay in step.
macro_rules! ai_summary_columns {
  () => {
    "id, mime_type, byte_size, kind, (extracted_text IS NOT NULL AND extracted_text <> '') AS has_extracted_text, original_name"
  };
}

/// The trash/retention list projection: no consumer of these rows reads
/// extracted text, so it is not loaded. `NULL` keeps the shared record
/// mapper's column order.
macro_rules! list_metadata_columns {
  () => {
    "id, mime_type, byte_size, kind, NULL AS extracted_text, original_name, checksum, created_at, deleted_at"
  };
}

/// Bytes per BLOB slice when serving (`BLOB_STREAM_CHUNK_BYTES`, ADR-014
/// §4): Bun's measured 512 KiB, where per-slice overflow-page re-walks stop
/// dominating the cost of chunking.
pub const BLOB_STREAM_CHUNK_BYTES: i64 = 512 * 1024;

/// Import-provenance columns (`COLUMNS` in `provenance-repository.ts`).
const IMPORT_SOURCE_COLUMNS: &str =
  "id, page_id, attachment_id, source_kind, original_name, byte_size, checksum, mime_type, created_at";

/// One query's statement text per visibility set. Every field is a
/// `&'static str`, so `prepare_cached` receives the exact same text on every
/// call for a given visibility: no per-call SQL allocation, and a stable
/// cache key instead of relying on two formatted strings staying equal.
struct VisibilitySql {
  living: &'static str,
  trashed: &'static str,
  any: &'static str,
}

impl VisibilitySql {
  /// The statement for `visibility`, selected from this query's static
  /// per-visibility constants.
  const fn get(&self, visibility: AttachmentVisibility) -> &'static str {
    match visibility {
      AttachmentVisibility::Living => self.living,
      AttachmentVisibility::Trashed => self.trashed,
      AttachmentVisibility::Any => self.any,
    }
  }
}

const GET_ATTACHMENT_SQL: VisibilitySql = VisibilitySql {
  living: concat!(
    "SELECT ",
    metadata_columns!(),
    " FROM attachments WHERE id = ? AND deleted_at IS NULL"
  ),
  trashed: concat!(
    "SELECT ",
    metadata_columns!(),
    " FROM attachments WHERE id = ? AND deleted_at IS NOT NULL"
  ),
  any: concat!(
    "SELECT ",
    metadata_columns!(),
    " FROM attachments WHERE id = ? AND 1 = 1"
  ),
};

const LIST_ATTACHMENTS_SQL: VisibilitySql = VisibilitySql {
  living: concat!(
    "SELECT ",
    list_metadata_columns!(),
    " FROM attachments WHERE deleted_at IS NULL ORDER BY created_at DESC"
  ),
  trashed: concat!(
    "SELECT ",
    list_metadata_columns!(),
    " FROM attachments WHERE deleted_at IS NOT NULL ORDER BY created_at DESC"
  ),
  any: concat!(
    "SELECT ",
    list_metadata_columns!(),
    " FROM attachments WHERE 1 = 1 ORDER BY created_at DESC"
  ),
};

const LIST_ATTACHMENTS_PAGE_SQL: VisibilitySql = VisibilitySql {
  living: concat!(
    "SELECT ",
    ai_summary_columns!(),
    " FROM attachments WHERE deleted_at IS NULL ORDER BY created_at DESC, rowid DESC LIMIT ? OFFSET ?"
  ),
  trashed: concat!(
    "SELECT ",
    ai_summary_columns!(),
    " FROM attachments WHERE deleted_at IS NOT NULL ORDER BY created_at DESC, rowid DESC LIMIT ? OFFSET ?"
  ),
  any: concat!(
    "SELECT ",
    ai_summary_columns!(),
    " FROM attachments WHERE 1 = 1 ORDER BY created_at DESC, rowid DESC LIMIT ? OFFSET ?"
  ),
};

/// The fixed suffix of the chunked IN-list query: only the placeholder list
/// varies, so only that part is built at runtime (see
/// [`get_attachments_by_ids_core`]).
const GET_ATTACHMENTS_BY_IDS_SUFFIX_SQL: VisibilitySql = VisibilitySql {
  living: " AND deleted_at IS NULL",
  trashed: " AND deleted_at IS NOT NULL",
  any: " AND 1 = 1",
};

const COUNT_ATTACHMENTS_SQL: VisibilitySql = VisibilitySql {
  living: "SELECT COUNT(*) FROM attachments WHERE deleted_at IS NULL",
  trashed: "SELECT COUNT(*) FROM attachments WHERE deleted_at IS NOT NULL",
  any: "SELECT COUNT(*) FROM attachments WHERE 1 = 1",
};

const GET_ATTACHMENT_DOWNLOAD_SQL: VisibilitySql = VisibilitySql {
  living: concat!(
    "SELECT ",
    list_metadata_columns!(),
    ", length(data) FROM attachments WHERE id = ? AND deleted_at IS NULL"
  ),
  trashed: concat!(
    "SELECT ",
    list_metadata_columns!(),
    ", length(data) FROM attachments WHERE id = ? AND deleted_at IS NOT NULL"
  ),
  any: concat!(
    "SELECT ",
    list_metadata_columns!(),
    ", length(data) FROM attachments WHERE id = ? AND 1 = 1"
  ),
};

const READ_ATTACHMENT_CHUNK_SQL: VisibilitySql = VisibilitySql {
  living: "SELECT substr(data, ?, ?) FROM attachments WHERE id = ? AND deleted_at IS NULL",
  trashed: "SELECT substr(data, ?, ?) FROM attachments WHERE id = ? AND deleted_at IS NOT NULL",
  any: "SELECT substr(data, ?, ?) FROM attachments WHERE id = ? AND 1 = 1",
};

const GET_ATTACHMENT_BYTES_SQL: VisibilitySql = VisibilitySql {
  living: "SELECT length(data), data FROM attachments WHERE id = ? AND deleted_at IS NULL",
  trashed: "SELECT length(data), data FROM attachments WHERE id = ? AND deleted_at IS NOT NULL",
  any: "SELECT length(data), data FROM attachments WHERE id = ? AND 1 = 1",
};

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

/// [`AI_SUMMARY_COLUMNS`] in [`AiAttachmentSummary`] order.
fn row_to_ai_summary(row: &rusqlite::Row) -> rusqlite::Result<AiAttachmentSummary> {
  let kind_raw: String = row.get(3)?;
  Ok(AiAttachmentSummary {
    id: row.get(0)?,
    mime_type: row.get(1)?,
    byte_size: row.get(2)?,
    kind: AttachmentKind::from_stored(&kind_raw),
    has_extracted_text: row.get(4)?,
    original_name: row.get(5)?,
  })
}

/// One attachment's metadata by id within a visibility set, or `None`
/// (`getAttachment`; default visibility is `living`).
pub fn get_attachment_core(
  conn: &mut Connection,
  id: &str,
  visibility: AttachmentVisibility,
) -> AttachmentResult<Option<AttachmentRecord>> {
  let mut stmt = conn.prepare_cached(GET_ATTACHMENT_SQL.get(visibility))?;
  let row = stmt.query_row(params![id], row_to_record).optional()?;
  Ok(row)
}

/// Every attachment in a visibility set, newest first
/// (`listAttachments`: `ORDER BY created_at DESC`, no tie-break). Uses
/// [`LIST_METADATA_COLUMNS`]: the trash list and the retention sweeps
/// never read extracted text.
pub fn list_attachments_core(
  conn: &mut Connection,
  visibility: AttachmentVisibility,
) -> AttachmentResult<Vec<AttachmentRecord>> {
  let mut stmt = conn.prepare_cached(LIST_ATTACHMENTS_SQL.get(visibility))?;
  let mapped = stmt.query_map([], row_to_record)?;
  let mut out = Vec::new();
  for row in mapped {
    out.push(row?);
  }
  Ok(out)
}

/// One bounded window of the attachment list (`listAttachmentsPage`):
/// `ORDER BY created_at DESC, rowid DESC LIMIT ? OFFSET ?`. Returns the AI
/// summary shape directly, from [`AI_SUMMARY_COLUMNS`].
pub fn list_attachments_page_core(
  conn: &mut Connection,
  limit: i64,
  offset: i64,
  visibility: AttachmentVisibility,
) -> AttachmentResult<Vec<AiAttachmentSummary>> {
  let mut stmt = conn.prepare_cached(LIST_ATTACHMENTS_PAGE_SQL.get(visibility))?;
  let mapped = stmt.query_map(params![limit, offset], row_to_ai_summary)?;
  let mut out = Vec::new();
  for row in mapped {
    out.push(row?);
  }
  Ok(out)
}

/// Metadata for several ids at once (`getAttachmentsByIds`), de-duplicated
/// and chunked at 500 bound variables, in the AI summary shape
/// ([`AI_SUMMARY_COLUMNS`]). Row order is the database's; the caller
/// reorders to reference order, as Bun's page route does.
pub fn get_attachments_by_ids_core(
  conn: &mut Connection,
  ids: &[String],
  visibility: AttachmentVisibility,
) -> AttachmentResult<Vec<AiAttachmentSummary>> {
  if ids.is_empty() {
    return Ok(Vec::new());
  }
  let mut seen: HashSet<&str> = HashSet::new();
  let unique: Vec<&String> = ids.iter().filter(|id| seen.insert(id.as_str())).collect();
  let mut out = Vec::new();
  for chunk in unique.chunks(500) {
    let placeholders = vec!["?"; chunk.len()].join(",");
    // The visibility predicate is the static constant, but the placeholder
    // list changes with every chunk length (1..=500), so each chunk size is
    // a distinct SQL shape that is reused rarely. It stays on the uncached
    // `prepare`: caching one entry per shape would buy almost nothing while
    // churning the worker's prepared-statement cache.
    let sql = format!(
      "SELECT {} FROM attachments WHERE id IN ({placeholders}){}",
      ai_summary_columns!(),
      GET_ATTACHMENTS_BY_IDS_SUFFIX_SQL.get(visibility)
    );
    let mut stmt = conn.prepare(&sql)?;
    let mapped = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), row_to_ai_summary)?;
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
  let mut stmt = conn.prepare_cached(COUNT_ATTACHMENTS_SQL.get(visibility))?;
  let count: i64 = stmt.query_row([], |row| row.get(0))?;
  Ok(count)
}

/// One attachment's stored bytes plus `length(data)`, living-only.
/// `None` covers a missing row; `blob_len: None` covers a legacy
/// signature-less row whose `data` column is NULL (ADR-023) — Bun's
/// `streamAttachmentBytes` answers `null` for exactly that shape, and
/// the serving routes turn it into a 404. An empty (zero-length) blob
/// is `Some(0)` with empty bytes, matching Bun's immediately-closed
/// stream. Serving streams in [`BLOB_STREAM_CHUNK_BYTES`] slices through
/// [`read_attachment_chunk_core`]; this whole read remains for consumers
/// that must hold the document anyway (Markdown conversion).
pub struct AttachmentBytes {
  pub blob_len: Option<i64>,
  pub bytes: Vec<u8>,
}

/// A living attachment's metadata (list projection) plus its stored BLOB
/// length, without the bytes: enough to declare `Content-Length` and start
/// a chunked stream. Bun reads the record and the size in separate
/// statements; one DB job is the Rust equivalent of its one event-loop
/// turn. `blob_len` is `None` for a legacy NULL-data row (ADR-023).
pub fn get_attachment_download_core(
  conn: &mut Connection,
  id: &str,
  visibility: AttachmentVisibility,
) -> AttachmentResult<Option<AttachmentDownload>> {
  let mut stmt = conn.prepare_cached(GET_ATTACHMENT_DOWNLOAD_SQL.get(visibility))?;
  let row = stmt
    .query_row(params![id], |row| {
      Ok(AttachmentDownload {
        record: row_to_record(row)?,
        // list_metadata_columns! has nine columns, so length(data) is 9.
        blob_len: row.get(9)?,
      })
    })
    .optional()?;
  Ok(row)
}

/// One [`BLOB_STREAM_CHUNK_BYTES`] slice of a row's BLOB (`substr` is
/// 1-based), or `None` when the row is gone, its `data` is NULL or the
/// slice is empty. Each call is one DB job, so a long download never holds
/// the worker.
pub fn read_attachment_chunk_core(
  conn: &mut Connection,
  id: &str,
  offset: i64,
  visibility: AttachmentVisibility,
) -> AttachmentResult<Option<Vec<u8>>> {
  let mut stmt = conn.prepare_cached(READ_ATTACHMENT_CHUNK_SQL.get(visibility))?;
  let chunk: Option<Option<Vec<u8>>> = stmt
    .query_row(params![offset, BLOB_STREAM_CHUNK_BYTES, id], |row| {
      row.get(0)
    })
    .optional()?;
  Ok(chunk.flatten())
}

/// Reads one row's bytes and blob length in a single statement.
pub fn get_attachment_bytes_core(
  conn: &mut Connection,
  id: &str,
  visibility: AttachmentVisibility,
) -> AttachmentResult<Option<AttachmentBytes>> {
  let mut stmt = conn.prepare_cached(GET_ATTACHMENT_BYTES_SQL.get(visibility))?;
  let row = stmt
    .query_row(params![id], |row| {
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
  pub data: Bytes,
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
  let bytes_stored: i64 = 1;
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
      record.data.as_ref(),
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

#[cfg(test)]
mod tests {
  use super::*;
  use crate::features::attachments::test_support::TestWorker;

  fn attachment(id: &str, extracted: Option<&str>, deleted_at: Option<&str>) -> NewAttachment {
    NewAttachment {
      id: id.to_string(),
      mime_type: "text/plain".to_string(),
      byte_size: 5,
      kind: "document".to_string(),
      extracted_text: extracted.map(str::to_string),
      original_name: Some(format!("{id}.txt")),
      checksum: None,
      data: Bytes::from_static(b"hello"),
      deleted_at: deleted_at.map(str::to_string),
    }
  }

  #[tokio::test]
  async fn list_projections_never_load_extracted_text() {
    let env = TestWorker::start("projections").await;
    run(&env.worker, |conn| {
      insert_attachment_core(conn, &attachment("with-text", Some("hello"), None))?;
      insert_attachment_core(conn, &attachment("empty-text", Some(""), None))?;
      insert_attachment_core(conn, &attachment("no-text", None, None))?;
      insert_attachment_core(
        conn,
        &attachment("trashed", Some("secret"), Some("2026-01-01T00:00:00.000Z")),
      )
    })
    .await
    .expect("seed attachments");

    let page = run(&env.worker, |conn| {
      list_attachments_page_core(conn, 50, 0, AttachmentVisibility::Living)
    })
    .await
    .expect("page list");
    let flag = |id: &str| {
      page
        .iter()
        .find(|row| row.id == id)
        .map(|row| row.has_extracted_text)
    };
    assert_eq!(flag("with-text"), Some(true));
    assert_eq!(flag("empty-text"), Some(false));
    assert_eq!(flag("no-text"), Some(false));

    let by_ids = run(&env.worker, |conn| {
      get_attachments_by_ids_core(
        conn,
        &["with-text".to_string(), "no-text".to_string()],
        AttachmentVisibility::Living,
      )
    })
    .await
    .expect("by-ids list");
    assert_eq!(by_ids.len(), 2);
    assert!(by_ids
      .iter()
      .any(|row| row.id == "with-text" && row.has_extracted_text));
    assert!(by_ids
      .iter()
      .any(|row| row.id == "no-text" && !row.has_extracted_text));

    let trashed = run(&env.worker, |conn| {
      list_attachments_core(conn, AttachmentVisibility::Trashed)
    })
    .await
    .expect("trash list");
    assert_eq!(trashed.len(), 1);
    assert_eq!(
      trashed[0].extracted_text, None,
      "the trash projection loads no text"
    );

    // The full column is kept exactly where it is needed.
    let full = run(&env.worker, |conn| {
      get_attachment_core(conn, "with-text", AttachmentVisibility::Living)
    })
    .await
    .expect("full read")
    .expect("row");
    assert_eq!(full.extracted_text.as_deref(), Some("hello"));

    env.finish().await;
  }

  #[tokio::test]
  async fn download_read_returns_record_and_blob_len_without_bytes() {
    let env = TestWorker::start("download").await;
    run(&env.worker, |conn| {
      insert_attachment_core(conn, &attachment("with-bytes", Some("hello"), None))
    })
    .await
    .expect("seed");
    run(&env.worker, |conn| {
      conn.execute(
        "INSERT INTO attachments (id, mime_type, byte_size, kind, extracted_text, original_name, checksum, data, bytes_stored, deleted_at) \
         VALUES (?, 'text/plain', 5, 'document', NULL, 'no-bytes.txt', NULL, NULL, 0, NULL)",
        params!["no-bytes"],
      )?;
      Ok(())
    })
    .await
    .expect("seed null-data row");

    let row = run(&env.worker, |conn| {
      get_attachment_download_core(conn, "with-bytes", AttachmentVisibility::Living)
    })
    .await
    .expect("download read")
    .expect("row");
    assert_eq!(row.record.id, "with-bytes");
    assert_eq!(row.blob_len, Some(5));
    assert_eq!(row.record.extracted_text, None, "list projection, no text");

    let null_data = run(&env.worker, |conn| {
      get_attachment_download_core(conn, "no-bytes", AttachmentVisibility::Living)
    })
    .await
    .expect("download read")
    .expect("row");
    assert_eq!(null_data.blob_len, None);

    let missing = run(&env.worker, |conn| {
      get_attachment_download_core(conn, "missing", AttachmentVisibility::Living)
    })
    .await
    .expect("download read");
    assert!(missing.is_none());

    env.finish().await;
  }

  /// Walks every `substr` slice of `id` for `visibility`, concatenating them
  /// exactly as the serving route does.
  async fn read_all_chunks(
    worker: &DbWorker,
    id: &str,
    visibility: AttachmentVisibility,
  ) -> Vec<u8> {
    let id = id.to_string();
    let mut collected = Vec::new();
    let mut offset = 1; // substr is 1-based.
    loop {
      let id = id.clone();
      let chunk = run(worker, move |conn| {
        read_attachment_chunk_core(conn, &id, offset, visibility)
      })
      .await
      .expect("chunk read")
      .expect("row is visible");
      if chunk.is_empty() {
        return collected;
      }
      collected.extend_from_slice(&chunk);
      offset += BLOB_STREAM_CHUNK_BYTES;
    }
  }

  /// The cached `substr` statements must keep slicing the same bytes: a
  /// multi-chunk blob is walked for each visibility and compared byte for
  /// byte with what was stored.
  #[tokio::test]
  async fn chunked_read_is_byte_exact_for_every_visibility() {
    let env = TestWorker::start("chunk-exact").await;
    let total = BLOB_STREAM_CHUNK_BYTES as usize * 2 + 37;
    let expected: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
    let stored = expected.clone();
    let len = total as i64;
    run(&env.worker, move |conn| {
      insert_attachment_core(
        conn,
        &NewAttachment {
          id: "chunked".to_string(),
          mime_type: "image/png".to_string(),
          byte_size: len,
          kind: "image".to_string(),
          extracted_text: None,
          original_name: Some("chunked.png".to_string()),
          checksum: None,
          data: Bytes::from(stored),
          deleted_at: None,
        },
      )
    })
    .await
    .expect("seed attachment");

    assert_eq!(
      read_all_chunks(&env.worker, "chunked", AttachmentVisibility::Living).await,
      expected
    );

    run(&env.worker, |conn| {
      soft_delete_attachment_core(conn, "chunked")
    })
    .await
    .expect("trash the row");
    let hidden = run(&env.worker, |conn| {
      read_attachment_chunk_core(conn, "chunked", 1, AttachmentVisibility::Living)
    })
    .await
    .expect("living chunk read");
    assert!(
      hidden.is_none(),
      "a trashed row is invisible to living reads"
    );
    assert_eq!(
      read_all_chunks(&env.worker, "chunked", AttachmentVisibility::Trashed).await,
      expected
    );
    assert_eq!(
      read_all_chunks(&env.worker, "chunked", AttachmentVisibility::Any).await,
      expected
    );

    env.finish().await;
  }

  /// Every visibility-filtered statement is cached by SQL text. A
  /// mis-wired constant (say, the trashed text reused for living) would
  /// make the cache serve the wrong statement forever, so this churns all
  /// three visibilities repeatedly and asserts each keeps its own answer.
  #[tokio::test]
  async fn cached_visibility_statements_stay_wired_under_churn() {
    let env = TestWorker::start("visibility-churn").await;
    run(&env.worker, |conn| {
      insert_attachment_core(conn, &attachment("living-a", Some("a"), None))?;
      insert_attachment_core(conn, &attachment("living-b", Some("b"), None))?;
      insert_attachment_core(
        conn,
        &attachment("trashed-c", Some("c"), Some("2026-01-01T00:00:00.000Z")),
      )
    })
    .await
    .expect("seed attachments");

    for _ in 0..50 {
      for visibility in [
        AttachmentVisibility::Living,
        AttachmentVisibility::Trashed,
        AttachmentVisibility::Any,
      ] {
        let snapshot = run(&env.worker, move |conn| {
          let mut ids: Vec<String> = list_attachments_core(conn, visibility)?
            .into_iter()
            .map(|record| record.id)
            .collect();
          ids.sort();
          let mut page_ids: Vec<String> = list_attachments_page_core(conn, 50, 0, visibility)?
            .into_iter()
            .map(|summary| summary.id)
            .collect();
          page_ids.sort();
          let mut by_ids: Vec<String> = get_attachments_by_ids_core(
            conn,
            &["living-a".to_string(), "trashed-c".to_string()],
            visibility,
          )?
          .into_iter()
          .map(|summary| summary.id)
          .collect();
          by_ids.sort();
          Ok((
            get_attachment_core(conn, "living-a", visibility)?.map(|record| record.id),
            get_attachment_core(conn, "trashed-c", visibility)?.map(|record| record.id),
            ids,
            page_ids,
            by_ids,
            count_attachments_core(conn, visibility)?,
            read_attachment_chunk_core(conn, "living-a", 1, visibility)?.map(|bytes| bytes.len()),
            get_attachment_download_core(conn, "living-a", visibility)?
              .map(|download| download.blob_len),
            get_attachment_bytes_core(conn, "living-a", visibility)?.map(|bytes| bytes.blob_len),
          ))
        })
        .await
        .expect("churn read");

        let (living_row, trashed_row, ids, page_ids, by_ids, count, chunk, download, bytes) =
          snapshot;
        let (living_visible, trashed_visible, expected_ids, expected_by_ids) = match visibility {
          AttachmentVisibility::Living => {
            (true, false, vec!["living-a", "living-b"], vec!["living-a"])
          }
          AttachmentVisibility::Trashed => (false, true, vec!["trashed-c"], vec!["trashed-c"]),
          AttachmentVisibility::Any => (
            true,
            true,
            vec!["living-a", "living-b", "trashed-c"],
            vec!["living-a", "trashed-c"],
          ),
        };
        let expected_ids: Vec<String> = expected_ids.into_iter().map(str::to_string).collect();
        let expected_by_ids: Vec<String> =
          expected_by_ids.into_iter().map(str::to_string).collect();
        assert_eq!(living_row.is_some(), living_visible, "{visibility:?}");
        assert_eq!(trashed_row.is_some(), trashed_visible, "{visibility:?}");
        assert_eq!(ids, expected_ids, "{visibility:?}");
        assert_eq!(page_ids, expected_ids, "{visibility:?}");
        assert_eq!(by_ids, expected_by_ids, "{visibility:?}");
        assert_eq!(count, expected_ids.len() as i64, "{visibility:?}");
        // The seeded blob is b"hello", one short slice.
        assert_eq!(chunk, living_visible.then_some(5), "{visibility:?}");
        assert_eq!(
          download,
          living_visible.then_some(Some(5)),
          "{visibility:?}"
        );
        assert_eq!(bytes, living_visible.then_some(Some(5)), "{visibility:?}");
      }
    }

    env.finish().await;
  }
}
