use super::embedded::{BackendStart, BindOutcome, EmbeddedBackend};
use super::listener::ListenerControl;
use super::options::{BackendError, BackendOptions};
use super::startup_cleanup::{
  combine_startup_failure, StartupFailureOwnership, StartupOwnedResources,
};
use super::LISTENER_DRAIN_TIMEOUT;
use crate::core::config::{create_config, CreateConfigOverrides, RuntimePaths};
use crate::core::db::DbWorker;
use crate::core::logging::{create_logger, LoggerOptions, PathRedactionContext, SharedLogger};
use crate::core::shutdown_intent::ShutdownIntent;
use crate::core::state::AppState;
use crate::features::backup::restore_service::{
  apply_startup_decision, disable_restores, reconcile_startup, StartupDecision,
};
use crate::features::backup::{
  ambiguous_restore_message, assess_restore_leftovers, interrupted_restore_message, RestoreLeftover,
};
use crate::http::router::build_router;
use crate::shell::lifecycle::{
  Lifecycle, LifecycleOptions, RetireParserPool, StartupOutcome, StopAccepting,
};
use crate::shell::startup::{self, ExistingInstanceProbe};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::Mutex as AsyncMutex;

/// Failure returned by [`start_backend_with_ownership`], pairing the user-facing
/// [`BackendError`] with explicit [`StartupFailureOwnership`] (`F3`).
pub struct StartupFailure {
  pub error: BackendError,
  pub ownership: StartupFailureOwnership,
}

async fn fail_startup(
  owned: StartupOwnedResources,
  logger: Option<&SharedLogger>,
  redaction: &PathRedactionContext,
  error: BackendError,
) -> StartupFailure {
  if let Some(logger) = logger {
    let message = crate::core::logging::sanitize_path_for_log(&error.to_string(), redaction);
    logger.error(
      "Fatal startup failure",
      &[("event", json!("startup_fatal")), ("error", json!(message))],
    );
  }
  let (cleanup_detail, ownership) = owned.settle_on_failure().await;
  StartupFailure {
    error: combine_startup_failure(error, cleanup_detail),
    ownership,
  }
}

/// Starts the embedded backend from executable-relative paths.
///
/// On every failure path all created resources are drained through
/// [`StartupOwnedResources`] before returning (`GC-C1`, `F3`). Callers that
/// must retain unsettled ownership across non-recoverable coordinator/worker
/// failures should use [`start_backend_with_ownership`].
pub async fn start_backend(
  paths: &RuntimePaths,
  options: BackendOptions,
) -> Result<BackendStart, BackendError> {
  start_backend_with_ownership(paths, options)
    .await
    .map_err(|failure| failure.error)
}

