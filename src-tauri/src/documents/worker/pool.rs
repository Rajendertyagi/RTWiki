//! Parent side: the bounded worker pool and its process lifecycle.
//!
//! Workers are persistent: a parse checks one out of the idle list (spawning
//! one only when none is idle), writes one framed request and reads one framed
//! response on the same pipes, then returns the worker to the idle list. The
//! idle list never exceeds the semaphore's permit count. A worker that misses
//! the parse deadline is killed, reaped and replaced, so the hard-kill
//! guarantee is unchanged. Workers retire themselves after an idle timeout;
//! the pool reaps the exited handle when it is next checked out, at shutdown,
//! or on drop.

use crate::documents::trait_api::{
  DocumentFormat, DocumentParseError, ExtractedDocument, ExtractionWants, ParseLimits,
};
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::process::{DEFAULT_IDLE_TIMEOUT, EXIT_GRACE, IDLE_TIMEOUT_ENV};
use super::wire::{
  error_from_wire, read_response_frame, WorkerRequest, WorkerResponse, RESPONSE_PROTOCOL_VERSION,
};
use super::WORKER_FLAG;

/// How much of a refused worker's stderr is kept for the log line. Bounded so
/// a chatty child cannot grow the parent's memory.
const MAX_WORKER_STDERR_BYTES: usize = 8 * 1024;

/// Win32 CREATE_NO_WINDOW: keeps parser workers fully headless, so spawning
/// one never flashes a console window. Mirrors the sidecar's constant
/// (`sidecar/process.rs`).
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Outcome of one worker run, including the observability the timeout
/// proof needs: whether the child was reaped (`wait()` collected) and how
/// long the run took.
#[derive(Debug)]
pub struct WorkerReport {
  pub result: Result<ExtractedDocument, DocumentParseError>,
  pub pid: u32,
  /// True only when the worker process exited (or was killed) and `wait()`
  /// collected its status. A parse that handed its worker back to the idle
  /// pool reports false: the process is alive by design.
  pub reaped: bool,
  pub timed_out: bool,
  pub elapsed: Duration,
}

/// Keeps the in-flight gauge accurate for the whole duration of a parse and
/// releases the semaphore permit on drop (including unwind).
struct InFlight {
  _permit: OwnedSemaphorePermit,
  in_flight: Arc<AtomicUsize>,
}

impl Drop for InFlight {
  fn drop(&mut self) {
    self.in_flight.fetch_sub(1, Ordering::SeqCst);
  }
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
  in_flight: Arc<AtomicUsize>,
  max_in_flight: Arc<AtomicUsize>,
  /// Workers waiting for their next request. Length never exceeds `permits`.
  idle: Mutex<Vec<Worker>>,
  idle_timeout: Duration,
  /// Kill-on-close Job Object holding every worker this pool spawns, so they
  /// die with the shell even if an explicit kill path is missed. `None` only
  /// when the OS refused to create it (logged in [`ParserWorkerPool::with_exe`]).
  job: Option<crate::job::SidecarJob>,
  /// Set by [`ParserWorkerPool::shutdown`] (and drop): new parses refuse,
  /// returned workers are retired instead of pooled.
  closed: AtomicBool,
  /// Observability for the lifecycle tests: every spawn and every collected
  /// child status, so `spawned == reaped` proves no worker was left behind.
  spawned_workers: AtomicUsize,
  reaped_workers: AtomicUsize,
  /// Worker spawns that were successfully put into `job`.
  assigned_workers: AtomicUsize,
}

impl ParserWorkerPool {
  /// Pool spawning the current executable with `permits` concurrent parses.
  pub fn new(permits: usize) -> Self {
    let exe = std::env::current_exe().unwrap_or_default();
    Self::with_exe(exe, permits)
  }

