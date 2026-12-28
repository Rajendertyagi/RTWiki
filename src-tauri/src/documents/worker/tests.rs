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

fn spawn_exiting_child() -> std::process::Child {
  use std::process::{Command, Stdio};
  #[cfg(windows)]
  {
    Command::new("cmd")
      .args(["/C", "exit", "0"])
      .stdout(Stdio::null())
      .stderr(Stdio::null())
      .spawn()
      .expect("spawn child process")
  }
  #[cfg(not(windows))]
  {
    Command::new("true")
      .stdout(Stdio::null())
      .stderr(Stdio::null())
      .spawn()
      .expect("spawn child process")
  }
}

fn spawn_sleeping_child() -> std::process::Child {
  use std::process::{Command, Stdio};
  #[cfg(windows)]
  {
    Command::new("ping")
      .args(["-n", "30", "127.0.0.1"])
      .stdin(Stdio::null())
      .stdout(Stdio::null())
      .stderr(Stdio::null())
      .spawn()
      .expect("spawn sleeping child process")
  }
  #[cfg(not(windows))]
  {
    Command::new("sleep")
      .arg("30")
      .stdin(Stdio::null())
      .stdout(Stdio::null())
      .stderr(Stdio::null())
      .spawn()
      .expect("spawn sleeping child process")
  }
}

#[tokio::test]
async fn active_worker_drop_enqueues_child_io_and_permit_atomically_on_unwind() {
  use super::pool::{ActiveWorker, StderrDrain, Worker};
  use super::pool_retire::{ParserRetireResult, WorkerIoThread};
  use std::sync::atomic::Ordering;
  use std::sync::mpsc;
  use std::time::Duration;

  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  pool.reaper_retry_interval_ms.store(5, Ordering::SeqCst);

  let permit = pool.acquire_permit().await.expect("sole permit");
  let child = spawn_exiting_child();
  let pid = child.id();
  pool.spawned_workers.fetch_add(1, Ordering::SeqCst);

  let (release_tx, release_rx) = mpsc::channel::<()>();
  let io_handle = std::thread::spawn(move || {
    let _ = release_rx.recv();
  });

  // Drop ActiveWorker as on panic unwind: must transfer child, active helper
  // I/O thread, and capacity permit together into RetiringState without blocking.
  let in_flight = pool
    .admission
    .try_admit(permit, &pool.max_in_flight)
    .expect("admitted");
  let worker = Worker {
    child,
    stdin: None,
    stdout: None,
    stderr: StderrDrain::default(),
    pid,
  };
  {
    let mut active = ActiveWorker::new(&pool, worker, in_flight);
    active.push_io_thread(WorkerIoThread::StderrDrain(io_handle));
  }
  assert_eq!(pool.in_flight_count(), 0);
  assert_eq!(pool.retiring_worker_count(), 1);

  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  while pool.reaped_worker_count() == 0 {
    let notified = pool.retire_notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if pool.reaped_worker_count() > 0 {
      break;
    }
    tokio::time::timeout_at(deadline, notified)
      .await
      .expect("persistent reaper reaps child from dropped ActiveWorker");
  }

  // Permit remains held while the helper I/O thread is still blocked.
  assert_eq!(pool.retiring_worker_count(), 1);
  assert!(
    tokio::time::timeout(Duration::from_millis(20), pool.acquire_permit())
      .await
      .is_err(),
    "capacity permit must remain held across ActiveWorker::drop until IO thread finishes"
  );

  release_tx.send(()).expect("release helper IO thread");
  while pool.retiring_worker_count() > 0 {
    let notified = pool.retire_notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if pool.retiring_worker_count() == 0 {
      break;
    }
    tokio::time::timeout_at(deadline, notified)
      .await
      .expect("persistent reaper settles ActiveWorker without new requests");
  }

  assert_eq!(pool.spawned_worker_count(), 1);
  assert_eq!(pool.reaped_worker_count(), 1);
  assert_eq!(pool.retiring_worker_count(), 0);
  let reclaimed = tokio::time::timeout(Duration::from_secs(1), pool.acquire_permit())
    .await
    .expect("permit released after full settlement");
  assert!(reclaimed.is_some());
  drop(reclaimed);
  assert_eq!(
    pool.retire(Duration::from_millis(500)).await,
    ParserRetireResult::Retired
  );
  assert!(pool.is_reaper_terminated());
  assert!(pool.is_fully_retired());
}

