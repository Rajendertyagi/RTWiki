//! Parent side: the bounded worker pool and its process lifecycle.
//!
//! Workers are persistent: a parse checks one out of the idle list (spawning
//! one on demand when none is idle), writes one framed request and reads one
//! framed response on owned helper threads within one absolute deadline, then
//! returns the worker to the idle list. One persistent, event-driven reaper
//! thread is spawned before parser admission opens and owns retirement across
//! normal operation and shutdown (`F4`).

use crate::documents::trait_api::{
  DocumentFormat, DocumentParseError, ExtractedDocument, ExtractionWants, ParseLimits,
};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::pool_io::serve;
pub(super) use super::pool_io::{ActiveWorker, ServeOutcome, StderrDrain, Worker};
use super::pool_retire::{
  spawn_persistent_reaper, AdmissionState, InFlight, RetiringState, RetiringWorker, WorkerIoThread,
  REAPER_RETRY_INTERVAL,
};
use super::process::{DEFAULT_IDLE_TIMEOUT, EXIT_GRACE, IDLE_TIMEOUT_ENV};
use super::wire::WorkerRequest;
use super::WORKER_FLAG;

/// Win32 CREATE_NO_WINDOW: keeps parser workers fully headless, so spawning
/// one never flashes a console window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Outcome of one worker run, including whether the child was reaped within
/// the inline grace window and how long the run took.
#[derive(Debug)]
pub struct WorkerReport {
  pub result: Result<ExtractedDocument, DocumentParseError>,
  pub pid: u32,
  /// True only when the worker process exited (or was killed) and `try_wait()`
  /// collected its status and all helper I/O threads finished. A parse that
  /// handed its worker back to the idle pool reports false: the process is
  /// alive by design.
  pub reaped: bool,
  pub timed_out: bool,
  pub elapsed: Duration,
}

impl WorkerReport {
  fn failed(message: impl Into<String>, started: Instant) -> Self {
    Self {
      result: Err(DocumentParseError::WorkerFailed(message.into())),
      pid: 0,
      reaped: false,
      timed_out: false,
      elapsed: started.elapsed(),
    }
  }

  fn timeout(started: Instant) -> Self {
    Self {
      result: Err(DocumentParseError::WorkerTimeout),
      pid: 0,
      reaped: false,
      timed_out: true,
      elapsed: started.elapsed(),
    }
  }
}

#[derive(Debug)]
pub(super) enum CheckoutError {
  Timeout,
  Failed(String),
}

/// Parent-side pool: reuses persistent worker processes, bounded by an async
/// semaphore and backed by one persistent event-driven reaper thread (`F4`).
pub struct ParserWorkerPool {
  exe: PathBuf,
  permits: usize,
  /// Acquired *before* the request bytes are copied or a process spawned,
  /// so a queued parse holds no memory and no blocking thread.
  semaphore: Arc<Semaphore>,
  envs: Vec<(String, String)>,
  /// Single-mutex admission, in-flight counter, and `watch<usize>` publisher.
  pub(super) admission: AdmissionState,
  pub(super) max_in_flight: Arc<AtomicUsize>,
  /// Workers waiting for their next request. Length never exceeds `permits`.
  pub(super) idle: Arc<Mutex<Vec<Worker>>>,
  /// Unsettled workers owned by the persistent event-driven reaper (`F4`).
  pub(super) retiring: Arc<(Mutex<RetiringState>, Condvar)>,
  /// Persistent reaper handle; joined only after `is_finished()` confirms exit.
  pub(super) reaper_handle: Mutex<Option<std::thread::JoinHandle<()>>>,
  /// Retry interval in milliseconds for unsettled workers in the reaper.
  #[allow(dead_code)]
  pub(super) reaper_retry_interval_ms: Arc<AtomicUsize>,
  idle_timeout: Duration,
  /// Kill-on-close Job Object holding every worker this pool spawns, so they
  /// die with the shell even if an explicit kill path is missed.
  job: Option<super::job::WorkerJob>,
  /// Observability for lifecycle tests: `spawned == reaped` proves no leak.
  pub(super) spawned_workers: AtomicUsize,
  pub(super) reaped_workers: Arc<AtomicUsize>,
  /// Notified whenever a worker child, retiring resource, or reaper settles.
  pub(super) retire_notify: Arc<tokio::sync::Notify>,
  /// Worker spawns that were successfully put into `job`.
  assigned_workers: AtomicUsize,
}

impl ParserWorkerPool {
  /// Fallible constructor used by production startup: spawns the persistent,
  /// event-driven reaper thread before opening parser admission (`F4`).
  pub fn try_new(permits: usize) -> Result<Self, String> {
    let exe = std::env::current_exe().unwrap_or_default();
    Self::try_with_exe(exe, permits)
  }

