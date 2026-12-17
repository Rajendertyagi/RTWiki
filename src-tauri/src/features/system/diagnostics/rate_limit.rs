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
    let Ok(mut hits) = self.hits.lock() else {
      return false;
    };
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
