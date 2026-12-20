//! Settings slice (plan §2.2 `features/settings/`): `repo` (the
//! `src/server/settings/index.ts` storage cores — every key validated
//! independently on read, JSON upserts on write), `service` (async
//! wrappers over the DB worker) and `routes` (Phase 5 Round A HTTP
//! handlers for `/api/settings/*`).

pub mod repo;
pub mod routes;
pub mod service;

pub use repo::{
  default_ai_tools_settings, default_backup_settings, default_desktop_settings, is_close_behavior,
  is_record, is_valid_ai_tools_settings, is_valid_backup_interval, is_valid_color_scheme,
  is_valid_theme_id, is_valid_user_port, json_integer, read_ai_tools_settings,
  read_ai_tools_settings_core, read_all_settings_core, read_appearance_settings,
  read_appearance_settings_core, read_appearance_settings_with_available_core,
  read_backup_settings_core, read_desktop_settings_core, read_raw_core, read_server_port_core,
  read_setting_raw, write_ai_tools_settings_core, write_appearance_settings_core,
  write_backup_settings_core, write_desktop_settings_core, write_raw_core, write_server_port_core,
  write_setting_raw, AiToolsSettings, AppearanceSettings, BackupSettings, BackupSlotSettings,
  DesktopSettings, SettingsError, SettingsReadResult, SettingsResult,
};
pub use routes::settings_router;
