//! Checked-out parser worker process, owned cancellable pipe I/O, and
//! pool-owned RAII guard (`F4`).

use super::pool::ParserWorkerPool;
use super::pool_retire::InFlight;
use super::wire::{error_from_wire, read_response_frame, WorkerResponse};
use crate::documents::trait_api::{DocumentParseError, ExtractedDocument};
use std::io::Write as _;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, OwnedSemaphorePermit};

/// How much of a refused worker's stderr is kept for the log line. Bounded so
/// a chatty child cannot grow the parent's memory.
const MAX_WORKER_STDERR_BYTES: usize = 8 * 1024;

/// Owned, cancellable helper I/O thread associated with a worker process (`F4`).
/// Joined strictly after `is_finished()` returns `true` (or after an explicit
/// completion signal) so retirement never blocks indefinitely on a wedged pipe.
pub(super) enum WorkerIoThread {
  StdinWriter(std::thread::JoinHandle<Option<ChildStdin>>),
  StdoutReader(std::thread::JoinHandle<Option<ChildStdout>>),
  StderrDrain(std::thread::JoinHandle<()>),
}

impl WorkerIoThread {
  pub(super) fn is_finished(&self) -> bool {
    match self {
      Self::StdinWriter(handle) => handle.is_finished(),
      Self::StdoutReader(handle) => handle.is_finished(),
      Self::StderrDrain(handle) => handle.is_finished(),
    }
  }

  pub(super) fn join(self) {
    match self {
      Self::StdinWriter(handle) => {
        let _ = handle.join();
      }
      Self::StdoutReader(handle) => {
        let _ = handle.join();
      }
      Self::StderrDrain(handle) => {
        let _ = handle.join();
      }
    }
  }
}

/// An unsettled worker whose child process, helper I/O threads, and capacity
/// permit are retained until confirmed settlement (`F4`).
pub(super) struct RetiringWorker {
  pub(super) child: Option<Child>,
  pub(super) io_threads: Vec<WorkerIoThread>,
  pub(super) _permit: Option<OwnedSemaphorePermit>,
  #[cfg(test)]
  pub(super) simulated_try_wait_failures: usize,
}

impl RetiringWorker {
  pub(super) fn new(
    child: Option<Child>,
    io_threads: Vec<WorkerIoThread>,
    permit: Option<OwnedSemaphorePermit>,
  ) -> Self {
    Self {
      child,
      io_threads,
      _permit: permit,
      #[cfg(test)]
      simulated_try_wait_failures: 0,
    }
  }

  pub(super) fn is_settled(&self) -> bool {
    self.child.is_none() && self.io_threads.is_empty()
  }

  pub(super) fn kill_nonblocking(&mut self) {
    if let Some(child) = self.child.as_mut() {
      let _ = child.kill();
    }
  }
}

/// Non-blocking single poll step for one [`RetiringWorker`] (`F4`).
/// Uses `Child::try_wait()` and `JoinHandle::is_finished()` strictly before
/// joining, counts each reaped child process exactly once, and returns
/// `Ok(permit)` only when both the child and all helper I/O threads are settled.
pub(super) fn poll_retiring_step(
  mut worker: RetiringWorker,
  reaped_workers: &AtomicUsize,
  retire_notify: &Notify,
) -> Result<Option<OwnedSemaphorePermit>, RetiringWorker> {
  if let Some(child) = worker.child.as_mut() {
    #[cfg(test)]
    let injected_failure = if worker.simulated_try_wait_failures > 0 {
      worker.simulated_try_wait_failures -= 1;
      true
    } else {
      false
    };
    #[cfg(not(test))]
    let injected_failure = false;

    if !injected_failure {
      let reaped = match child.try_wait() {
        Ok(Some(_)) => true,
        Ok(None) => {
          let _ = child.kill();
          matches!(child.try_wait(), Ok(Some(_)))
        }
        Err(_) => {
          let _ = child.kill();
          false
        }
      };
      if reaped {
        worker.child = None;
        reaped_workers.fetch_add(1, Ordering::SeqCst);
        retire_notify.notify_waiters();
      }
    }
  }

  if !worker.io_threads.is_empty() {
    let threads = std::mem::take(&mut worker.io_threads);
    for thread in threads {
      if thread.is_finished() {
        thread.join();
      } else {
        worker.io_threads.push(thread);
      }
    }
  }

  if worker.is_settled() {
    let permit = worker._permit.take();
    drop(worker);
    retire_notify.notify_waiters();
    Ok(permit)
  } else {
    Err(worker)
  }
}

