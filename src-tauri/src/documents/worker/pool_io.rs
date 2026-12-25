//! Checked-out parser worker process, owned cancellable pipe I/O, and
//! pool-owned RAII guard (`F4`).

use super::pool::ParserWorkerPool;
use super::pool_retire::{RetiringWorker, WorkerIoThread};
use super::wire::{error_from_wire, read_response_frame, WorkerResponse};
use crate::documents::trait_api::{DocumentParseError, ExtractedDocument};
use std::io::Write as _;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::OwnedSemaphorePermit;

/// How much of a refused worker's stderr is kept for the log line. Bounded so
/// a chatty child cannot grow the parent's memory.
const MAX_WORKER_STDERR_BYTES: usize = 8 * 1024;

/// Pool-owned RAII guard for a checked-out worker (`F4`). If the parse unwinds
/// or fails unexpectedly, `Drop` returns the worker to the pool's shared
/// retirement mechanism without blocking on `wait()` or `join()`.
pub(super) struct ActiveWorker<'a> {
  pool: &'a ParserWorkerPool,
  worker: Option<Worker>,
}

impl<'a> ActiveWorker<'a> {
  pub(super) fn new(pool: &'a ParserWorkerPool, worker: Worker) -> Self {
    Self {
      pool,
      worker: Some(worker),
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

  pub(super) fn disarm(mut self) -> Worker {
    self.worker.take().expect("active worker present")
  }

  pub(super) fn into_retiring(
    mut self,
    io_threads: Vec<WorkerIoThread>,
    permit: Option<OwnedSemaphorePermit>,
    kill_immediately: bool,
  ) -> RetiringWorker {
    self
      .worker
      .take()
      .expect("active worker present")
      .into_retiring(io_threads, permit, kill_immediately)
  }
}

impl Drop for ActiveWorker<'_> {
  fn drop(&mut self) {
    if let Some(worker) = self.worker.take() {
      let retiring = worker.into_retiring(Vec::new(), None, true);
      self.pool.enqueue_retiring(vec![retiring]);
    }
  }
}

/// What one attempt on a checked-out worker produced.
pub(super) enum ServeOutcome {
  Response(Result<ExtractedDocument, DocumentParseError>),
  Timeout {
    io_threads: Vec<WorkerIoThread>,
  },
  Broken {
    message: String,
    io_threads: Vec<WorkerIoThread>,
  },
}

/// Writes the request and reads the response on owned, cancellable helper
/// threads (`F4`). On timeout or pipe error, never blocks joining helper
/// threads: hands them back to the caller so [`RetiringWorker`] retains them
/// until `JoinHandle::is_finished()` confirms completion.
pub(super) fn serve(
  worker: &mut Worker,
  header: Arc<[u8]>,
  bytes: Arc<[u8]>,
  deadline_left: Duration,
) -> ServeOutcome {
  let Some(mut stdin) = worker.stdin.take() else {
    return ServeOutcome::Broken {
      message: "worker stdin missing".to_string(),
      io_threads: Vec::new(),
    };
  };
  let Some(mut stdout) = worker.stdout.take() else {
    worker.stdin = Some(stdin);
    return ServeOutcome::Broken {
      message: "worker stdout missing".to_string(),
      io_threads: Vec::new(),
    };
  };

  let deadline_at = Instant::now() + deadline_left;
  let (writer_done_tx, writer_done_rx) = mpsc::sync_channel::<()>(1);
  let (resp_tx, resp_rx) = mpsc::sync_channel::<Result<WorkerResponse, String>>(1);

  let writer_handle = std::thread::spawn(move || -> Option<ChildStdin> {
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
  });

  let reader_handle = std::thread::spawn(move || -> Option<ChildStdout> {
    let res = read_response_frame(&mut stdout);
    let ok = res.is_ok();
    let _ = resp_tx.send(res);
    if ok {
      Some(stdout)
    } else {
      None
    }
  });

  match resp_rx.recv_timeout(deadline_left) {
    Ok(Ok(response)) => {
      // Wait briefly for the writer thread to finish its flush so we can
      // reclaim `stdin` and `stdout` cleanly for worker reuse.
      let writer_wait = deadline_at
        .saturating_duration_since(Instant::now())
        .min(Duration::from_millis(50));
      let writer_ready = writer_done_rx.recv_timeout(writer_wait).is_ok();
      if writer_ready {
        let stdin_back = writer_handle.join().ok().flatten();
        let stdout_back = reader_handle.join().ok().flatten();
        if let (Some(stdin), Some(stdout)) = (stdin_back, stdout_back) {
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
          io_threads: Vec::new(),
        };
      }
      let _ = worker.child.kill();
      ServeOutcome::Broken {
        message: "worker stdin writer did not finish after response".to_string(),
        io_threads: vec![
          WorkerIoThread::StdinWriter(writer_handle),
          WorkerIoThread::StdoutReader(reader_handle),
        ],
      }
    }
    Ok(Err(message)) => {
      let _ = worker.child.kill();
      ServeOutcome::Broken {
        message,
        io_threads: vec![
          WorkerIoThread::StdinWriter(writer_handle),
          WorkerIoThread::StdoutReader(reader_handle),
        ],
      }
    }
    Err(mpsc::RecvTimeoutError::Timeout) => {
      let _ = worker.child.kill();
      ServeOutcome::Timeout {
        io_threads: vec![
          WorkerIoThread::StdinWriter(writer_handle),
          WorkerIoThread::StdoutReader(reader_handle),
        ],
      }
    }
    Err(mpsc::RecvTimeoutError::Disconnected) => {
      let _ = worker.child.kill();
      ServeOutcome::Broken {
        message: "worker closed stdout without responding".to_string(),
        io_threads: vec![
          WorkerIoThread::StdinWriter(writer_handle),
          WorkerIoThread::StdoutReader(reader_handle),
        ],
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
  pub(super) fn spawn(stderr: ChildStderr) -> Self {
    let tail = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&tail);
    let handle = std::thread::spawn(move || read_bounded_stderr(stderr, sink));
    StderrDrain {
      tail,
      handle: Some(handle),
    }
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
