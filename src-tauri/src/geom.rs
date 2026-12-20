//! Portable window-geometry persistence (ADR-011, ADR-005).
//!
//! Geometry lives in the SQLite `settings` table (`window.geometry`) owned by
//! the RTWiki backend. Geometry is never read or written on a shell-owned
//! connection: both go through the backend's single-owner [`DbWorker`], and
//! [`GeometrySaver`] coalesces move/resize snapshots into the latest revision
//! with the historical 500 ms throttle. The value holds only integers and a
//! boolean - never user content.

use crate::core::config::SETTINGS_KEY_WINDOW_GEOMETRY;
use crate::core::db::DbWorker;
use crate::features::settings::repo::{read_setting_raw, write_setting_raw};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{PhysicalPosition, PhysicalSize, Position, Size, WebviewWindow};
use tokio::sync::Notify;

/// Minimum interval between geometry writes while the window is being moved or
/// resized. A flush still bypasses it: the final revision is never delayed by
/// the throttle.
pub const SAVE_THROTTLE: Duration = Duration::from_millis(500);

/// Smallest persisted window dimension accepted. A corrupt or truncated rect
/// would otherwise restore a window too small to grab.
const MIN_WINDOW_DIMENSION: u32 = 100;

/// Serializable window geometry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowState {
  pub x: i32,
  pub y: i32,
  pub width: u32,
  pub height: u32,
  pub maximized: bool,
}

/// Parses a stored geometry value. Any failure (malformed JSON, a too-small
/// size) is "no saved state", so a bad value can never block startup.
fn parse_geometry(raw: &str) -> Option<WindowState> {
  let state: WindowState = serde_json::from_str(raw).ok()?;
  if state.width < MIN_WINDOW_DIMENSION || state.height < MIN_WINDOW_DIMENSION {
    return None;
  }
  Some(state)
}

/// Loads the last saved geometry through the backend's DB worker, if any. Any
/// failure (worker closed, missing key, corrupt value) is treated as "no saved
/// state" so a bad value can never block startup.
pub async fn load(worker: &DbWorker) -> Option<WindowState> {
  let raw = read_setting_raw(worker, SETTINGS_KEY_WINDOW_GEOMETRY).await?;
  parse_geometry(&raw)
}

/// Persists geometry best-effort through the backend's DB worker. A closed
/// worker or a failed upsert is reported as `false` - this must never block or
/// delay closing the app, and it never panics.
pub async fn save(worker: &DbWorker, state: &WindowState) -> bool {
  let Ok(raw) = serde_json::to_string(state) else {
    return false;
  };
  write_setting_raw(worker, SETTINGS_KEY_WINDOW_GEOMETRY, &raw).await
}

/// Captures the current geometry. Returns None while minimized so a
/// minimized frame is never persisted as the restore size.
pub fn capture(window: &WebviewWindow) -> Option<WindowState> {
  if window.is_minimized().unwrap_or(false) {
    return None;
  }
  let maximized = window.is_maximized().unwrap_or(false);
  let size = window.inner_size().ok()?;
  let position = window.outer_position().ok()?;
  Some(WindowState {
    x: position.x,
    y: position.y,
    width: size.width.max(MIN_WINDOW_DIMENSION),
    height: size.height.max(MIN_WINDOW_DIMENSION),
    maximized,
  })
}

/// True when the saved rect intersects a monitor enough to be usable. A window
/// restored from a backup taken on a different monitor setup can otherwise land
/// entirely off-screen with no way to grab it.
fn is_on_screen(state: &WindowState, monitors: &[tauri::Monitor]) -> bool {
  let rects: Vec<(i32, i32, u32, u32)> = monitors
    .iter()
    .map(|m| {
      (
        m.position().x,
        m.position().y,
        m.size().width,
        m.size().height,
      )
    })
    .collect();
  rect_on_screen(state.x, state.y, state.width, state.height, &rects)
}

