//! Migration runner for the RTWiki SQLite baseline schema (`001_initial`).
//!
//! `apply_migration` wraps each migration in `BEGIN IMMEDIATE ... COMMIT`,
//! creates `_migrations` if absent, proves the migration name against the
//! authoritative [`MIGRATION_NAMES`] list in order
//! ([`registry::record_required`]), records the name only when the migration
//! commits, and rolls back + logs + propagates on any error.
//!
//! The required list is [`MIGRATION_NAMES`], declared once and readable before
//! any migration runs (cold start, admission, backup validation, restore
//! verification), so the list and the applied schema cannot drift apart.

mod registry;
mod runner;
mod schema;

/// The one authoritative migration list, in application order. It is readable
/// before any migration runs (cold start, admission, backup validation, restore
/// verification), and the runner proves every call against it: a migration
/// applied out of order, duplicated, or skipped is a typed error rather than a
/// silently different schema.
pub const MIGRATION_NAMES: &[&str] = &["001_initial"];

pub use registry::required_migration_names;
pub use runner::run_migrations;
pub use schema::{check_against_reference, reference_schema, SchemaMismatch};

#[cfg(test)]
mod tests {
  use super::*;

  /// H1: the authoritative list is readable before any migration runs in this
  /// process - that is what admission, backup validation, and restore
  /// verification at cold start depend on. It is the same list the runner
  /// proves its calls against.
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
    let mut sorted = required.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), required.len(), "no duplicate migration names");
  }
}
