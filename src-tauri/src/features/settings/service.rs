//! Settings service: async wrappers over the repository cores
//! (Phase 5 Round A) — the `src/server/settings/index.ts` functions
//! the routes and bootstrap call, submitted to the single DB worker.
//!
//! Bun's functions take a synchronous `getDb`; the Rust split mirrors
//! the pages slice: `*_core` functions in `repo.rs` run on the worker
//! thread, and these wrappers submit one closure each. Reads never
//! fail on bad stored values (each key falls back independently);
//! writes return [`SettingsError::Invalid`] with Bun's thrown message
//! and store nothing.

use super::repo::{
  self, AiToolsSettings, AppearanceSettings, BackupSettings, DesktopSettings, SettingsReadResult,
  SettingsResult,
};
use crate::core::db::DbWorker;
use std::collections::HashSet;

/// Effective listening port (`readServerPort`).
pub async fn read_server_port(worker: &DbWorker) -> SettingsResult<i64> {
  repo::run(worker, |conn| Ok(repo::read_server_port_core(conn))).await
}

/// Persists the listening port (`writeServerPort`).
pub async fn write_server_port(worker: &DbWorker, port: i64) -> SettingsResult<i64> {
  repo::run(worker, move |conn| repo::write_server_port_core(conn, port)).await
}

/// Desktop shell preferences (`readDesktopSettings`).
pub async fn read_desktop_settings(worker: &DbWorker) -> SettingsResult<DesktopSettings> {
  repo::run(worker, |conn| Ok(repo::read_desktop_settings_core(conn))).await
}

/// Reads, merges and writes the desktop shell preferences in one DB
/// closure, so two concurrent partial PUTs cannot interleave between the
/// read and the write and lose an update. `None` fields are left as stored.
pub async fn merge_desktop_settings(
  worker: &DbWorker,
  close_behavior: Option<String>,
  remember_close_choice: Option<bool>,
) -> SettingsResult<DesktopSettings> {
  repo::run(worker, move |conn| {
    let mut current = repo::read_desktop_settings_core(conn);
    if let Some(behavior) = close_behavior {
      current.close_behavior = behavior;
    }
    if let Some(remember) = remember_close_choice {
      current.remember_close_choice = remember;
    }
    repo::write_desktop_settings_core(conn, &current)
  })
  .await
}

/// Appearance preferences without an available-theme set
/// (`readAppearanceSettings(getDb)`).
pub async fn read_appearance_settings(worker: &DbWorker) -> SettingsResult<AppearanceSettings> {
  repo::run(worker, |conn| Ok(repo::read_appearance_settings_core(conn))).await
}

/// Appearance preferences with an available-theme set
/// (`readAppearanceSettings(getDb, availableThemeIds)`): a saved
/// theme whose file was removed falls back to the default.
pub async fn read_appearance_settings_with_available(
  worker: &DbWorker,
  available_theme_ids: HashSet<String>,
) -> SettingsResult<AppearanceSettings> {
  repo::run(worker, move |conn| {
    Ok(repo::read_appearance_settings_with_available_core(
      conn,
      Some(&available_theme_ids),
    ))
  })
  .await
}

/// Reads, merges and writes appearance preferences in one DB closure, so
/// two concurrent partial PUTs cannot interleave between the read and the
/// write and lose an update. `None` fields are left as stored.
pub async fn merge_appearance_settings(
  worker: &DbWorker,
  theme_id: Option<String>,
  color_scheme: Option<String>,
) -> SettingsResult<AppearanceSettings> {
  repo::run(worker, move |conn| {
    let mut current = repo::read_appearance_settings_core(conn);
    if let Some(theme_id) = theme_id {
      current.theme_id = theme_id;
    }
    if let Some(color_scheme) = color_scheme {
      current.color_scheme = color_scheme;
    }
    repo::write_appearance_settings_core(conn, &current)
  })
  .await
}

/// `ai.tools` settings (`readAiToolsSettings`).
pub async fn read_ai_tools_settings(worker: &DbWorker) -> SettingsResult<AiToolsSettings> {
  repo::run(worker, |conn| Ok(repo::read_ai_tools_settings_core(conn))).await
}

/// Reads, merges and writes `ai.tools` in one DB closure, so two concurrent
/// partial PUTs cannot interleave between the read and the write and lose an
/// update. `enabled: None` (absent or explicit JSON null, Bun's `??`) keeps
/// the stored flag; only the named groups change, in place.
pub async fn merge_ai_tools_settings(
  worker: &DbWorker,
  enabled: Option<bool>,
  groups: Vec<(String, bool)>,
) -> SettingsResult<AiToolsSettings> {
  repo::run(worker, move |conn| {
    let mut current = repo::read_ai_tools_settings_core(conn);
    if let Some(enabled) = enabled {
      current.enabled = enabled;
    }
    for (group, on) in &groups {
      if let Some(slot) = current.groups.iter_mut().find(|(name, _)| name == group) {
        slot.1 = *on;
      }
    }
    repo::write_ai_tools_settings_core(conn, &current)
  })
  .await
}

/// The backup schedule (`readBackupSettings`).
pub async fn read_backup_settings(worker: &DbWorker) -> SettingsResult<BackupSettings> {
  repo::run(worker, |conn| Ok(repo::read_backup_settings_core(conn))).await
}

/// Persists the backup schedule (`writeBackupSettings`).
pub async fn write_backup_settings(
  worker: &DbWorker,
  settings: BackupSettings,
) -> SettingsResult<BackupSettings> {
  repo::run(worker, move |conn| {
    repo::write_backup_settings_core(conn, &settings)
  })
  .await
}

/// One slot's requested change from `PUT /api/backup/settings`. `None`
/// fields are left as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSlotUpdate {
  pub slot: String,
  pub enabled: Option<bool>,
  pub interval_hours: Option<i64>,
}

/// Reads, merges, validates and writes the backup schedule in one DB closure,
/// so two concurrent PUTs cannot interleave between the read and the write and
/// lose an update.
pub async fn merge_backup_settings(
  worker: &DbWorker,
  updates: Vec<BackupSlotUpdate>,
) -> SettingsResult<BackupSettings> {
  repo::run(worker, move |conn| {
    let mut current = repo::read_backup_settings_core(conn);
    for update in &updates {
      let Some(target) = current
        .slots
        .iter_mut()
        .find(|(name, _)| name == &update.slot)
        .map(|(_, settings)| settings)
      else {
        continue;
      };
      if let Some(enabled) = update.enabled {
        target.enabled = enabled;
      }
      if let Some(hours) = update.interval_hours {
        target.interval_hours = hours;
      }
    }
    repo::write_backup_settings_core(conn, &current)
  })
  .await
}

/// Stamps a backup slot as taken (`recordBackupRun`): the stamp is
/// `new Date().toISOString()` at call time, as Bun takes it.
pub async fn record_backup_run(worker: &DbWorker, slot: &str) -> SettingsResult<BackupSettings> {
  let slot = slot.to_string();
  let at_iso = chrono::Utc::now()
    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
    .to_string();
  repo::run(worker, move |conn| {
    repo::record_backup_run_core(conn, &slot, &at_iso)
  })
  .await
}

/// Every setting in one read (`readAllSettings`), with the reset-key
/// report bootstrap logs.
pub async fn read_all_settings(worker: &DbWorker) -> SettingsResult<SettingsReadResult> {
  repo::run(worker, |conn| Ok(repo::read_all_settings_core(conn))).await
}