/// Pure geometry check, factored out so it is testable without a real window.
fn rect_on_screen(
  x: i32,
  y: i32,
  width: u32,
  height: u32,
  monitors: &[(i32, i32, u32, u32)],
) -> bool {
  if monitors.is_empty() {
    return true; // no monitor info available — trust the saved value
  }
  // Widen to i64 before any arithmetic: a corrupt persisted rect (or monitor
  // bounds) may hold i32::MIN/MAX, and `x + w` overflows i32 there.
  let x = i64::from(x);
  let y = i64::from(y);
  let w = i64::from(width);
  let h = i64::from(height);
  monitors.iter().any(|&(mx, my, mw, mh)| {
    let mx = i64::from(mx);
    let my = i64::from(my);
    let mw = i64::from(mw);
    let mh = i64::from(mh);
    // Require a meaningful overlap: at least 64px in each axis, so a window
    // whose corner barely clips a monitor is not considered on-screen.
    let overlap_x = (x + w).min(mx + mw) - x.max(mx);
    let overlap_y = (y + h).min(my + mh) - y.max(my);
    overlap_x >= 64 && overlap_y >= 64
  })
}

/// Applies saved geometry before the window is first shown. If the saved
/// position is off-screen on the current monitor layout, the position is
/// ignored and the OS places the window; the saved size is still applied.
pub fn apply(window: &WebviewWindow, state: &WindowState) {
  let _ = window.set_size(Size::Physical(PhysicalSize {
    width: state.width,
    height: state.height,
  }));
  if state.maximized {
    let _ = window.maximize();
    return;
  }
  let monitors = window.available_monitors().unwrap_or_default();
  if is_on_screen(state, &monitors) {
    let _ = window.set_position(Position::Physical(PhysicalPosition {
      x: state.x,
      y: state.y,
    }));
  }
  // Off-screen: leave placement to the OS so the window stays reachable.
}

// ---------------------------------------------------------------------------
// Coalescing writer
// ---------------------------------------------------------------------------

/// Outcome of [`GeometrySaver::flush`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeometryFlush {
  /// The latest revision reached the database (or there was nothing to write).
  Persisted,
  /// Nothing could be persisted; the reason is for the shutdown log.
  Skipped(String),
}

/// One recorded revision: the geometry plus the sequence number that decides
/// whether it has been written already.
struct Revision {
  number: u64,
  state: WindowState,
}

/// The saver's shared state. One `std` mutex, never held across an `.await`:
/// the writer clones what it needs, drops the guard, then awaits the worker.
#[derive(Default)]
struct SaverState {
  /// The newest recorded revision; intermediate ones are dropped.
  latest: Option<Revision>,
  /// Highest revision a write was attempted for (attempted once only, so a
  /// closed worker cannot spin retrying the same value).
  attempted: u64,
  /// The revision whose write is currently awaiting the worker, if any. A
  /// flush waits for it: `attempted` alone would report a still-running write
  /// as settled.
  in_flight: Option<u64>,
  /// Highest revision the database accepted.
  written: u64,
  /// Why the last attempted write did not reach the database, if it did not.
  last_error: Option<String>,
  /// When the last write finished; the throttle is measured from here.
  last_write_at: Option<Instant>,
  attached: bool,
  /// A flush is waiting: the writer bypasses the remaining throttle.
  flushing: bool,
  sealed: bool,
  sealed_outcome: Option<GeometryFlush>,
  next_revision: u64,
}

/// The one geometry writer for the desktop shell: records are coalesced into
/// the latest revision and written through the backend's [`DbWorker`] at most
/// once per [`SAVE_THROTTLE`]. [`GeometrySaver::flush`] is the shutdown
/// barrier: once a writer is attached it bypasses the throttle, waits
/// (bounded) for the latest revision to settle, and seals the saver so a late
/// window event cannot enqueue work after the database closed.
///
/// Invariant: a saver is sealed only after it was attached to a writer (a
/// flush before [`GeometrySaver::attach`] never seals), so sealing can never
/// strand a pending revision with no writer left to write it.
pub struct GeometrySaver {
  state: Mutex<SaverState>,
  /// Wakes the writer: a new revision, a flush request, or a seal.
  wake_writer: Notify,
  /// Wakes the flush waiter when the writer settles a revision.
  wake_flusher: Notify,
}

impl Default for GeometrySaver {
  fn default() -> Self {
    Self::new()
  }
}

impl GeometrySaver {
  pub fn new() -> Self {
    Self {
      state: Mutex::new(SaverState::default()),
      wake_writer: Notify::new(),
      wake_flusher: Notify::new(),
    }
  }