#[tokio::test]
async fn try_retire_bounded_reclaim_permit_retains_permit_when_unsettled_and_reclaims_when_settled()
{
  use super::pool_retire::{ParserRetireResult, RetiringWorker, WorkerIoThread};
  use std::sync::atomic::Ordering;
  use std::sync::mpsc;
  use std::time::{Duration, Instant};

  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  pool.reaper_retry_interval_ms.store(5, Ordering::SeqCst);

  // Unsettled worker: try_retire_bounded_reclaim_permit returns (false, None)
  // and keeps the permit inside RetiringState until settlement.
  let permit = pool.acquire_permit().await.expect("sole permit");
  let (release_tx, release_rx) = mpsc::channel::<()>();
  let io_handle = std::thread::spawn(move || {
    let _ = release_rx.recv();
  });
  let retiring = RetiringWorker::new(
    None,
    vec![WorkerIoThread::StderrDrain(io_handle)],
    Some(permit),
  );
  let (reaped, reclaimed) = pool.try_retire_bounded_reclaim_permit(
    retiring,
    Instant::now() + Duration::from_millis(5),
    None,
  );
  assert!(!reaped, "blocked IO thread must not report settled");
  assert!(
    reclaimed.is_none(),
    "unsettled worker must not release permit"
  );
  assert!(
    tokio::time::timeout(Duration::from_millis(20), pool.acquire_permit())
      .await
      .is_err(),
    "capacity stays held while unsettled worker is in RetiringState"
  );

  release_tx.send(()).expect("unblock IO thread");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  while pool.retiring_worker_count() > 0 {
    let notified = pool.retire_notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if pool.retiring_worker_count() == 0 {
      break;
    }
    tokio::time::timeout_at(deadline, notified)
      .await
      .expect("persistent reaper settles worker");
  }

  // Settled worker: try_retire_bounded_reclaim_permit returns (true, Some(permit))
  // so a retry or checkout recovery can reuse capacity without exceeding `permits`.
  let permit2 = pool.acquire_permit().await.expect("reacquired permit");
  let retiring2 = RetiringWorker::new(None, Vec::new(), Some(permit2));
  let (reaped2, reclaimed2) = pool.try_retire_bounded_reclaim_permit(
    retiring2,
    Instant::now() + Duration::from_millis(20),
    None,
  );
  assert!(reaped2);
  assert!(reclaimed2.is_some());
  drop(reclaimed2);

  assert_eq!(
    pool.retire(Duration::from_millis(500)).await,
    ParserRetireResult::Retired
  );
  assert!(pool.is_reaper_terminated());
}

#[tokio::test]
async fn persistent_reaper_starts_before_admission_and_retire_confirms_termination() {
  use super::pool_retire::ParserRetireResult;
  use std::time::Duration;

  let pool = Arc::new(
    ParserWorkerPool::try_with_exe(PathBuf::from("unused"), 1)
      .expect("persistent reaper initializes before admission"),
  );
  assert!(
    !pool.is_reaper_terminated(),
    "persistent reaper must be live before any parse is admitted"
  );
  assert!(
    !pool.is_fully_retired(),
    "pool must not report fully retired while persistent reaper is still running"
  );

  assert_eq!(
    pool.retire(Duration::from_millis(500)).await,
    ParserRetireResult::Retired
  );
  assert!(
    pool.is_reaper_terminated(),
    "retire() must confirm persistent reaper thread termination"
  );
  assert!(pool.is_fully_retired());
}

