//! Committing prepared imports: one descriptor or a whole set, inside one
//! immediate transaction.

use crate::core::db::DbWorker;
use crate::features::attachments::repo as attachments_repo;
use crate::features::import::models::{
  CommittedImport, IngestFailure, IngestRejectionReason, PreparedImport,
};
use crate::features::pages::models::OperationKind;
use crate::features::pages::models::{
  parse_stored_json, release_stored_json, CreatePageInput, PageError, PageType, RecoveryActor,
  RevisionCaptureKind,
};
use crate::features::pages::repo::{get_page_core, update_page_core, UpdatePageCoreFields};
use crate::features::pages::service::{
  capture_revision_core, create_page_core, log_operation_core, search_content_for_page_core,
};

/// A commit failure the route must distinguish: a structured refusal, a
/// caller-validation answer (`invalid_field` 400), or an internal failure.
#[derive(Debug)]
pub enum CommitError {
  Refused(IngestFailure),
  Validation(String),
  Internal(PageError),
}

/// The transaction helper reports its own bookkeeping failures as
/// `rusqlite::Error`; they are internal failures of the commit path.
impl From<rusqlite::Error> for CommitError {
  fn from(err: rusqlite::Error) -> Self {
    CommitError::Internal(PageError::from(err))
  }
}

pub(super) fn map_commit_page_error(err: PageError) -> CommitError {
  match err {
    PageError::Hierarchy { .. } => CommitError::Refused(IngestFailure::reject(
      IngestRejectionReason::ParentNotFound,
      404,
      "Parent page not found",
    )),
    PageError::VersionConflict { .. } => CommitError::Refused(IngestFailure::reject(
      IngestRejectionReason::VersionConflict,
      409,
      "That page changed since you opened it. Reload it and try again.",
    )),
    PageError::Validation(message) => CommitError::Validation(message),
    PageError::PageValidation(message) => CommitError::Refused(IngestFailure::reject(
      IngestRejectionReason::ConversionFailed,
      422,
      message,
    )),
    other => CommitError::Internal(other),
  }
}

pub(super) fn append_attachment_reference(
  stored_content: &str,
  attachment_id: &str,
  display_name: &str,
) -> String {
  let url = format!("/api/attachments/{attachment_id}");
  match parse_stored_json(stored_content) {
    // A stored rich document is an array of blocks: append one paragraph
    // block holding the reference and re-serialise. `parse_stored_json` is
    // the iterative parser, so a document nested past serde_json's 128-level
    // recursion limit still parses and is preserved, never corrupted by the
    // raw-Markdown fallback below.
    Some(serde_json::Value::Array(mut blocks)) => {
      blocks.push(serde_json::json!({
          "type": "paragraph",
          "content": [
              {
                  "type": "link",
                  "href": url,
                  "content": [{ "type": "text", "text": display_name, "styles": {} }]
              }
          ]
      }));
      let document = serde_json::Value::Array(blocks);
      let rendered = document.to_string();
      // Iterative release: a plain drop of a very deep tree recurses.
      release_stored_json(document);
      rendered
    }
    // Valid JSON that is not a block array (Markdown/HTML wrappers, a stray
    // object): keep Bun's raw-text fallback, releasing the discarded parse.
    Some(other) => {
      release_stored_json(other);
      format!("{stored_content}\n\n[{display_name}]({url})\n")
    }
    // Malformed stored content: the unchanged fallback.
    None => format!("{stored_content}\n\n[{display_name}]({url})\n"),
  }
}

