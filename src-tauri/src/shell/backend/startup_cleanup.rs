//! Bounded startup-failure resource settlement (`GC-C1`).
//!
//! Tracks every owned resource created across the startup phases. On failure at
//! any phase, [`StartupOwnedResources::settle_on_failure`] drains every created
//! resource within a bounded per-resource budget, continuing best-effort across
//! remaining resources if one is wedged, and returns an explicit error if any
//! resource did not settle before its deadline.

use super::listener::ListenerControl;
use super::options::BackendError;
use super::LISTENER_DRAIN_TIMEOUT;
use crate::core::db::DbWorker;
use crate::core::logging::SharedLogger;
use crate::core::shutdown_intent::ShutdownAction;
use crate::documents::worker::{ParserRetireResult, ParserWorkerPool};
use crate::shell::lifecycle::{Lifecycle, ShutdownWait};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Bounded per-resource budget for draining owned resources on startup failure
/// (`GC-C1`). Prevents a wedged resource from hanging startup failure forever
/// while still attempting best-effort teardown of every remaining resource.
const STARTUP_SETTLE_BUDGET: Duration = Duration::from_secs(30);
const STARTUP_SETTLE_SLICE: Duration = Duration::from_millis(250);

/// Tracks every owned resource created across the startup phases (`GC-C1`).
pub(super) struct StartupOwnedResources {
  pub(super) logger: Option<SharedLogger>,
  pub(super) worker: Option<Arc<DbWorker>>,
  pub(super) parser_pool: Option<Arc<ParserWorkerPool>>,
  pub(super) listener: Option<Arc<ListenerControl>>,
  pub(super) lifecycle: Option<Lifecycle>,
}

impl StartupOwnedResources {
  pub(super) fn new() -> Self {
    Self {
      logger: None,
      worker: None,
      parser_pool: None,
      listener: None,
      lifecycle: None,
    }
  }

  /// Drains all owned resources within [`STARTUP_SETTLE_BUDGET`] (`GC-C1`).
  pub(super) async fn settle_on_failure(self) -> Result<(), String> {
    self
      .settle_on_failure_with_budget(STARTUP_SETTLE_BUDGET)
      .await
  }

  /// Drains all owned resources with an explicit per-resource `budget`.
  /// If a resource does not settle before its deadline, records the failure,
  /// continues best-effort teardown of remaining owned resources, logs the
  /// incomplete settlement before closing the logger, and returns `Err`.
  pub(super) async fn settle_on_failure_with_budget(
    mut self,
    budget: Duration,
  ) -> Result<(), String> {
    let mut unsettled: Vec<&'static str> = Vec::new();

    if let Some(lifecycle) = self.lifecycle.take() {
      // Once the persistent coordinator exists, it owns worker, schedule,
      // listener, parser pool, and logger teardown. Publish `StartupSettling`
      // and wait within the bounded budget.
      lifecycle.enter_startup_settling();
      if matches!(
        lifecycle
          .request_shutdown(ShutdownAction::Quit, budget)
          .await,
        ShutdownWait::Finished(_)
      ) {
        return Ok(());
      }
      unsettled.push("lifecycle coordinator");
      if let Some(logger) = self.logger.take() {
        logger.error(
          "Startup failure cleanup timed out waiting for lifecycle coordinator",
          &[("event", json!("startup_settlement_incomplete"))],
        );
        logger.flush();
      }
      return Err(format!(
        "unsettled startup resources after {}ms: {}",
        budget.as_millis(),
        unsettled.join(", ")
      ));
    }

    if let Some(listener) = self.listener.take() {
      let deadline = Instant::now() + budget;
      let mut settled = false;
      loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
          break;
        }
        let slice = remaining
          .min(LISTENER_DRAIN_TIMEOUT)
          .min(STARTUP_SETTLE_SLICE);
        if listener.stop(slice).await.settled {
          settled = true;
          break;
        }
        tokio::task::yield_now().await;
      }
      if !settled {
        unsettled.push("HTTP listener");
      }
    }

    if let Some(worker) = self.worker.take() {
      let deadline = Instant::now() + budget;
      let mut closed = false;
      loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
          break;
        }
        let slice = remaining.min(STARTUP_SETTLE_SLICE);
        if worker.close(slice).await.closed {
          closed = true;
          break;
        }
        let wait_rem = deadline.saturating_duration_since(Instant::now());
        if wait_rem.is_zero() {
          break;
        }
        let _ = worker
          .wait_for_detached_exit(wait_rem.min(STARTUP_SETTLE_SLICE))
          .await;
      }
      if !closed {
        unsettled.push("database worker");
      }
    }

    if let Some(pool) = self.parser_pool.take() {
      let deadline = Instant::now() + budget;
      let mut retired = false;
      loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
          break;
        }
        let slice = remaining.min(STARTUP_SETTLE_SLICE);
        if pool.retire(slice).await == ParserRetireResult::Retired {
          retired = true;
          break;
        }
        tokio::task::yield_now().await;
      }
      if !retired {
        unsettled.push("parser worker pool");
      }
    }

    let result = if unsettled.is_empty() {
      Ok(())
    } else {
      Err(format!(
        "unsettled startup resources after {}ms: {}",
        budget.as_millis(),
        unsettled.join(", ")
      ))
    };

    if let Some(logger) = self.logger.take() {
      if let Err(detail) = &result {
        logger.error(
          "Startup failure cleanup did not settle all resources within budget",
          &[
            ("event", json!("startup_settlement_incomplete")),
            ("detail", json!(detail)),
          ],
        );
      }
      logger.flush();
      logger.close();
    }
    result
  }
}

pub(super) fn finish_startup_failure(
  error: BackendError,
  settle: Result<(), String>,
) -> BackendError {
  match settle {
    Ok(()) => error,
    Err(detail) => {
      BackendError::Lifecycle(format!("{error}; startup cleanup incomplete: {detail}"))
    }
  }
}