  fn lock(&self) -> std::sync::MutexGuard<'_, SaverState> {
    self
      .state
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner())
  }

  /// Records a geometry revision. Only the latest one is kept: a drag emits
  /// many events and the intermediate positions are worthless. A sealed saver
  /// ignores later records (the database may already be closed).
  pub fn record(&self, geometry: WindowState) {
    let mut guard = self.lock();
    if guard.sealed {
      drop(guard);
      log::info!("Geometry saver is sealed; ignoring a late window update");
      return;
    }
    guard.next_revision += 1;
    let number = guard.next_revision;
    guard.latest = Some(Revision {
      number,
      state: geometry,
    });
    drop(guard);
    self.wake_writer.notify_waiters();
  }

  /// Starts the one writer task on the backend's database worker. Called from
  /// a Tokio context once the worker exists; a no-op when already attached or
  /// sealed.
  pub async fn attach(self: &Arc<Self>, worker: Arc<DbWorker>) {
    {
      let mut guard = self.lock();
      if guard.attached || guard.sealed {
        return;
      }
      guard.attached = true;
    }
    let saver = Arc::clone(self);
    tokio::spawn(async move { saver.run_writer(worker).await });
  }

  /// The writer loop: writes the latest revision when the throttle allows (or
  /// a flush is waiting), then sleeps until the throttle expires or it is
  /// woken. Exits once the saver is sealed.
  async fn run_writer(self: Arc<Self>, worker: Arc<DbWorker>) {
    loop {
      // Registered before the state check: `notify_waiters` does not store a
      // permit, so a wake between the check and the await would be lost
      // otherwise.
      let notified = self.wake_writer.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();

      let action = {
        let mut guard = self.lock();
        if guard.sealed {
          WriterAction::Stop
        } else {
          let pending = guard
            .latest
            .as_ref()
            .filter(|revision| revision.number > guard.written && revision.number > guard.attempted)
            .map(|revision| (revision.number, revision.state.clone()));
          match pending {
            Some((number, state)) if self.may_write(&guard) => {
              guard.attempted = number;
              guard.in_flight = Some(number);
              WriterAction::Write(number, state)
            }
            Some(_) => WriterAction::Sleep(throttle_remaining(&guard)),
            None => WriterAction::Wait,
          }
        }
      };

      match action {
        WriterAction::Stop => break,
        WriterAction::Write(number, state) => {
          let saved = save(&worker, &state).await;
          let settling = {
            let mut guard = self.lock();
            guard.in_flight = None;
            guard.last_write_at = Some(Instant::now());
            if saved {
              guard.written = guard.written.max(number);
              guard.last_error = None;
            } else {
              guard.last_error =
                Some("the database worker did not accept the geometry write".to_string());
            }
            guard.flushing
          };
          if !saved {
            // Best effort: a busy or closed worker must never block close.
            log::warn!("Window geometry could not be saved; keeping the last stored value");
          }
          if settling {
            // The flush waiter decides the outcome and seals the saver.
            self.wake_flusher.notify_waiters();
          }
        }
        WriterAction::Sleep(wait) => {
          // A flush wakes this early and is then allowed to bypass the rest.
          let _ = tokio::time::timeout(wait, notified).await;
        }
        WriterAction::Wait => {
          notified.await;
        }
      }
    }
  }

  /// Whether a write may start now: a waiting flush bypasses the throttle,
  /// otherwise the interval since the last write must have elapsed.
  fn may_write(&self, state: &SaverState) -> bool {
    state.flushing
      || state
        .last_write_at
        .is_none_or(|at| at.elapsed() >= SAVE_THROTTLE)
  }

  /// Flushes the latest revision and, once a writer is attached, seals the
  /// saver. Wakes the writer, bypasses the remaining throttle, waits at most
  /// `budget` for the latest revision to settle, and returns whether it was
  /// persisted. Before [`attach`](Self::attach) it never seals (a later attach
  /// must still be able to write): a pending revision is reported as skipped
  /// and nothing pending is trivially persisted. After a flush, later
  /// [`record`](Self::record)s are ignored and a second flush returns the
  /// sealed outcome.
  pub async fn flush(&self, budget: Duration) -> GeometryFlush {
    let deadline = Instant::now() + budget;
    {
      let mut guard = self.lock();
      if let Some(outcome) = guard.sealed_outcome.clone() {
        return outcome;
      }
      if !guard.attached {
        // No writer exists, so nothing can settle a pending revision. Do NOT
        // seal: the invariant is "sealed implies a writer was attached", so a
        // later attach still starts the writer and can persist it.
        return if guard
          .latest
          .as_ref()
          .is_none_or(|revision| revision.number <= guard.written)
        {
          GeometryFlush::Persisted
        } else {
          GeometryFlush::Skipped("the geometry saver is not attached".to_string())
        };
      }
      guard.flushing = true;
    }
    self.wake_writer.notify_waiters();

    loop {
      let notified = self.wake_flusher.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();

      {
        let mut guard = self.lock();
        if let Some(outcome) = guard.sealed_outcome.clone() {
          return outcome;
        }
        let latest = guard
          .latest
          .as_ref()
          .map(|revision| revision.number)
          .unwrap_or(0);
        if guard.in_flight.is_none() && guard.attempted >= latest {
          let outcome = if guard.written >= latest {
            GeometryFlush::Persisted
          } else {
            GeometryFlush::Skipped(
              guard
                .last_error
                .clone()
                .unwrap_or_else(|| "the geometry write did not reach the database".to_string()),
            )
          };
          guard.flushing = false;
          guard.sealed = true;
          guard.sealed_outcome = Some(outcome.clone());
          drop(guard);
          // Let the writer observe the seal and exit.
          self.wake_writer.notify_waiters();
          return outcome;
        }
      }

      let now = Instant::now();
      if now >= deadline {
        let mut guard = self.lock();
        let outcome = GeometryFlush::Skipped(format!(
          "the geometry flush did not settle within {}ms",
          budget.as_millis()
        ));
        guard.flushing = false;
        guard.sealed = true;
        guard.sealed_outcome = Some(outcome.clone());
        drop(guard);
        self.wake_writer.notify_waiters();
        return outcome;
      }
      let _ = tokio::time::timeout(deadline - now, notified).await;
    }
  }
}

