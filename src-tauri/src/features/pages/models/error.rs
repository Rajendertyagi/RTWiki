use super::*;

/// Service-layer error type for the pages slice (Phase 3 task 11).
///
/// Bun raises distinct classes (`HierarchyError`, `UnknownPageTypeError`,
/// `UnknownNoteIdentityError`, `PageVersionConflictError`, plus Zod
/// validation failures at the route); this enum is their single Rust
/// counterpart. `rusqlite` errors never surface directly: they arrive
/// wrapped in [`crate::core::error::CoreError`] under
/// [`PageError::Database`]. Phase 4 maps these variants to HTTP status
/// and JSON; the `Hierarchy` status codes (400/404/500) are preserved
/// verbatim from Bun so that mapping needs no second table.
#[derive(Debug, Error)]
pub enum PageError {
  /// A DTO violated a schema rule (title length, UUID shape, version
  /// floor, batch size, move position). Carries a human-readable reason.
  #[error("validation failed: {0}")]
  Validation(String),

  /// `getPageOrThrow` found no living page. Bun throws
  /// `Error("Page not found: <id>")`; the message is preserved.
  #[error("Page not found: {0}")]
  NotFound(String),

  /// A page type outside the shared union was supplied. Bun:
  /// `UnknownPageTypeError` with message `Unknown page type`.
  #[error("Unknown page type")]
  UnknownPageType(String),

  /// An icon/colour outside the shared allowlist was supplied. Bun:
  /// `UnknownNoteIdentityError` with message `Unknown note icon or colour`.
  #[error("Unknown note icon or colour")]
  UnknownNoteIdentity(String),

  /// Optimistic-lock rejection: the writer's expected version no longer
  /// matches the stored row. Bun: `PageVersionConflictError` (409 at the
  /// route). The message format is preserved verbatim.
  #[error("Page version conflict: write expected version {expected}, stored version is {actual}")]
  VersionConflict {
    /// The version the writer read.
    expected: i64,
    /// The version currently stored.
    actual: i64,
  },

  /// Hierarchy-rule violation raised inside a repository transaction.
  /// `status` is Bun's literal 400 | 404 | 500.
  #[error("{message}")]
  Hierarchy {
    /// Bun's exact message (e.g. `Cannot move a page into itself`).
    message: String,
    /// HTTP status the route layer answers (400, 404 or 500).
    status: u16,
  },

  /// The retention prune would leave an operation referencing a deleted
  /// revision. Bun throws `Error('Recovery prune would leave dangling
  /// revision references')` and the caller rolls the whole pass back.
  #[error("Recovery prune would leave dangling revision references")]
  PruneDanglingReferences,

  /// Bun `PageValidationError`: submitted content violates the canonical
  /// format for its page type, a template is unavailable, a conversion
  /// pair does not exist, or a recovery value is invalid (400 at the
  /// route). The message is preserved verbatim from Bun.
  #[error("{0}")]
  PageValidation(String),

  /// Bun `RecoveryDataExpiredError` (410 `recovery_data_expired` at the
  /// route): an undo targets a revision that no longer exists or has
  /// aged out of the retention window. No mutation has happened when
  /// this is raised.
  #[error("This change is too old to undo.")]
  RecoveryDataExpired,

  /// Targeted diagram edit addressed a diagram that does not exist
  /// (Bun `updateDiagramSource` reason `not_found`; 404 at the route).
  #[error("Diagram not found")]
  DiagramNotFound,

  /// Stored page content is malformed for diagram extraction/edit
  /// (Bun reason `malformed`; 422 at the route). Message preserved.
  #[error("{0}")]
  DiagramMalformed(String),

  /// Any core/database failure (SQLite, worker shutdown, …), wrapped so
  /// `rusqlite` types never leak as the public error type. The detail is
  /// kept as the error's `source` for logs/diagnostics only: `Display`
  /// is the stable user-facing message, so SQLite text cannot cross the
  /// service boundary through `to_string()`.
  #[error("Internal server error")]
  Database(#[from] crate::core::error::CoreError),
}

impl From<rusqlite::Error> for PageError {
  fn from(err: rusqlite::Error) -> Self {
    PageError::Database(crate::core::error::CoreError::Database(err))
  }
}

/// Result alias for pages-slice operations.
pub type PageResult<T> = std::result::Result<T, PageError>;

// ---------------------------------------------------------------------------
// String-length helpers (JavaScript semantics)
// ---------------------------------------------------------------------------