#[tokio::test]
async fn reaper_retries_failed_try_wait_retains_permit_and_counts_reap_once() {
  use super::pool_retire::{ParserRetireResult, RetiringWorker, WorkerIoThread};
  use std::sync::atomic::Ordering;
  use std::sync::mpsc;
  use std::time::Duration;

  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  pool.reaper_retry_interval_ms.store(5, Ordering::SeqCst);

  let permit = pool.acquire_permit().await.expect("sole permit");
  let child = spawn_exiting_child();
  pool.spawned_workers.fetch_add(1, Ordering::SeqCst);

  // Helper thread blocked deterministically until released by the test.
  let (release_tx, release_rx) = mpsc::channel::<()>();
  let io_handle = std::thread::spawn(move || {
    let _ = release_rx.recv();
  });

  let mut retiring = RetiringWorker::new(
    Some(child),
    vec![WorkerIoThread::StderrDrain(io_handle)],
    Some(permit),
  );
  retiring.simulated_try_wait_failures = 2;

  pool.enqueue_retiring(vec![retiring]);

  // Wait until the reaper exhausts the 2 injected try_wait failures and reaps
  // the child process — while the helper I/O thread is still blocked.
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  while pool.reaped_worker_count() == 0 {
    let notified = pool.retire_notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if pool.reaped_worker_count() > 0 {
      break;
    }
    tokio::time::timeout_at(deadline, notified)
      .await
      .expect("reaper retries after injected try_wait failures and reaps child");
  }

  // Child is reaped once, but the worker and its semaphore permit remain held
  // until the helper I/O thread finishes.
  assert_eq!(pool.reaped_worker_count(), 1);
  assert_eq!(pool.retiring_worker_count(), 1);
  assert!(
    tokio::time::timeout(Duration::from_millis(20), pool.acquire_permit())
      .await
      .is_err(),
    "capacity permit must remain held while helper I/O thread is still unsettled"
  );

  // Release the helper I/O thread: persistent reaper settles the worker
  // without any new parse requests, releases the permit, and does NOT double-count.
  release_tx.send(()).expect("release helper I/O thread");
  while pool.retiring_worker_count() > 0 {
    let notified = pool.retire_notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if pool.retiring_worker_count() == 0 {
      break;
    }
    tokio::time::timeout_at(deadline, notified)
      .await
      .expect("reaper joins finished helper thread and settles worker");
  }

  assert_eq!(
    pool.reaped_worker_count(),
    1,
    "reaped process must be counted exactly once"
  );
  let reclaimed = tokio::time::timeout(Duration::from_secs(1), pool.acquire_permit())
    .await
    .expect("permit released after confirmed settlement");
  assert!(reclaimed.is_some());
  drop(reclaimed);

  assert_eq!(
    pool.retire(Duration::from_millis(500)).await,
    ParserRetireResult::Retired
  );
  assert!(pool.is_reaper_terminated());
  assert!(pool.is_fully_retired());
}

#[tokio::test]
async fn is_fully_retired_stays_false_while_reaper_owns_active_reaps() {
  use super::pool_retire::ParserRetireResult;
  use std::time::Duration;

  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  pool.admission.close();
  {
    let mut state = pool.retiring.0.lock().expect("retiring lock");
    state.active_reaps = 1;
  }

  assert_eq!(pool.retiring_worker_count(), 1);
  assert!(
    !pool.is_fully_retired(),
    "pool must not report retired while reaper owns an active reap"
  );
  let retire_result = tokio::time::timeout(
    Duration::from_secs(1),
    pool.retire(Duration::from_millis(20)),
  )
  .await
  .expect("retire must stay bounded while reaper owns an active reap");
  assert_eq!(retire_result, ParserRetireResult::Pending);

  {
    let mut state = pool.retiring.0.lock().expect("retiring lock");
    state.active_reaps = 0;
  }
  assert_eq!(
    pool.retire(Duration::from_millis(500)).await,
    ParserRetireResult::Retired
  );
  assert!(pool.is_reaper_terminated());
  assert!(pool.is_fully_retired());
}

