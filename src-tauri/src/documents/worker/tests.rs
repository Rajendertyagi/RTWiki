use super::pool::ParserWorkerPool;
use super::wire::{
  error_from_wire, error_to_wire, read_response_frame, write_response_frame, WorkerRequest,
  WorkerResponse, MAX_RESPONSE_BYTES,
};
use crate::documents::trait_api::{
  DocumentFormat, DocumentParseError, ExtractedDocument, ExtractedImage, ParseLimits,
};
use std::io::Cursor;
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

fn image(name: &str, bytes: &[u8]) -> ExtractedImage {
  ExtractedImage {
    name: name.to_string(),
    mime_type: "image/png".to_string(),
    bytes: bytes.to_vec(),
    alt_text: Some(format!("{name} alt")),
  }
}

fn document_with_images(images: Vec<ExtractedImage>) -> ExtractedDocument {
  ExtractedDocument {
    format: DocumentFormat::Pdf,
    text: "search text".to_string(),
    markdown: Some("markdown".to_string()),
    images,
    warnings: Vec::new(),
    truncated: false,
  }
}

#[test]
fn binary_frames_round_trip_multiple_images_byte_exactly() {
  // Bytes that base64 would inflate and that must survive untouched: NULs,
  // a PNG signature, and every byte value.
  let all_bytes: Vec<u8> = (0..=255u8).collect();
  let document = document_with_images(vec![
    image("first.png", b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"),
    image("second.png", &all_bytes),
    image("empty.png", b""),
  ]);
  let expected = document.clone();

  let mut frame = Vec::new();
  write_response_frame(WorkerResponse::success(document), &mut frame).unwrap();
  let decoded = read_response_frame(&mut Cursor::new(frame)).unwrap();

  assert!(
    decoded.image_blobs.is_empty(),
    "blob index consumed by reader"
  );
  assert_eq!(decoded.document.expect("document"), expected);
}

#[test]
fn response_header_carries_no_image_bytes_or_protocol_field() {
  let document = document_with_images(vec![image("one.png", b"\x00\x01\xfe")]);
  let mut frame = Vec::new();
  write_response_frame(WorkerResponse::success(document), &mut frame).unwrap();
  let header_len = u64::from_le_bytes(frame[..8].try_into().unwrap()) as usize;
  let header: serde_json::Value = serde_json::from_slice(&frame[8..8 + header_len]).unwrap();

  assert!(
    header.get("protocol").is_none(),
    "the response header has no protocol field: {header}"
  );
  let images = header["document"]["images"].as_array().expect("images");
  assert_eq!(images.len(), 1);
  assert!(
    images[0].get("bytes").is_none(),
    "image bytes travel as blobs, never JSON: {}",
    images[0]
  );
  assert_eq!(header["image_blobs"], serde_json::json!([3]));
}

#[test]
fn response_framing_refuses_an_oversized_length_prefix() {
  let frame = (MAX_RESPONSE_BYTES + 1).to_le_bytes().to_vec();
  let error = read_response_frame(&mut Cursor::new(frame)).unwrap_err();
  assert!(error.contains("too large"), "unexpected error: {error}");
}

#[test]
fn response_framing_refuses_an_oversized_image_blob() {
  // A header that claims one blob larger than the whole response ceiling:
  // the reader must refuse from the declared length alone, before allocating.
  let mut response = WorkerResponse::success(document_with_images(vec![image("huge.png", b"")]));
  response.image_blobs = vec![MAX_RESPONSE_BYTES + 1];
  let payload = serde_json::to_vec(&response).unwrap();
  let mut frame = (payload.len() as u64).to_le_bytes().to_vec();
  frame.extend_from_slice(&payload);

  let error = read_response_frame(&mut Cursor::new(frame)).unwrap_err();
  assert!(error.contains("too large"), "unexpected error: {error}");
}

#[test]
fn response_framing_refuses_a_blob_count_mismatch() {
  let mut response = WorkerResponse::success(document_with_images(vec![image("one.png", b"x")]));
  response.image_blobs = vec![1, 1];
  let payload = serde_json::to_vec(&response).unwrap();
  let mut frame = (payload.len() as u64).to_le_bytes().to_vec();
  frame.extend_from_slice(&payload);
  frame.extend_from_slice(&1u64.to_le_bytes());
  frame.extend_from_slice(&1u64.to_le_bytes());

  let error = read_response_frame(&mut Cursor::new(frame)).unwrap_err();
  assert!(
    error.contains("2 image blobs for 1 images"),
    "unexpected error: {error}"
  );
}

#[tokio::test]
async fn semaphore_permits_are_bounded_and_released() {
  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  let permit = pool.acquire_permit().await.expect("first permit");
  drop(permit);
  let _permit2 = pool.acquire_permit().await.expect("permit released");
}

#[tokio::test]
async fn shutdown_refuses_new_parses_even_on_an_unused_pool() {
  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  assert!(pool.shutdown(std::time::Duration::from_millis(10)));
  assert!(pool.is_closed());
  let report = pool
    .parse_report(
      "anydoc",
      DocumentFormat::Docx,
      b"bytes",
      &ParseLimits::default(),
      crate::documents::trait_api::ExtractionWants::ALL,
    )
    .await;
  assert_eq!(report.pid, 0, "no worker spawned after shutdown");
  assert!(!report.timed_out);
  assert!(matches!(
    report.result,
    Err(DocumentParseError::WorkerFailed(message)) if message.contains("closed")
  ));
}

#[tokio::test]
async fn retire_returns_retired_on_idle_pool_and_blocks_post_close_admission() {
  use super::pool_retire::ParserRetireResult;
  use std::time::Duration;

  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  assert_eq!(
    pool.retire(Duration::from_millis(50)).await,
    ParserRetireResult::Retired
  );
  assert!(pool.is_fully_retired());

  let permit = pool.acquire_permit().await.expect("permit available");
  assert!(
    pool
      .admission
      .try_admit(permit, &pool.max_in_flight)
      .is_none(),
    "post-close try_admit must reject admission atomically"
  );
  assert_eq!(pool.in_flight_count(), 0);
}

#[tokio::test]
async fn retire_stays_pending_while_in_flight_guard_held_and_wakes_on_drop() {
  use super::pool_retire::ParserRetireResult;
  use std::time::Duration;

  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  let permit = pool.acquire_permit().await.expect("permit available");
  let guard = pool
    .admission
    .try_admit(permit, &pool.max_in_flight)
    .expect("pre-close admission succeeds");
  assert_eq!(pool.in_flight_count(), 1);

  // Bounded retire while in_flight > 0 returns Pending and closes admission.
  assert_eq!(
    pool.retire(Duration::from_millis(20)).await,
    ParserRetireResult::Pending
  );
  assert!(pool.is_closed());
  assert!(!pool.is_fully_retired());

  let mut rx = pool.subscribe_in_flight();
  assert_eq!(*rx.borrow_and_update(), 1);

  // Start a waiting retire task and drop the guard: watch wakes immediately.
  let waiter = {
    let pool = Arc::clone(&pool);
    tokio::spawn(async move { pool.retire(Duration::from_secs(5)).await })
  };
  drop(guard);

  assert_eq!(
    waiter.await.expect("retire waiter joins"),
    ParserRetireResult::Retired
  );
  assert_eq!(*rx.borrow_and_update(), 0);
  assert!(pool.is_fully_retired());
}

#[tokio::test]
async fn retire_requires_spawned_equal_reaped_before_returning_retired() {
  use super::pool_retire::ParserRetireResult;
  use std::sync::atomic::Ordering;
  use std::time::Duration;

  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  pool.spawned_workers.fetch_add(1, Ordering::SeqCst);

  assert_eq!(
    pool.retire(Duration::from_millis(10)).await,
    ParserRetireResult::Pending,
    "unreaped worker process must keep retirement Pending"
  );
  assert!(!pool.is_fully_retired());

  pool.reaped_workers.fetch_add(1, Ordering::SeqCst);
  assert_eq!(
    pool.retire(Duration::from_millis(10)).await,
    ParserRetireResult::Retired
  );
  assert!(pool.is_fully_retired());
}

#[tokio::test]
async fn child_guard_drop_reaps_real_process_and_updates_reaped_counter() {
  use super::pool::ChildGuard;
  use super::pool_retire::ParserRetireResult;
  use std::process::{Command, Stdio};
  use std::sync::atomic::Ordering;
  use std::time::Duration;

  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  #[cfg(windows)]
  let child = Command::new("cmd")
    .args(["/C", "exit", "0"])
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .expect("spawn child process");
  #[cfg(not(windows))]
  let child = Command::new("true")
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .expect("spawn child process");

  pool.spawned_workers.fetch_add(1, Ordering::SeqCst);
  {
    let _guard = ChildGuard::new(
      child,
      Arc::clone(&pool.reaped_workers),
      Arc::clone(&pool.retire_notify),
    );
    assert_eq!(pool.reaped_worker_count(), 0);
  }
  // Drop unwind path must have reaped the real child and updated accounting (`H-04`).
  assert_eq!(pool.spawned_worker_count(), 1);
  assert_eq!(pool.reaped_worker_count(), 1);
  assert_eq!(
    pool.retire(Duration::from_millis(200)).await,
    ParserRetireResult::Retired
  );
  assert!(pool.is_fully_retired());
}