/// Writes one prepared import inside the caller's transaction
/// (`commitPreparedImportCore`, `ingest-file.ts:519-632`). Throws on failure so
/// the caller rolls back; no `BEGIN` here.
pub fn commit_prepared_import_core(
  conn: &mut rusqlite::Connection,
  prepared: &PreparedImport,
) -> Result<CommittedImport, CommitError> {
  attachments_repo::insert_attachment_core(
    conn,
    &attachments_repo::NewAttachment {
      id: prepared.attachment.id.clone(),
      mime_type: prepared.attachment.mime_type.clone(),
      byte_size: prepared.attachment.byte_size,
      kind: prepared.attachment.kind.clone(),
      extracted_text: prepared.attachment.extracted_text.clone(),
      original_name: Some(prepared.attachment.original_name.clone()),
      checksum: Some(prepared.attachment.checksum.clone()),
      data: Some(prepared.attachment.data.clone()),
      deleted_at: None,
    },
  )
  .map_err(|err| CommitError::Internal(page_error_from_attachment(err)))?;

  if let Some(page) = &prepared.page {
    let provenance = prepared.provenance.as_ref().ok_or_else(|| {
      CommitError::Internal(PageError::Validation(
        "Invariant: page requested without a provenance descriptor".to_string(),
      ))
    })?;
    for image in &prepared.images {
      attachments_repo::insert_attachment_core(
        conn,
        &attachments_repo::NewAttachment {
          id: image.id.clone(),
          mime_type: image.mime_type.clone(),
          byte_size: image.byte_size,
          kind: "image".to_string(),
          extracted_text: None,
          original_name: Some(image.original_name.clone()),
          checksum: Some(image.checksum.clone()),
          data: Some(image.data.clone()),
          deleted_at: None,
        },
      )
      .map_err(|err| CommitError::Internal(page_error_from_attachment(err)))?;
    }
    let created = create_page_core(
      conn,
      &page.id,
      &CreatePageInput {
        title: page.title.clone(),
        page_type: page.page_type,
        content: page.content.clone(),
        parent_id: page.parent_id.clone(),
        icon: page.icon,
        color: page.color,
        template_id: None,
        is_template: None,
        is_snippet: None,
      },
    )
    .map_err(map_commit_page_error)?;
    let _ = created;
    attachments_repo::insert_import_source_core(
      conn,
      &attachments_repo::NewImportSource {
        id: provenance.id.clone(),
        page_id: page.id.clone(),
        attachment_id: prepared.attachment.id.clone(),
        source_kind: provenance.source_kind.clone(),
        original_name: provenance.original_name.clone(),
        byte_size: provenance.byte_size,
        checksum: provenance.checksum.clone(),
        mime_type: provenance.mime_type.clone(),
      },
    )
    .map_err(|err| CommitError::Internal(page_error_from_attachment(err)))?;
  }

  if let Some(attach) = &prepared.attach_to_page {
    let target = get_page_core(conn, &attach.page_id)
      .map_err(map_commit_page_error)?
      .ok_or_else(|| {
        CommitError::Refused(IngestFailure::reject(
          IngestRejectionReason::ParentNotFound,
          404,
          "Parent page not found",
        ))
      })?;
    if target.page_type != PageType::Rich && target.page_type != PageType::Markdown {
      return Err(CommitError::Validation(
        "Attachments can only be added to notes and Markdown pages.".to_string(),
      ));
    }
    // The page's own searchable text plus the text of every document it
    // already references, recomputed from the stored content through the one
    // shared extractor rather than read back from `search_index` (which can
    // be stale).
    let before_search_content =
      search_content_for_page_core(conn, &target.page_type, &target.content)
        .map_err(map_commit_page_error)?;
    let new_content = append_attachment_reference(
      &target.content,
      &prepared.attachment.id,
      &prepared.attachment.original_name,
    );
    // The attachment was inserted at the top of this same transaction, so the
    // reference in the new content resolves and its extracted text joins the
    // composed row, which applies the shared 200,000-unit combined cap.
    let search_content = search_content_for_page_core(conn, &target.page_type, &new_content)
      .map_err(map_commit_page_error)?;
    let before_revision_id = capture_revision_core(
      conn,
      &target,
      &before_search_content,
      RevisionCaptureKind::BeforeUpdate,
      RecoveryActor::LocalClient,
      None,
      None,
    )
    .map_err(map_commit_page_error)?;
    let updated = update_page_core(
      conn,
      &target.id,
      &UpdatePageCoreFields {
        content: Some(new_content),
        search_content: Some(search_content),
        version: attach.expected_version,
        ..Default::default()
      },
    )
    .map_err(map_commit_page_error)?;
    if updated.is_none() {
      return Err(CommitError::Refused(IngestFailure::reject(
        IngestRejectionReason::ParentNotFound,
        404,
        "Parent page not found",
      )));
    }
    log_operation_core(
      conn,
      OperationKind::PageUpdate,
      Some(&target.id),
      Some(&before_revision_id),
      RecoveryActor::LocalClient,
    )
    .map_err(map_commit_page_error)?;
  }

  Ok(CommittedImport {
    page_id: prepared.page.as_ref().map(|page| page.id.clone()),
    attachment_id: prepared.attachment.id.clone(),
    mime_type: prepared.mime_type.clone(),
    byte_size: prepared.byte_size,
    warnings: prepared.warnings.clone(),
  })
}