  /// Fallible constructor with explicit worker executable path (`F4`).
  pub fn try_with_exe(exe: PathBuf, permits: usize) -> Result<Self, String> {
    let retiring = Arc::new((Mutex::new(RetiringState::new()), Condvar::new()));
    let reaped_workers = Arc::new(AtomicUsize::new(0));
    let retire_notify = Arc::new(tokio::sync::Notify::new());
    let reaper_retry_interval_ms =
      Arc::new(AtomicUsize::new(REAPER_RETRY_INTERVAL.as_millis() as usize));
    let reaper_handle = spawn_persistent_reaper(
      Arc::clone(&retiring),
      Arc::clone(&reaped_workers),
      Arc::clone(&retire_notify),
      Arc::clone(&reaper_retry_interval_ms),
    )?;
    let job = super::job::WorkerJob::create();
    if job.is_none() {
      log::warn!(
        "could not create the parser worker Job Object; workers are not tied to shell exit"
      );
    }
    Ok(ParserWorkerPool {
      exe,
      permits: permits.max(1),
      semaphore: Arc::new(Semaphore::new(permits.max(1))),
      envs: Vec::new(),
      admission: AdmissionState::new(),
      max_in_flight: Arc::new(AtomicUsize::new(0)),
      idle: Arc::new(Mutex::new(Vec::new())),
      retiring,
      reaper_handle: Mutex::new(Some(reaper_handle)),
      reaper_retry_interval_ms,
      idle_timeout: DEFAULT_IDLE_TIMEOUT,
      job,
      spawned_workers: AtomicUsize::new(0),
      reaped_workers,
      retire_notify,
      assigned_workers: AtomicUsize::new(0),
    })
  }

  /// Convenience constructor for tests and callers that expect thread creation
  /// to succeed; production startup uses [`Self::try_new`].
  pub fn new(permits: usize) -> Self {
    Self::try_new(permits).expect("initialize parser worker pool")
  }

  pub fn with_exe(exe: PathBuf, permits: usize) -> Self {
    Self::try_with_exe(exe, permits).expect("initialize parser worker pool")
  }

  /// How long an idle worker waits before retiring itself.
  pub fn with_idle_timeout(mut self, idle_timeout: Duration) -> Self {
    self.idle_timeout = idle_timeout;
    self
  }

  /// Set an environment variable on spawned workers (tests use this for
  /// the slow-test hook).
  pub fn with_env(mut self, key: &str, value: &str) -> Self {
    self.envs.push((key.to_string(), value.to_string()));
    self
  }

  /// Whether this pool holds a Job Object (always true on non-Windows).
  pub fn job_object_active(&self) -> bool {
    self.job.is_some()
  }

  /// Worker spawns that were successfully assigned to the Job Object.
  pub fn assigned_worker_count(&self) -> usize {
    self.assigned_workers.load(Ordering::SeqCst)
  }

  /// Waits for one concurrency permit. Only the permit is awaited; no
  /// request bytes are copied and no process is spawned until it is held.
  pub(super) async fn acquire_permit(&self) -> Option<OwnedSemaphorePermit> {
    self.semaphore.clone().acquire_owned().await.ok()
  }

  /// Parse through a worker process, acquiring a concurrency permit first.
  pub async fn parse(
    self: &Arc<Self>,
    parser_id: &str,
    format: DocumentFormat,
    bytes: &[u8],
    limits: &ParseLimits,
    wants: ExtractionWants,
  ) -> Result<ExtractedDocument, DocumentParseError> {
    self
      .parse_report(parser_id, format, bytes, limits, wants)
      .await
      .result
  }

  /// Parse through a worker process, returning the full report. Every caller
  /// goes through the semaphore here, and one absolute deadline governs the
  /// permit wait, parse attempts, and inline retirement grace.
  pub async fn parse_report(
    self: &Arc<Self>,
    parser_id: &str,
    format: DocumentFormat,
    bytes: &[u8],
    limits: &ParseLimits,
    wants: ExtractionWants,
  ) -> WorkerReport {
    let started = Instant::now();
    let deadline_at = started + limits.deadline;
    if self.is_closed() {
      return WorkerReport::failed("parser worker pool is closed", started);
    }
    let permit = match tokio::time::timeout(limits.deadline, self.acquire_permit()).await {
      Ok(Some(permit)) => permit,
      Ok(None) => return WorkerReport::failed("parser worker pool closed", started),
      Err(_) => return WorkerReport::timeout(started),
    };
    let Some(in_flight) = self.admission.try_admit(permit, &self.max_in_flight) else {
      return WorkerReport::failed("parser worker pool is closed", started);
    };
    if Instant::now() >= deadline_at {
      return WorkerReport::timeout(started);
    }
    let pool = Arc::clone(self);
    let parser_id = parser_id.to_string();
    let bytes: Arc<[u8]> = Arc::from(bytes);
    let limits = limits.clone();
    tokio::task::spawn_blocking(move || {
      pool.run_blocking(
        in_flight,
        started,
        deadline_at,
        &parser_id,
        format,
        bytes,
        &limits,
        wants,
      )
    })
    .await
    .unwrap_or_else(|err| {
      WorkerReport::failed(format!("parser worker task failed: {err}"), started)
    })
  }

