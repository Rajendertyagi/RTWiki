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
//! The required list is *derived from the calls* (threaded through the
//! run as a local `Vec`), never a hand-written second list. It is
//! published once process-wide when a run completes, so
//! [`required_migration_names`] is empty before the first run and never
//! exposes a partial list.

mod attachment_bytes;
mod attachments;
mod registry;
mod runner;

pub use registry::required_migration_names;
pub use runner::run_migrations;
