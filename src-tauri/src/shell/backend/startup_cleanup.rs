//! Startup-failure resource settlement with explicit ownership (`GC-C1`, `F3`).
//!
//! Tracks every owned resource created across the startup phases. On failure at
//! any phase, [`StartupOwnedResources::settle_on_failure`] drains every created
//! resource, continuing event-driven cleanup across recoverable timeouts while
//! halting immediately on non-recoverable states (`CoordinatorFailed` or
//! `DetachedUnconfirmed`) and returning explicit ownership so unsettled
//! resources are never dropped or mistaken for settled.

use super::listener::ListenerControl;
use super::options::BackendError;
use super::LISTENER_DRAIN_TIMEOUT;
use crate::core::db::{DbWorker, DetachedWait};
use crate::core::logging::SharedLogger;
use crate::core::shutdown_intent::ShutdownAction;
use crate::documents::worker::{ParserRetireResult, ParserWorkerPool};
use crate::shell::lifecycle::{Lifecycle, ShutdownWait};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Bounded per-resource slice for draining owned resources on startup failure
/// (`GC-C1`, `F3`).
const STARTUP_SETTLE_BUDGET: Duration = Duration::from_secs(30);
const STARTUP_SETTLE_SLICE: Duration = Duration::from_millis(250);

/// Explicit ownership outcome of startup-failure cleanup (`F3`).
pub enum StartupFailureOwnership {
  /// Every created startup resource settled and the logger closed cleanly.
  Settled,
  /// The persistent lifecycle coordinator still owns the remaining resources
  /// (for example after `Finished(StopServer)` or `CoordinatorFailed`); the
  /// caller must retain [`Lifecycle`] and never authorize exit while it owns work.
  CoordinatorOwned(Lifecycle),
  /// Non-coordinator resources (listener, DB worker, parser pool, logger)
  /// could not be confirmed settled; retained explicitly so nothing is dropped.
  Unsettled(Box<StartupOwnedResources>),
}

/// Failure returned by [`super::start_backend`], pairing the user-facing
/// [`BackendError`] with explicit [`StartupFailureOwnership`] (`F3`).
pub struct StartupFailure {
  pub error: BackendError,
  pub ownership: StartupFailureOwnership,
}

impl std::fmt::Debug for StartupFailure {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let ownership = match &self.ownership {
      StartupFailureOwnership::Settled => "Settled",
      StartupFailureOwnership::CoordinatorOwned(_) => "CoordinatorOwned",
      StartupFailureOwnership::Unsettled(_) => "Unsettled",
    };
    f.debug_struct("StartupFailure")
      .field("error", &self.error)
      .field("ownership", &ownership)
      .finish()
  }
}

impl std::fmt::Display for StartupFailure {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{}", self.error)
  }
}

impl std::error::Error for StartupFailure {}

/// Tracks every owned resource created across the startup phases (`GC-C1`, `F3`).
pub struct StartupOwnedResources {
  pub(super) logger: Option<SharedLogger>,
  pub(super) worker: Option<Arc<DbWorker>>,
  pub(super) parser_pool: Option<Arc<ParserWorkerPool>>,
  pub(super) listener: Option<Arc<ListenerControl>>,
  pub(super) lifecycle: Option<Lifecycle>,
}

enum SettleStep {
  Settled,
  /// `Finished(StopServer)` settled DB/listener/parser cleanly, but the logger
  /// remains open and the coordinator remains alive until `Quit`/`Restart`
  /// closes the logger (`F3`).
  CompletedCoordinatorOwned(Lifecycle),
  Pending {
    detail: String,
    remaining: StartupOwnedResources,
  },
  NonRecoverable {
    detail: String,
    ownership: StartupFailureOwnership,
  },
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

  /// Whether any created startup resource is still held unsettled (`F3`).
  pub fn has_owned_work(&self) -> bool {
    self.lifecycle.is_some()
      || self.listener.is_some()
      || self.worker.is_some()
      || self.parser_pool.is_some()
      || self.logger.is_some()
  }

  /// Drains all owned resources until every created resource genuinely settles
  /// or reaches a non-recoverable unsettled state (`GC-C1`, `C-02`, `F3`).
  ///
  /// - Recoverable timeouts keep waiting so live resources are never dropped.
  /// - Non-recoverable failures (`CoordinatorFailed` or `DetachedUnconfirmed`)
  ///   stop immediately and return explicit [`StartupFailureOwnership`] so the
  ///   caller retains ownership and never authorizes process exit.
  pub(super) async fn settle_on_failure(mut self) -> (Option<String>, StartupFailureOwnership) {
    loop {
      match self.settle_step(STARTUP_SETTLE_BUDGET).await {
        SettleStep::Settled => return (None, StartupFailureOwnership::Settled),
        SettleStep::CompletedCoordinatorOwned(lifecycle) => {
          return (None, StartupFailureOwnership::CoordinatorOwned(lifecycle));
        }
        SettleStep::Pending { detail, remaining } => {
          log::warn!(
            "Startup failure settlement still pending after {}ms ({detail}); continuing wait",
            STARTUP_SETTLE_BUDGET.as_millis()
          );
          self = remaining;
        }
        SettleStep::NonRecoverable { detail, ownership } => {
          return (Some(detail), ownership);
        }
      }
    }
  }

