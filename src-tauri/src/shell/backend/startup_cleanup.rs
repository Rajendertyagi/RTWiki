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

  /// Drains all owned resources until every created resource genuinely settles
  /// (`GC-C1`, `C-02`). Never abandons or drops unsettled resources on a
  /// per-slice budget expiration, so `BackendEntry::Failed` is never published
  /// while live resources remain owned.
  pub(super) async fn settle_on_failure(mut self) -> Result<(), String> {
    loop {
      match self
        .settle_on_failure_with_budget(STARTUP_SETTLE_BUDGET)
        .await
      {
        Ok(()) => return Ok(()),
        Err((detail, remaining)) => {
          log::warn!(
            "Startup failure settlement still pending after {}ms ({detail}); continuing wait",
            STARTUP_SETTLE_BUDGET.as_millis()
          );
          self = remaining;
        }
      }
    }
  }

  /// Drains all owned resources with an explicit per-resource `budget`
  /// (`GC-C1`, `C-02`). If any resource does not settle before its deadline,
  /// retains ownership of all unsettled resources (never dropping them),
  /// continues best-effort teardown of remaining owned resources, logs the
  /// incomplete settlement without closing the logger, and returns
  /// `Err((detail, self))`.
  pub(super) async fn settle_on_failure_with_budget(
    mut self,
    budget: Duration,
  ) -> Result<(), (String, Self)> {
    let mut unsettled: Vec<&'static str> = Vec::new();

    if let Some(lifecycle) = self.lifecycle.take() {
      // Once the persistent coordinator exists, it owns worker, schedule,
      // listener, parser pool, and logger teardown. Publish `StartupSettling`
      // and request `StopServer` (not `Quit`, so an ordinary backend startup
      // failure never triggers a desktop app exit — `C-02`).
      lifecycle.enter_startup_settling();
      match lifecycle
        .request_shutdown(ShutdownAction::StopServer, budget)
        .await
      {
        ShutdownWait::Finished(_) => return Ok(()),
        ShutdownWait::TimedOut | ShutdownWait::CoordinatorFailed(_) => {
          unsettled.push("lifecycle coordinator");
          self.lifecycle = Some(lifecycle);
          if let Some(logger) = self.logger.as_ref() {
            logger.error(
              "Startup failure cleanup did not settle lifecycle coordinator within budget",
              &[("event", json!("startup_settlement_incomplete"))],
            );
            logger.flush();
          }
          let detail = format!(
            "unsettled startup resources after {}ms: {}",
            budget.as_millis(),
            unsettled.join(", ")
          );
          return Err((detail, self));
        }
      }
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
        tokio::time::sleep(Duration::from_millis(25).min(remaining)).await;
      }
      if !settled {
        unsettled.push("HTTP listener");
        self.listener = Some(listener);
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
        self.worker = Some(worker);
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
        tokio::time::sleep(Duration::from_millis(25).min(remaining)).await;
      }
      if !retired {
        unsettled.push("parser worker pool");
        self.parser_pool = Some(pool);
      }
    }

    if unsettled.is_empty() {
      if let Some(logger) = self.logger.take() {
        logger.flush();
        logger.close();
      }
      Ok(())
    } else {
      let detail = format!(
        "unsettled startup resources after {}ms: {}",
        budget.as_millis(),
        unsettled.join(", ")
      );
      if let Some(logger) = self.logger.as_ref() {
        logger.error(
          "Startup failure cleanup did not settle all resources within budget",
          &[
            ("event", json!("startup_settlement_incomplete")),
            ("detail", json!(detail)),
          ],
        );
        logger.flush();
      }
      Err((detail, self))
    }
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
