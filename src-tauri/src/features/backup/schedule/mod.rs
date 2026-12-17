//! Backup scheduling (Phase 8 Round A) — port of
//! `src/server/backup/schedule.ts` (`docs/BACKUP_PLAN.md` §8).
//!
//! The smallest shape that is honest about the fixed-slot model:
//!
//! - A periodic check plus a kickoff shortly after startup. Because each
//!   slot is one file that overwrites itself, catching up overwrites rather
//!   than accumulates, so a long startup delay costs nothing and a short
//!   interval buys no accuracy.
//! - A missed run is caught up exactly once. Three days closed produces one
//!   daily backup, not three: the other two would be byte-identical copies
//!   of the same database taken seconds apart, and there is nowhere to put
//!   them.
//! - Each slot keeps its own last-run timestamp, so enabling the monthly
//!   does not disturb the daily.
//! - An in-flight backup is never overlapped by the next check.
//!
//! Bun's scheduler is timer-driven (`setTimeout` + `setInterval`); here it
//! is two Tokio tasks cancelled by a [`CancellationToken`]. [`run_due`] is
//! exposed so tests can drive a run explicitly without waiting for a timer,
//! exactly as the Bun tests call `schedule.runDue()`.
//!
//! Lifecycle: [`start_backup_schedule`] is not called from Tauri startup in
//! Round A. Round B / Phase 9's lifecycle module starts it after the
//! database is open and stops it at the beginning of shutdown, as
//! `bootstrap.ts:545-560` does.

mod due;
mod runner;

pub use due::{due_slots, due_slots_from_settings};
pub use runner::{start_backup_schedule, BackupSchedule, BackupScheduleOptions};

#[cfg(test)]
mod tests;
