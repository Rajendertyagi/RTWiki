//! Rolling-window rate limiter — port of `createRateLimiter`
//! (`src/server/utils/shared.ts:25-34`).

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Bounded rolling-window rate limiter. Retains only timestamps
/// inside the current window, so memory stays proportional to the
/// configured maximum. A refused hit is not recorded; an admitted
/// hit is recorded even if the request later fails validation,
/// exactly as Bun's closure behaves.
pub struct RateLimiter {
  max_hits: usize,
  window: Duration,
  // Oldest first: timestamps are pushed in increasing order, so expired
  // hits are always at the front and are dropped with `pop_front`
  // instead of a full `Vec::retain` scan per hit.
  hits: Mutex<VecDeque<Instant>>,
}

impl RateLimiter {
  pub fn new(max_hits: usize, window: Duration) -> Self {
    Self {
      max_hits,
      window,
      hits: Mutex::new(VecDeque::new()),
    }
  }

  /// True when the hit is admitted (and recorded).
  pub fn allow(&self) -> bool {
    let now = Instant::now();
    // A panic while the window was locked must not lock this limiter
    // into refusing every request forever: recover the recorded hits
    // and keep enforcing the rolling window over them.
    let mut hits = self.hits.lock().unwrap_or_else(|e| e.into_inner());
    while let Some(oldest) = hits.front() {
      if now.duration_since(*oldest) < self.window {
        break;
      }
      hits.pop_front();
    }
    if hits.len() >= self.max_hits {
      return false;
    }
    hits.push_back(now);
    true
  }
}

#[cfg(test)]
mod tests {
  use super::RateLimiter;
  use std::time::Duration;

  /// Panics while holding the hits lock, poisoning the mutex. Lives
  /// here rather than in the sibling `tests.rs` because it needs the
  /// private field.
  fn poison_hits(limiter: &RateLimiter) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      let _guard = limiter.hits.lock().expect("fresh mutex");
      panic!("intentional panic to poison the hits mutex");
    }));
  }

  #[test]
  fn poisoned_limiter_still_enforces_the_rolling_window() {
    let limiter = RateLimiter::new(2, Duration::from_secs(60));
    assert!(limiter.allow());
    assert!(limiter.allow());
    poison_hits(&limiter);
    // Recovery, not refusal: the recorded hits still fill the window.
    assert!(
      !limiter.allow(),
      "a full window still refuses after poisoning, not because of it"
    );
    // And the window still rolls: an expired hit is dropped, not kept.
    let expired = RateLimiter::new(1, Duration::from_millis(1));
    assert!(expired.allow());
    std::thread::sleep(Duration::from_millis(5));
    poison_hits(&expired);
    assert!(expired.allow(), "an expired hit is dropped after poisoning");
    assert!(!expired.allow(), "the fresh hit fills the window again");
  }
}
