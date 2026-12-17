//! Service-layer error type for the attachments slice.

use thiserror::Error;

/// Service-layer error type for the attachments slice. Bun's attachment
/// routes catch nothing except the best-effort reindex, so every failure
/// here answers the generic 500 at the HTTP boundary; `rusqlite`
/// internals never surface.
#[derive(Debug, Error)]
pub enum AttachmentError {
  /// Any core/database failure (SQLite, worker shutdown, …).
  #[error(transparent)]
  Database(#[from] crate::core::error::CoreError),
}

impl From<rusqlite::Error> for AttachmentError {
  fn from(err: rusqlite::Error) -> Self {
    AttachmentError::Database(crate::core::error::CoreError::Database(err))
  }
}

/// Result alias for attachments-slice operations.
pub type AttachmentResult<T> = std::result::Result<T, AttachmentError>;
