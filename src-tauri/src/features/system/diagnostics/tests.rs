use super::client_errors::{is_valid_zod_datetime, parse_client_error};
use super::debug_events::parse_debug_batch;
use super::scrub::{scrub_field, scrub_token};
use super::RateLimiter;
use serde_json::{json, Value};
use std::time::Duration;

#[test]
fn rate_limiter_matches_bun_rolling_window() {
  let limiter = RateLimiter::new(2, Duration::from_secs(60));
  assert!(limiter.allow());
  assert!(limiter.allow());
  assert!(!limiter.allow());
  let expired = RateLimiter::new(1, Duration::from_millis(1));
  assert!(expired.allow());
  std::thread::sleep(Duration::from_millis(5));
  assert!(expired.allow(), "hits older than the window expire");
}

#[test]
fn scrub_field_matches_bun() {
  let secrets: &[&str] = &["tok123"];
  assert_eq!(
    scrub_field("Comp tok123 tail", secrets),
    "Comp [redacted] tail"
  );
  assert_eq!(scrub_field("a\u{1}b\t c  d", secrets), "a b c d");
  assert_eq!(scrub_field("  padded  ", secrets), "padded");
  assert_eq!(scrub_field("", secrets), "");
  assert_eq!(
    scrub_token("page-tok123-tail", secrets),
    "page-[redacted]-tail"
  );
  assert_eq!(
    scrub_token("a\u{1}b", secrets),
    "a\u{1}b",
    "token scrub keeps controls"
  );
}

#[test]
fn scrub_handles_multiple_and_empty_secrets() {
  // A borrowed shutdown token behaves exactly like the owned form.
  let token = String::from("shutdown-secret");
  assert_eq!(
    scrub_field("x shutdown-secret y", &[token.as_str()]),
    "x [redacted] y"
  );
  // Several secrets are all removed, in the order given.
  assert_eq!(
    scrub_token("alpha beta alpha", &["alpha", "beta"]),
    "[redacted] [redacted] [redacted]"
  );
  // An empty secret is ignored; a naive replace would match between
  // every pair of characters and shred the value.
  assert_eq!(
    scrub_token("keep this text", &["", "this"]),
    "keep [redacted] text"
  );
  assert_eq!(scrub_field("keep this text", &[""]), "keep this text");
  // No secrets at all leaves the value alone (modulo field normalization).
  assert_eq!(scrub_token("nothing to hide", &[]), "nothing to hide");
}

#[test]
fn zod_datetime_matches_probed_shape() {
  for ok in [
    "2024-01-01T00:00:00Z",
    "2024-01-01T00:00:00.123Z",
    "2024-01-01T00:00:00.1234567890Z",
    "2024-02-29T00:00:00Z",
    "2000-02-29T00:00:00Z",
    "0000-01-01T00:00:00Z",
    "9999-12-31T23:59:59Z",
  ] {
    assert!(is_valid_zod_datetime(ok), "{ok}");
  }
  for bad in [
    "2024-01-01",
    "2024-01-01T00:00:00+02:00",
    "2024-01-01T00:00:00",
    "2024-01-01t00:00:00Z",
    "2024-01-01T00:00:00z",
    "2024-01-01 00:00:00Z",
    "2024-02-30T00:00:00Z",
    "2023-02-29T00:00:00Z",
    "1900-02-29T00:00:00Z",
    "2024-13-01T00:00:00Z",
    "2024-01-01T24:00:00Z",
    "2024-01-01T00:00:60Z",
    "2024-01-01T00:00Z",
    "2024-01-01T00:00:00.Z",
  ] {
    assert!(!is_valid_zod_datetime(bad), "{bad}");
  }
}

