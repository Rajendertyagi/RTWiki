//! Committing prepared imports: one descriptor or a whole set, inside one
//! immediate transaction.

use crate::core::db::DbWorker;
use crate::features::attachments::repo as attachments_repo;
use crate::features::import::models::{
    CommittedImport, IngestFailure, IngestRejectionReason, PreparedImport,
};
use crate::features::pages::models::{
    CreatePageInput, PageError, PageType, RecoveryActor, RevisionCaptureKind,
};
use crate::features::pages::models::OperationKind;
use crate::features::pages::repo::{get_page_core, update_page_core, UpdatePageCoreFields};
use crate::features::pages::service::{
    capture_revision_core, create_page_core, log_operation_core,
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

pub(super) fn append_attachment_reference(stored_content: &str, attachment_id: &str, display_name: &str) -> String {
    let url = format!("/api/attachments/{attachment_id}");
    let parsed: Option<serde_json::Value> = serde_json::from_str(stored_content).ok();
    if let Some(serde_json::Value::Array(mut blocks)) = parsed {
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
        return serde_json::Value::Array(blocks).to_string();
    }
    format!("{stored_content}\n\n[{display_name}]({url})\n")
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
        let new_content = append_attachment_reference(
            &target.content,
            &prepared.attachment.id,
            &prepared.attachment.original_name,
        );
        // Keep the existing searchable text and add the new document's text.
        let before_search_content: String = conn
            .query_row(
                "SELECT content FROM search_index WHERE page_id = ?",
                rusqlite::params![target.id],
                |row| row.get(0),
            )
            .unwrap_or_default();
        let search_content = [before_search_content.as_str(), prepared.attachment.extracted_text.as_deref().unwrap_or("")]
            .iter()
            .filter(|part| !part.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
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

pub(super) fn page_error_from_attachment(err: crate::features::attachments::models::AttachmentError) -> PageError {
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
        conn.execute_batch("CREATE TABLE t (v INTEGER)")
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
        conn.execute("INSERT INTO t (v) VALUES (2)", [])
            .expect("write after rollback");
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0))
            .expect("count");
        assert_eq!(count, 1);
    }
}