#[tokio::test]
async fn exited_idle_worker_with_unfinished_stderr_retains_capacity_permit_until_settled() {
  use super::pool::{CheckoutError, StderrDrain, Worker};
  use super::pool_retire::ParserRetireResult;
  use std::sync::atomic::Ordering;
  use std::sync::mpsc;
  use std::time::{Duration, Instant};

  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  pool.reaper_retry_interval_ms.store(5, Ordering::SeqCst);

  // Create an idle worker whose child has already exited, but whose stderr
  // drain thread is deterministically still running.
  let mut child = spawn_exiting_child();
  let exit_wait_deadline = Instant::now() + Duration::from_secs(5);
  while matches!(child.try_wait(), Ok(None)) {
    assert!(
      Instant::now() < exit_wait_deadline,
      "exiting child must terminate before checkout"
    );
    std::thread::sleep(Duration::from_millis(5));
  }
  let pid = child.id();
  let (release_tx, release_rx) = mpsc::channel::<()>();
  let stderr_handle = std::thread::spawn(move || {
    let _ = release_rx.recv();
  });

  pool.spawned_workers.fetch_add(1, Ordering::SeqCst);
  pool.lock_idle().push(Worker {
    child,
    stdin: None,
    stdout: None,
    stderr: StderrDrain::from_handle_for_test(stderr_handle),
    pid,
  });

  let permit = pool.acquire_permit().await.expect("sole permit");
  let in_flight = pool
    .admission
    .try_admit(permit, &pool.max_in_flight)
    .expect("admitted");

  let checkout_result = pool.checkout(in_flight, Instant::now() + Duration::from_millis(25));
  assert!(
    matches!(checkout_result, Err(CheckoutError::Timeout)),
    "checkout must fail boundedly instead of spawning over-capacity replacement: {:?}",
    checkout_result.err()
  );

  // Exited child was reaped once, no replacement spawned, and the capacity
  // permit remains retained by the persistent reaper until stderr settles.
  assert_eq!(pool.spawned_worker_count(), 1);
  assert_eq!(pool.reaped_worker_count(), 1);
  assert_eq!(pool.retiring_worker_count(), 1);
  assert!(
    tokio::time::timeout(Duration::from_millis(25), pool.acquire_permit())
      .await
      .is_err(),
    "capacity permit must remain retained while exited idle worker's stderr thread is unfinished"
  );

  // Release the stderr thread: persistent reaper finishes settlement and
  // releases the capacity permit.
  release_tx.send(()).expect("release stderr drain thread");
  let settle_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  while pool.retiring_worker_count() > 0 {
    let notified = pool.retire_notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if pool.retiring_worker_count() == 0 {
      break;
    }
    tokio::time::timeout_at(settle_deadline, notified)
      .await
      .expect("persistent reaper settles exited idle worker stderr thread");
  }

  let reclaimed = tokio::time::timeout(Duration::from_secs(1), pool.acquire_permit())
    .await
    .expect("permit reclaimed after stderr drain settled");
  assert!(reclaimed.is_some());
  drop(reclaimed);

  assert_eq!(
    pool.retire(Duration::from_millis(500)).await,
    ParserRetireResult::Retired
  );
  assert!(pool.is_reaper_terminated());
  assert!(pool.is_fully_retired());
}

