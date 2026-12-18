//! Crash diagnosability for the desktop shell: one process-wide panic hook
//! that writes the payload, source location and a captured backtrace to
//! `logs/rtwiki-shell.log`, then best-effort shows an error dialog.
//!
//! The hook is diagnostic only. It contains no recovery logic: the DB worker's
//! own hook and `catch_unwind` still contain a panicking job and keep serving
//! (see `core/db/worker/thread.rs`). A panic raised inside such a job is marked
//! as contained on the worker thread (`core::set_panic_contained`), so the
//! hook logs it without the error dialog: the app keeps serving. This hook
//! chains to the previously installed hook, so the default stderr report is
//! unchanged either way.

use std::any::Any;
use std::backtrace::Backtrace;
use std::panic::{Location, PanicHookInfo};
use std::sync::OnceLock;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

/// The shell's AppHandle, published once Tauri has built it. The hook runs on
/// arbitrary threads at arbitrary times, so it reads this best-effort instead
/// of requiring a handle to exist.
static SHELL_APP: OnceLock<AppHandle> = OnceLock::new();

/// Publishes the AppHandle for the panic hook's dialog. Called once from the
/// Tauri setup closure, before any window exists.
pub(crate) fn set_panic_hook_app(app: AppHandle) {
  let _ = SHELL_APP.set(app);
}

/// Installs the shell panic hook. Call once, early, after the shell logger so
/// the report reaches `rtwiki-shell.log`.
pub(crate) fn install_panic_hook() {
  let previous = std::panic::take_hook();
  std::panic::set_hook(Box::new(move |info: &PanicHookInfo<'_>| {
    // Rust aborts when a hook panics while a panic is being processed (a
    // `catch_unwind` here does not prevent that), so every step below is
    // best-effort and written not to panic: read, format, log, dispatch.
    let backtrace = Backtrace::force_capture();
    let (report, show_dialog) = panic_report(info.payload(), info.location(), &backtrace);
    if show_dialog {
      log::error!("Unhandled panic:\n{report}");
      show_panic_dialog();
    } else {
      log::error!("Database job panic (contained by the worker):\n{report}");
    }
    // Keep the default stderr output (and any hook chained before this one).
    previous(info);
  }));
}

/// Formats one panic report: payload text, source location and backtrace.
/// Kept separate from the hook so it is testable without panicking.
pub(crate) fn format_panic_report(
  payload: &(dyn Any + Send),
  location: Option<&Location<'_>>,
  backtrace: &Backtrace,
) -> String {
  let payload = crate::core::panic_payload_message(payload);
  let location = location
    .map(ToString::to_string)
    .unwrap_or_else(|| "unknown location".to_string());
  format!("payload: {payload}\nlocation: {location}\nbacktrace:\n{backtrace}")
}

/// Formats one panic report and decides whether it warrants the error
/// dialog. A panic inside a DB-worker job runs under the worker's
/// `catch_unwind` and is marked as contained on that thread
/// (`core::set_panic_contained`): the database keeps serving, so the hook
/// logs it without interrupting the user. Everything else is unhandled.
///
/// Kept separate from the hook so both paths are testable without panicking.
pub(crate) fn panic_report(
  payload: &(dyn Any + Send),
  location: Option<&Location<'_>>,
  backtrace: &Backtrace,
) -> (String, bool) {
  let report = format_panic_report(payload, location, backtrace);
  (report, !crate::core::is_panic_contained())
}

/// Best-effort error dialog. Does nothing when Tauri has not published an
/// AppHandle yet or when the app runs without a window (browser mode), since
/// nobody could see or dismiss it there.
fn show_panic_dialog() {
  let Some(app) = SHELL_APP.get() else {
    return;
  };
  if app.webview_windows().is_empty() {
    return;
  }
  app
    .dialog()
    .message("RTWiki hit an unexpected error. Details were written to logs/rtwiki-shell.log.")
    .title("RTWiki")
    .kind(MessageDialogKind::Error)
    .show(|_| {});
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn report_contains_payload_location_and_backtrace() {
    let payload: &(dyn Any + Send) = &"boom";
    let location = Location::caller();
    let backtrace = Backtrace::force_capture();

    let report = format_panic_report(payload, Some(location), &backtrace);

    assert!(report.contains("payload: boom"));
    assert!(report.contains("location: "));
    assert!(report.contains(file!()), "the source file is named");
    assert!(report.contains("backtrace:\n"));
  }

  #[test]
  fn report_handles_a_string_payload_and_a_missing_location() {
    let payload: &(dyn Any + Send) = &String::from("owned message");
    let backtrace = Backtrace::force_capture();

    let report = format_panic_report(payload, None, &backtrace);

    assert!(report.contains("payload: owned message"));
    assert!(report.contains("location: unknown location"));
  }

  #[test]
  fn contained_panic_is_reported_without_a_dialog() {
    let payload: &(dyn Any + Send) = &"job failed";
    let backtrace = Backtrace::force_capture();

    crate::core::set_panic_contained(true);
    let (report, show_dialog) = panic_report(payload, None, &backtrace);
    crate::core::set_panic_contained(false);

    assert!(
      !show_dialog,
      "a contained worker panic must not show the error dialog"
    );
    assert!(report.contains("payload: job failed"));
    assert!(report.contains("location: unknown location"));
    assert!(report.contains("backtrace:\n"));
  }

  #[test]
  fn unmarked_panic_still_warrants_the_dialog() {
    let payload: &(dyn Any + Send) = &"boom";
    let backtrace = Backtrace::force_capture();

    crate::core::set_panic_contained(false);
    let (report, show_dialog) = panic_report(payload, None, &backtrace);

    assert!(show_dialog, "an unmarked panic keeps the current behaviour");
    assert!(report.contains("payload: boom"));
  }
}
