use super::*;
use serde_json::{json, Value};
use std::path::PathBuf;

#[test]
fn slots_cover_the_configured_list_in_order() {
  let slots: [BackupSlot; 3] = BackupSlot::all();
  assert_eq!(
    slots,
    [BackupSlot::Daily, BackupSlot::Weekly, BackupSlot::Monthly]
  );
  for slot in BackupSlot::all() {
    assert_eq!(BackupSlot::parse(slot.as_str()), Some(slot));
    assert_eq!(slot.to_string(), slot.as_str());
  }
  assert_eq!(BackupSlot::parse("hourly"), None);
  assert_eq!(BackupSlot::parse(""), None);
}

#[test]
fn reason_and_failure_codes_are_the_bun_vocabulary() {
  let reasons = [
    BackupValidationReason::NotAFile,
    BackupValidationReason::NotADatabase,
    BackupValidationReason::Corrupt,
    BackupValidationReason::ForeignKeyViolation,
    BackupValidationReason::SchemaTooNew,
    BackupValidationReason::SchemaMissingMigration,
    BackupValidationReason::MidMigrationAttachments,
  ];
  let codes: Vec<&str> = reasons.iter().map(|r| r.as_str()).collect();
  assert_eq!(
    codes,
    [
      "not-a-file",
      "not-a-database",
      "corrupt",
      "foreign-key-violation",
      "schema-too-new",
      "schema-missing-migration",
      "mid-migration-attachments"
    ]
  );

  assert_eq!(BackupFailure::Unavailable.as_str(), "unavailable");
  assert_eq!(
    BackupFailure::MidMigrationAttachments.as_str(),
    "mid-migration-attachments"
  );
  assert_eq!(
    BackupFailure::InsufficientDiskSpace.as_str(),
    "insufficient-disk-space"
  );
  assert_eq!(BackupFailure::WriteFailed.as_str(), "write-failed");
}

#[test]
fn json_shapes_match_the_route_contracts() {
  let file = BackupSlotFile {
    slot: BackupSlot::Daily,
    filename: "rtwiki-backup-daily".to_string(),
    path: PathBuf::from("C:\\app\\data\\backups\\rtwiki-backup-daily"),
    byte_size: Some(42),
    modified_at: Some("2026-01-02T03:04:05.000Z".to_string()),
  };
  assert_eq!(
    file.to_json(),
    json!({
      "slot": "daily",
      "filename": "rtwiki-backup-daily",
      "path": "C:/app/data/backups/rtwiki-backup-daily",
      "byteSize": 42,
      "modifiedAt": "2026-01-02T03:04:05.000Z"
    })
  );
  // Key order is Bun's, not alphabetical.
  let rendered = file.to_json();
  let keys: Vec<&str> = rendered
    .as_object()
    .expect("object")
    .keys()
    .map(String::as_str)
    .collect();
  assert_eq!(keys, ["slot", "filename", "path", "byteSize", "modifiedAt"]);

  let absent = BackupSlotFile {
    slot: BackupSlot::Monthly,
    filename: "rtwiki-backup-monthly".to_string(),
    path: PathBuf::from("C:/app/data/backups/rtwiki-backup-monthly"),
    byte_size: None,
    modified_at: None,
  };
  assert_eq!(absent.to_json()["byteSize"], Value::Null);
  assert_eq!(absent.to_json()["modifiedAt"], Value::Null);

  assert_eq!(
    ValidationOutcome::Err(BackupValidationReason::Corrupt).to_json(),
    json!({"ok": false, "reason": "corrupt"})
  );
  assert_eq!(
    ValidationOutcome::Ok(BackupCandidate {
      path: PathBuf::from("C:/b"),
      byte_size: 1,
      modified_at: "2026-01-02T03:04:05.000Z".to_string(),
    })
    .to_json(),
    json!({"ok": true, "candidate": {"path": "C:/b", "byteSize": 1, "modifiedAt": "2026-01-02T03:04:05.000Z"}})
  );
  assert_eq!(
    InspectOutcome::PathOutsideBackups("../x".to_string()).to_json(),
    json!({"kind": "path-outside-backups", "filename": "../x"})
  );
  assert_eq!(
    InspectOutcome::Unavailable.to_json(),
    json!({"kind": "unavailable"})
  );
}

#[test]
fn backup_outcome_reports_ok_only_for_a_written_slot() {
  let ok = BackupOutcome::Ok {
    slot: BackupSlot::Weekly,
    path: PathBuf::from("C:/b/rtwiki-backup-weekly"),
    byte_size: 7,
  };
  assert!(ok.is_ok());
  assert!(!BackupOutcome::Err {
    reason: BackupFailure::WriteFailed,
    detail: None,
  }
  .is_ok());
}
