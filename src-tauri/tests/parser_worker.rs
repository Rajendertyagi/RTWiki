//! Phase 6 worker-process hard-timeout proof (plan §6.3/§6.4).
//!
//! Spawns the real `rtwiki` binary in `--rtwiki-parser-worker` mode:
//! - a normal anydoc parse round-trips through the framed stdin/stdout
//!   protocol;
//! - a worker is reused across two parses, retires after its idle timeout,
//!   and is killed and replaced when it misses a deadline;
//! - the env-gated slow-test parser blows a 200 ms deadline: the parent must
//!   return a timeout refusal within a bounded time AND the child must be
//!   dead — `wait()` collected its status (`reaped`), so no zombie/orphan
//!   survives;
//! - shutdown refuses new parses and reaps every worker it spawned;
//! - four concurrent slow parses on a two-permit pool never exceed two
//!   in flight (proved by the pool's high-water counter, not by timing);
//! - a queued parse's permit wait counts against its deadline, so it
//!   times out without ever spawning a worker.

use rtwiki_lib::documents::trait_api::{
  DocumentFormat, DocumentParseError, ExtractionWants, ParseLimits, RefusalDetail,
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

fn worker_exe() -> PathBuf {
  PathBuf::from(env!("CARGO_BIN_EXE_rtwiki"))
}

fn pool() -> Arc<ParserWorkerPool> {
  Arc::new(ParserWorkerPool::with_exe(worker_exe(), 2))
}

#[tokio::test]
async fn worker_round_trips_a_normal_parse() {
  let bytes = corpus("sample.docx");
  let report = pool()
    .parse_report(
      "anydoc",
      DocumentFormat::Docx,
      &bytes,
      &ParseLimits::default(),
      ExtractionWants::ALL,
    )
    .await;
  assert!(report.pid > 0, "worker pid recorded");
  assert!(
    !report.reaped,
    "a successful parse returns its worker to the pool instead of reaping it"
  );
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

#[tokio::test]
async fn attachment_only_wants_skip_markdown_and_images() {
  let bytes = corpus("sample.docx");
  let report = pool()
    .parse_report(
      "anydoc",
      DocumentFormat::Docx,
      &bytes,
      &ParseLimits::default(),
      ExtractionWants::TEXT_ONLY,
    )
    .await;
  let document = report.result.expect("docx parse succeeds through worker");
  assert_eq!(document.format, DocumentFormat::Docx);
  assert_eq!(
    document.markdown, None,
    "Markdown not rendered when discarded"
  );
  assert!(
    document.images.is_empty(),
    "images not extracted when discarded"
  );
  assert!(
    document.warnings.is_empty(),
    "no image warnings for skipped work"
  );
  assert!(
    document.text.contains("SPIKE_TOKEN_DOCX"),
    "search text still extracted: {}",
    document.text
  );
}

#[tokio::test]
async fn worker_round_trips_pdf_through_pdf_oxide() {
  let bytes = corpus("sample.pdf");
  let report = pool()
    .parse_report(
      "pdf-oxide",
      DocumentFormat::Pdf,
      &bytes,
      &ParseLimits::default(),
      ExtractionWants::ALL,
    )
    .await;
  assert!(report.pid > 0, "worker pid recorded");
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

#[tokio::test]
async fn worker_round_trips_signatureless_text() {
  let bytes = corpus("sample.txt");
  let report = pool()
    .parse_report(
      "text-csv",
      DocumentFormat::Txt,
      &bytes,
      &ParseLimits::default(),
      ExtractionWants::ALL,
    )
    .await;
  let document = report.result.expect("txt parse succeeds through worker");
  assert_eq!(
    document.markdown.as_deref(),
    Some("SPIKE_TOKEN_TXT plain text line one\nsecond line here\n")
  );
}

#[tokio::test]
async fn a_worker_is_reused_across_two_parses() {
  // One permit means the second parse can only run on the first parse's
  // worker if the pool really kept it alive.
  let pool = Arc::new(ParserWorkerPool::with_exe(worker_exe(), 1));
  let bytes = corpus("sample.docx");
  let first = pool
    .parse_report(
      "anydoc",
      DocumentFormat::Docx,
      &bytes,
      &ParseLimits::default(),
      ExtractionWants::ALL,
    )
    .await;
  let second = pool
    .parse_report(
      "anydoc",
      DocumentFormat::Docx,
      &bytes,
      &ParseLimits::default(),
      ExtractionWants::ALL,
    )
    .await;
  assert!(first.result.is_ok(), "first parse: {:?}", first.result);
  assert!(second.result.is_ok(), "second parse: {:?}", second.result);
  assert_eq!(
    first.pid, second.pid,
    "the same worker process served both parses"
  );
  assert_eq!(pool.spawned_worker_count(), 1, "one spawn for two parses");
  assert_eq!(pool.idle_worker_count(), 1, "worker waits for more work");
  assert!(pool.shutdown(Duration::from_secs(5)));
  assert_eq!(pool.spawned_worker_count(), pool.reaped_worker_count());
}

#[tokio::test]
async fn an_idle_worker_retires_after_the_idle_timeout() {
  let pool = Arc::new(
    ParserWorkerPool::with_exe(worker_exe(), 1).with_idle_timeout(Duration::from_millis(100)),
  );
  let bytes = corpus("sample.docx");
  let first = pool
    .parse_report(
      "anydoc",
      DocumentFormat::Docx,
      &bytes,
      &ParseLimits::default(),
      ExtractionWants::ALL,
    )
    .await;
  assert!(first.result.is_ok());
  // Well past the worker's idle timeout: it exits on its own.
  tokio::time::sleep(Duration::from_millis(600)).await;
  let second = pool
    .parse_report(
      "anydoc",
      DocumentFormat::Docx,
      &bytes,
      &ParseLimits::default(),
      ExtractionWants::ALL,
    )
    .await;
  assert!(second.result.is_ok());
  assert_ne!(
    first.pid, second.pid,
    "the retired worker was replaced instead of reused"
  );
  assert_eq!(pool.spawned_worker_count(), 2);
  assert!(pool.shutdown(Duration::from_secs(5)));
}

fn slow_pool(permits: usize) -> Arc<ParserWorkerPool> {
  Arc::new(
    ParserWorkerPool::with_exe(worker_exe(), permits)
      .with_env("RTWIKI_PARSER_WORKER_ALLOW_SLOW_TEST", "1"),
  )
}

#[tokio::test]
async fn worker_kills_and_reaps_a_child_that_misses_the_deadline() {
  // The slow-test parser sleeps 60 s in the worker; a 200 ms deadline must
  // kill it. Production never sets the env gate or requests this id.
  let pool = slow_pool(1);
  let limits = ParseLimits {
    deadline: Duration::from_millis(200),
    ..Default::default()
  };

  let report = pool
    .parse_report(
      SLOW_TEST_PARSER_ID,
      DocumentFormat::Docx,
      b"not even a real docx",
      &limits,
      ExtractionWants::ALL,
    )
    .await;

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
  assert!(pool.shutdown(Duration::from_secs(5)));
}

#[tokio::test]
async fn a_timed_out_worker_is_replaced_for_the_next_parse() {
  let pool = slow_pool(1);
  let limits = ParseLimits {
    deadline: Duration::from_millis(200),
    ..Default::default()
  };
  let timed_out = pool
    .parse_report(
      SLOW_TEST_PARSER_ID,
      DocumentFormat::Docx,
      b"x",
      &limits,
      ExtractionWants::ALL,
    )
    .await;
  assert!(timed_out.timed_out);
  assert!(timed_out.reaped);

  let next = pool
    .parse_report(
      "anydoc",
      DocumentFormat::Docx,
      &corpus("sample.docx"),
      &ParseLimits::default(),
      ExtractionWants::ALL,
    )
    .await;
  assert!(next.result.is_ok(), "replacement serves the next parse");
  assert_ne!(next.pid, timed_out.pid, "the killed worker was not reused");
  assert_eq!(pool.spawned_worker_count(), 2, "one replacement spawned");
  assert!(pool.shutdown(Duration::from_secs(5)));
  assert_eq!(pool.spawned_worker_count(), pool.reaped_worker_count());
}

#[tokio::test]
async fn shutdown_refuses_new_parses_and_reaps_every_worker() {
  let pool = Arc::new(ParserWorkerPool::with_exe(worker_exe(), 1));
  let report = pool
    .parse_report(
      "anydoc",
      DocumentFormat::Docx,
      &corpus("sample.docx"),
      &ParseLimits::default(),
      ExtractionWants::ALL,
    )
    .await;
  assert!(report.result.is_ok());
  assert_eq!(pool.idle_worker_count(), 1);

  assert!(pool.shutdown(Duration::from_secs(5)));
  assert!(pool.is_closed());
  assert_eq!(
    pool.idle_worker_count(),
    0,
    "idle worker killed and removed"
  );
  assert_eq!(
    pool.spawned_worker_count(),
    pool.reaped_worker_count(),
    "every child handle was reaped"
  );

  let refused = pool
    .parse_report(
      "anydoc",
      DocumentFormat::Docx,
      &corpus("sample.docx"),
      &ParseLimits::default(),
      ExtractionWants::ALL,
    )
    .await;
  assert_eq!(refused.pid, 0, "no process spawned after shutdown");
  assert!(!refused.timed_out);
  assert!(
    matches!(refused.result, Err(DocumentParseError::WorkerFailed(ref message)) if message.contains("closed")),
    "typed refusal: {:?}",
    refused.result
  );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_parses_never_exceed_the_permit_bound() {
  // Four slow-test parses racing on a two-permit pool. Each worker sleeps
  // far past the deadline, so a parse without a permit would overlap; the
  // pool's high-water counter must stay at two. With one permit it would
  // be one, with no semaphore four.
  let pool = slow_pool(2);
  let limits = ParseLimits {
    deadline: Duration::from_millis(150),
    ..Default::default()
  };

  let mut handles = Vec::new();
  for _ in 0..4 {
    let pool = Arc::clone(&pool);
    let limits = limits.clone();
    handles.push(tokio::spawn(async move {
      pool
        .parse_report(
          SLOW_TEST_PARSER_ID,
          DocumentFormat::Docx,
          b"x",
          &limits,
          ExtractionWants::ALL,
        )
        .await
    }));
  }
  for handle in handles {
    let report = handle.await.expect("task");
    assert!(report.timed_out, "slow worker hits the deadline");
  }

  let peak = pool.max_in_flight();
  assert!(peak <= 2, "semaphore bound exceeded: {peak} in flight");
  assert_eq!(peak, 2, "the test actually exercised concurrent parses");
  assert!(pool.shutdown(Duration::from_secs(5)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn permit_wait_counts_against_the_deadline() {
  // One permit, two slow parses. The first holds the permit far past the
  // second's deadline; the second's permit wait consumes its own deadline,
  // so it times out *without spawning* (pid 0) instead of queueing
  // unboundedly with a full byte copy held.
  let pool = slow_pool(1);
  let first_limits = ParseLimits {
    deadline: Duration::from_millis(400),
    ..Default::default()
  };
  let second_limits = ParseLimits {
    deadline: Duration::from_millis(150),
    ..Default::default()
  };

  let first = {
    let pool = Arc::clone(&pool);
    tokio::spawn(async move {
      pool
        .parse_report(
          SLOW_TEST_PARSER_ID,
          DocumentFormat::Docx,
          b"x",
          &first_limits,
          ExtractionWants::ALL,
        )
        .await
    })
  };
  // Give the first parse the permit before queueing the second.
  tokio::time::sleep(Duration::from_millis(50)).await;
  let second = {
    let pool = Arc::clone(&pool);
    tokio::spawn(async move {
      pool
        .parse_report(
          SLOW_TEST_PARSER_ID,
          DocumentFormat::Docx,
          b"x",
          &second_limits,
          ExtractionWants::ALL,
        )
        .await
    })
  };

  let first = first.await.expect("task");
  let second = second.await.expect("task");
  assert!(first.timed_out);
  assert!(second.timed_out, "permit wait is inside the deadline");
  assert_eq!(second.pid, 0, "no worker was spawned for the queued parse");
  assert!(
    second.elapsed >= Duration::from_millis(150),
    "waited out the deadline: {:?}",
    second.elapsed
  );
  assert!(pool.shutdown(Duration::from_secs(5)));
}

#[tokio::test]
async fn worker_refuses_an_unknown_parser_id() {
  let pool = pool();
  let report = pool
    .parse_report(
      "no-such-parser",
      DocumentFormat::Docx,
      b"bytes",
      &ParseLimits::default(),
      ExtractionWants::ALL,
    )
    .await;
  assert!(matches!(
    report.result,
    Err(DocumentParseError::UnsupportedParser { .. })
  ));
  assert!(pool.shutdown(Duration::from_secs(5)));
}
