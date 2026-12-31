//! Canonical schedule types and inputs (Phase 5 Round A).
//!
//! Faithful port of the shared TypeScript contracts:
//! - `src/shared/contracts/schedule.ts` (`ScheduleEntry`, `Reminder`,
//!   `SchedulePreset`, templates, notification prefs, apply source/mode)
//! - `src/shared/schemas/schedule.ts` (the Zod input shapes the routes
//!   validate against — field order and defaults live in `routes.rs`)
//! - notification defaults and colours from
//!   `src/shared/constants/index.ts:339-364`, defined once here.

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

/// Service-layer error type for the schedule slice. Bun raises
/// `ScheduleValidationError` for preset-resolution failures (unknown
/// built-in key, missing custom preset); the routes answer those 400
/// with the message and everything else with the generic 500.
#[derive(Debug, Error)]
pub enum ScheduleError {
  /// Submitted schedule data violates the canonical rules (Bun's
  /// `ScheduleValidationError`, `schedule-service.ts:22`).
  #[error("{0}")]
  Validation(String),
  /// A pre-replace recovery snapshot could not be created or verified, so
  /// the destructive replace was refused and the timetable is untouched.
  /// The payload is the underlying io/SQLite detail for the log only: the
  /// route always answers `SNAPSHOT_FAILED_MESSAGE`, which is user-facing
  /// and carries no path or SQLite text.
  #[error("{0}")]
  Snapshot(String),
  /// Any core/database failure, wrapped so rusqlite types never leak.
  #[error(transparent)]
  Database(#[from] crate::core::error::CoreError),
}

impl From<rusqlite::Error> for ScheduleError {
  fn from(err: rusqlite::Error) -> Self {
    ScheduleError::Database(crate::core::error::CoreError::Database(err))
  }
}

/// Result alias for schedule operations.
pub type ScheduleResult<T> = std::result::Result<T, ScheduleError>;

/// Allowed event colours (`SCHEDULE_COLORS`,
/// `src/shared/constants/index.ts:339-352`): Mantine theme colour keys.
pub const SCHEDULE_COLORS: [&str; 12] = [
  "blue", "grape", "violet", "indigo", "cyan", "teal", "green", "lime", "yellow", "orange", "red",
  "pink",
];

/// Per-period notification choices (`PeriodNotificationPrefs`,
/// `contracts/schedule.ts:4-12`). Stored as JSON on each entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PeriodNotificationPrefs {
  pub enabled: bool,
  /// Fire a notification when the period starts.
  pub start: bool,
  /// Fire a notification 5 minutes before the period starts.
  pub five_min_before: bool,
  /// Signed minute offsets from the period start.
  pub custom_offsets: Vec<i64>,
}

/// `DEFAULT_PERIOD_NOTIFICATIONS` (`constants/index.ts:354-359`).
pub fn default_period_notifications() -> PeriodNotificationPrefs {
  PeriodNotificationPrefs {
    enabled: true,
    start: true,
    five_min_before: true,
    custom_offsets: Vec::new(),
  }
}

/// Per-reminder notification choices (`ReminderNotificationPrefs`,
/// `contracts/schedule.ts:15-19`). Stored as JSON on each reminder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ReminderNotificationPrefs {
  pub enabled: bool,
  /// Signed minute offsets from the reminder due time.
  pub custom_offsets: Vec<i64>,
}

/// `DEFAULT_REMINDER_NOTIFICATIONS` (`constants/index.ts:361-364`).
pub fn default_reminder_notifications() -> ReminderNotificationPrefs {
  ReminderNotificationPrefs {
    enabled: true,
    custom_offsets: Vec::new(),
  }
}

/// Recurrence kind (`RecurrenceKind`, `contracts/schedule.ts:1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub enum RecurrenceKind {
  #[serde(rename = "weekly")]
  Weekly,
  #[serde(rename = "oneoff")]
  Oneoff,
}

impl RecurrenceKind {
  /// Every kind, in schema order.
  pub const ALL: [RecurrenceKind; 2] = [RecurrenceKind::Weekly, RecurrenceKind::Oneoff];

  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    match self {
      RecurrenceKind::Weekly => "weekly",
      RecurrenceKind::Oneoff => "oneoff",
    }
  }

  /// Exact-match parse; `None` outside the union.
  pub fn from_str_exact(value: &str) -> Option<RecurrenceKind> {
    RecurrenceKind::ALL
      .iter()
      .copied()
      .find(|k| k.as_str() == value)
  }
}

/// A recurring (weekly) or one-off (dated) study period
/// (`ScheduleEntry`, `contracts/schedule.ts:22-42`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleEntry {
  pub id: String,
  pub recurrence_kind: RecurrenceKind,
  pub title: String,
  /// Weekday indices (0=Sun..6=Sat) for weekly periods; null for one-off.
  pub weekdays: Option<Vec<i64>>,
  /// Date in YYYY-MM-DD for one-off periods; null for weekly.
  pub date: Option<String>,
  /// Start time in HH:mm.
  pub start_time: String,
  /// End time in HH:mm (must be after startTime).
  pub end_time: String,
  pub linked_page_id: Option<String>,
  pub category: Option<String>,
  pub color: Option<String>,
  pub notes: Option<String>,
  pub notifications: PeriodNotificationPrefs,
  pub enabled: bool,
  pub created_at: String,
  pub updated_at: String,
}

