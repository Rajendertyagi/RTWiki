use super::*;

/// Milliseconds per day (`MS_PER_DAY` in Bun's service).
pub(super) const MS_PER_DAY: i64 = 24 * 60 * 60 * 1000;

/// The single warning text for a lossy conversion
/// (`CONVERSION_LOSSY_WARNING`).
pub const CONVERSION_LOSSY_WARNING: &str = "This conversion keeps the original as a revision you can restore. Some formatting or file data is not carried into the new type.";

/// Largest HTML document in UTF-8 bytes (`MAX_HTML_BYTES`).
pub(super) const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;

/// Resolves the recovery actor: omitted means the local client. Bun
/// validates the string against the closed set and throws
/// `PageValidationError('Invalid recovery actor')`; the Rust type makes
/// an invalid actor unrepresentable, so resolution cannot fail here.
pub(super) fn resolve_actor(actor: Option<RecoveryActor>) -> RecoveryActor {
  actor.unwrap_or(RecoveryActor::LocalClient)
}

/// Whether a captured revision has aged out of the retention window:
/// `Date.parse(capturedAt) < Date.now() - RECOVERY_RETENTION_DAYS days`.
/// An unparseable timestamp is `NaN` in JS, and `NaN < x` is false, so
/// it reads as not expired — preserved.
pub(super) fn is_expired(captured_at: &str) -> bool {
  let Ok(captured) = chrono::DateTime::parse_from_rfc3339(captured_at) else {
    return false;
  };
  let cutoff_ms = chrono::Utc::now().timestamp_millis() - RECOVERY_RETENTION_DAYS * MS_PER_DAY;
  captured.timestamp_millis() < cutoff_ms
}

pub(super) fn page_validation(message: impl Into<String>) -> PageError {
  PageError::PageValidation(message.into())
}

// ---------------------------------------------------------------------------
// Attachment references (Bun `attachment-references.ts`, service part)
// ---------------------------------------------------------------------------