#[tokio::test]
async fn expired_deadline_skips_checkout_spawn_and_retry_without_spawning_worker() {
  use super::pool::{CheckoutError, StderrDrain, Worker};
  use super::pool_retire::ParserRetireResult;
  use crate::documents::trait_api::{
    DocumentFormat, DocumentParseError, ExtractionWants, ParseLimits,
  };
  use std::sync::atomic::Ordering;
  use std::sync::mpsc;
  use std::time::{Duration, Instant};

  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  pool.reaper_retry_interval_ms.store(5, Ordering::SeqCst);

  // 1. Blocking-task queue delay expires deadline before `run_blocking` starts:
  //    must return WorkerTimeout immediately without checking out or spawning.
  {
    let permit = pool.acquire_permit().await.expect("permit");
    let in_flight = pool
      .admission
      .try_admit(permit, &pool.max_in_flight)
      .expect("admitted");
    let started = Instant::now() - Duration::from_secs(1);
    let expired = Instant::now() - Duration::from_millis(1);
    let report = pool.run_blocking(
      in_flight,
      started,
      expired,
      "anydoc",
      DocumentFormat::Docx,
      Arc::from(&b"x"[..]),
      &ParseLimits::default(),
      ExtractionWants::ALL,
    );
    assert!(report.timed_out);
    assert!(matches!(
      report.result,
      Err(DocumentParseError::WorkerTimeout)
    ));
    assert_eq!(pool.spawned_worker_count(), 0);
  }

  // 2. Expired deadline at `checkout` before process spawning:
  //    must return CheckoutError::Timeout without spawning.
  {
    let permit = pool.acquire_permit().await.expect("permit");
    let in_flight = pool
      .admission
      .try_admit(permit, &pool.max_in_flight)
      .expect("admitted");
    let res = pool.checkout(in_flight, Instant::now() - Duration::from_millis(1));
    assert!(matches!(res, Err(CheckoutError::Timeout)));
    assert_eq!(pool.spawned_worker_count(), 0);
  }

  // 3. Broken attempt whose retirement exhausts `deadline_at`: must NOT retry
  //    or spawn a replacement worker, and must return WorkerTimeout.
  {
    let child = spawn_sleeping_child();
    let pid = child.id();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let stderr_handle = std::thread::spawn(move || {
      let _ = release_rx.recv();
    });
    pool.spawned_workers.fetch_add(1, Ordering::SeqCst);
    // `stdin: None` forces `serve()` to return `ServeOutcome::Broken` immediately
    // on attempt 1 so retirement runs against the short absolute deadline.
    pool.lock_idle().push(Worker {
      child,
      stdin: None,
      stdout: None,
      stderr: StderrDrain::from_handle_for_test(stderr_handle),
      pid,
    });

    let permit = pool.acquire_permit().await.expect("permit");
    let in_flight = pool
      .admission
      .try_admit(permit, &pool.max_in_flight)
      .expect("admitted");
    let started = Instant::now();
    let deadline_at = started + Duration::from_millis(25);
    let report = pool.run_blocking(
      in_flight,
      started,
      deadline_at,
      "anydoc",
      DocumentFormat::Docx,
      Arc::from(&b"x"[..]),
      &ParseLimits::default(),
      ExtractionWants::ALL,
    );
    assert!(
      report.timed_out,
      "expired deadline during Broken retirement must classify as timeout"
    );
    assert!(matches!(
      report.result,
      Err(DocumentParseError::WorkerTimeout)
    ));
    assert_eq!(
      pool.spawned_worker_count(),
      1,
      "expired deadline before retry must not spawn a replacement worker"
    );

    release_tx.send(()).expect("release stderr thread");
  }

  assert_eq!(
    pool.retire(Duration::from_secs(2)).await,
    ParserRetireResult::Retired
  );
  assert!(pool.is_reaper_terminated());
  assert!(pool.is_fully_retired());
}

#[tokio::test]
async fn active_worker_panic_transfers_accounting_and_permit_atomically() {
  use super::pool::{ActiveWorker, StderrDrain, Worker};
  use super::pool_retire::{ParserRetireResult, WorkerIoThread};
  use std::sync::atomic::Ordering;
  use std::sync::mpsc;
  use std::time::Duration;

  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  pool.reaper_retry_interval_ms.store(5, Ordering::SeqCst);

  let permit = pool.acquire_permit().await.expect("sole permit");
  let in_flight = pool
    .admission
    .try_admit(permit, &pool.max_in_flight)
    .expect("admitted");
  let child = spawn_exiting_child();
  let pid = child.id();
  pool.spawned_workers.fetch_add(1, Ordering::SeqCst);

  let (release_tx, release_rx) = mpsc::channel::<()>();
  let io_handle = std::thread::spawn(move || {
    let _ = release_rx.recv();
  });

  let panic_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    let worker = Worker {
      child,
      stdin: None,
      stdout: None,
      stderr: StderrDrain::default(),
      pid,
    };
    let mut active = ActiveWorker::new(&pool, worker, in_flight);
    active.push_io_thread(WorkerIoThread::StderrDrain(io_handle));
    assert_eq!(pool.in_flight_count(), 1);
    panic!("simulated panic while holding ActiveWorker");
  }));
  assert!(panic_result.is_err());

  // Accounting must transfer atomically: in_flight -> 0, retiring -> 1, permit still held.
  assert_eq!(pool.in_flight_count(), 0);
  assert_eq!(pool.retiring_worker_count(), 1);
  assert!(
    tokio::time::timeout(Duration::from_millis(20), pool.acquire_permit())
      .await
      .is_err(),
    "permit must remain held after panic unwind until worker settles"
  );

  release_tx.send(()).expect("unblock IO thread");
  assert_eq!(
    pool.retire(Duration::from_secs(2)).await,
    ParserRetireResult::Retired
  );
  assert!(pool.is_reaper_terminated());
  assert!(pool.is_fully_retired());
}