/// Single authoritative pool-owned RAII owner for a checked-out worker, its
/// active helper I/O threads, and its capacity semaphore permit (`F4`).
///
/// Established immediately after `Command::spawn()`—before assigning to the
/// Job Object or spawning any I/O thread—so no failure or unwind can leak a
/// child process, thread handle, or capacity permit.
pub(super) struct ActiveWorker<'a> {
  pool: &'a ParserWorkerPool,
  worker: Option<Worker>,
  io_threads: Vec<WorkerIoThread>,
  in_flight: Option<InFlight>,
}

impl<'a> ActiveWorker<'a> {
  pub(super) fn new(pool: &'a ParserWorkerPool, worker: Worker, in_flight: InFlight) -> Self {
    Self {
      pool,
      worker: Some(worker),
      io_threads: Vec::new(),
      in_flight: Some(in_flight),
    }
  }

  pub(super) fn pid(&self) -> u32 {
    self.worker.as_ref().expect("active worker present").pid
  }

  pub(super) fn clear_stderr(&self) {
    self
      .worker
      .as_ref()
      .expect("active worker present")
      .stderr
      .clear();
  }

  pub(super) fn take_stderr_text(&self) -> String {
    self
      .worker
      .as_ref()
      .expect("active worker present")
      .stderr
      .take_text()
  }

  pub(super) fn worker_mut(&mut self) -> &mut Worker {
    self.worker.as_mut().expect("active worker present")
  }

  pub(super) fn push_io_thread(&mut self, thread: WorkerIoThread) {
    self.io_threads.push(thread);
  }

  /// Spawns the bounded stderr drain thread after RAII ownership is already
  /// established (`F4`). If thread creation fails, `Drop` retires the child
  /// and retains its permit through the persistent reaper.
  pub(super) fn attach_stderr(&mut self, stderr: ChildStderr) -> Result<(), String> {
    let drain = StderrDrain::try_spawn(stderr)?;
    self.worker_mut().stderr = drain;
    Ok(())
  }

  pub(super) fn disarm(mut self) -> (Worker, InFlight) {
    debug_assert!(
      self.io_threads.is_empty(),
      "disarming ActiveWorker with active helper I/O threads"
    );
    (
      self.worker.take().expect("active worker present"),
      self.in_flight.take().expect("in-flight guard present"),
    )
  }

  pub(super) fn into_retiring(mut self, kill_immediately: bool) -> (RetiringWorker, InFlight) {
    let io_threads = std::mem::take(&mut self.io_threads);
    let mut in_flight = self.in_flight.take().expect("in-flight guard present");
    let permit = in_flight.take_permit();
    let retiring = self
      .worker
      .take()
      .expect("active worker present")
      .into_retiring(io_threads, permit, kill_immediately);
    (retiring, in_flight)
  }
}

impl Drop for ActiveWorker<'_> {
  fn drop(&mut self) {
    let io_threads = std::mem::take(&mut self.io_threads);
    let mut in_flight = self.in_flight.take();
    let permit = in_flight.as_mut().and_then(InFlight::take_permit);
    if let Some(worker) = self.worker.take() {
      let retiring = worker.into_retiring(io_threads, permit, true);
      self
        .pool
        .enqueue_retiring_with_in_flight(vec![retiring], in_flight.as_mut());
    } else if !io_threads.is_empty() {
      let retiring = RetiringWorker::new(None, io_threads, permit);
      self
        .pool
        .enqueue_retiring_with_in_flight(vec![retiring], in_flight.as_mut());
    }
  }
}

