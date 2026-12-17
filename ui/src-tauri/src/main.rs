//! Thymbra's desktop app: a read-only window on one workspace's daemon
//! (ADR-010, `docs/spec/ui.md`).

// No console window next to the app on Windows, except in debug builds,
// where it shows the app's own messages.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cli;
mod commands;
mod config;
mod daemon;
mod workspace;

fn main() {
    // `thymbra-ui [FOLDER]`: a folder to open instead of the last workspace.
    // Arguments starting with `-` are left to the OS and to Tauri.
    let start_arg = std::env::args_os()
        .skip(1)
        .find(|a| !a.to_string_lossy().starts_with('-'))
        .map(std::path::PathBuf::from);
    let state = commands::AppState::new(config::config_dir(), start_arg);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            commands::startup,
            commands::open_workspace,
            commands::pick_folder,
            commands::init_workspace,
            commands::connection,
            commands::start_daemon,
            commands::open_path,
            commands::set_theme,
        ])
        .run(tauri::generate_context!())
        .expect("the app could not start");
}