pub(super) fn page_error_from_attachment(
  err: crate::features::attachments::models::AttachmentError,
) -> PageError {
  match err {
    crate::features::attachments::models::AttachmentError::Database(core) => {
      PageError::Database(core)
    }
  }
}

/// `BEGIN IMMEDIATE`, run `f`, `COMMIT` on success, `ROLLBACK` on any
/// failure or panic: the one shared helper in [`crate::core::db`], keeping
/// the richer [`CommitError`] (refusal / validation / internal) intact.
pub(super) fn with_commit_tx<T>(
  conn: &mut rusqlite::Connection,
  f: impl FnOnce(&mut rusqlite::Connection) -> Result<T, CommitError>,
) -> Result<T, CommitError> {
  crate::core::db::with_immediate_tx(conn, f)
}

/// Commits one prepared import in a single transaction
/// (`commitPreparedImport`).
pub async fn commit_prepared_import(
  worker: &DbWorker,
  prepared: PreparedImport,
) -> Result<CommittedImport, CommitError> {
  worker
    .submit(move |conn| {
      Ok::<_, crate::core::error::CoreError>(with_commit_tx(conn, |c| {
        commit_prepared_import_core(c, &prepared)
      }))
    })
    .await
    .map_err(|err| CommitError::Internal(PageError::Database(err)))?
}

/// Commits every prepared import in ONE transaction
/// (`commitPreparedImports`): the confirm path. Any failure rolls the whole
/// set back, so no partial import is ever observable.
pub async fn commit_prepared_imports(
  worker: &DbWorker,
  prepareds: Vec<PreparedImport>,
) -> Result<Vec<CommittedImport>, CommitError> {
  worker
    .submit(move |conn| {
      Ok::<_, crate::core::error::CoreError>(with_commit_tx(conn, |c| {
        let mut committed = Vec::with_capacity(prepareds.len());
        for prepared in &prepareds {
          committed.push(commit_prepared_import_core(c, prepared)?);
        }
        Ok(committed)
      }))
    })
    .await
    .map_err(|err| CommitError::Internal(PageError::Database(err)))?
}

#[cfg(test)]
mod tests {
  use super::*;