/// What one attempt on a checked-out worker produced. Active helper I/O
/// threads stay owned inside [`ActiveWorker`] until reclaimed or retired.
pub(super) enum ServeOutcome {
  Response(Result<ExtractedDocument, DocumentParseError>),
  Timeout,
  Broken { message: String },
}

/// Writes the request and reads the response on owned, cancellable helper
/// threads stored directly inside [`ActiveWorker`] (`F4`), enforcing the
/// caller's absolute `deadline_at`.
pub(super) fn serve(
  active: &mut ActiveWorker<'_>,
  header: Arc<[u8]>,
  bytes: Arc<[u8]>,
  deadline_at: Instant,
) -> ServeOutcome {
  let Some(mut stdin) = active.worker_mut().stdin.take() else {
    return ServeOutcome::Broken {
      message: "worker stdin missing".to_string(),
    };
  };
  let Some(mut stdout) = active.worker_mut().stdout.take() else {
    active.worker_mut().stdin = Some(stdin);
    return ServeOutcome::Broken {
      message: "worker stdout missing".to_string(),
    };
  };

  let (writer_done_tx, writer_done_rx) = mpsc::sync_channel::<()>(1);
  let (resp_tx, resp_rx) = mpsc::sync_channel::<Result<WorkerResponse, String>>(1);

  let writer_handle = match std::thread::Builder::new()
    .name("parser-worker-stdin".to_string())
    .spawn(move || -> Option<ChildStdin> {
      let ok = stdin
        .write_all(&(header.len() as u64).to_le_bytes())
        .and_then(|()| stdin.write_all(&header))
        .and_then(|()| stdin.write_all(&bytes))
        .and_then(|()| stdin.flush())
        .is_ok();
      let _ = writer_done_tx.send(());
      if ok {
        Some(stdin)
      } else {
        None
      }
    }) {
    Ok(handle) => handle,
    Err(err) => {
      let _ = active.worker_mut().child.kill();
      return ServeOutcome::Broken {
        message: format!("spawn parser worker stdin thread: {err}"),
      };
    }
  };
  active.push_io_thread(WorkerIoThread::StdinWriter(writer_handle));

  let reader_handle = match std::thread::Builder::new()
    .name("parser-worker-stdout".to_string())
    .spawn(move || -> Option<ChildStdout> {
      let res = read_response_frame(&mut stdout);
      let ok = res.is_ok();
      let _ = resp_tx.send(res);
      if ok {
        Some(stdout)
      } else {
        None
      }
    }) {
    Ok(handle) => handle,
    Err(err) => {
      let _ = active.worker_mut().child.kill();
      return ServeOutcome::Broken {
        message: format!("spawn parser worker stdout thread: {err}"),
      };
    }
  };
  active.push_io_thread(WorkerIoThread::StdoutReader(reader_handle));

  let remaining = deadline_at.saturating_duration_since(Instant::now());
  match resp_rx.recv_timeout(remaining) {
    Ok(Ok(response)) => {
      // Wait within the same absolute deadline for the writer thread to finish
      // its flush so we can reclaim `stdin` and `stdout` cleanly for reuse.
      let writer_wait = deadline_at
        .saturating_duration_since(Instant::now())
        .min(Duration::from_millis(50));
      let writer_ready = writer_done_rx.recv_timeout(writer_wait).is_ok();
      if writer_ready {
        let mut stdin_back = None;
        let mut stdout_back = None;
        for thread in std::mem::take(&mut active.io_threads) {
          match thread {
            WorkerIoThread::StdinWriter(handle) => {
              stdin_back = handle.join().ok().flatten();
            }
            WorkerIoThread::StdoutReader(handle) => {
              stdout_back = handle.join().ok().flatten();
            }
            WorkerIoThread::StderrDrain(handle) => {
              active.io_threads.push(WorkerIoThread::StderrDrain(handle));
            }
          }
        }
        if let (Some(stdin), Some(stdout)) = (stdin_back, stdout_back) {
          let worker = active.worker_mut();
          worker.stdin = Some(stdin);
          worker.stdout = Some(stdout);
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
          return ServeOutcome::Response(result);
        }
        return ServeOutcome::Broken {
          message: "worker pipes closed while completing response".to_string(),
        };
      }
      let _ = active.worker_mut().child.kill();
      ServeOutcome::Broken {
        message: "worker stdin writer did not finish after response".to_string(),
      }
    }
    Ok(Err(message)) => {
      let _ = active.worker_mut().child.kill();
      ServeOutcome::Broken { message }
    }
    Err(mpsc::RecvTimeoutError::Timeout) => {
      let _ = active.worker_mut().child.kill();
      ServeOutcome::Timeout
    }
    Err(mpsc::RecvTimeoutError::Disconnected) => {
      let _ = active.worker_mut().child.kill();
      ServeOutcome::Broken {
        message: "worker closed stdout without responding".to_string(),
      }
    }
  }
}