  /// Drains all owned resources with an explicit per-resource `budget`
  /// (`GC-C1`, `C-02`, `F3`). Used by tests to verify bounded per-slice
  /// behavior and ownership preservation.
  #[cfg(test)]
  pub(super) async fn settle_on_failure_with_budget(
    self,
    budget: Duration,
  ) -> Result<StartupFailureOwnership, (String, Self)> {
    match self.settle_step(budget).await {
      SettleStep::Settled => Ok(StartupFailureOwnership::Settled),
      SettleStep::CompletedCoordinatorOwned(lifecycle) => {
        Ok(StartupFailureOwnership::CoordinatorOwned(lifecycle))
      }
      SettleStep::Pending { detail, remaining } => Err((detail, remaining)),
      SettleStep::NonRecoverable { detail, ownership } => {
        let mut remaining = Self::new();
        match ownership {
          StartupFailureOwnership::Settled => return Ok(StartupFailureOwnership::Settled),
          StartupFailureOwnership::CoordinatorOwned(lifecycle) => {
            remaining.lifecycle = Some(lifecycle);
          }
          StartupFailureOwnership::Unsettled(owned) => {
            remaining = *owned;
          }
        }
        Err((detail, remaining))
      }
    }
  }

  async fn settle_step(mut self, budget: Duration) -> SettleStep {
    let mut unsettled: Vec<&'static str> = Vec::new();
    let mut non_recoverable = false;

    if let Some(lifecycle) = self.lifecycle.take() {
      // Once the persistent coordinator exists, it owns worker, schedule,
      // listener, parser pool, and logger teardown. Publish `StartupSettling`
      // (without overwriting `CoordinatorFailed` or `Finished`) and request
      // `StopServer` so an ordinary startup failure never triggers desktop Quit.
      lifecycle.enter_startup_settling();
      match lifecycle
        .request_shutdown_with_cause(
          ShutdownAction::StopServer,
          crate::core::shutdown_intent::LifecycleCause::Startup,
          budget,
        )
        .await
      {
        ShutdownWait::Finished(outcome) if outcome.action.is_exit_action() => {
          return SettleStep::Settled;
        }
        ShutdownWait::Finished(_) => {
          // `Finished(StopServer)` leaves the logger open and the persistent
          // coordinator alive until `Quit`/`Restart` closes the logger (`F3`).
          return SettleStep::CompletedCoordinatorOwned(lifecycle);
        }
        ShutdownWait::CoordinatorFailed(detail) => {
          if let Some(logger) = self.logger.as_ref() {
            logger.error(
              "Startup failure cleanup halted: lifecycle coordinator failed",
              &[
                ("event", json!("startup_settlement_coordinator_failed")),
                ("detail", json!(detail)),
              ],
            );
            logger.flush();
          }
          return SettleStep::NonRecoverable {
            detail: format!("lifecycle coordinator failed: {detail}"),
            ownership: StartupFailureOwnership::CoordinatorOwned(lifecycle),
          };
        }
        ShutdownWait::TimedOut => {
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
          return SettleStep::Pending {
            detail,
            remaining: self,
          };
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
        match worker
          .wait_for_detached_exit(wait_rem.min(STARTUP_SETTLE_SLICE))
          .await
        {
          DetachedWait::Settled | DetachedWait::ReadyToJoin | DetachedWait::TimedOut => {}
          DetachedWait::Unconfirmed => {
            non_recoverable = true;
            break;
          }
        }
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
      SettleStep::Settled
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
      if non_recoverable {
        SettleStep::NonRecoverable {
          detail,
          ownership: StartupFailureOwnership::Unsettled(Box::new(self)),
        }
      } else {
        SettleStep::Pending {
          detail,
          remaining: self,
        }
      }
    }
  }
}

pub(super) fn combine_startup_failure(
  error: BackendError,
  cleanup_detail: Option<String>,
) -> BackendError {
  match cleanup_detail {
    None => error,
    Some(detail) => {
      BackendError::Lifecycle(format!("{error}; startup cleanup incomplete: {detail}"))
    }
  }
}

/// Creates `dir` and proves it is writable with a probe file that is removed
/// again. Any failure is a clear, non-fatal-to-diagnosis error message.
pub(super) fn ensure_writable_dir(dir: &std::path::Path) -> Result<(), BackendError> {
  std::fs::create_dir_all(dir).map_err(|err| BackendError::Unwritable {
    path: dir.to_path_buf(),
    detail: err.to_string(),
  })?;
  let probe = dir.join(format!(".rtwiki-write-probe-{}", std::process::id()));
  match std::fs::write(&probe, b"") {
    Ok(()) => {
      let _ = std::fs::remove_file(&probe);
      Ok(())
    }
    Err(err) => Err(BackendError::Unwritable {
      path: dir.to_path_buf(),
      detail: err.to_string(),
    }),
  }
}
