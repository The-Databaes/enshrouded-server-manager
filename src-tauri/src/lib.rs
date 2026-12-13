mod config;
mod error;
mod log_tail;
mod process;
mod server;
mod splash;
mod state;
mod steamcmd;
mod updater;
mod util;

use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};

use crate::error::Result;
use crate::server::commands as server_commands;
use crate::server::runtime::STOP_TIMEOUT;
use crate::splash::Splash;
use crate::state::AppState;
use crate::steamcmd::commands as steamcmd_commands;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
  tauri::Builder::default()
    .plugin(tauri_plugin_opener::init())
    .plugin(tauri_plugin_dialog::init())
    // Managed on the builder, not in setup: the windows in tauri.conf.json
    // are created before setup runs, and the splash page can finish loading
    // (and reach on_page_load) before setup gets a look in.
    .manage(Splash::new())
    .setup(|app| {
      // Not `?`: Tauri panics on a setup error, which a release build (no
      // console) turns into the app silently never appearing.
      if let Err(error) = set_up(app.handle()) {
        fail_to_start(&error);
      }
      Ok(())
    })
    .on_page_load(splash::on_page_load)
    .on_window_event(|window, event| {
      let WindowEvent::CloseRequested { api, .. } = event else {
        return;
      };
      match window.label() {
        // Closed by hand (Alt+F4) before the app appeared: the user wants out.
        splash::SPLASH_LABEL => window.app_handle().exit(0),
        // Closing the window would take the server down with it, unsaved, so
        // let the UI ask first (it then calls `app_quit`).
        _ => {
          if window.state::<AppState>().runtime.is_active() {
            api.prevent_close();
            let _ = window.emit(CLOSE_REQUESTED_EVENT, ());
          }
        }
      }
    })
    .invoke_handler(tauri::generate_handler![
      steamcmd_commands::steamcmd_status,
      steamcmd_commands::steamcmd_inspect,
      steamcmd_commands::steamcmd_detect,
      steamcmd_commands::steamcmd_adopt_existing,
      steamcmd_commands::steamcmd_install,
      steamcmd_commands::steamcmd_update,
      steamcmd_commands::steamcmd_cancel,
      steamcmd_commands::steamcmd_forget,
      server_commands::server_status,
      server_commands::server_inspect_folder,
      server_commands::server_install,
      server_commands::server_update,
      server_commands::server_verify,
      server_commands::server_check_update,
      server_commands::server_forget,
      server_commands::server_runtime_status,
      server_commands::server_log,
      server_commands::server_player_history,
      server_commands::server_start,
      server_commands::server_stop,
      server_commands::server_kill,
      server_commands::server_restart,
      server_commands::server_kill_external,
      server_commands::server_settings_get,
      server_commands::server_settings_save,
      splash::splash_progress,
      splash::splash_ready,
      updater::app_update_check,
      updater::app_update_install,
      app_quit,
    ])
    .build(tauri::generate_context!())
    // E.g. the WebView2 runtime is missing.
    .unwrap_or_else(|error| fail_to_start(&error))
    .run(|app, event| {
      // Last line of defence (e.g. the UI didn't get to ask): never leave
      // without giving the server its chance to save.
      if let RunEvent::Exit = event {
        let runtime = &app.state::<AppState>().runtime;
        tauri::async_runtime::block_on(runtime.shut_down(STOP_TIMEOUT));
      }
    });
}

/// Everything that has to work before the UI can be used.
fn set_up(app: &AppHandle) -> Result<()> {
  app.plugin(tauri_plugin_updater::Builder::new().build())?;
  splash::arm_fallback(app);
  let home = app.path().home_dir().ok();
  let local_data = app.path().local_data_dir().ok();
  let data_dir = state::resolve_data_dir(home.as_deref(), local_data.as_deref())?;
  app.manage(AppState::load(data_dir, Arc::new(app.clone()))?);
  Ok(())
}

/// Tell the user why the app can't start, then exit. Nothing is running yet
/// (the server is only ever started from the UI), so there's nothing to
/// shut down first.
fn fail_to_start(problem: &dyn std::fmt::Display) -> ! {
  eprintln!("The app couldn't start: {problem}");
  rfd::MessageDialog::new()
    .set_level(rfd::MessageLevel::Error)
    .set_title("Enshrouded Server Manager")
    .set_description(format!("The app couldn't start.\n\n{problem}"))
    .set_buttons(rfd::MessageButtons::Ok)
    .show();
  std::process::exit(1);
}

/// Sent when the window is closed while the server is running.
const CLOSE_REQUESTED_EVENT: &str = "app://close-requested";

/// Quit the app. A running server is first stopped and given time to save,
/// or with `force`, closed immediately.
#[tauri::command]
async fn app_quit(app: AppHandle, state: State<'_, AppState>, force: bool) -> Result<()> {
  if force {
    state.runtime.kill();
    let _ = tokio::time::timeout(Duration::from_secs(10), state.runtime.wait_stopped()).await;
  } else {
    state.runtime.shut_down(STOP_TIMEOUT).await;
  }
  app.exit(0);
  Ok(())
}