/// A persistent worker process with its pipes and stderr drain.
pub(super) struct Worker {
  pub(super) child: Child,
  pub(super) stdin: Option<ChildStdin>,
  pub(super) stdout: Option<ChildStdout>,
  pub(super) stderr: StderrDrain,
  pub(super) pid: u32,
}

impl Worker {
  /// Converts this worker into a [`RetiringWorker`] without blocking (`F4`).
  pub(super) fn into_retiring(
    mut self,
    mut io_threads: Vec<WorkerIoThread>,
    permit: Option<OwnedSemaphorePermit>,
    kill_immediately: bool,
  ) -> RetiringWorker {
    drop(self.stdin.take());
    drop(self.stdout.take());
    if kill_immediately {
      let _ = self.child.kill();
    }
    if let Some(handle) = self.stderr.take_handle() {
      io_threads.push(WorkerIoThread::StderrDrain(handle));
    }
    RetiringWorker::new(Some(self.child), io_threads, permit)
  }
}

/// Continuously drains one worker's stderr into a bounded tail, so a chatty
/// worker can never fill the pipe and block. The tail is cleared at checkout
/// and taken for the log line when a parse is refused.
pub(super) struct StderrDrain {
  tail: Arc<Mutex<Vec<u8>>>,
  handle: Option<std::thread::JoinHandle<()>>,
}

impl StderrDrain {
  pub(super) fn try_spawn(stderr: ChildStderr) -> Result<Self, String> {
    let tail = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&tail);
    let handle = std::thread::Builder::new()
      .name("parser-worker-stderr".to_string())
      .spawn(move || read_bounded_stderr(stderr, sink))
      .map_err(|err| format!("spawn parser worker stderr thread: {err}"))?;
    Ok(StderrDrain {
      tail,
      handle: Some(handle),
    })
  }

  pub(super) fn clear(&self) {
    self
      .tail
      .lock()
      .unwrap_or_else(|err| err.into_inner())
      .clear();
  }

  pub(super) fn take_text(&self) -> String {
    let mut tail = self.tail.lock().unwrap_or_else(|err| err.into_inner());
    String::from_utf8_lossy(&std::mem::take(&mut *tail)).into_owned()
  }

  pub(super) fn take_handle(&mut self) -> Option<std::thread::JoinHandle<()>> {
    self.handle.take()
  }

  #[cfg(test)]
  pub(super) fn from_handle_for_test(handle: std::thread::JoinHandle<()>) -> Self {
    StderrDrain {
      tail: Arc::new(Mutex::new(Vec::new())),
      handle: Some(handle),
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
