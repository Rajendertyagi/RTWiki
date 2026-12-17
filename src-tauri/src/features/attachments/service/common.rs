//! Shared actors, error conversion and the operation-log/response helpers.

use crate::features::attachments::models::{
  accepted_document_format_for, AttachmentError, AttachmentKind, AttachmentRecord,
  AttachmentResult,
};
use crate::core::error::CoreError;
use crate::features::pages::models::{
  OperationKind, OperationRecord, OperationStatus, PageError, RecoveryActor,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use uuid::Uuid;

/// Local-client actor for route-driven attachment operations
/// (`LOCAL_CLIENT_ACTOR`, `attachment-operations.ts:15`).
pub const LOCAL_CLIENT_ACTOR: RecoveryActor = RecoveryActor::LocalClient;
/// Startup-sweep actor (`SYSTEM_ACTOR`, `attachment-operations.ts:16`).
pub const SYSTEM_ACTOR: RecoveryActor = RecoveryActor::System;

impl From<PageError> for AttachmentError {
  fn from(err: PageError) -> Self {
    match err {
      PageError::Database(core) => AttachmentError::Database(core),
      other => AttachmentError::Database(CoreError::Config(other.to_string())),
    }
  }
}

/// Records one committed attachment recovery operation inside the
/// caller's transaction (`logAttachmentOperation`). Attachment
/// operations carry no revision references.
pub fn log_attachment_operation_core(
  conn: &mut Connection,
  kind: OperationKind,
  attachment_id: &str,
  actor: RecoveryActor,
) -> AttachmentResult<()> {
  crate::features::pages::repo::insert_operation_core(
    conn,
    &OperationRecord {
      id: Uuid::new_v4().to_string(),
      operation_kind: kind,
      target_page_id: None,
      target_attachment_id: Some(attachment_id.to_string()),
      before_revision_id: None,
      after_revision_id: None,
      actor: Some(actor),
      status: OperationStatus::Committed,
      created_at: crate::features::pages::repo::now_iso(),
    },
  )?;
  Ok(())
}

/// Bun `toResponse` (`attachment-routes.ts:797-815`): the metadata shape
/// the trash list and the restore route answer with. `deletedAt` is
/// null for a living attachment; set only for trashed rows.
pub fn to_response_value(record: &AttachmentRecord) -> Value {
  let signatureless = record.kind == AttachmentKind::Document
    && accepted_document_format_for(Some(&record.mime_type))
      .map(|format| format.signatureless)
      .unwrap_or(false);
  json!({
    "id": record.id,
    "url": format!("/api/attachments/{}", record.id),
    "mimeType": record.mime_type,
    "byteSize": record.byte_size,
    "kind": record.kind.as_str(),
    "signatureless": signatureless,
    "originalName": record.original_name,
    "deletedAt": record.deleted_at,
  })
}