  /// The blocking half: check out a worker, write the request and read the
  /// framed response on owned helper threads within the single absolute
  /// `deadline_at`, then pool or retire it through [`RetiringState`].
  #[allow(clippy::too_many_arguments)]
  pub(super) fn run_blocking(
    &self,
    mut in_flight: InFlight,
    started: Instant,
    deadline_at: Instant,
    parser_id: &str,
    format: DocumentFormat,
    bytes: Arc<[u8]>,
    limits: &ParseLimits,
    wants: ExtractionWants,
  ) -> WorkerReport {
    // Recheck absolute deadline immediately after blocking-task queue delay (`F4`).
    if Instant::now() >= deadline_at {
      return WorkerReport::timeout(started);
    }
    let request = WorkerRequest {
      parser_id: parser_id.to_string(),
      format,
      byte_len: bytes.len() as u64,
      limits: limits.clone(),
      want_markdown: wants.markdown,
      want_images: wants.images,
    };
    let header: Arc<[u8]> = match serde_json::to_vec(&request) {
      Ok(header) => Arc::from(header),
      Err(err) => return WorkerReport::failed(format!("serialise request: {err}"), started),
    };

    // Two attempts at most: the idle worker may have exited between checkout
    // and the write (its idle timeout); a fresh worker gets the same request
    // only after the previous worker is confirmed settled, its permit reclaimed,
    // and the absolute deadline is still unexpired (`F4`).
    for attempt in 1..=2 {
      if Instant::now() >= deadline_at {
        return WorkerReport::timeout(started);
      }
      let mut active = match self.checkout(&mut in_flight, deadline_at) {
        Ok(active) => active,
        Err(CheckoutError::Timeout) => return WorkerReport::timeout(started),
        Err(CheckoutError::Failed(message)) => return WorkerReport::failed(message, started),
      };
      let pid = active.pid();
      active.clear_stderr();

      match serve(
        &mut active,
        Arc::clone(&header),
        Arc::clone(&bytes),
        deadline_at,
      ) {
        ServeOutcome::Response(result) => {
          let stderr_text = active.take_stderr_text();
          if result.is_err() && !stderr_text.is_empty() {
            log::warn!(
              "parser worker {pid} refused a parse; stderr: {}",
              stderr_text.trim_end()
            );
          }
          let (worker, permit) = active.disarm();
          in_flight.restore_permit(permit);
          self.checkin(worker, &mut in_flight);
          return WorkerReport {
            result,
            pid,
            reaped: false,
            timed_out: false,
            elapsed: started.elapsed(),
          };
        }
        ServeOutcome::Timeout => {
          // Hard deadline: kill and poll within bounded exit grace; if not yet
          // settled, retain child, helper I/O threads, and semaphore permit in
          // the persistent reaper (`F4`). Replacements spawn on demand only.
          let retiring = active.into_retiring(true);
          let reaped = self.try_retire_bounded(retiring, Instant::now() + EXIT_GRACE);
          return WorkerReport {
            result: Err(DocumentParseError::WorkerTimeout),
            pid,
            reaped,
            timed_out: true,
            elapsed: started.elapsed(),
          };
        }
        ServeOutcome::Broken { message } => {
          let retiring = active.into_retiring(true);
          let retire_deadline = deadline_at.min(Instant::now() + EXIT_GRACE);
          let (reaped, reclaimed_permit) =
            self.try_retire_bounded_reclaim_permit(retiring, retire_deadline);
          // Recheck absolute deadline after retirement before retrying (`F4`).
          if attempt < 2 && reaped && Instant::now() < deadline_at && !self.is_closed() {
            in_flight.restore_permit(reclaimed_permit);
            continue;
          }
          // If `!reaped`, `RetiringState` retains the worker's capacity permit
          // until settlement; never spawn an over-capacity retry replacement.
          drop(reclaimed_permit);
          if Instant::now() >= deadline_at {
            return WorkerReport {
              result: Err(DocumentParseError::WorkerTimeout),
              pid,
              reaped,
              timed_out: true,
              elapsed: started.elapsed(),
            };
          }
          return WorkerReport {
            result: Err(DocumentParseError::WorkerFailed(message)),
            pid,
            reaped,
            timed_out: false,
            elapsed: started.elapsed(),
          };
        }
      }
    }
    WorkerReport::failed("parser worker gave no answer", started)
  }

