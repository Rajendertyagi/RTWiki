//! Schedule storage cores (Phase 5 Round A) — port of
//! `src/server/repositories/schedule-repository.ts`.
//!
//! Parameterised SQL only, over the caller's connection; the service
//! owns transaction boundaries (`BEGIN IMMEDIATE` for preset apply,
//! exactly as Bun's `applyPreset`). Row mapping preserves Bun's
//! falsy rules: empty strings read as null (`|| null`), a missing
//! `enabled` reads as 1, and unparseable JSON notification/weekday
//! columns fall back to the defaults (`parseNotifications`).

mod common;
mod entries;
mod presets;
mod reminders;

pub use entries::{
  bulk_insert_schedule_entries, delete_all_schedule_entries, delete_schedule_entry,
  get_schedule_entry, insert_schedule_entry, list_schedule_entries, update_schedule_entry,
};
pub use presets::{
  delete_custom_preset, get_custom_preset, insert_custom_preset, list_custom_presets,
  update_custom_preset,
};
pub use reminders::{
  bulk_insert_reminders, delete_all_reminders, delete_reminder, get_reminder, insert_reminder,
  list_reminders, update_reminder,
};

pub(crate) use common::{run, with_immediate_tx};
