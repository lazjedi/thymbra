//! Thymbra's desktop app: a read-only window on one workspace's daemon
//! (ADR-010, `docs/spec/ui.md`).

// No console window next to the app on Windows, except in debug builds,
// where it shows the app's own messages.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cli;
mod commands;
mod config;
mod daemon;
mod tray;
mod workspace;

use tauri::{Emitter, Manager, WindowEvent};

/// Sent to the window at its first close to the tray, which explains it and
/// then calls `hide_to_tray`.
const CLOSE_HINT_EVENT: &str = "close-hint";

fn main() {
    // `thymbra-ui [FOLDER]`: a folder to open instead of the last workspace.
    // Arguments starting with `-` are left to the OS and to Tauri.
    let start_arg = std::env::args_os()
        .skip(1)
        .find(|a| !a.to_string_lossy().starts_with('-'))
        .map(std::path::PathBuf::from);
    let state = commands::AppState::new(config::config_dir(), start_arg);
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(state)
        .setup(|app| {
            // A desktop without a tray still gets the window; closing it quits.
            match tray::create(app.handle()) {
                Ok(()) => app.state::<commands::AppState>().tray_made(),
                Err(e) => eprintln!("no tray icon: {e}"),
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                match window.state::<commands::AppState>().on_close() {
                    tray::Close::Quit => {}
                    tray::Close::Hide => {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                    tray::Close::Explain => {
                        api.prevent_close();
                        let _ = window.emit(CLOSE_HINT_EVENT, ());
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::startup,
            commands::open_workspace,
            commands::pick_folder,
            commands::init_workspace,
            commands::connection,
            commands::start_daemon,
            commands::daemon_status,
            commands::approvals_list,
            commands::approvals_revoke,
            commands::daemon_login,
            commands::daemon_log,
            commands::daemon_log_keep,
            commands::daemon_log_clear,
            commands::stop_daemon,
            commands::open_path,
            commands::set_theme,
            commands::new_procedure,
            commands::open_link,
            commands::system_name,
            commands::set_tray,
            commands::set_close_to_tray,
            commands::hide_to_tray,
            commands::plugin_check,
            commands::plugin_add,
            commands::plugin_trust,
            commands::plugin_untrust,
            commands::plugin_remove,
            commands::secret_set,
            commands::secret_remove,
            commands::notifications_turn,
            commands::notifications_events,
        ])
        .build(tauri::generate_context!())
        .expect("the app could not start");
    app.run(|app, event| {
        // macOS: a click on the Dock icon brings back a window in the tray.
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Reopen { .. } = event {
            tray::show_window(app);
        }
        let _ = (app, event);
    });
}