/// Starts the embedded backend and returns explicit [`StartupFailureOwnership`]
/// on every failure path (`F3`), ensuring no created resource is ever dropped
/// unsettled or bypassed via `?`.
pub async fn start_backend_with_ownership(
  paths: &RuntimePaths,
  options: BackendOptions,
) -> Result<BackendStart, StartupFailure> {
  let host = options.host;
  let port = options.port;
  let flush_shell_settings = options.flush_shell_settings.clone();
  let desktop_settings_observer = options.desktop_settings_observer.clone();
  let shutdown_intent = options
    .shutdown_intent
    .unwrap_or_else(|| Arc::new(ShutdownIntent::new()));
  let startup_recovery = options.startup_recovery;

  let mut owned = StartupOwnedResources::new();
  let redaction = PathRedactionContext {
    repo_root: None,
    exe_dir: Some(paths.exe_dir.clone()),
  };

  // 1. Running-copy probe before anything is created (`bootstrap.ts:287-345`).
  let probe_host = host.clone();
  let probe =
    match tokio::task::spawn_blocking(move || startup::probe_existing_instance(&probe_host, port))
      .await
    {
      Ok(probe) => probe,
      Err(err) => {
        return Err(
          fail_startup(
            owned,
            None,
            &redaction,
            BackendError::Lifecycle(format!("The startup probe task failed: {err}")),
          )
          .await,
        );
      }
    };
  match &probe {
    ExistingInstanceProbe::Detected { url } => {
      log::info!("Existing RTWiki instance detected at {url}; not starting a second backend");
      return Ok(BackendStart::ExistingInstance { url: url.clone() });
    }
    ExistingInstanceProbe::OccupiedByOther { status } => {
      log::warn!(
        "Port {port} is occupied by a different application (HTTP {status}); attempting to bind anyway"
      );
    }
    ExistingInstanceProbe::Free => {}
  }

  // 2. Writable portable directories.
  let data_dir = paths.data_dir.clone();
  let log_dir = paths.log_dir.clone();
  match tokio::task::spawn_blocking(move || {
    ensure_writable_dir(&data_dir)?;
    ensure_writable_dir(&log_dir)
  })
  .await
  {
    Ok(Ok(())) => {}
    Ok(Err(err)) => {
      return Err(fail_startup(owned, None, &redaction, err).await);
    }
    Err(err) => {
      return Err(
        fail_startup(
          owned,
          None,
          &redaction,
          BackendError::Lifecycle(format!("The startup directory check failed: {err}")),
        )
        .await,
      );
    }
  }

  // 3. The one backend logger (logs/rtwiki.log, redacted, rotating).
  let logger = create_logger(paths.log_path.clone(), LoggerOptions::default());
  owned.logger = Some(logger.clone());

  let index = paths.frontend_dist_dir.join("index.html");
  let index_check = index.clone();
  let index_exists = match tokio::task::spawn_blocking(move || index_check.is_file()).await {
    Ok(exists) => exists,
    Err(err) => {
      return Err(
        fail_startup(
          owned,
          Some(&logger),
          &redaction,
          BackendError::Lifecycle(format!("The web-asset check failed: {err}")),
        )
        .await,
      );
    }
  };
  if !index_exists {
    return Err(
      fail_startup(
        owned,
        Some(&logger),
        &redaction,
        BackendError::MissingWebAssets(index),
      )
      .await,
    );
  }

  // 4. Restore leftover check before opening SQLite.
  let leftovers_dir = paths.data_dir.clone();
  let leftover =
    match tokio::task::spawn_blocking(move || assess_restore_leftovers(&leftovers_dir)).await {
      Ok(leftover) => leftover,
      Err(err) => {
        return Err(
          fail_startup(
            owned,
            Some(&logger),
            &redaction,
            BackendError::Lifecycle(format!("The restore-leftover check failed: {err}")),
          )
          .await,
        );
      }
    };
  match leftover {
    Some(leftover) if leftover.refuses_startup() => {
      let message = match &leftover {
        RestoreLeftover::Interrupted { .. } => interrupted_restore_message(&leftover),
        _ => ambiguous_restore_message(&leftover),
      };
      return Err(
        fail_startup(
          owned,
          Some(&logger),
          &redaction,
          BackendError::InterruptedRestore(message),
        )
        .await,
      );
    }
    Some(leftover) => {
      log::warn!(
        "Kept {} previous database file(s) from an earlier restore{} for manual recovery",
        leftover.pre_restore().len(),
        if leftover.partial().is_some() || leftover.staged().is_some() {
          " (plus a stale restore copy)"
        } else {
          ""
        }
      );
    }
    None => {}
  }

  // 4b. Generation reconciliation (plan §7.2).
  let reconcile_dir = paths.data_dir.clone();
  let (decision, applied) = match tokio::task::spawn_blocking(move || {
    let decision = reconcile_startup(&reconcile_dir);
    let applied = apply_startup_decision(&reconcile_dir, &decision);
    (decision, applied)
  })
  .await
  {
    Ok(pair) => pair,
    Err(err) => {
      return Err(
        fail_startup(
          owned,
          Some(&logger),
          &redaction,
          BackendError::Lifecycle(format!("The restore reconciliation failed: {err}")),
        )
        .await,
      );
    }
  };
  if let Err(detail) = applied {
    return Err(
      fail_startup(
        owned,
        Some(&logger),
        &redaction,
        BackendError::InterruptedRestore(format!(
          "The restore state could not be recorded ({detail}); RTWiki will not start an unproven database."
        )),
      )
      .await,
    );
  }
  match decision {
    StartupDecision::FailClosed { detail } | StartupDecision::RecoveryRequired { detail, .. } => {
      return Err(
        fail_startup(
          owned,
          Some(&logger),
          &redaction,
          BackendError::InterruptedRestore(detail),
        )
        .await,
      );
    }
    StartupDecision::Proceed { restore_disabled } => {
      if let Some(detail) = restore_disabled {
        disable_restores(&paths.data_dir, detail.clone());
        log::warn!("{detail}");
      }
    }
    StartupDecision::RecordSuccess { operation_id } => {
      log::info!("Restore {operation_id} reconciled as successful at startup")
    }
    StartupDecision::RecordUnsuccessful { operation_id } => {
      log::info!("Restore {operation_id} reconciled as unsuccessful at startup")
    }
  }

  // 5. Open the single-writer database worker.
  let worker = match DbWorker::start(
    paths.database_path.clone(),
    paths.attachments_dir.clone(),
    logger.clone(),
  )
  .await
  {
    Ok(worker) => Arc::new(worker),
    Err(err) => {
      return Err(
        fail_startup(
          owned,
          Some(&logger),
          &redaction,
          BackendError::Database(err.to_string()),
        )
        .await,
      );
    }
  };
  owned.worker = Some(worker.clone());

  let config = create_config(
    &paths.exe_dir,
    CreateConfigOverrides {
      host: Some(host.clone()),
      port: Some(port),
    },
  );
  let state = Arc::new(
    AppState::new(
      config,
      paths.frontend_dist_dir.clone(),
      worker.clone(),
      logger.clone(),
    )
    .with_desktop_settings_observer(desktop_settings_observer)
    .with_shutdown_intent(Arc::clone(&shutdown_intent)),
  );
  owned.parser_pool = Some(Arc::clone(&state.parser_pool));

  let router = match build_router(state.clone()) {
    Ok(router) => router,
    Err(err) => {
      return Err(
        fail_startup(
          owned,
          Some(&logger),
          &redaction,
          BackendError::Lifecycle(err.to_string()),
        )
        .await,
      );
    }
  };

  // 6. Construct shared listener + restart mutex BEFORE coordinator start (`GC-H4`).
  let listener = Arc::new(ListenerControl::new(host.clone()));
  owned.listener = Some(Arc::clone(&listener));
  let restart_lock = Arc::new(AsyncMutex::new(()));

  let stop_listener: StopAccepting = {
    let listener = listener.clone();
    Arc::new(move || {
      let listener = listener.clone();
      Box::pin(async move { listener.stop(LISTENER_DRAIN_TIMEOUT).await })
    })
  };
  let retire_parser_pool: RetireParserPool = {
    let pool = Arc::clone(&state.parser_pool);
    Arc::new(move |timeout| {
      let pool = Arc::clone(&pool);
      Box::pin(async move { pool.retire(timeout).await })
    })
  };

  let mut lifecycle_options = LifecycleOptions::new(
    paths.data_dir.clone(),
    worker.clone(),
    logger.clone(),
    host.clone(),
    port,
  );
  lifecycle_options.schedule_check_interval = options.schedule_check_interval;
  lifecycle_options.schedule_kickoff = options.schedule_kickoff;
  lifecycle_options.stop_accepting = Some(stop_listener);
  lifecycle_options.flush_shell_settings = flush_shell_settings;
  lifecycle_options.retire_parser_pool = Some(retire_parser_pool);
  lifecycle_options.parser_in_flight_rx = Some(state.parser_pool.subscribe_in_flight());
  lifecycle_options.restart_lock = Some(Arc::clone(&restart_lock));
  lifecycle_options.shutdown_intent = Some(Arc::clone(&shutdown_intent));
  lifecycle_options.startup_recovery = startup_recovery;
  lifecycle_options.existing_instance_probe = Some(probe);

  let lifecycle = match Lifecycle::start(lifecycle_options).await {
    Ok(StartupOutcome::Started { lifecycle, report }) => {
      logger.info(
        "Startup maintenance complete",
        &[
          ("event", json!("startup")),
          ("action", json!("maintenance_complete")),
          ("previousRunUnclean", json!(report.previous_run_unclean)),
          (
            "partialBackupsRemoved",
            json!(report.partial_backups_removed),
          ),
          ("scheduleStarted", json!(report.schedule_started)),
        ],
      );
      *lifecycle
    }
    Ok(StartupOutcome::ExistingInstance { url }) => {
      log::info!("Existing RTWiki instance detected at {url}; closing the opened database");
      let (cleanup_detail, ownership) = owned.settle_on_failure().await;
      if let Some(detail) = cleanup_detail {
        return Err(StartupFailure {
          error: BackendError::Lifecycle(format!(
            "Existing RTWiki instance detected at {url}, but startup cleanup incomplete: {detail}"
          )),
          ownership,
        });
      }
      return Ok(BackendStart::ExistingInstance { url });
    }
    Err(err) => {
      return Err(
        fail_startup(
          owned,
          Some(&logger),
          &redaction,
          BackendError::Lifecycle(err.to_string()),
        )
        .await,
      );
    }
  };
  owned.lifecycle = Some(lifecycle.clone());

  // 7. Coordinate initial listener bind + readiness marker under `restart_lock`
  //    so startup can never publish a fresh listener after shutdown (`GC-H4`).
  let bound_port = {
    let _restart_guard = restart_lock.lock().await;
    if shutdown_intent.is_requested() {
      drop(_restart_guard);
      return Err(
        fail_startup(
          owned,
          Some(&logger),
          &redaction,
          BackendError::Lifecycle("Shutdown requested during backend startup".to_string()),
        )
        .await,
      );
    }
    let bind = match listener.start(port, router.clone()).await {
      Ok(bound) => BindOutcome::Bound(bound),
      Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => BindOutcome::InUse,
      Err(err) => BindOutcome::Failed(err),
    };
    match bind {
      BindOutcome::Bound(bound) => {
        state.set_current_port(bound);
        lifecycle.mark_listener_ready();
        bound
      }
      BindOutcome::InUse => {
        drop(_restart_guard);
        return Err(
          fail_startup(
            owned,
            Some(&logger),
            &redaction,
            BackendError::PortInUse { port },
          )
          .await,
        );
      }
      BindOutcome::Failed(err) => {
        drop(_restart_guard);
        return Err(
          fail_startup(
            owned,
            Some(&logger),
            &redaction,
            BackendError::Listener(err.to_string()),
          )
          .await,
        );
      }
    }
  };

  logger.info(
    "HTTP server listening",
    &[
      ("event", json!("startup")),
      ("host", json!(host)),
      ("port", json!(bound_port)),
    ],
  );

  Ok(BackendStart::Running(Arc::new(EmbeddedBackend {
    state,
    lifecycle,
    listener,
    router,
    restart: restart_lock,
  })))
}

/// Creates `dir` and proves it is writable with a probe file that is removed
/// again. Any failure is a clear, non-fatal-to-diagnosis error message.
pub(super) fn ensure_writable_dir(dir: &Path) -> Result<(), BackendError> {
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