#[tokio::test]
async fn spawn_failure_releases_in_flight_accounting_and_permit_cleanly() {
  use super::pool_retire::ParserRetireResult;
  use crate::documents::trait_api::ExtractionWants;
  use std::time::Duration;

  let pool = Arc::new(ParserWorkerPool::with_exe(
    PathBuf::from("rtwiki_nonexistent_parser_worker_exe_xyz"),
    1,
  ));
  let res = pool
    .parse(
      "doc.docx",
      DocumentFormat::Docx,
      b"payload",
      &ParseLimits::default(),
      ExtractionWants::ALL,
    )
    .await;
  assert!(matches!(res, Err(DocumentParseError::WorkerFailed(_))));
  assert_eq!(pool.in_flight_count(), 0);
  assert_eq!(pool.retiring_worker_count(), 0);
  assert_eq!(pool.spawned_worker_count(), 0);

  let permit = tokio::time::timeout(Duration::from_millis(200), pool.acquire_permit())
    .await
    .expect("permit must be released on spawn failure");
  assert!(permit.is_some());
  drop(permit);

  assert_eq!(
    pool.retire(Duration::from_secs(2)).await,
    ParserRetireResult::Retired
  );
  assert!(pool.is_fully_retired());
}

#[tokio::test]
async fn concurrent_retire_waits_across_atomic_in_flight_to_retiring_transfer() {
  use super::pool_retire::{ParserRetireResult, RetiringWorker, WorkerIoThread};
  use std::sync::atomic::Ordering;
  use std::sync::mpsc;
  use std::time::{Duration, Instant};

  let pool = Arc::new(ParserWorkerPool::with_exe(PathBuf::from("unused"), 1));
  pool.reaper_retry_interval_ms.store(5, Ordering::SeqCst);

  let permit = pool.acquire_permit().await.expect("sole permit");
  let mut in_flight = pool
    .admission
    .try_admit(permit, &pool.max_in_flight)
    .expect("admitted");

  let (release_tx, release_rx) = mpsc::channel::<()>();
  let io_handle = std::thread::spawn(move || {
    let _ = release_rx.recv();
  });
  let retiring = RetiringWorker::new(
    None,
    vec![WorkerIoThread::StderrDrain(io_handle)],
    in_flight.take_permit(),
  );

  // Start concurrent shutdown while in_flight == 1.
  let retire_pool = Arc::clone(&pool);
  let retire_task = tokio::spawn(async move { retire_pool.retire(Duration::from_secs(5)).await });
  while !pool.is_closed() {
    tokio::task::yield_now().await;
  }

  // Atomically register the unsettled worker into retiring BEFORE releasing in_flight.
  let (reaped, reclaimed) = pool.try_retire_bounded_reclaim_permit(
    retiring,
    Instant::now() + Duration::from_millis(5),
    Some(&mut in_flight),
  );
  assert!(!reaped);
  assert!(reclaimed.is_none());
  assert_eq!(pool.in_flight_count(), 0);
  assert_eq!(pool.retiring_worker_count(), 1);

  // Shutdown must NOT conclude prematurely while the transferred worker is unsettled.
  tokio::time::sleep(Duration::from_millis(30)).await;
  assert!(
    !retire_task.is_finished(),
    "retire() must wait until transferred retiring worker settles"
  );

  release_tx.send(()).expect("unblock IO thread");
  let retire_result = retire_task.await.expect("retire task joined");
  assert_eq!(retire_result, ParserRetireResult::Retired);
  assert!(pool.is_reaper_terminated());
  assert!(pool.is_fully_retired());
}