  /// The shared helper's contract that the manual copy lacked: a panic
  /// inside the commit closure rolls back and leaves the connection out of
  /// the transaction, so the next job on the single writer still works.
  #[test]
  fn a_panicking_commit_rolls_back_and_leaves_the_connection_usable() {
    let mut conn = rusqlite::Connection::open_in_memory().expect("open");
    conn
      .execute_batch("CREATE TABLE t (v INTEGER)")
      .expect("schema");
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      with_commit_tx(&mut conn, |c| -> Result<(), CommitError> {
        c.execute("INSERT INTO t (v) VALUES (1)", [])
          .map_err(CommitError::from)?;
        panic!("boom");
      })
    }));
    assert!(outcome.is_err());
    let count: i64 = conn
      .query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0))
      .expect("count");
    assert_eq!(count, 0, "the panicking transaction rolled back");
    conn
      .execute("INSERT INTO t (v) VALUES (2)", [])
      .expect("write after rollback");
    let count: i64 = conn
      .query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0))
      .expect("count");
    assert_eq!(count, 1);
  }

  // -------------------------------------------------------------------------
  // append_attachment_reference: stored-JSON parsing without depth corruption
  // -------------------------------------------------------------------------

  /// A stored rich document (block array) nested `depth` levels through
  /// `children`, one block per level.
  fn deep_rich_document(depth: usize) -> String {
    let mut doc = String::from("[");
    for _ in 0..depth {
      doc.push_str(r#"{"type":"paragraph","content":[],"children":["#);
    }
    doc.push_str(r#"{"type":"paragraph","content":[]}"#);
    for _ in 0..depth {
      doc.push_str("]}");
    }
    doc.push(']');
    doc
  }

  #[test]
  fn append_attachment_reference_preserves_deep_rich_documents() {
    let stored = deep_rich_document(160);
    // The bug: serde_json's recursive parser refuses past its 128-level
    // limit, which used to send a deep document down the raw-Markdown
    // fallback and corrupt it.
    assert!(serde_json::from_str::<serde_json::Value>(&stored).is_err());

    let appended = append_attachment_reference(&stored, "att-deep", "deep.pdf");
    assert!(
      !appended.contains("[deep.pdf](/api/attachments/att-deep)"),
      "a deep rich document must never take the raw-Markdown fallback"
    );
    let parsed = parse_stored_json(&appended).expect("appended document is valid JSON");
    let original = parse_stored_json(&stored).expect("original parses");
    let blocks = parsed.as_array().expect("block array");
    assert_eq!(blocks.len(), 2);
    assert_eq!(
      &blocks[0],
      &original.as_array().expect("original block array")[0],
      "the original deep tree is preserved block for block"
    );
    assert_eq!(
      blocks[1]["content"][0]["href"],
      serde_json::json!("/api/attachments/att-deep")
    );
    release_stored_json(parsed);
    release_stored_json(original);
  }

  #[test]
  fn append_attachment_reference_keeps_the_fallback_for_malformed_or_non_array_content() {
    let url = "/api/attachments/att-1";
    for stored in [
      "not json at all",
      "[{]",
      "",
      r#"{"version":1,"markdown":"x"}"#,
    ] {
      assert_eq!(
        append_attachment_reference(stored, "att-1", "n.txt"),
        format!("{stored}\n\n[n.txt]({url})\n"),
        "stored: {stored:?}"
      );
    }
    // Valid JSON that is not a block array is discarded through the
    // iterative release; deep nesting must not overflow on that discard.
    let deep_object = format!("{{\"blocks\":{}{}}}", "[".repeat(160), "]".repeat(160));
    assert_eq!(
      append_attachment_reference(&deep_object, "att-1", "n.txt"),
      format!("{deep_object}\n\n[n.txt]({url})\n")
    );
  }

  // -------------------------------------------------------------------------
  // attach_to_page: one shared search computation, combined cap preserved
  // -------------------------------------------------------------------------

  /// A migrated in-memory database plus the attachments directory the
  /// migration run takes (nothing is written to it for a fresh database).
  fn migrated_connection() -> (rusqlite::Connection, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("rtwiki-commit-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp attachments dir");
    let mut conn = rusqlite::Connection::open_in_memory().expect("open");
    crate::core::db::run_migrations(&mut conn, &dir, &crate::core::logging::ConsoleLogger)
      .expect("migrations");
    (conn, dir)
  }

  fn prepared_attach(
    attachment_id: &str,
    page_id: &str,
    expected_version: i64,
    extracted_text: &str,
  ) -> PreparedImport {
    PreparedImport {
      attachment: crate::features::import::models::PreparedAttachment {
        id: attachment_id.to_string(),
        mime_type: "text/plain".to_string(),
        byte_size: 5,
        kind: "document".to_string(),
        extracted_text: Some(extracted_text.to_string()),
        original_name: "notes.txt".to_string(),
        checksum: "checksum".to_string(),
        data: bytes::Bytes::from_static(b"hello"),
      },
      page: None,
      attach_to_page: Some(crate::features::import::models::AttachToPage {
        page_id: page_id.to_string(),
        expected_version,
      }),
      detected_format: None,
      intent: None,
      markdown: None,
      images: Vec::new(),
      provenance: None,
      warnings: Vec::new(),
      mime_type: "text/plain".to_string(),
      byte_size: 5,
    }
  }

  #[test]
  fn attach_to_page_recomputes_the_search_row_and_enforces_the_combined_cap() {
    let (mut conn, dir) = migrated_connection();
    let page_id = "page-attach-target";
    let page_text = "a".repeat(150_000);
    let stored_page = format!(
      r#"[{{"type":"paragraph","content":[{{"type":"text","text":"{page_text}","styles":{{}}}}]}}]"#
    );
    crate::features::pages::repo::create_page_core(
      &mut conn,
      &crate::features::pages::repo::CreatePageCoreArgs {
        id: page_id.to_string(),
        title: "Target".to_string(),
        page_type: PageType::Rich,
        content: stored_page.clone(),
        // Deliberately stale: the attach path must recompute, not read this.
        search_content: "stale-index".to_string(),
        parent_id: None,
        position: 0,
        icon: None,
        color: None,
        is_template: false,
        is_snippet: false,
      },
    )
    .expect("create page");

    let attachment_text = "b".repeat(150_000);
    let prepared = prepared_attach("att-1", page_id, 1, &attachment_text);
    let committed = with_commit_tx(&mut conn, |c| commit_prepared_import_core(c, &prepared))
      .expect("commit attach");
    assert!(committed.page_id.is_none());

    let page = get_page_core(&mut conn, page_id)
      .expect("read page")
      .expect("page exists");
    let parsed = parse_stored_json(&page.content).expect("still valid rich JSON");
    let blocks = parsed.as_array().expect("blocks");
    assert_eq!(blocks.len(), 2);
    assert_eq!(
      blocks[1]["content"][0]["href"],
      serde_json::json!("/api/attachments/att-1")
    );
    release_stored_json(parsed);

    // `before_search_content` is recomputed from the old content, never
    // read back from the stale index row.
    let before =
      search_content_for_page_core(&mut conn, &PageType::Rich, &stored_page).expect("before");
    assert_ne!(before, "stale-index");

    // The stored row equals the one shared computation over the new content,
    // and the 200,000-unit combined cap is preserved.
    let expected =
      search_content_for_page_core(&mut conn, &PageType::Rich, &page.content).expect("expected");
    let stored: String = conn
      .query_row(
        "SELECT content FROM search_index WHERE page_id = ?",
        rusqlite::params![page_id],
        |row| row.get(0),
      )
      .expect("search row");
    assert_eq!(stored, expected);
    assert_eq!(
      crate::features::pages::models::utf16_len(&stored),
      crate::features::pages::SEARCH_INDEX_MAX_CHARS
    );

    // Revision/log rows for the attach branch are unchanged: one
    // before_update snapshot holding the recomputed pre-update text, and
    // one page.update operation linked to it.
    let (revision_id, kind, revision_search, revision_content): (
      String,
      String,
      Option<String>,
      String,
    ) = conn
      .query_row(
        "SELECT id, capture_kind, search_content, content FROM page_revisions",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
      )
      .expect("revision row");
    assert_eq!(kind, "before_update");
    assert_eq!(revision_search.as_deref(), Some(before.as_str()));
    assert_eq!(revision_content, stored_page);
    let (operation_kind, target, before_revision, actor, status, after_revision): (
      String,
      String,
      Option<String>,
      Option<String>,
      String,
      Option<String>,
    ) = conn
      .query_row(
        "SELECT operation_kind, target_page_id, before_revision_id, actor, status, \
         after_revision_id FROM operation_log",
        [],
        |row| {
          Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
          ))
        },
      )
      .expect("operation row");
    assert_eq!(operation_kind, "page.update");
    assert_eq!(target, page_id);
    assert_eq!(before_revision.as_deref(), Some(revision_id.as_str()));
    assert_eq!(actor.as_deref(), Some("local-client"));
    assert_eq!(status, "committed");
    assert_eq!(after_revision, None);
    let revision_count: i64 = conn
      .query_row("SELECT COUNT(*) FROM page_revisions", [], |row| row.get(0))
      .expect("revision count");
    assert_eq!(revision_count, 1);
    let operation_count: i64 = conn
      .query_row("SELECT COUNT(*) FROM operation_log", [], |row| row.get(0))
      .expect("operation count");
    assert_eq!(operation_count, 1);
    std::fs::remove_dir_all(&dir).ok();
  }
}
