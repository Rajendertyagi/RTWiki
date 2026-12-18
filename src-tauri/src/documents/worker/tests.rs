use super::pool::ParserWorkerPool;
use super::wire::{
  error_from_wire, error_to_wire, read_response_frame, write_response_frame, WorkerRequest,
  WorkerResponse, MAX_RESPONSE_BYTES, RESPONSE_PROTOCOL_VERSION,
};
use crate::documents::trait_api::{
  DocumentFormat, DocumentMetadata, DocumentParseError, ExtractedDocument, ExtractedImage,
  ParseLimits,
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
    response_protocol: RESPONSE_PROTOCOL_VERSION,
  };
  let encoded = serde_json::to_string(&request).unwrap();
  let decoded: WorkerRequest = serde_json::from_str(&encoded).unwrap();
  assert!(!decoded.want_markdown);
  assert!(!decoded.want_images);
  assert_eq!(decoded.response_protocol, RESPONSE_PROTOCOL_VERSION);

  // A frame from before the flags existed means "everything", answered in
  // the original response framing.
  let legacy = serde_json::json!({
    "parser_id": "anydoc",
    "format": "docx",
    "byte_len": 1,
    "limits": serde_json::to_value(ParseLimits::default()).unwrap(),
  });
  let decoded: WorkerRequest = serde_json::from_value(legacy).unwrap();
  assert!(decoded.want_markdown);
  assert!(decoded.want_images);
  assert_eq!(decoded.response_protocol, 1);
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
    metadata: DocumentMetadata::default(),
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
  write_response_frame(
    WorkerResponse::success(document),
    RESPONSE_PROTOCOL_VERSION,
    &mut frame,
  )
  .unwrap();
  let decoded = read_response_frame(&mut Cursor::new(frame)).unwrap();

  assert_eq!(decoded.protocol, RESPONSE_PROTOCOL_VERSION);
  assert!(
    decoded.image_blobs.is_empty(),
    "blob index consumed by reader"
  );
  assert_eq!(decoded.document.expect("document"), expected);
}

#[test]
fn legacy_protocol_one_frames_still_decode_inline_images() {
  // Protocol 1 carries the bytes base64 inside the JSON; a parent built
  // after the binary frame must still read it.
  let document = document_with_images(vec![image("legacy.png", b"\x00\x01\xfe\xff")]);
  let mut response = WorkerResponse::success(document.clone());
  response.protocol = 1;
  let payload = serde_json::to_vec(&response).unwrap();
  let mut frame = (payload.len() as u64).to_le_bytes().to_vec();
  frame.extend_from_slice(&payload);

  let decoded = read_response_frame(&mut Cursor::new(frame)).unwrap();
  assert_eq!(decoded.protocol, 1);
  assert_eq!(decoded.document.expect("document"), document);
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
  response.protocol = RESPONSE_PROTOCOL_VERSION;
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
  response.protocol = RESPONSE_PROTOCOL_VERSION;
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
