//! Schedule slice (plan §2.2 `features/schedule/`): `models`
//! (canonical types/inputs), `repo` (parameterised SQL cores),
//! `presets` (the built-in preset constants), `service` (business
//! rules incl. transactional preset apply) and `routes` (Phase 5
//! Round A HTTP handlers for `/api/schedule/*`).

pub mod models;
pub mod presets;
pub mod repo;
pub mod routes;
pub mod service;
pub mod snapshot;

pub use models::{
  default_period_notifications, default_reminder_notifications, PeriodNotificationPrefs,
  PeriodTemplate, PresetApplyMode, PresetSource, RecurrenceKind, Reminder, ReminderInput,
  ReminderNotificationPrefs, ReminderTemplate, ScheduleEntry, ScheduleEntryInput, ScheduleError,
  SchedulePreset, SchedulePresetData, ScheduleResult, SCHEDULE_COLORS,
};
pub use presets::{builtin_presets, get_builtin_preset};
pub use routes::{presets_router, schedule_router};
pub use service::apply_preset;
pub use snapshot::{
  create_pre_preset_snapshot, prune_pre_preset_snapshots, PRE_PRESET_SNAPSHOT_KEEP,
  SNAPSHOT_FAILED_MESSAGE,
};