/// What the writer loop does next.
enum WriterAction {
  Write(u64, WindowState),
  Sleep(Duration),
  Wait,
  Stop,
}

/// Time left before the next throttled write may start.
fn throttle_remaining(state: &SaverState) -> Duration {
  state
    .last_write_at
    .map(|at| SAVE_THROTTLE.saturating_sub(at.elapsed()))
    .unwrap_or(Duration::ZERO)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::logging::create_console_logger;
  use std::path::PathBuf;

  /// A unique temp directory; removed (best effort) when the test ends.
  struct TestDir(PathBuf);

  impl TestDir {
    fn new(label: &str) -> Self {
      let dir =
        std::env::temp_dir().join(format!("rtwiki-geom-test-{label}-{}", uuid::Uuid::new_v4()));
      std::fs::create_dir_all(&dir).expect("create temp dir");
      Self(dir)
    }

    fn worker(&self) -> DbWorker {
      DbWorker::start_blocking(
        self.0.join("rtwiki.sqlite"),
        self.0.join("attachments"),
        create_console_logger(),
      )
      .expect("worker starts")
    }
  }

  impl Drop for TestDir {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }

  fn state(x: i32) -> WindowState {
    WindowState {
      x,
      y: 20,
      width: 800,
      height: 600,
      maximized: false,
    }
  }

  /// Writes one raw value through the worker, bypassing the saver.
  async fn store_raw(worker: &DbWorker, value: &str) {
    let value = value.to_string();
    worker
      .submit(move |conn| {
        conn.execute(
          "INSERT INTO settings (key, value) VALUES (?1, ?2) \
           ON CONFLICT(key) DO UPDATE SET value = excluded.value",
          rusqlite::params![SETTINGS_KEY_WINDOW_GEOMETRY, value],
        )?;
        Ok(())
      })
      .await
      .expect("seed geometry");
  }

  #[test]
  fn a_corrupt_or_too_small_geometry_is_rejected() {
    assert_eq!(parse_geometry("not json"), None);
    assert_eq!(parse_geometry("{\"x\":1}"), None);
    // Smaller than a grabbable window.
    let tiny = serde_json::to_string(&WindowState {
      x: 0,
      y: 0,
      width: 99,
      height: 600,
      maximized: false,
    })
    .expect("serialize");
    assert_eq!(parse_geometry(&tiny), None);
    let valid = serde_json::to_string(&state(10)).expect("serialize");
    assert_eq!(parse_geometry(&valid), Some(state(10)));
  }

  #[tokio::test]
  async fn load_rejects_a_corrupt_stored_value() {
    let dir = TestDir::new("corrupt");
    let worker = dir.worker();
    store_raw(&worker, "\"not a geometry\"").await;
    assert_eq!(load(&worker).await, None);
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
  }

  #[tokio::test]
  async fn save_and_load_survive_a_clean_close_and_reopen() {
    let dir = TestDir::new("durable");
    let worker = dir.worker();
    assert!(save(&worker, &state(11)).await);
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    worker
      .reopen(Duration::from_secs(10))
      .await
      .expect("reopen after a clean close");
    assert_eq!(load(&worker).await, Some(state(11)));
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
  }

  #[tokio::test]
  async fn save_is_non_fatal_on_a_closed_worker() {
    let dir = TestDir::new("closed");
    let worker = dir.worker();
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    assert!(
      !save(&worker, &state(12)).await,
      "a closed worker reports failure, never panics"
    );
  }

  #[tokio::test]
  async fn records_coalesce_to_the_latest_revision() {
    let dir = TestDir::new("coalesce");
    let worker = Arc::new(dir.worker());
    let saver = Arc::new(GeometrySaver::new());
    saver.attach(Arc::clone(&worker)).await;

    saver.record(state(1));
    saver.record(state(2));
    saver.record(state(3));
    assert_eq!(
      saver.flush(Duration::from_secs(10)).await,
      GeometryFlush::Persisted
    );
    assert_eq!(load(&worker).await, Some(state(3)), "the latest wins");

    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
  }

  /// A flush waits for the write it wakes: with the worker busy on another
  /// job, the geometry write is still queued when flush is called.
  #[tokio::test]
  async fn flush_waits_for_the_writer() {
    let dir = TestDir::new("wait");
    let worker = Arc::new(dir.worker());
    let saver = Arc::new(GeometrySaver::new());
    saver.attach(Arc::clone(&worker)).await;

    // One long job holds the single worker connection.
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let holder = Arc::clone(&worker);
    let held = tokio::spawn(async move {
      holder
        .submit(move |_conn| {
          let _ = entered_tx.send(());
          let _ = release_rx.recv();
          Ok(())
        })
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), entered_rx)
      .await
      .expect("the held job started")
      .expect("entered signal");

    saver.record(state(4));
    let flushing = {
      let saver = Arc::clone(&saver);
      tokio::spawn(async move { saver.flush(Duration::from_secs(10)).await })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
      !flushing.is_finished(),
      "flush must wait for the queued geometry write"
    );

    release_tx.send(()).expect("release the held job");
    assert_eq!(
      flushing.await.expect("flush task"),
      GeometryFlush::Persisted
    );
    held.await.expect("held task").expect("held job");
    assert_eq!(load(&worker).await, Some(state(4)));

    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
  }

  /// The flush bypasses the remaining throttle window instead of waiting it
  /// out.
  #[tokio::test]
  async fn flush_bypasses_the_remaining_throttle() {
    let dir = TestDir::new("throttle");
    let worker = Arc::new(dir.worker());
    let saver = Arc::new(GeometrySaver::new());
    saver.attach(Arc::clone(&worker)).await;

    // First write goes out immediately (no previous write) and starts the
    // throttle window.
    saver.record(state(5));
    let written_at = Instant::now();
    while load(&worker).await != Some(state(5)) {
      assert!(
        written_at.elapsed() < Duration::from_secs(10),
        "the first geometry write never landed"
      );
      tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // A second revision right after: without the bypass the flush would have
    // to wait out the rest of SAVE_THROTTLE.
    saver.record(state(6));
    let flushed_at = Instant::now();
    assert_eq!(
      saver.flush(Duration::from_secs(10)).await,
      GeometryFlush::Persisted
    );
    let elapsed = flushed_at.elapsed();
    assert!(
      elapsed < SAVE_THROTTLE,
      "flush waited out the throttle: {elapsed:?}"
    );
    assert_eq!(load(&worker).await, Some(state(6)));

    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
  }

  #[tokio::test]
  async fn flush_is_bounded_and_skips_after_the_worker_closed() {
    let dir = TestDir::new("skipped");
    let worker = Arc::new(dir.worker());
    let saver = Arc::new(GeometrySaver::new());
    saver.attach(Arc::clone(&worker)).await;
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");

    saver.record(state(7));
    let started = Instant::now();
    let outcome = saver.flush(Duration::from_secs(5)).await;
    let elapsed = started.elapsed();
    match outcome {
      GeometryFlush::Skipped(reason) => assert!(!reason.is_empty()),
      other => panic!("expected Skipped after the worker closed: {other:?}"),
    }
    assert!(
      elapsed < Duration::from_secs(1),
      "the flush is bounded by the closed worker, not the budget: {elapsed:?}"
    );
  }

  #[tokio::test]
  async fn a_saver_is_sealed_after_flush() {
    let dir = TestDir::new("sealed");
    let worker = Arc::new(dir.worker());
    let saver = Arc::new(GeometrySaver::new());
    saver.attach(Arc::clone(&worker)).await;

    saver.record(state(8));
    assert_eq!(
      saver.flush(Duration::from_secs(10)).await,
      GeometryFlush::Persisted
    );
    // A late window event is ignored: nothing new reaches the database.
    saver.record(state(9));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(load(&worker).await, Some(state(8)));
    // A second flush reports the sealed outcome instead of waiting again.
    assert_eq!(
      saver.flush(Duration::from_millis(1)).await,
      GeometryFlush::Persisted
    );

    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
  }

  /// A restore closes the worker before moving the database. A geometry write
  /// already queued at that point must be drained by the close, not lost: the
  /// close waits for it and the value survives a reopen.
  #[tokio::test]
  async fn a_worker_close_drains_a_queued_geometry_write() {
    let dir = TestDir::new("close-drains");
    let worker = Arc::new(dir.worker());
    let saver = Arc::new(GeometrySaver::new());
    saver.attach(Arc::clone(&worker)).await;

    // Hold the single worker connection so the recorded revision stays
    // queued behind it.
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let holder = Arc::clone(&worker);
    let held = tokio::spawn(async move {
      holder
        .submit(move |_conn| {
          let _ = entered_tx.send(());
          let _ = release_rx.recv();
          Ok(())
        })
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), entered_rx)
      .await
      .expect("the held job started")
      .expect("entered signal");

    saver.record(state(13));
    // Let the writer submit its save. The worker is still accepting, so the
    // job is admitted and queues behind the held one; the queue position is
    // not observable from outside, hence the short wait.
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Exactly what a restore does before moving the database aside.
    let closing = {
      let worker = Arc::clone(&worker);
      tokio::spawn(async move { worker.close(Duration::from_secs(10)).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
      !closing.is_finished(),
      "the close cannot finish while the held job runs"
    );

    release_tx.send(()).expect("release the held job");
    held.await.expect("held task").expect("held job");
    let close = closing.await.expect("close task");
    assert!(close.closed, "{close:?}");

    // The queued write was drained by the close itself, so it is durable now.
    worker
      .reopen(Duration::from_secs(10))
      .await
      .expect("reopen after the close");
    assert_eq!(load(&worker).await, Some(state(13)));
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
  }

  /// A flush that runs before the writer exists must not seal the saver: the
  /// pending revision is reported as skipped, and a later attach still starts
  /// the writer and persists it.
  #[tokio::test]
  async fn a_flush_before_attach_does_not_disable_a_later_attach() {
    let dir = TestDir::new("preattach");
    let worker = Arc::new(dir.worker());
    let saver = Arc::new(GeometrySaver::new());
    saver.record(state(10));

    assert_eq!(
      saver.flush(Duration::from_secs(1)).await,
      GeometryFlush::Skipped("the geometry saver is not attached".to_string()),
      "with no writer the revision is reported, never silently sealed away"
    );

    saver.attach(Arc::clone(&worker)).await;
    assert_eq!(
      saver.flush(Duration::from_secs(10)).await,
      GeometryFlush::Persisted,
      "the saver is still usable after the early flush"
    );
    assert_eq!(load(&worker).await, Some(state(10)));

    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
  }
}
