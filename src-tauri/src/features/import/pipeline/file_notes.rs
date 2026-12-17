//! File Note revision replacement and the one-shot ingest entry point.

use crate::core::db::DbWorker;
use crate::features::attachments::repo as attachments_repo;
use crate::features::import::models::{
    CommittedImport, IngestDependencies, IngestFailure, IngestFileInput, IngestRejectionReason,
    PreparedImport,
};
use crate::features::pages::models::{
    OperationKind, PageError, PageType, RecoveryActor, RevisionCaptureKind,
};
use crate::features::pages::repo::{get_page_core, update_page_core, UpdatePageCoreFields};
use crate::features::pages::service::{
    capture_revision_core, log_operation_core, search_content_for_page_core,
};

use super::commit::{
    commit_prepared_import, page_error_from_attachment, with_commit_tx, CommitError,
};
use super::content::serialize_file_content;
use super::prepare::prepare_import;

/// Caller-supplied fields of a File Note revision.
#[derive(Debug, Clone)]
pub struct FileNoteRevisionInput {
    pub page_id: String,
    pub expected_version: i64,
    pub display_name: String,
    /// Advisory client hint; byte detection is authoritative.
    pub detected_format: String,
}

/// Commits one File Note revision in a single transaction
/// (`replaceFileNoteAttachment`). The attachment, the before_update
/// revision, the CAS page write and the operation row commit together.
pub async fn replace_file_note_attachment(
    worker: &DbWorker,
    prepared: PreparedImport,
    input: FileNoteRevisionInput,
) -> Result<(crate::features::pages::models::Page, String), CommitError> {
    fn revision_error(err: PageError) -> CommitError {
        match err {
            PageError::VersionConflict { .. } => CommitError::Refused(IngestFailure::reject(
                IngestRejectionReason::VersionConflict,
                409,
                "That page changed since you opened it. Reload it and try again.",
            )),
            PageError::NotFound(_) => CommitError::Refused(IngestFailure::reject(
                IngestRejectionReason::ParentNotFound,
                404,
                "Document not found",
            )),
            PageError::Validation(message) => CommitError::Validation(message),
            other => CommitError::Internal(other),
        }
    }

    worker
        .submit(move |conn| {
            Ok::<_, crate::core::error::CoreError>(with_commit_tx(conn, |c| {
                attachments_repo::insert_attachment_core(
                    c,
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
                .map_err(page_error_from_attachment)
                .map_err(revision_error)?;

                let target = get_page_core(c, &input.page_id)
                    .map_err(revision_error)?
                    .ok_or_else(|| {
                        revision_error(PageError::NotFound(input.page_id.clone()))
                    })?;
                if target.page_type != PageType::File {
                    return Err(CommitError::Validation(
                        "A new revision can only be uploaded to a Document.".to_string(),
                    ));
                }
                let content = serialize_file_content(
                    &format!("/api/attachments/{}", prepared.attachment.id),
                    &input.display_name,
                    if prepared.attachment.mime_type.is_empty() {
                        &input.detected_format
                    } else {
                        &prepared.attachment.mime_type
                    },
                );
                let before_search_content =
                    search_content_for_page_core(c, &target.page_type, &target.content)
                        .map_err(revision_error)?;
                let search_content = search_content_for_page_core(c, &PageType::File, &content)
                    .map_err(revision_error)?;
                let before_revision_id = capture_revision_core(
                    c,
                    &target,
                    &before_search_content,
                    RevisionCaptureKind::BeforeUpdate,
                    RecoveryActor::LocalClient,
                    None,
                    None,
                )
                .map_err(revision_error)?;
                let updated = update_page_core(
                    c,
                    &target.id,
                    &UpdatePageCoreFields {
                        content: Some(content),
                        search_content: Some(search_content),
                        version: input.expected_version,
                        ..Default::default()
                    },
                )
                .map_err(revision_error)?
                .ok_or_else(|| revision_error(PageError::NotFound(target.id.clone())))?;
                log_operation_core(
                    c,
                    OperationKind::PageUpdate,
                    Some(&target.id),
                    Some(&before_revision_id),
                    RecoveryActor::LocalClient,
                )
                .map_err(revision_error)?;
                Ok((updated, prepared.attachment.id.clone()))
            }))
        })
        .await
        .map_err(|err| CommitError::Internal(PageError::Database(err)))?
}

/// Prepare, then commit one file (`ingestFile`).
pub async fn ingest_file(
    worker: &DbWorker,
    input: IngestFileInput,
    deps: &IngestDependencies,
) -> Result<CommittedImport, CommitError> {
    let prepared = prepare_import(&input, deps)
        .await
        .map_err(CommitError::Refused)?;
    commit_prepared_import(worker, prepared).await
}