/// A one-off reminder (`Reminder`, `contracts/schedule.ts:45-56`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Reminder {
  pub id: String,
  pub title: String,
  /// Due date/time in local YYYY-MM-DDTHH:mm.
  pub due_datetime: String,
  pub linked_page_id: Option<String>,
  pub message: Option<String>,
  pub notifications: ReminderNotificationPrefs,
  pub enabled: bool,
  pub created_at: String,
  pub updated_at: String,
}

/// Template period carried inside a preset (`PeriodTemplate`,
/// `contracts/schedule.ts:59-71`). The optional fields are optional
/// in the stored JSON too: a template read from a preset row may omit
/// them, and applying it then takes the defaults, as Bun does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PeriodTemplate {
  pub title: String,
  pub recurrence_kind: RecurrenceKind,
  #[serde(default)]
  pub weekdays: Option<Vec<i64>>,
  #[serde(default)]
  pub date: Option<String>,
  pub start_time: String,
  pub end_time: String,
  #[serde(default)]
  #[ts(optional = nullable)]
  pub category: Option<String>,
  #[serde(default)]
  #[ts(optional = nullable)]
  pub color: Option<String>,
  #[serde(default)]
  #[ts(optional = nullable)]
  pub notes: Option<String>,
  #[serde(default)]
  #[ts(optional = nullable)]
  pub linked_page_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub notifications: Option<PeriodNotificationPrefs>,
}

/// Template reminder carried inside a preset (`ReminderTemplate`,
/// `contracts/schedule.ts:74-80`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ReminderTemplate {
  pub title: String,
  pub due_datetime: String,
  #[serde(default)]
  #[ts(optional = nullable)]
  pub linked_page_id: Option<String>,
  #[serde(default)]
  #[ts(optional = nullable)]
  pub message: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub notifications: Option<ReminderNotificationPrefs>,
}

/// The payload of a preset (`SchedulePresetData`,
/// `contracts/schedule.ts:82-85`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SchedulePresetData {
  pub periods: Vec<PeriodTemplate>,
  pub reminders: Vec<ReminderTemplate>,
}

impl Default for SchedulePresetData {
  /// The empty timetable (also the corrupt-row fallback, as Bun's
  /// `rowToPreset` parse fallback).
  fn default() -> Self {
    Self {
      periods: Vec::new(),
      reminders: Vec::new(),
    }
  }
}

/// A preset: either a built-in read-only constant or a user-created
/// one (`SchedulePreset`, `contracts/schedule.ts:88-95`). Built-ins
/// carry null timestamps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SchedulePreset {
  pub id: String,
  pub name: String,
  pub data: SchedulePresetData,
  pub builtin: bool,
  pub created_at: Option<String>,
  pub updated_at: Option<String>,
}

/// How a preset is applied (`PresetApplyMode`, `contracts/schedule.ts:117`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetApplyMode {
  Replace,
  Add,
}

impl PresetApplyMode {
  /// The wire string.
  pub fn as_str(&self) -> &'static str {
    match self {
      PresetApplyMode::Replace => "replace",
      PresetApplyMode::Add => "add",
    }
  }

  /// Exact-match parse; `None` outside the union.
  pub fn from_str_exact(value: &str) -> Option<PresetApplyMode> {
    match value {
      "replace" => Some(PresetApplyMode::Replace),
      "add" => Some(PresetApplyMode::Add),
      _ => None,
    }
  }
}

/// Identifies which preset to apply (`PresetSource`,
/// `contracts/schedule.ts:120`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresetSource {
  /// A built-in preset key (`builtin:blank`, …).
  Builtin { key: String },
  /// A custom preset id (UUID).
  Custom { id: String },
}

// ---------------------------------------------------------------------------
// Inputs (the Zod-parsed shapes the service consumes)
// ---------------------------------------------------------------------------

/// `ScheduleEntryInput` (`schemas/schedule.ts:92`): the complete
/// object the UI sends for create and for full-replace update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleEntryInput {
  pub recurrence_kind: RecurrenceKind,
  pub title: String,
  pub weekdays: Option<Vec<i64>>,
  pub date: Option<String>,
  pub start_time: String,
  pub end_time: String,
  pub linked_page_id: Option<String>,
  pub category: Option<String>,
  pub color: Option<String>,
  pub notes: Option<String>,
  pub notifications: PeriodNotificationPrefs,
}

/// `ReminderInput` (`schemas/schedule.ts:102`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReminderInput {
  pub title: String,
  pub due_datetime: String,
  pub linked_page_id: Option<String>,
  pub message: Option<String>,
  pub notifications: ReminderNotificationPrefs,
}
