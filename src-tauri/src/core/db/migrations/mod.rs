//! Migration runner and authoritative registry for RTWiki's SQLite schema.
//!
//! [`MIGRATIONS`] is the single authoritative ordered migration registry.
//! `apply_migration` wraps each pending migration in `BEGIN IMMEDIATE ... COMMIT`,
//! creates `_migrations` if absent, proves the migration name against the
//! ordered registry ([`registry::record_required`]), records the name only when
//! the migration commits, and rolls back + logs + propagates on any error.
//!
//! Both [`MIGRATIONS`] and [`MIGRATION_NAMES`] are readable before any
//! migration runs (cold start, admission, backup validation, restore
//! verification), so the registry, historical reference schemas, and the
//! applied database cannot drift apart.

mod registry;
mod runner;
mod schema;

use crate::core::error::Result;
use rusqlite::Connection;

/// Function signature for one transactional migration step.
pub type MigrationFn = fn(&mut Connection) -> Result<()>;

/// One entry in the authoritative ordered migration registry.
#[derive(Clone, Copy)]
pub struct MigrationDef {
  pub name: &'static str,
  pub up: MigrationFn,
}

/// The one authoritative ordered migration registry.
pub const MIGRATIONS: &[MigrationDef] = &[
  MigrationDef {
    name: "001_initial",
    up: runner::apply_001_initial,
  },
  MigrationDef {
    name: "002_page_preview",
    up: runner::apply_002_page_preview,
  },
];

/// Ordered migration names matching [`MIGRATIONS`] 1-for-1 (verified at compile time).
pub const MIGRATION_NAMES: &[&str] = &["001_initial", "002_page_preview"];

const _: () = {
  assert!(
    MIGRATIONS.len() == MIGRATION_NAMES.len(),
    "MIGRATION_NAMES must match MIGRATIONS length"
  );
  let mut i = 0;
  while i < MIGRATIONS.len() {
    let a = MIGRATIONS[i].name.as_bytes();
    let b = MIGRATION_NAMES[i].as_bytes();
    assert!(
      a.len() == b.len(),
      "MIGRATION_NAMES entry must match MIGRATIONS[i].name"
    );
    let mut j = 0;
    while j < a.len() {
      assert!(
        a[j] == b[j],
        "MIGRATION_NAMES entry must match MIGRATIONS[i].name"
      );
      j += 1;
    }
    i += 1;
  }
};

pub use registry::{classify_migration_history, required_migration_names, MigrationHistoryStatus};
pub use runner::{run_migrations, run_migrations_up_to, run_migrations_with};
pub use schema::{
  check_against_reference, check_against_reference_for_history, check_against_reference_with,
  reference_schema, reference_schema_for_history, reference_schema_for_migrations, ReferenceSchema,
  SchemaMismatch,
};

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