  pub fn with_exe(exe: PathBuf, permits: usize) -> Self {
    let job = crate::job::SidecarJob::create();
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
      in_flight: Arc::new(AtomicUsize::new(0)),
      max_in_flight: Arc::new(AtomicUsize::new(0)),
      idle: Mutex::new(Vec::new()),
      idle_timeout: DEFAULT_IDLE_TIMEOUT,
      job,
      closed: AtomicBool::new(false),
      spawned_workers: AtomicUsize::new(0),
      reaped_workers: AtomicUsize::new(0),
      assigned_workers: AtomicUsize::new(0),
    }
  }

  /// High-water mark of concurrent worker parses. Exposed so the
  /// concurrency-bound test can prove the semaphore is actually enforced
  /// on the one path every parse goes through.
  pub fn max_in_flight(&self) -> usize {
    self.max_in_flight.load(Ordering::SeqCst)
  }

  /// How long an idle worker waits before retiring itself. Tests use a short
  /// value; production keeps the default.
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

  /// Whether this pool holds a Job Object (always true on non-Windows, where
  /// it is the documented no-op). Exposed so the lifecycle test can prove the
  /// kill-on-shell-exit tie exists on Windows.
  pub fn job_object_active(&self) -> bool {
    self.job.is_some()
  }

  /// Worker spawns that were successfully assigned to the Job Object.
  pub fn assigned_worker_count(&self) -> usize {
    self.assigned_workers.load(Ordering::SeqCst)
  }

  pub fn is_closed(&self) -> bool {
    self.closed.load(Ordering::SeqCst)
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
        // The permit wait is part of the parse deadline: no process was
        // spawned and none needs killing.
        return WorkerReport {
          result: Err(DocumentParseError::WorkerTimeout),
          pid: 0,
          reaped: false,
          timed_out: true,
          elapsed: started.elapsed(),
        };
      }
    };
    // Shutdown may have closed the pool while this parse waited for a permit.
    if self.is_closed() {
      drop(permit);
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
    let remaining = deadline.saturating_sub(started.elapsed());
    let pool = Arc::clone(self);
    let parser_id = parser_id.to_string();
    let bytes = bytes.to_vec();
    let limits = limits.clone();
    tokio::task::spawn_blocking(move || {
      pool.run_blocking(
        permit, started, remaining, &parser_id, format, &bytes, &limits, wants,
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

  /// The blocking half: check out a worker, write the request, wait for the
  /// framed response within the deadline, then pool, kill or replace it.
  #[allow(clippy::too_many_arguments)]
  fn run_blocking(
    &self,
    permit: OwnedSemaphorePermit,
    started: Instant,
    deadline_left: Duration,
    parser_id: &str,
    format: DocumentFormat,
    bytes: &[u8],
    limits: &ParseLimits,
    wants: ExtractionWants,
  ) -> WorkerReport {
    let _in_flight = {
      let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
      self.max_in_flight.fetch_max(now, Ordering::SeqCst);
      InFlight {
        _permit: permit,
        in_flight: Arc::clone(&self.in_flight),
      }
    };
    let deadline_at = Instant::now() + deadline_left;

    let request = WorkerRequest {
      parser_id: parser_id.to_string(),
      format,
      byte_len: bytes.len() as u64,
      limits: limits.clone(),
      want_markdown: wants.markdown,
      want_images: wants.images,
      response_protocol: RESPONSE_PROTOCOL_VERSION,
    };
    let header = match serde_json::to_vec(&request) {
      Ok(header) => header,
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
    // and the write (its idle timeout); a fresh worker gets the same request.
    for attempt in 1..=2 {
      let mut worker = match self.checkout() {
        Ok(worker) => worker,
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
      let pid = worker.pid;
      worker.stderr.clear();

      let remaining = deadline_at.saturating_duration_since(Instant::now());
      match serve(&mut worker, &header, bytes, remaining) {
        ServeOutcome::Response(result) => {
          let stderr_text = worker.stderr.take_text();
          if result.is_err() && !stderr_text.is_empty() {
            log::warn!(
              "parser worker {pid} refused a parse; stderr: {}",
              stderr_text.trim_end()
            );
          }
          self.checkin(worker);
          return WorkerReport {
            result,
            pid,
            reaped: false,
            timed_out: false,
            elapsed: started.elapsed(),
          };
        }
        ServeOutcome::Timeout => {
          // Hard deadline: kill and reap the worker, then leave a replacement
          // idle so the next parse does not pay the spawn again.
          let reaped = worker.kill();
          if reaped {
            self.reaped_workers.fetch_add(1, Ordering::SeqCst);
          }
          self.spawn_replacement_if_needed();
          return WorkerReport {
            result: Err(DocumentParseError::WorkerTimeout),
            pid,
            reaped,
            timed_out: true,
            elapsed: started.elapsed(),
          };
        }
        ServeOutcome::Broken(message) => {
          let reaped = worker.kill();
          if reaped {
            self.reaped_workers.fetch_add(1, Ordering::SeqCst);
          }
          if attempt < 2 && Instant::now() < deadline_at && !self.is_closed() {
            continue;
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
    // The loop always returns; this is unreachable but keeps the type honest.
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

  /// Takes an idle worker, or spawns one. Exited idle workers (idle timeout)
  /// are reaped on the way.
  fn checkout(&self) -> Result<Worker, String> {
    loop {
      let candidate = self.lock_idle().pop();
      let Some(mut worker) = candidate else {
        return self.spawn_worker();
      };
      match worker.child.try_wait() {
        Ok(None) => return Ok(worker),
        Ok(Some(_)) => {
          // Exited while idle; try_wait already collected the status.
          self.reaped_workers.fetch_add(1, Ordering::SeqCst);
          worker.after_exit();
        }
        Err(_) => {
          if worker.kill() {
            self.reaped_workers.fetch_add(1, Ordering::SeqCst);
          }
        }
      }
    }
  }

  /// Returns a worker to the idle list, unless the pool is closed or full.
  fn checkin(&self, worker: Worker) {
    {
      // `closed` is checked under the idle lock so a concurrent shutdown
      // that already drained the list cannot miss a worker pushed after.
      let mut idle = self.lock_idle();
      if !self.is_closed() && idle.len() < self.permits {
        idle.push(worker);
        return;
      }
    }
    if worker.retire() {
      self.reaped_workers.fetch_add(1, Ordering::SeqCst);
    }
  }

  /// After a timed-out worker was killed, keeps the idle list warm. Skipped
  /// when the pool is closed or another worker is already idle (`permits` is
  /// at least one, so a non-empty idle list already fills the bound).
  fn spawn_replacement_if_needed(&self) {
    let mut idle = self.lock_idle();
    if self.is_closed() || !idle.is_empty() {
      return;
    }
    if let Ok(worker) = self.spawn_worker() {
      idle.push(worker);
    }
  }

  fn spawn_worker(&self) -> Result<Worker, String> {
    let mut command = Command::new(&self.exe);
    command
      .arg(WORKER_FLAG)
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      // Captured so a worker panic or library diagnostic is not silently
      // discarded; drained continuously and logged only on refusal.
      .stderr(Stdio::piped());
    #[cfg(windows)]
    {
      use std::os::windows::process::CommandExt;
      // Headless: no console window when a worker is spawned from the GUI.
      command.creation_flags(CREATE_NO_WINDOW);
    }
    command.env(IDLE_TIMEOUT_ENV, self.idle_timeout.as_millis().to_string());
    for (key, value) in &self.envs {
      command.env(key, value);
    }
    let child = command
      .spawn()
      .map_err(|err| format!("spawn worker: {err}"))?;
    self.spawned_workers.fetch_add(1, Ordering::SeqCst);
    let pid = child.id();
    self.assign_to_job(pid);
    let mut child = ChildGuard::new(child);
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

  /// Best effort: puts a freshly spawned worker into the pool's Job Object so
  /// it dies with the shell even when an explicit kill path is missed. A
  /// failure is logged and the parse continues; shutdown and the parse
  /// deadline still reap the worker.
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

  /// Shuts the pool down within `deadline`: refuses new parses, kills and
  /// reaps every idle worker, and waits for in-flight parses to hand their
  /// workers back (they retire instead of pooling once closed).
  ///
  /// Returns false when an in-flight parse was still running at the deadline;
  /// that worker is still bounded by its own parse deadline, which kills it.
  pub fn shutdown(&self, deadline: Duration) -> bool {
    self.closed.store(true, Ordering::SeqCst);
    let idle: Vec<Worker> = std::mem::take(&mut *self.lock_idle());
    for worker in idle {
      if worker.kill() {
        self.reaped_workers.fetch_add(1, Ordering::SeqCst);
      }
    }
    let limit = Instant::now() + deadline;
    while self.in_flight.load(Ordering::SeqCst) > 0 {
      if Instant::now() >= limit {
        return false;
      }
      std::thread::sleep(Duration::from_millis(5));
    }
    true
  }

  fn lock_idle(&self) -> std::sync::MutexGuard<'_, Vec<Worker>> {
    self.idle.lock().unwrap_or_else(|err| err.into_inner())
  }
}

impl Drop for ParserWorkerPool {
  fn drop(&mut self) {
    self.closed.store(true, Ordering::SeqCst);
    let idle = std::mem::take(&mut *self.idle.get_mut().unwrap_or_else(|err| err.into_inner()));
    for worker in idle {
      worker.kill();
    }
  }
}

/// What one attempt on a checked-out worker produced.
enum ServeOutcome {
  Response(Result<ExtractedDocument, DocumentParseError>),
  Timeout,
  Broken(String),
}

/// Writes the request and reads the response on one worker's pipes. On a
/// timeout the child is killed here, before joining the reader thread, so the
/// blocked pipe read ends.
fn serve(
  worker: &mut Worker,
  header: &[u8],
  bytes: &[u8],
  deadline_left: Duration,
) -> ServeOutcome {
  let child = &mut worker.child;
  let stdin = worker.stdin.as_mut().expect("worker stdin present");
  let stdout = worker.stdout.as_mut().expect("worker stdout present");
  let (tx, rx) = mpsc::channel::<Result<WorkerResponse, String>>();

  let waited = std::thread::scope(|scope| {
    scope.spawn(move || {
      let _ = stdin.write_all(&(header.len() as u64).to_le_bytes());
      let _ = stdin.write_all(header);
      let _ = stdin.write_all(bytes);
      let _ = stdin.flush();
      // stdin stays open: this worker serves the next request too.
    });
    scope.spawn(move || {
      let _ = tx.send(read_response_frame(stdout));
    });
    match rx.recv_timeout(deadline_left) {
      Ok(result) => Wait::Frame(Box::new(result)),
      Err(mpsc::RecvTimeoutError::Timeout) => {
        let _ = child.kill();
        Wait::Timeout
      }
      Err(mpsc::RecvTimeoutError::Disconnected) => Wait::Closed,
    }
  });

  match waited {
    Wait::Frame(response) => match *response {
      Ok(response) => {
        let result = if response.ok {
          response.document.ok_or_else(|| {
            DocumentParseError::WorkerFailed("worker replied ok without a document".to_string())
          })
        } else {
          Err(
            response
              .error
              .map(error_from_wire)
              .unwrap_or_else(|| DocumentParseError::WorkerFailed("empty error".to_string())),
          )
        };
        ServeOutcome::Response(result)
      }
      Err(message) => ServeOutcome::Broken(message),
    },
    Wait::Timeout => ServeOutcome::Timeout,
    Wait::Closed => ServeOutcome::Broken("worker closed stdout without responding".to_string()),
  }
}

enum Wait {
  Frame(Box<Result<WorkerResponse, String>>),
  Timeout,
  Closed,
}

/// A persistent worker process with its pipes and stderr drain.
struct Worker {
  child: ChildGuard,
  stdin: Option<ChildStdin>,
  stdout: Option<ChildStdout>,
  stderr: StderrDrain,
  pid: u32,
}

impl Worker {
  /// Closes stdin so the worker loop ends, then waits (bounded grace, killing
  /// a lingering worker). Returns whether the status was collected.
  fn retire(mut self) -> bool {
    drop(self.stdin.take());
    drop(self.stdout.take());
    let reaped = reap(&mut self.child);
    if reaped {
      self.child.disarm();
    }
    self.stderr.join();
    reaped
  }

  /// Kills immediately and collects the status. Returns whether it was reaped.
  fn kill(mut self) -> bool {
    drop(self.stdin.take());
    drop(self.stdout.take());
    let reaped = match self.child.take_child() {
      Some(mut child) => {
        let _ = child.kill();
        child.wait().is_ok()
      }
      None => false,
    };
    self.stderr.join();
    reaped
  }

  /// The child already exited and `try_wait` collected it: release the pipes
  /// and the stderr drain.
  fn after_exit(mut self) {
    drop(self.stdin.take());
    drop(self.stdout.take());
    self.stderr.join();
  }
}

/// Owns the worker child: kills and reaps it on drop unless it was already
/// reaped. The std equivalent of tokio's `Command::kill_on_drop(true)`.
struct ChildGuard(Option<Child>);

impl ChildGuard {
  fn new(child: Child) -> Self {
    ChildGuard(Some(child))
  }

  /// Forgets the child handle after its status was collected elsewhere.
  fn disarm(&mut self) {
    self.0 = None;
  }

  /// Moves the child out so the caller can kill/wait it explicitly.
  fn take_child(&mut self) -> Option<Child> {
    self.0.take()
  }
}

impl std::ops::Deref for ChildGuard {
  type Target = Child;

  fn deref(&self) -> &Child {
    self.0.as_ref().expect("worker child present until drop")
  }
}

impl std::ops::DerefMut for ChildGuard {
  fn deref_mut(&mut self) -> &mut Child {
    self.0.as_mut().expect("worker child present until drop")
  }
}

impl Drop for ChildGuard {
  fn drop(&mut self) {
    if let Some(mut child) = self.0.take() {
      let _ = child.kill();
      let _ = child.wait();
    }
  }
}

/// Continuously drains one worker's stderr into a bounded tail, so a chatty
/// worker can never fill the pipe and block. The tail is cleared at checkout
/// and taken for the log line when a parse is refused.
struct StderrDrain {
  tail: Arc<Mutex<Vec<u8>>>,
  handle: Option<std::thread::JoinHandle<()>>,
}

impl StderrDrain {
  fn spawn(stderr: ChildStderr) -> Self {
    let tail = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&tail);
    let handle = std::thread::spawn(move || read_bounded_stderr(stderr, sink));
    StderrDrain {
      tail,
      handle: Some(handle),
    }
  }

  fn clear(&self) {
    self
      .tail
      .lock()
      .unwrap_or_else(|err| err.into_inner())
      .clear();
  }

  fn take_text(&self) -> String {
    let mut tail = self.tail.lock().unwrap_or_else(|err| err.into_inner());
    String::from_utf8_lossy(&std::mem::take(&mut *tail)).into_owned()
  }

  /// Joins the drain thread. Only called once the child is dead, so the pipe
  /// is closed and the read returns.
  fn join(&mut self) {
    if let Some(handle) = self.handle.take() {
      let _ = handle.join();
    }
  }
}

impl Default for StderrDrain {
  fn default() -> Self {
    StderrDrain {
      tail: Arc::new(Mutex::new(Vec::new())),
      handle: None,
    }
  }
}

/// Drains a child's stderr, keeping only the last [`MAX_WORKER_STDERR_BYTES`]
/// so a chatty worker cannot grow the parent's memory.
fn read_bounded_stderr(mut stderr: impl std::io::Read, sink: Arc<Mutex<Vec<u8>>>) {
  let mut buffer = [0u8; 4096];
  loop {
    match stderr.read(&mut buffer) {
      Ok(0) | Err(_) => break,
      Ok(read) => {
        let mut kept = sink.lock().unwrap_or_else(|err| err.into_inner());
        kept.extend_from_slice(&buffer[..read]);
        if kept.len() > MAX_WORKER_STDERR_BYTES {
          let excess = kept.len() - MAX_WORKER_STDERR_BYTES;
          kept.drain(..excess);
        }
      }
    }
  }
}

fn reap(child: &mut Child) -> bool {
  let deadline = Instant::now() + EXIT_GRACE;
  loop {
    match child.try_wait() {
      Ok(Some(_status)) => return true,
      Ok(None) => {
        if Instant::now() >= deadline {
          let _ = child.kill();
          return child.wait().is_ok();
        }
        std::thread::sleep(Duration::from_millis(5));
      }
      Err(_) => return false,
    }
  }
}