  /// Takes an idle worker, or spawns one on demand, transferring `in_flight`'s
  /// capacity permit into the returned [`ActiveWorker`] (`F4`).
  pub(super) fn checkout(
    &self,
    in_flight: &mut InFlight,
    deadline_at: Instant,
  ) -> Result<ActiveWorker<'_>, CheckoutError> {
    loop {
      if Instant::now() >= deadline_at {
        return Err(CheckoutError::Timeout);
      }
      let candidate = self.lock_idle().pop();
      let Some(mut worker) = candidate else {
        if Instant::now() >= deadline_at {
          return Err(CheckoutError::Timeout);
        }
        return self
          .spawn_worker(in_flight.take_permit())
          .map_err(CheckoutError::Failed);
      };
      match worker.child.try_wait() {
        Ok(None) => return Ok(ActiveWorker::new(self, worker, in_flight.take_permit())),
        Ok(Some(_)) => {
          self.record_reaped();
          drop(worker.stdin.take());
          drop(worker.stdout.take());
          if let Some(handle) = worker.stderr.take_handle() {
            if handle.is_finished() {
              let _ = handle.join();
            } else {
              let retiring = RetiringWorker::new(
                None,
                vec![WorkerIoThread::StderrDrain(handle)],
                in_flight.take_permit(),
              );
              let retire_deadline = deadline_at.min(Instant::now() + EXIT_GRACE);
              let (reaped, reclaimed_permit) =
                self.try_retire_bounded_reclaim_permit(retiring, retire_deadline);
              if reaped {
                in_flight.restore_permit(reclaimed_permit);
              } else if Instant::now() >= deadline_at {
                return Err(CheckoutError::Timeout);
              } else {
                return Err(CheckoutError::Failed(
                  "idle parser worker stderr drain failed to settle".to_string(),
                ));
              }
            }
          }
        }
        Err(_) => {
          let retiring = worker.into_retiring(Vec::new(), in_flight.take_permit(), true);
          let retire_deadline = deadline_at.min(Instant::now() + EXIT_GRACE);
          let (reaped, reclaimed_permit) =
            self.try_retire_bounded_reclaim_permit(retiring, retire_deadline);
          if reaped {
            in_flight.restore_permit(reclaimed_permit);
          } else if Instant::now() >= deadline_at {
            return Err(CheckoutError::Timeout);
          } else {
            return Err(CheckoutError::Failed(
              "idle parser worker failed to retire".to_string(),
            ));
          }
        }
      }
    }
  }

  /// Returns a worker to the idle list, unless the pool is closed or full.
  fn checkin(&self, worker: Worker, in_flight: &mut InFlight) {
    {
      let mut idle = self.lock_idle();
      if !self.is_closed() && idle.len() < self.permits {
        idle.push(worker);
        return;
      }
    }
    let retiring = worker.into_retiring(Vec::new(), in_flight.take_permit(), true);
    self.enqueue_retiring(vec![retiring]);
  }

  /// Spawns one worker process and establishes [`ActiveWorker`] RAII ownership
  /// immediately after child creationâ€”before Job Object assignment or spawning
  /// the stderr drain thread (`F4`).
  fn spawn_worker(&self, permit: Option<OwnedSemaphorePermit>) -> Result<ActiveWorker<'_>, String> {
    let mut command = Command::new(&self.exe);
    command
      .arg(WORKER_FLAG)
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .stderr(Stdio::piped());
    #[cfg(windows)]
    {
      use std::os::windows::process::CommandExt;
      command.creation_flags(CREATE_NO_WINDOW);
    }
    command.env(IDLE_TIMEOUT_ENV, self.idle_timeout.as_millis().to_string());
    for (key, value) in &self.envs {
      command.env(key, value);
    }
    let mut child = command
      .spawn()
      .map_err(|err| format!("spawn worker: {err}"))?;
    self.spawned_workers.fetch_add(1, Ordering::SeqCst);
    let pid = child.id();
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let raw_stderr = child.stderr.take();
    let mut active = ActiveWorker::new(
      self,
      Worker {
        child,
        stdin,
        stdout,
        stderr: StderrDrain::default(),
        pid,
      },
      permit,
    );
    self.assign_to_job(pid);
    if let Some(stderr) = raw_stderr {
      active.attach_stderr(stderr)?;
    }
    Ok(active)
  }

  fn assign_to_job(&self, pid: u32) {
    let Some(job) = &self.job else {
      return;
    };
    if job.assign(pid) {
      self.assigned_workers.fetch_add(1, Ordering::SeqCst);
    } else {
      log::warn!(
        "could not assign parser worker {pid} to the Job Object; it is not tied to shell exit"
      );
    }
  }
}