#[test]
fn client_error_validation_matches_probed_schema() {
  let base = json!({"event": "window_error", "correlationId": "abcd1234"});
  assert!(parse_client_error(&base).is_some());
  assert_eq!(
    parse_client_error(&base).expect("valid").page_type,
    "unknown"
  );
  for bad in [
    json!({"event": "nope", "correlationId": "abcd1234"}),
    json!({"event": "window_error", "correlationId": "abc"}),
    json!({"event": "window_error", "correlationId": "ab_cd"}),
    json!({"event": "window_error", "correlationId": "abcd1234", "pageType": null}),
    json!({"event": "window_error", "correlationId": "abcd1234", "component": null}),
    json!({"event": "window_error", "correlationId": "abcd1234", "clientTimestamp": "2024-01-01T00:00:00+02:00"}),
    json!({"event": "window_error", "correlationId": "abcd1234", "component": "x".repeat(101)}),
    json!(["not", "an", "object"]),
    json!(null),
  ] {
    assert!(parse_client_error(&bad).is_none(), "{bad}");
  }
  // Unknown fields are stripped, not refused.
  let with_unknown = json!({"event": "window_error", "correlationId": "abcd1234", "evil": "x"});
  assert!(parse_client_error(&with_unknown).is_some());
  // Code-point lengths: 100 astral characters pass, 101 refuse.
  let astral = "\u{1F600}".repeat(100);
  let ok = json!({"event": "window_error", "correlationId": "abcd1234", "component": astral});
  assert!(parse_client_error(&ok).is_some());
  let astral101 = "\u{1F600}".repeat(101);
  let bad = json!({"event": "window_error", "correlationId": "abcd1234", "component": astral101});
  assert!(parse_client_error(&bad).is_none());
}

#[test]
fn debug_batch_validation_matches_probed_schema() {
  let ev = json!({"ts": 1, "cat": "ui", "evt": "ui_tab_select"});
  let batch = |events: Value| json!({"session": "a1b2c3d4", "events": events});
  assert!(parse_debug_batch(&batch(json!([ev]))).is_some());
  for bad in [
    batch(json!([{"ts": 0, "cat": "ui", "evt": "ui_tab_select"}])),
    batch(json!([{"ts": 1.5, "cat": "ui", "evt": "ui_tab_select"}])),
    batch(json!([{"ts": "1", "cat": "ui", "evt": "ui_tab_select"}])),
    batch(json!([{"ts": 9007199254740992u64, "cat": "ui", "evt": "ui_tab_select"}])),
    batch(json!([{"ts": 1, "cat": "ui", "evt": "autosave_success"}])),
    batch(json!([{"ts": 1, "cat": "ui", "evt": "free_form_label"}])),
    batch(json!([{"ts": 1, "cat": "ui", "evt": "ui_tab_select", "evil": 1}])),
    batch(json!([{"ts": 1, "cat": "ui", "evt": "ui_tab_select", "pageId": null}])),
    batch(json!([{"ts": 1, "cat": "ui", "evt": "ui_tab_select", "hash": "DEADBEEF"}])),
    batch(json!([{"ts": 1, "cat": "ui", "evt": "ui_tab_select", "rev": -1}])),
    batch(json!([{"ts": 1, "cat": "ui", "evt": "ui_tab_select", "durMs": -0.1}])),
    batch(json!([])),
    json!({"session": "a1b2c3d", "events": [ev]}),
    json!({"session": "a1b2c3d4", "events": [ev], "evil": 1}),
  ] {
    assert!(parse_debug_batch(&bad).is_none(), "{bad}");
  }
  assert!(parse_debug_batch(&batch(
    json!([{"ts": 9007199254740991u64, "cat": "ui", "evt": "ui_tab_select"}])
  ))
  .is_some());
  assert!(parse_debug_batch(&batch(
    json!([{"ts": 1, "cat": "ui", "evt": "ui_tab_select", "durMs": 0, "rev": -0.0}])
  ))
  .is_some());
  let hundred: Vec<Value> = (0..100).map(|_| ev.clone()).collect();
  assert!(parse_debug_batch(&batch(json!(hundred))).is_some());
  let hundred_one: Vec<Value> = (0..101).map(|_| ev.clone()).collect();
  assert!(parse_debug_batch(&batch(json!(hundred_one))).is_none());
}

#[test]
fn rate_limiter_drops_expired_hits_from_the_front() {
  // A zero window expires every recorded hit, so each call pops the
  // front before admitting again: the deque never grows past one entry
  // and a thousand hits all succeed under max_hits = 1.
  let limiter = RateLimiter::new(1, Duration::ZERO);
  for _ in 0..1_000 {
    assert!(limiter.allow());
  }
}
