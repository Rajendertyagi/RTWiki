//! Parent side: the bounded worker pool and its process lifecycle.
//!
//! Workers are persistent: a parse checks one out of the idle list (spawning
//! one on demand when none is idle), writes one framed request and reads one
//! framed response on owned helper threads, then returns the worker to the
//! idle list. A worker that misses the parse deadline or encounters a broken
//! pipe is killed and retired through [`RetiringState`], retaining its child
//! handle, helper I/O threads, and semaphore permit until confirmed settlement
//! (`F4`). Replacements are spawned only on demand in [`ParserWorkerPool::checkout`].

use crate::documents::trait_api::{
  DocumentFormat, DocumentParseError, ExtractedDocument, ExtractionWants, ParseLimits,
};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::pool_io::serve;
pub(super) use super::pool_io::{ActiveWorker, ServeOutcome, StderrDrain, Worker};
use super::pool_retire::{
  AdmissionState, InFlight, RetiringState, RetiringWorker, WorkerIoThread, REAPER_RETRY_INTERVAL,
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

/// Parent-side pool: reuses persistent worker processes, bounded by an async
/// semaphore.
pub struct ParserWorkerPool {
  exe: PathBuf,
  permits: usize,
  /// Acquired *before* the request bytes are copied or a process spawned,
  /// so a queued parse holds no memory and no blocking thread.
  semaphore: Arc<Semaphore>,
  envs: Vec<(String, String)>,
  /// Single-mutex admission, in-flight counter, and `watch<usize>` publisher
  /// (`GC-H2`, see `pool_retire.rs`).
  pub(super) admission: AdmissionState,
  pub(super) max_in_flight: Arc<AtomicUsize>,
  /// Workers waiting for their next request. Length never exceeds `permits`.
  pub(super) idle: Arc<Mutex<Vec<Worker>>>,
  /// Unsettled workers owned by the shared background reaper (`F4`).
  pub(super) retiring: Arc<Mutex<RetiringState>>,
  pub(super) reaper_retry_interval: Duration,
  idle_timeout: Duration,
  /// Kill-on-close Job Object holding every worker this pool spawns, so they
  /// die with the shell even if an explicit kill path is missed. `None` only
  /// when the OS refused to create it (logged in [`ParserWorkerPool::with_exe`]).
  job: Option<super::job::WorkerJob>,
  /// Observability for the lifecycle tests: every spawn and every collected
  /// child status, so `spawned == reaped` proves no worker was left behind.
  pub(super) spawned_workers: AtomicUsize,
  pub(super) reaped_workers: Arc<AtomicUsize>,
  /// Notified whenever a worker child or retiring resource settles (`F4`).
  pub(super) retire_notify: Arc<tokio::sync::Notify>,
  /// Worker spawns that were successfully assigned to the Job Object.
  assigned_workers: AtomicUsize,
  /// Deterministic test hook for injecting reaper thread creation failures (`F4`).
  #[cfg(test)]
  pub(super) fail_reaper_spawns: AtomicUsize,
}

impl ParserWorkerPool {
  /// Pool spawning the current executable with `permits` concurrent parses.
  pub fn new(permits: usize) -> Self {
    let exe = std::env::current_exe().unwrap_or_default();
    Self::with_exe(exe, permits)
  }

  pub fn with_exe(exe: PathBuf, permits: usize) -> Self {
    let job = super::job::WorkerJob::create();
    if job.is_none() {
      log::warn!(
        "could not create the parser worker Job Object; workers are not tied to shell exit"
      );
    }
    ParserWorkerPool {
      exe,
      permits: permits.max(1),
      semaphore: Arc::new(Semaphore::new(permits.max(1))),
      envs: Vec::new(),
      admission: AdmissionState::new(),
      max_in_flight: Arc::new(AtomicUsize::new(0)),
      idle: Arc::new(Mutex::new(Vec::new())),
      retiring: Arc::new(Mutex::new(RetiringState::new())),
      reaper_retry_interval: REAPER_RETRY_INTERVAL,
      idle_timeout: DEFAULT_IDLE_TIMEOUT,
      job,
      spawned_workers: AtomicUsize::new(0),
      reaped_workers: Arc::new(AtomicUsize::new(0)),
      retire_notify: Arc::new(tokio::sync::Notify::new()),
      assigned_workers: AtomicUsize::new(0),
      #[cfg(test)]
      fail_reaper_spawns: AtomicUsize::new(0),
    }
  }

  /// High-water mark of concurrent worker parses.
  pub fn max_in_flight(&self) -> usize {
    self.max_in_flight.load(Ordering::SeqCst)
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

  /// Workers currently waiting in the idle list (test/observability).
  pub fn idle_worker_count(&self) -> usize {
    self.lock_idle().len()
  }

  /// Worker processes spawned over this pool's lifetime.
  pub fn spawned_worker_count(&self) -> usize {
    self.spawned_workers.load(Ordering::SeqCst)
  }

  /// Worker process statuses collected over this pool's lifetime.
  pub fn reaped_worker_count(&self) -> usize {
    self.reaped_workers.load(Ordering::SeqCst)
  }

  /// Whether this pool holds a Job Object (always true on non-Windows).
  pub fn job_object_active(&self) -> bool {
    self.job.is_some()
  }

  /// Worker spawns that were successfully assigned to the Job Object.
  pub fn assigned_worker_count(&self) -> usize {
    self.assigned_workers.load(Ordering::SeqCst)
  }

  pub fn is_closed(&self) -> bool {
    self.admission.is_closed()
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

  /// Parse through a worker process, returning the full report. Every
  /// caller goes through the semaphore here, so there is no unguarded
  /// path around the concurrency bound. The deadline covers the permit
  /// wait as well as the parse itself.
  pub async fn parse_report(
    self: &Arc<Self>,
    parser_id: &str,
    format: DocumentFormat,
    bytes: &[u8],
    limits: &ParseLimits,
    wants: ExtractionWants,
  ) -> WorkerReport {
    let started = Instant::now();
    let deadline = limits.deadline;
    if self.is_closed() {
      return WorkerReport {
        result: Err(DocumentParseError::WorkerFailed(
          "parser worker pool is closed".to_string(),
        )),
        pid: 0,
        reaped: false,
        timed_out: false,
        elapsed: started.elapsed(),
      };
    }
    let permit = match tokio::time::timeout(deadline, self.acquire_permit()).await {
      Ok(Some(permit)) => permit,
      Ok(None) => {
        return WorkerReport {
          result: Err(DocumentParseError::WorkerFailed(
            "parser worker pool closed".to_string(),
          )),
          pid: 0,
          reaped: false,
          timed_out: false,
          elapsed: started.elapsed(),
        }
      }
      Err(_) => {
        return WorkerReport {
          result: Err(DocumentParseError::WorkerTimeout),
          pid: 0,
          reaped: false,
          timed_out: true,
          elapsed: started.elapsed(),
        };
      }
    };
    let Some(in_flight) = self.admission.try_admit(permit, &self.max_in_flight) else {
      return WorkerReport {
        result: Err(DocumentParseError::WorkerFailed(
          "parser worker pool is closed".to_string(),
        )),
        pid: 0,
        reaped: false,
        timed_out: false,
        elapsed: started.elapsed(),
      };
    };
    let remaining = deadline.saturating_sub(started.elapsed());
    let pool = Arc::clone(self);
    let parser_id = parser_id.to_string();
    let bytes: Arc<[u8]> = Arc::from(bytes);
    let limits = limits.clone();
    tokio::task::spawn_blocking(move || {
      pool.run_blocking(
        in_flight, started, remaining, &parser_id, format, bytes, &limits, wants,
      )
    })
    .await
    .unwrap_or_else(|err| WorkerReport {
      result: Err(DocumentParseError::WorkerFailed(format!(
        "parser worker task failed: {err}"
      ))),
      pid: 0,
      reaped: false,
      timed_out: false,
      elapsed: started.elapsed(),
    })
  }

  /// The blocking half: check out a worker, write the request and read the
  /// framed response on owned helper threads within the deadline, then pool
  /// or retire it through [`RetiringState`].
  #[allow(clippy::too_many_arguments)]
  fn run_blocking(
    &self,
    mut in_flight: InFlight,
    started: Instant,
    deadline_left: Duration,
    parser_id: &str,
    format: DocumentFormat,
    bytes: Arc<[u8]>,
    limits: &ParseLimits,
    wants: ExtractionWants,
  ) -> WorkerReport {
    let deadline_at = Instant::now() + deadline_left;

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
      Err(err) => {
        return WorkerReport {
          result: Err(DocumentParseError::WorkerFailed(format!(
            "serialise request: {err}"
          ))),
          pid: 0,
          reaped: false,
          timed_out: false,
          elapsed: started.elapsed(),
        }
      }
    };

    // Two attempts at most: the idle worker may have exited between checkout
    // and the write (its idle timeout); a fresh worker gets the same request
    // only after the previous worker is confirmed settled and its permit reclaimed.
    for attempt in 1..=2 {
      let mut active = match self.checkout(&mut in_flight) {
        Ok(active) => active,
        Err(message) => {
          return WorkerReport {
            result: Err(DocumentParseError::WorkerFailed(message)),
            pid: 0,
            reaped: false,
            timed_out: false,
            elapsed: started.elapsed(),
          }
        }
      };
      let pid = active.pid();
      active.clear_stderr();

      let remaining = deadline_at.saturating_duration_since(Instant::now());
      match serve(
        &mut active,
        Arc::clone(&header),
        Arc::clone(&bytes),
        remaining,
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
          // Hard deadline: kill and poll within grace; if not yet settled,
          // retain child, helper I/O threads, and semaphore permit in the
          // background reaper (`F4`). Replacements spawn on demand only.
          let retiring = active.into_retiring(true);
          let reaped = self.try_retire_bounded(retiring, EXIT_GRACE);
          return WorkerReport {
            result: Err(DocumentParseError::WorkerTimeout),
            pid,
            reaped,
            timed_out: true,
            elapsed: started.elapsed(),
          };
        }
        ServeOutcome::Broken { message } => {
          let will_retry = attempt < 2 && Instant::now() < deadline_at && !self.is_closed();
          let retiring = active.into_retiring(true);
          let (reaped, reclaimed_permit) =
            self.try_retire_bounded_reclaim_permit(retiring, EXIT_GRACE);
          if will_retry && reaped {
            in_flight.restore_permit(reclaimed_permit);
            continue;
          }
          // If `!reaped`, `RetiringState` retains the worker's capacity permit
          // until settlement; never spawn an over-capacity retry replacement.
          drop(reclaimed_permit);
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
    WorkerReport {
      result: Err(DocumentParseError::WorkerFailed(
        "parser worker gave no answer".to_string(),
      )),
      pid: 0,
      reaped: false,
      timed_out: false,
      elapsed: started.elapsed(),
    }
  }

  /// Takes an idle worker, or spawns one on demand, transferring `in_flight`'s
  /// capacity permit into the returned [`ActiveWorker`] (`F4`). If an idle
  /// worker's `try_wait()` fails, retires it under that permit and spawns a
  /// replacement only after confirmed settlement.
  fn checkout(&self, in_flight: &mut InFlight) -> Result<ActiveWorker<'_>, String> {
    self.ensure_reaper_running();
    loop {
      let candidate = self.lock_idle().pop();
      let Some(mut worker) = candidate else {
        let worker = self.spawn_worker()?;
        return Ok(ActiveWorker::new(self, worker, in_flight.take_permit()));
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
              self.enqueue_retiring(vec![RetiringWorker::new(
                None,
                vec![WorkerIoThread::StderrDrain(handle)],
                None,
              )]);
            }
          }
        }
        Err(_) => {
          let retiring = worker.into_retiring(Vec::new(), in_flight.take_permit(), true);
          let (reaped, reclaimed_permit) =
            self.try_retire_bounded_reclaim_permit(retiring, EXIT_GRACE);
          if reaped {
            in_flight.restore_permit(reclaimed_permit);
          } else {
            return Err("idle parser worker failed to retire".to_string());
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
    let _ = self.try_retire_bounded(retiring, EXIT_GRACE);
  }

  fn spawn_worker(&self) -> Result<Worker, String> {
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
    self.assign_to_job(pid);
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take().map(StderrDrain::spawn);
    Ok(Worker {
      child,
      stdin,
      stdout,
      stderr: stderr.unwrap_or_default(),
      pid,
    })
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

  pub(super) fn lock_idle(&self) -> std::sync::MutexGuard<'_, Vec<Worker>> {
    self.idle.lock().unwrap_or_else(|err| err.into_inner())
  }
}

/// Non-blocking `Drop` (`F4`): closes admission, kills any queued retiring
/// workers in place (preserving reaper ownership rather than detaching them),
/// and moves remaining idle workers into `RetiringState` without blocking on
/// `wait()` or `join()`.
impl Drop for ParserWorkerPool {
  fn drop(&mut self) {
    self.admission.close();
    {
      let mut state = self
        .retiring
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      for worker in &mut state.workers {
        worker.kill_nonblocking();
      }
    }
    self.drain_idle_to_retiring();
  }
}
