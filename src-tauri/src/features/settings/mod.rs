//! Settings slice (plan §2.2 `features/settings/`). Phase 4 Round A
//! adds only the read path (`repo.rs`): the `ai.tools` read the
//! `/api/ai/tools` endpoint needs and the appearance read the static
//! theme bootstrap needs. Routes/writes are Phase 5.

pub mod repo;

pub use repo::{
  default_ai_tools_settings, is_valid_color_scheme, is_valid_theme_id, read_ai_tools_settings,
  read_ai_tools_settings_core, read_appearance_settings, read_appearance_settings_core,
  read_setting_raw, AiToolsSettings, AppearanceSettings,
};
