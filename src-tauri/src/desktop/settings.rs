//! The shell's close-behaviour value.
//!
//! After P1.3 the shell opens no SQLite connection of its own: the backend's
//! [`DbWorker`] owns runtime settings I/O, and the shell keeps only this small
//! in-memory value, refreshed through the worker (and updated by the
//! backend's observer after a successful `PUT /api/settings/desktop`) so the
//! close handler never touches the database.
//!
//! [`DbWorker`]: crate::core::db::DbWorker

/// Window close behavior (mirrors CloseBehavior in shared constants).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CloseBehavior {
  #[default]
  Ask,
  Minimize,
  Quit,
}

impl CloseBehavior {
  /// The stored/API spelling, parsed strictly: an unknown value is `None` so
  /// the caller keeps its remembered value instead of resetting it.
  pub fn from_stored(raw: &str) -> Option<Self> {
    match raw {
      "ask" => Some(Self::Ask),
      "minimize" => Some(Self::Minimize),
      "quit" => Some(Self::Quit),
      _ => None,
    }
  }

  /// The stored/API spelling of this value.
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Ask => "ask",
      Self::Minimize => "minimize",
      Self::Quit => "quit",
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn every_known_behavior_round_trips() {
    for behavior in [
      CloseBehavior::Ask,
      CloseBehavior::Minimize,
      CloseBehavior::Quit,
    ] {
      assert_eq!(
        CloseBehavior::from_stored(behavior.as_str()),
        Some(behavior)
      );
    }
  }

  #[test]
  fn an_unknown_or_malformed_value_parses_to_none() {
    // Callers keep their remembered value on None - never a silent reset.
    for raw in ["", "tray", "Ask", "minimize ", "\"quit\""] {
      assert_eq!(CloseBehavior::from_stored(raw), None, "{raw:?}");
    }
  }

  #[test]
  fn the_default_is_ask() {
    assert_eq!(CloseBehavior::default(), CloseBehavior::Ask);
  }
}
