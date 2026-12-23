//! Migration runner — semantic port of `src/server/database/migrations.ts`.
//!
//! All 17 migrations (001–017) are ported with their SQL preserved
//! verbatim where possible, including the two that run *outside*
//! `applyMigration`:
//!
//! - `007_attachment_blobs` / `008_drop_stored_name` via
//!   [`migrate_attachment_bytes_to_blobs`] / `drop_stored_name`, with
//!   stand-down semantics: an incomplete backfill logs and does not
//!   throw, `008` is recorded only when the drop commits, and
//!   `stored_name` is made nullable (values preserved) while pending so
//!   inserts that omit it succeed. No file is ever deleted.
//! - `011_signatureless_attachment_bytes` stands down (returns `false`)
//!   while `stored_name` still exists: `applyMigration` commits the
//!   idempotent work (`bytes_stored` ensured first) without recording
//!   the migration, so the next boot retries it.
//!
//! `applyMigration` itself: `BEGIN IMMEDIATE`, create `_migrations` if
//! absent, record the name in the run's local required list on **both**
//! paths (already-applied and newly applied), record only on completion,
//! stand-down commits without recording, error → `ROLLBACK` + log +
//! propagate.
//!
//! The required list is [`MIGRATION_NAMES`], declared once and readable
//! before any migration runs. The calls prove themselves against it in order
//! ([`registry::record_required`]), so the list and the applied schema cannot
//! drift apart silently.

mod attachment_bytes;
mod attachments;
mod registry;
mod runner;
mod schema;

/// The one authoritative migration list, in application order. It is readable
/// before any migration runs (cold start, backup validation, restore
/// verification), and the runner proves every call against it: a migration
/// applied out of order, or a listed one skipped, is a typed error rather than
/// a silently different schema.
pub const MIGRATION_NAMES: &[&str] = &[
  "001_create_pages",
  "002_add_page_type",
  "003_page_hierarchy",
  "004_page_links",
  "005_schedule",
  "006_attachments",
  "007_attachment_blobs",
  "008_drop_stored_name",
  "009_document_attachments",
  "010_mindmap_pages_to_diagram",
  "011_signatureless_attachment_bytes",
  "012_create_settings",
  "013_create_import_sources",
  "014_soft_delete_attachments",
  "015_recovery_data",
  "016_note_identity",
  "017_template_snippet_flags",
];

pub use registry::required_migration_names;
pub use runner::run_migrations;
pub use schema::{check_against_reference, reference_schema, SchemaMismatch};

#[cfg(test)]
mod tests {
  use super::*;

  /// H1: the authoritative list is readable before any migration runs in this
  /// process - that is what backup validation and restore verification at cold
  /// start depend on. It is the same list the runner proves its calls against.
  #[test]
  fn the_authoritative_migration_list_is_readable_without_a_run() {
    let required = required_migration_names();
    assert!(!required.is_empty(), "a cold start still knows the schema");
    assert_eq!(
      required,
      MIGRATION_NAMES
        .iter()
        .map(|name| (*name).to_string())
        .collect::<Vec<_>>()
    );
    // It is one list, not a second hand-maintained copy: every name is unique
    // and in application order.
    let mut sorted = required.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), required.len(), "no duplicate migration names");
  }
}
