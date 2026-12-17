use super::pool::ParserWorkerPool;
use super::wire::{error_from_wire, error_to_wire, WorkerRequest};
use crate::documents::trait_api::{DocumentFormat, DocumentParseError, ParseLimits};
use std::path::PathBuf;
use std::sync::Arc;

#[test]
fn wire_round_trip_preserves_bun_codes() {
  for err in [
    DocumentParseError::Empty,
    DocumentParseError::UnsupportedType,
    DocumentParseError::LegacyOffice,
    DocumentParseError::PasswordProtected,
    DocumentParseError::limit_exceeded(),
    DocumentParseError::malformed(),
    DocumentParseError::ConversionFailed,
  ] {
    let wire = error_to_wire(&err);
    assert_eq!(error_from_wire(wire), err);
  }
  let timeout = error_to_wire(&DocumentParseError::WorkerTimeout);
  assert_eq!(timeout.reason, "extract_failed");
  assert_eq!(timeout.detail.as_deref(), Some("timeout"));
}

#[test]
fn worker_request_carries_wants_and_defaults_them_for_old_frames() {
  let request = WorkerRequest {
    parser_id: "anydoc".to_string(),
    format: DocumentFormat::Docx,
    byte_len: 1,
    limits: ParseLimits::default(),
    want_markdown: false,
    want_images: false,
  };
  let encoded = serde_json::to_string(&request).unwrap();
  let decoded: WorkerRequest = serde_json::from_str(&encoded).unwrap();
  assert!(!decoded.want_markdown);
  assert!(!decoded.want_images);

  // A frame from before the flags existed means "everything".
  let legacy = serde_json::json!({
    "parser_id": "anydoc",
    "format": "docx",
    "byte_len": 1,
    "limits": serde_json::to_value(ParseLimits::default()).unwrap(),
  });
  let decoded: WorkerRequest = serde_json::from_value(legacy).unwrap();
  assert!(decoded.want_markdown);
  assert!(decoded.want_images);
}

#[tokio::test]
async fn semaphore_permits_are_bounded_and_released() {
  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  let permit = pool.acquire_permit().await.expect("first permit");
  drop(permit);
  let _permit2 = pool.acquire_permit().await.expect("permit released");
}
