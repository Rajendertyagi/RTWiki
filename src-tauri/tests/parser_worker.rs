//! Phase 6 worker-process hard-timeout proof (plan §6.3/§6.4).
//!
//! Spawns the real `rtwiki` binary in `--rtwiki-parser-worker` mode:
//! - a normal anydoc parse round-trips through the framed stdin/stdout
//!   protocol and the child exits cleanly (reaped);
//! - the env-gated slow-test parser (see `documents::worker`) blows a
//!   200 ms deadline: the parent must return a timeout refusal within a
//!   bounded time AND the child must be dead — `wait()` collected its
//!   status (`reaped`), so no zombie/orphan survives;
//! - four concurrent slow parses on a two-permit pool never exceed two
//!   in flight (proved by the pool's high-water counter, not by timing).

use rtwiki_lib::documents::trait_api::{
  DocumentFormat, DocumentParseError, ParseLimits, RefusalDetail,
};
use rtwiki_lib::documents::worker::{ParserWorkerPool, SLOW_TEST_PARSER_ID};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

fn corpus(name: &str) -> Vec<u8> {
  let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    .join("tests/fixtures/parser-corpus")
    .join(name);
  std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn pool() -> ParserWorkerPool {
  let exe = PathBuf::from(env!("CARGO_BIN_EXE_rtwiki"));
  ParserWorkerPool::with_exe(exe, 2)
}

#[test]
fn worker_round_trips_a_normal_parse_and_reaps_the_child() {
  let bytes = corpus("sample.docx");
  let report = pool().parse_report(
    "anydoc",
    DocumentFormat::Docx,
    &bytes,
    &ParseLimits::default(),
  );
  assert!(report.pid > 0, "worker pid recorded");
  assert!(report.reaped, "child exit status collected");
  assert!(!report.timed_out);
  let document = report.result.expect("docx parse succeeds through worker");
  assert_eq!(document.format, DocumentFormat::Docx);
  let markdown = document.markdown.expect("markdown present");
  assert!(
    markdown.contains("SPIKE_TOKEN_DOCX"),
    "markdown carries the fixture token: {markdown:.200}"
  );
  assert_eq!(document.images.len(), 1, "Bun extracts one docx image");
}

#[test]
fn worker_round_trips_pdf_through_pdf_oxide() {
  let bytes = corpus("sample.pdf");
  let report = pool().parse_report("pdf-oxide", DocumentFormat::Pdf, &bytes, &ParseLimits::default());
  assert!(report.pid > 0, "worker pid recorded");
  assert!(report.reaped, "child exit status collected");
  assert!(!report.timed_out);
  let document = report.result.expect("pdf parse succeeds through worker");
  assert_eq!(document.format, DocumentFormat::Pdf);
  let markdown = document.markdown.expect("markdown present");
  assert!(
    markdown.contains("SPIKE_TOKEN_PDF"),
    "markdown carries the fixture token: {markdown:.200}"
  );
  assert_eq!(document.images.len(), 0, "Bun extracts no pdf images here");
}

#[test]
fn worker_round_trips_signatureless_text() {
  let bytes = corpus("sample.txt");
  let report = pool().parse_report("text-csv", DocumentFormat::Txt, &bytes, &ParseLimits::default());
  assert!(report.reaped);
  let document = report.result.expect("txt parse succeeds through worker");
  assert_eq!(
    document.markdown.as_deref(),
    Some("SPIKE_TOKEN_TXT plain text line one\nsecond line here\n")
  );
}

#[test]
fn worker_kills_and_reaps_a_child_that_misses_the_deadline() {
  // The slow-test parser sleeps 60 s in the worker; a 200 ms deadline must
  // kill it. Production never sets the env gate or requests this id.
  let exe = PathBuf::from(env!("CARGO_BIN_EXE_rtwiki"));
  let pool = ParserWorkerPool::with_exe(exe, 1)
    .with_env("RTWIKI_PARSER_WORKER_ALLOW_SLOW_TEST", "1");
  let mut limits = ParseLimits::default();
  limits.deadline = Duration::from_millis(200);

  let report = pool.parse_report(SLOW_TEST_PARSER_ID, DocumentFormat::Docx, b"not even a real docx", &limits);

  assert!(report.timed_out, "deadline expiry reported as timeout");
  assert_eq!(
    report.result.unwrap_err(),
    DocumentParseError::WorkerTimeout
  );
  assert_eq!(
    DocumentParseError::WorkerTimeout.refusal_detail(),
    Some(RefusalDetail::Timeout)
  );
  assert!(
    report.elapsed >= Duration::from_millis(150),
    "deadline actually waited out: {:?}",
    report.elapsed
  );
  assert!(
    report.elapsed < Duration::from_secs(10),
    "parent returned within bound: {:?}",
    report.elapsed
  );
  assert!(report.pid > 0, "worker pid recorded");
  assert!(
    report.reaped,
    "child killed and reaped via wait() — no zombie survives"
  );
}

#[test]
fn concurrent_parses_never_exceed_the_permit_bound() {
  // Four slow-test parses racing on a two-permit pool. Each worker sleeps
  // far past the deadline, so a parse without a permit would overlap; the
  // pool's high-water counter must stay at two. With one permit it would
  // be one, with no semaphore four.
  let exe = PathBuf::from(env!("CARGO_BIN_EXE_rtwiki"));
  let pool = Arc::new(
    ParserWorkerPool::with_exe(exe, 2).with_env("RTWIKI_PARSER_WORKER_ALLOW_SLOW_TEST", "1"),
  );
  let mut limits = ParseLimits::default();
  limits.deadline = Duration::from_millis(150);

  let handles: Vec<_> = (0..4)
    .map(|_| {
      let pool = Arc::clone(&pool);
      let limits = limits.clone();
      std::thread::spawn(move || {
        pool.parse_report(SLOW_TEST_PARSER_ID, DocumentFormat::Docx, b"x", &limits)
      })
    })
    .collect();
  for handle in handles {
    let report = handle.join().expect("thread");
    assert!(report.timed_out, "slow worker hits the deadline");
  }

  let peak = pool.max_in_flight();
  assert!(peak <= 2, "semaphore bound exceeded: {peak} in flight");
  assert_eq!(peak, 2, "the test actually exercised concurrent parses");
}

#[test]
fn worker_refuses_an_unknown_parser_id() {
  let report = pool().parse_report("no-such-parser", DocumentFormat::Docx, b"bytes", &ParseLimits::default());
  assert!(report.reaped);
  assert!(matches!(
    report.result,
    Err(DocumentParseError::UnsupportedParser { .. })
  ));
}
