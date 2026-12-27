use super::options::BackendError;
use crate::core::db::admission::{
  classify_connection, enforce_admission, AdmissionClassification, AdmissionPolicy,
};
use crate::core::db::inspect::{cleanup_stale_inspect_dirs, open_for_inspection, InspectOpen};
use crate::core::logging::Logger;
use crate::features::backup::restore_service::{
  apply_startup_decision, disable_restores, inspect_control_ledger_offline,
  prove_database_connection, read_generation_from_connection, reconcile_startup_with_session,
  ControlLedgerRead, GenerationState, StartupDecision, StartupLiveProbe,
};
use crate::shell::startup::{self, ExistingInstanceProbe};
use std::path::{Path, PathBuf};

/// Scoped, non-cloneable startup inspection session owned solely by
/// [`super::start_backend`] (`F01`, `F08`, `G8`). Opens the live database at
/// most once across port resolution, generation reconciliation, restore proof,
/// and pre-ledger baseline admission, then drops all handles and private temp
/// copies before ledger mutation or writable `DbWorker` startup.
pub(super) struct StartupInspectionSession {
  db_path: PathBuf,
  open: Option<InspectOpen>,
}

impl StartupInspectionSession {
  pub(super) fn new(db_path: PathBuf) -> Self {
    Self {
      db_path,
      open: None,
    }
  }

  fn get_or_open(&mut self) -> &InspectOpen {
    if self.open.is_none() {
      self.open = Some(open_for_inspection(&self.db_path));
    }
    self.open.as_ref().expect("session open initialized")
  }

  pub(super) fn probe_port(&mut self, fallback: u16) -> u16 {
    match self.get_or_open() {
      InspectOpen::Ready(inspect) => startup::probe_port_from_connection(inspect.conn()),
      InspectOpen::Missing
      | InspectOpen::EmptyFile
      | InspectOpen::CorruptHeader(_)
      | InspectOpen::IoOrLockError(_) => fallback,
    }
  }

  pub(super) fn read_generation(&mut self) -> GenerationState {
    match self.get_or_open() {
      InspectOpen::Missing | InspectOpen::EmptyFile => GenerationState::Absent,
      InspectOpen::Ready(inspect) => read_generation_from_connection(inspect.conn()),
      InspectOpen::CorruptHeader(detail) | InspectOpen::IoOrLockError(detail) => {
        GenerationState::Unreadable(detail.clone())
      }
    }
  }

  pub(super) fn prove(&mut self, expected: &[&str], logger: &dyn Logger) -> Result<String, String> {
    match self.get_or_open() {
      InspectOpen::Missing => Err("the database file does not exist".to_string()),
      InspectOpen::EmptyFile => Err("the database file is empty".to_string()),
      InspectOpen::CorruptHeader(detail) | InspectOpen::IoOrLockError(detail) => {
        Err(detail.clone())
      }
      InspectOpen::Ready(inspect) => prove_database_connection(inspect.conn(), expected, logger),
    }
  }

  pub(super) fn admit_create_or_open(&mut self) -> Result<(), String> {
    let classification = match self.get_or_open() {
      InspectOpen::Missing => AdmissionClassification::Missing,
      InspectOpen::EmptyFile => AdmissionClassification::Empty,
      InspectOpen::CorruptHeader(detail) => AdmissionClassification::CorruptHeader(detail.clone()),
      InspectOpen::IoOrLockError(detail) => AdmissionClassification::IoOrLockError(detail.clone()),
      InspectOpen::Ready(inspect) => classify_connection(inspect.conn()),
    };
    enforce_admission(&classification, AdmissionPolicy::CreateOrOpen).map_err(|err| err.to_string())
  }
}

impl StartupLiveProbe for StartupInspectionSession {
  fn read_generation(&mut self, _database: &Path) -> GenerationState {
    StartupInspectionSession::read_generation(self)
  }

  fn prove(
    &mut self,
    _database: &Path,
    expected: &[&str],
    logger: &dyn Logger,
  ) -> Result<String, String> {
    StartupInspectionSession::prove(self, expected, logger)
  }
}

/// Returns `true` when the control ledger or restore artifacts indicate that
/// the live database must not be touched for port probing before full
/// reconciliation runs (`R1`).
pub(super) fn should_skip_live_db_port_probe(data_dir: &Path) -> bool {
  if data_dir.as_os_str().is_empty() {
    return true;
  }
  match inspect_control_ledger_offline(data_dir) {
    ControlLedgerRead::Ready(snapshot) => snapshot
      .operations
      .iter()
      .any(|op| op.stage.is_unresolved()),
    ControlLedgerRead::Unusable(_) | ControlLedgerRead::Uninitialized(_) => true,
    ControlLedgerRead::Absent => false,
  }
}

/// Cleans up stale inspect temp dirs, resolves the configured port through the
/// scoped startup inspection session (`H02`, `G8`), and probes for an existing
/// RTWiki instance.
pub(super) fn run_startup_port_and_instance_probe(
  probe_host: &str,
  probe_data_dir: &Path,
  probe_db_path: PathBuf,
  resolve_port_from_db: bool,
  fallback_port: u16,
) -> (u16, ExistingInstanceProbe, StartupInspectionSession) {
  let _ = cleanup_stale_inspect_dirs();
  let mut session = StartupInspectionSession::new(probe_db_path);
  let port = if resolve_port_from_db && !should_skip_live_db_port_probe(probe_data_dir) {
    session.probe_port(fallback_port)
  } else {
    fallback_port
  };
  let probe = startup::probe_existing_instance(probe_host, port);
  (port, probe, session)
}

/// Runs generation reconciliation + pre-ledger baseline admission inside the
/// single scoped startup inspection session (`F08`, `G2`, `G8`), dropping all
/// inspection handles and private temp copies before mutating the control
/// ledger or handing off to writable `DbWorker`.
pub(super) fn run_startup_reconcile_and_admit(
  reconcile_dir: &Path,
  mut session: StartupInspectionSession,
) -> Result<(), BackendError> {
  let decision = reconcile_startup_with_session(reconcile_dir, &mut session);
  if decision.refuses_startup() {
    drop(session);
    return match decision {
      StartupDecision::FailClosed { detail } | StartupDecision::RecoveryRequired { detail, .. } => {
        Err(BackendError::InterruptedRestore(detail))
      }
      _ => Ok(()),
    };
  }
  if let Err(detail) = session.admit_create_or_open() {
    drop(session);
    return Err(BackendError::Database(detail));
  }
  drop(session);
  if let Err(detail) = apply_startup_decision(reconcile_dir, &decision) {
    return Err(BackendError::InterruptedRestore(format!(
      "The restore state could not be recorded ({detail}); RTWiki will not start an unproven database."
    )));
  }
  match decision {
    StartupDecision::FailClosed { detail } | StartupDecision::RecoveryRequired { detail, .. } => {
      Err(BackendError::InterruptedRestore(detail))
    }
    StartupDecision::Proceed { restore_disabled } => {
      if let Some(detail) = restore_disabled {
        disable_restores(reconcile_dir, detail.clone());
        log::warn!("{detail}");
      }
      Ok(())
    }
    StartupDecision::RecordSuccess { operation_id } => {
      log::info!("Restore {operation_id} reconciled as successful at startup");
      Ok(())
    }
    StartupDecision::RecordUnsuccessful { operation_id } => {
      log::info!("Restore {operation_id} reconciled as unsuccessful at startup");
      Ok(())
    }
  }
}
