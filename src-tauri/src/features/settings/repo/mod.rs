//! Settings storage (Phase 4 Round A read path; Phase 5 Round A full
//! port).
//!
//! Faithful port of `src/server/settings/index.ts`: each key is
//! validated independently on read and an invalid value resets only
//! that key to its default, in memory only — the stored row is left
//! untouched (`settings/index.ts:6-7,144-156,270-283`). Writes upsert
//! JSON text exactly as Bun's `writeRaw` does (`:93-98`).
//!
//! Stored values are JSON text (`writeRaw` JSON-stringifies), so reads
//! parse JSON first and treat malformed/absent/`null` uniformly as
//! "no usable value" (`parseJson`, `settings/index.ts:101-108`).

mod appearance_ai;
mod backup;
mod desktop;
mod generation;
mod models;
mod raw;
mod reads;
mod validation;

pub use appearance_ai::{write_ai_tools_settings_core, write_appearance_settings_core};
pub use backup::{
  default_backup_settings, read_backup_settings_core, record_backup_run_core,
  write_backup_settings_core,
};
pub use desktop::{
  default_desktop_settings, read_desktop_settings_core, write_desktop_settings_core,
};
pub use generation::{
  new_generation, read_generation_core, read_generation_strict, write_generation_core,
  GENERATION_BASELINE,
};
pub use models::{
  AiToolsSettings, AppearanceSettings, BackupSettings, BackupSlotSettings, DesktopSettings,
  SettingsError, SettingsReadResult, SettingsResult,
};
pub use raw::{read_raw_core, read_server_port_core, write_raw_core, write_server_port_core};
pub use reads::{
  default_ai_tools_settings, read_ai_tools_settings, read_ai_tools_settings_core,
  read_all_settings_core, read_appearance_settings, read_appearance_settings_core,
  read_appearance_settings_with_available_core, read_setting_raw, write_setting_raw,
};
pub use validation::{
  is_close_behavior, is_record, is_valid_ai_tools_settings, is_valid_backup_interval,
  is_valid_color_scheme, is_valid_theme_id, is_valid_user_port, json_integer,
};

pub(crate) use raw::run;

#[cfg(test)]
mod tests;
