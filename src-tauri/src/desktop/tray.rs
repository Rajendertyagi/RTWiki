use super::close_request::CloseRequestManager;
use super::lifecycle::handle_tray_quit;
use super::state::shell_port;
use crate::shell::browser_mode::open_in_browser;
use tauri::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::AppHandle;
use tauri_plugin_autostart::ManagerExt as AutostartExt;

pub(crate) fn autostart_enabled(app: &AppHandle) -> bool {
  app.autolaunch().is_enabled().unwrap_or(false)
}

pub(crate) fn build_tray_menu(
  app: &AppHandle,
  autostart_on: bool,
) -> tauri::Result<Menu<tauri::Wry>> {
  let open = MenuItem::with_id(app, "open", "Open RTWiki", true, None::<&str>)?;
  let browser = MenuItem::with_id(app, "browser", "Open in Browser", true, None::<&str>)?;
  let auto_label = if autostart_on {
    "✓ Start with Windows"
  } else {
    "Start with Windows"
  };
  let auto = MenuItem::with_id(app, "autostart", auto_label, true, None::<&str>)?;
  let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
  Menu::with_items(
    app,
    &[
      &open,
      &browser,
      &PredefinedMenuItem::separator(app)?,
      &auto,
      &PredefinedMenuItem::separator(app)?,
      &quit,
    ],
  )
}

fn toggle_autostart(app: &AppHandle) {
  let launcher = app.autolaunch();
  let currently_on = launcher.is_enabled().unwrap_or(false);
  let changed = if currently_on {
    launcher.disable().is_ok()
  } else {
    launcher.enable().is_ok()
  };
  if changed {
    if let (Some(tray), Ok(menu)) = (
      app.tray_by_id("rtwiki-tray"),
      build_tray_menu(app, !currently_on),
    ) {
      let _ = tray.set_menu(Some(menu));
    }
  }
}

pub(crate) fn on_menu(app: &AppHandle, event: MenuEvent) {
  match event.id.as_ref() {
    "open" => {
      if let Err(err) = CloseRequestManager::request_show_main(app) {
        log::warn!("Tray open failed: {err}");
      }
    }
    "browser" => open_in_browser(shell_port(app)),
    "autostart" => toggle_autostart(app),
    "quit" => handle_tray_quit(app),
    _ => {}
  }
}
