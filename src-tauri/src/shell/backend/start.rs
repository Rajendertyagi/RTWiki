use super::embedded::{BackendStart, BindOutcome, EmbeddedBackend};
use super::listener::ListenerControl;
use super::options::{BackendError, BackendOptions};
use super::LISTENER_DRAIN_TIMEOUT;
use crate::core::config::{create_config, CreateConfigOverrides, RuntimePaths};
use crate::core::db::DbWorker;
use crate::core::logging::{create_logger, LoggerOptions, PathRedactionContext, SharedLogger};
use crate::core::state::AppState;
use crate::features::backup::restore_service::{
  apply_startup_decision, disable_restores, reconcile_startup, StartupDecision,
};
use crate::features::backup::{
  ambiguous_restore_message, assess_restore_leftovers, interrupted_restore_message, RestoreLeftover,
};
use crate::http::router::build_router;
use crate::shell::lifecycle::{Lifecycle, LifecycleOptions, StartupOutcome, StopAccepting};
use crate::shell::startup::{self, ExistingInstanceProbe};
use serde_json::json;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

/// Starts the embedded backend from executable-relative paths.
///
/// On every failure path the database worker is closed and the logger is
/// closed before returning, so a refused start leaves no open handle and no
/// clean-exit marker behind.
pub async fn start_backend(
  paths: &RuntimePaths,
  options: BackendOptions,
) -> Result<BackendStart, BackendError> {
  let host = options.host;
  let port = options.port;
  let flush_shell_settings = options.flush_shell_settings.clone();
  let desktop_settings_observer = options.desktop_settings_observer.clone();

  // 1. Running-copy probe before anything is created (`bootstrap.ts:287-345`).
  // Taken once: the lifecycle below reuses this result instead of probing
  // again after the database is open. The probe blocks on a socket (2 s
  // bound), so it runs on a blocking thread, never on an async worker.
  let probe_host = host.clone();
  let probe =
    tokio::task::spawn_blocking(move || startup::probe_existing_instance(&probe_host, port))
      .await
      .map_err(|err| BackendError::Lifecycle(format!("The startup probe task failed: {err}")))?;
  match &probe {
    ExistingInstanceProbe::Detected { url } => {
      log::info!("Existing RTWiki instance detected at {url}; not starting a second backend");
      return Ok(BackendStart::ExistingInstance { url: url.clone() });
    }
    ExistingInstanceProbe::OccupiedByOther { status } => {
      // Bun warns and continues; the bind below reports the clear error.
      log::warn!(
        "Port {port} is occupied by a different application (HTTP {status}); attempting to bind anyway"
      );
    }
    ExistingInstanceProbe::Free => {}
  }

  // 2. Writable portable directories. No AppData or cwd fallback exists: an
  // unwritable folder is a clear error, exactly as Bun's startup check. The
  // file-system work blocks, so it also runs on a blocking thread.
  let data_dir = paths.data_dir.clone();
  let log_dir = paths.log_dir.clone();
  tokio::task::spawn_blocking(move || {
    ensure_writable_dir(&data_dir)?;
    ensure_writable_dir(&log_dir)
  })
  .await
  .map_err(|err| BackendError::Lifecycle(format!("The startup directory check failed: {err}")))??;

  // 3. The one backend logger (logs/rtwiki.log, redacted, rotating).
  let logger = create_logger(paths.log_path.clone(), LoggerOptions::default());
  let redaction = PathRedactionContext {
    repo_root: None,
    exe_dir: Some(paths.exe_dir.clone()),
  };
  let fail = |logger: &SharedLogger, error: BackendError| -> BackendError {
    let message = crate::core::logging::sanitize_path_for_log(&error.to_string(), &redaction);
    logger.error(
      "Fatal startup failure",
      &[("event", json!("startup_fatal")), ("error", json!(message))],
    );
    error
  };

  // The SPA must exist: serving an empty directory would show a bare 404 and
  // look like a broken install instead of naming the missing build.
  let index = paths.frontend_dist_dir.join("index.html");
  let index_check = index.clone();
  let index_exists = tokio::task::spawn_blocking(move || index_check.is_file())
    .await
    .map_err(|err| BackendError::Lifecycle(format!("The web-asset check failed: {err}")))?;
  if !index_exists {
    let error = fail(&logger, BackendError::MissingWebAssets(index));
    logger.close();
    return Err(error);
  }

  // 4. What an interrupted restore leaves behind, checked before the database
  //    is opened. SQLite creates and migrates an empty file at the live path,
  //    so without this refusal a crash mid-restore would silently come up as
  //    an empty wiki. A *completed* restore deliberately keeps its previous
  //    database, so only a missing live database is an error. The directory
  //    scan is blocking file-system work as well. The restore journal is read
  //    with the files (P1.4): when the two disagree, startup refuses instead
  //    of guessing.
  let leftovers_dir = paths.data_dir.clone();
  match tokio::task::spawn_blocking(move || assess_restore_leftovers(&leftovers_dir))
    .await
    .map_err(|err| BackendError::Lifecycle(format!("The restore-leftover check failed: {err}")))?
  {
    Some(leftover) if leftover.refuses_startup() => {
      let message = match &leftover {
        RestoreLeftover::Interrupted { .. } => interrupted_restore_message(&leftover),
        _ => ambiguous_restore_message(&leftover),
      };
      let error = fail(&logger, BackendError::InterruptedRestore(message));
      logger.close();
      return Err(error);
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

  // 4b. Generation reconciliation (plan §7.2): the main database's generation
  //     is matched against the newest unresolved control-ledger operation.
  //     The database is authoritative; terminal history never authorizes a
  //     start that contradicts it. Runs before the database is opened, and a
  //     proven outcome is recorded durably before anything serves.
  let reconcile_dir = paths.data_dir.clone();
  let (decision, applied) = tokio::task::spawn_blocking(move || {
    let decision = reconcile_startup(&reconcile_dir);
    let applied = apply_startup_decision(&reconcile_dir, &decision);
    (decision, applied)
  })
  .await
  .map_err(|err| BackendError::Lifecycle(format!("The restore reconciliation failed: {err}")))?;
  if let Err(detail) = applied {
    let error = fail(
      &logger,
      BackendError::InterruptedRestore(format!(
        "The restore state could not be recorded ({detail}); RTWiki will not start an unproven database."
      )),
    );
    logger.close();
    return Err(error);
  }
  match decision {
    StartupDecision::FailClosed { detail } | StartupDecision::RecoveryRequired { detail, .. } => {
      let error = fail(&logger, BackendError::InterruptedRestore(detail));
      logger.close();
      return Err(error);
    }
    StartupDecision::Proceed { restore_disabled } => {
      if let Some(detail) = restore_disabled {
        // The decision is not merely a message: admission stays refused for
        // this data directory until the process restarts.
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

  // 5. The single-writer database worker (open, pragmas, migrations,
  // integrity check). The running-copy probe above ran first, before any
  // file was touched.
  let worker = match DbWorker::start(
    paths.database_path.clone(),
    paths.attachments_dir.clone(),
    logger.clone(),
  )
  .await
  {
    Ok(worker) => Arc::new(worker),
    Err(err) => {
      let error = fail(&logger, BackendError::Database(err.to_string()));
      logger.close();
      return Err(error);
    }
  };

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
    .with_desktop_settings_observer(desktop_settings_observer),
  );
  let router = match build_router(state.clone()) {
    Ok(router) => router,
    Err(err) => {
      // A spec that cannot be generated is a startup failure, never an
      // empty served contract.
      let error = fail(&logger, BackendError::Lifecycle(err.to_string()));
      let _ = worker.close(Duration::from_secs(5)).await;
      logger.close();
      return Err(error);
    }
  };

  // 6. The Phase 8 lifecycle: maintenance, backup schedule, and the shutdown
  // sequence whose first stage drains the listener through this hook.
  let listener = Arc::new(ListenerControl::new(host.clone()));
  let stop_listener: StopAccepting = {
    let listener = listener.clone();
    Arc::new(move || {
      let listener = listener.clone();
      Box::pin(async move {
        // The actual drain outcome, not a blanket Ok: a timed-out drain is a
        // server-stage failure the lifecycle reports, never a clean stop.
        if listener.stop(LISTENER_DRAIN_TIMEOUT).await {
          Ok(())
        } else {
          Err("the HTTP listener did not finish draining before the shutdown deadline".to_string())
        }
      })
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
      let _ = worker.close(Duration::from_secs(5)).await;
      logger.close();
      return Ok(BackendStart::ExistingInstance { url });
    }
    Err(err) => {
      let error = fail(&logger, BackendError::Lifecycle(err.to_string()));
      let _ = worker.close(Duration::from_secs(5)).await;
      logger.close();
      return Err(error);
    }
  };

  // 7. Bind the listener only after every startup check passed.
  let bind = match listener.start(port, router.clone()).await {
    Ok(bound) => BindOutcome::Bound(bound),
    Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => BindOutcome::InUse,
    Err(err) => BindOutcome::Failed(err),
  };
  let bound_port = match bind {
    BindOutcome::Bound(bound) => bound,
    BindOutcome::InUse => {
      let error = fail(&logger, BackendError::PortInUse { port });
      let _ = lifecycle
        .request_shutdown(Lifecycle::default_shutdown_deadline())
        .await;
      return Err(error);
    }
    BindOutcome::Failed(err) => {
      let error = fail(&logger, BackendError::Listener(err.to_string()));
      let _ = lifecycle
        .request_shutdown(Lifecycle::default_shutdown_deadline())
        .await;
      return Err(error);
    }
  };

  // 8. All checks passed: the clean-exit marker may exist now
  // (`bootstrap.ts:635-639`).
  state.set_current_port(bound_port);
  lifecycle.mark_listener_ready();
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
    restart: tokio::sync::Mutex::new(()),
    stopped: AtomicBool::new(false),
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
