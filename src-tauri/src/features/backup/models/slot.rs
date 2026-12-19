use super::validation::path_for_json;
use crate::core::config::BACKUP_SLOTS;
use serde_json::{Map, Value};
use std::path::PathBuf;

/// One of the three fixed backup periods, in [`BACKUP_SLOTS`] order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BackupSlot {
  Daily,
  Weekly,
  Monthly,
}

impl BackupSlot {
  /// Every slot, in [`BACKUP_SLOTS`] order, as a fixed array: the three
  /// slots are a closed set, so hot callers (listing, overview) need no
  /// heap allocation. `slots_cover_the_configured_list_in_order` keeps it
  /// consistent with [`BACKUP_SLOTS`].
  pub const fn all() -> [BackupSlot; 3] {
    [BackupSlot::Daily, BackupSlot::Weekly, BackupSlot::Monthly]
  }

  /// The stored/displayed period name.
  pub fn as_str(self) -> &'static str {
    match self {
      BackupSlot::Daily => BACKUP_SLOTS[0],
      BackupSlot::Weekly => BACKUP_SLOTS[1],
      BackupSlot::Monthly => BACKUP_SLOTS[2],
    }
  }

  /// Parses a period name; anything else is not a slot
  /// (`isBackupSlot`, `routes/backup.ts:38-40`).
  pub fn parse(value: &str) -> Option<Self> {
    match value {
      name if name == BACKUP_SLOTS[0] => Some(BackupSlot::Daily),
      name if name == BACKUP_SLOTS[1] => Some(BackupSlot::Weekly),
      name if name == BACKUP_SLOTS[2] => Some(BackupSlot::Monthly),
      _ => None,
    }
  }
}

impl std::fmt::Display for BackupSlot {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

/// One slot file as the overview lists it (`BackupSlotFile`,
/// `backup-service.ts:61-67`): every slot is present, with `None` size
/// and date when the file does not exist, so the UI can show an empty
/// state per period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSlotFile {
  pub slot: BackupSlot,
  pub filename: String,
  pub path: PathBuf,
  pub byte_size: Option<u64>,
  pub modified_at: Option<String>,
}

impl BackupSlotFile {
  /// Bun's field order: slot, filename, path, byteSize, modifiedAt.
  pub fn to_json(&self) -> Value {
    let mut object = Map::new();
    object.insert(
      "slot".to_string(),
      Value::String(self.slot.as_str().to_string()),
    );
    object.insert("filename".to_string(), Value::String(self.filename.clone()));
    object.insert("path".to_string(), Value::String(path_for_json(&self.path)));
    object.insert(
      "byteSize".to_string(),
      self.byte_size.map(Value::from).unwrap_or(Value::Null),
    );
    object.insert(
      "modifiedAt".to_string(),
      self
        .modified_at
        .clone()
        .map(Value::String)
        .unwrap_or(Value::Null),
    );
    Value::Object(object)
  }
}

/// A pre-preset timetable snapshot found beside the slot backups
/// (`rtwiki-pre-preset-<timestamp>.sqlite`). It is an ordinary bare SQLite
/// file, so the inspect/restore routes accept it by filename exactly like a
/// slot; this type is only the listing the UI needs to offer it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSnapshotFile {
  pub filename: String,
  pub path: PathBuf,
  pub byte_size: u64,
  pub modified_at: Option<String>,
}

impl BackupSnapshotFile {
  /// The slot listing's field order for a snapshot entry: filename, path,
  /// byteSize, modifiedAt (no slot -- a snapshot belongs to no period).
  pub fn to_json(&self) -> Value {
    let mut object = Map::new();
    object.insert("filename".to_string(), Value::String(self.filename.clone()));
    object.insert("path".to_string(), Value::String(path_for_json(&self.path)));
    object.insert("byteSize".to_string(), Value::from(self.byte_size));
    object.insert(
      "modifiedAt".to_string(),
      self
        .modified_at
        .clone()
        .map(Value::String)
        .unwrap_or(Value::Null),
    );
    Value::Object(object)
  }
}
