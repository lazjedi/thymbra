//! The Tauri commands JavaScript calls (`window.__TAURI__.core.invoke`).
//!
//! The app's Rust side does four things: it keeps `ui.toml`, says where the
//! daemon is, runs the CLI and opens files. Everything else goes from
//! JavaScript to the daemon's local HTTP (`docs/spec/ui.md`).
//!
//! The commands are `async`, so they run off the main thread; blocking work
//! (files, the CLI, the folder dialog) goes to `spawn_blocking`.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::cli;
use crate::config::{self, Settings, Theme};
use crate::daemon::{self, Connection, Problem};
use crate::workspace::{self, WorkspaceInfo};

/// What the commands share.
#[derive(Debug)]
pub struct AppState {
    config_dir: Option<PathBuf>,
    /// The folder given on the command line, which wins over the last
    /// workspace (`docs/spec/ui.md`, *Workspace*).
    start_arg: Option<PathBuf>,
    inner: Mutex<Inner>,
}

#[derive(Debug)]
struct Inner {
    settings: Settings,
    /// Why `ui.toml` could not be used, until the app has said so once.
    settings_problem: Option<String>,
    /// The open folder. Kept here, not in JavaScript, so that `connection`
    /// and `open_path` work on the workspace the user chose.
    workspace: Option<PathBuf>,
}

impl AppState {
    pub fn new(config_dir: Option<PathBuf>, start_arg: Option<PathBuf>) -> AppState {
        let (settings, settings_problem) = match &config_dir {
            Some(dir) => config::load(&dir.join(config::SETTINGS_FILE)),
            None => (
                Settings::default(),
                Some(format!(
                    "there is no user config folder, so settings are not kept: set {}",
                    config::CONFIG_DIR_ENV
                )),
            ),
        };
        AppState {
            config_dir,
            start_arg,
            inner: Mutex::new(Inner {
                settings,
                settings_problem,
                workspace: None,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Nothing here can be left half changed, so a panic elsewhere does
        // not make the state unusable.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn workspace(&self) -> Result<PathBuf, String> {
        self.lock()
            .workspace
            .clone()
            .ok_or_else(|| "no workspace is open".to_owned())
    }

    /// Makes `dir` the open folder; a workspace also goes first in `recent`.
    /// A `ui.toml` that cannot be written does not stop the folder opening.
    fn open(&self, dir: &Path) -> Opened {
        let info = workspace::inspect(dir);
        let mut inner = self.lock();
        inner.workspace = Some(info.root.clone());
        let mut problem = None;
        if info.is_workspace {
            inner.settings.remember(&info.root);
            problem = self.save(&inner.settings).err();
        }
        Opened {
            recent: recent(&inner.settings),
            workspace: info,
            problem,
        }
    }

    fn save(&self, settings: &Settings) -> Result<(), String> {
        let Some(dir) = &self.config_dir else {
            return Ok(());
        };
        let path = dir.join(config::SETTINGS_FILE);
        config::save(&path, settings).map_err(|e| format!("cannot write {}: {e}", path.display()))
    }
}

fn recent(settings: &Settings) -> Vec<WorkspaceInfo> {
    settings
        .recent
        .iter()
        .map(|d| workspace::inspect(d))
        .collect()
}

/// Runs blocking work off the async runtime's threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// What the app needs to draw its first screen.
#[derive(Debug, Serialize)]
pub struct Startup {
    /// The start argument, else the last workspace; `None` on first launch.
    workspace: Option<WorkspaceInfo>,
    recent: Vec<WorkspaceInfo>,
    theme: Theme,
    language: String,
    app_version: String,
    /// A note for the bar, such as an invalid `ui.toml`.
    problem: Option<String>,
}

#[tauri::command]
pub async fn startup(app: AppHandle, state: State<'_, AppState>) -> Result<Startup, String> {
    let (first, theme, mut problem) = {
        let mut inner = state.lock();
        // A reload of the page keeps the folder the user opened since.
        let first = inner
            .workspace
            .clone()
            .or_else(|| state.start_arg.clone())
            .or_else(|| inner.settings.recent.first().cloned());
        (first, inner.settings.theme, inner.settings_problem.take())
    };
    let (workspace, recent) = match first {
        Some(dir) => {
            let opened = state.open(&dir);
            problem = problem.or(opened.problem);
            (Some(opened.workspace), opened.recent)
        }
        None => (None, recent(&state.lock().settings)),
    };
    let language = match &state.config_dir {
        Some(dir) => config::language(dir),
        None => "en".into(),
    };
    Ok(Startup {
        workspace,
        recent,
        theme,
        language,
        app_version: app.package_info().version.to_string(),
        problem,
    })
}

/// The folder now open, and `recent` as it now is.
#[derive(Debug, Serialize)]
pub struct Opened {
    workspace: WorkspaceInfo,
    recent: Vec<WorkspaceInfo>,
    /// `ui.toml` could not be written.
    problem: Option<String>,
}

#[tauri::command]
pub async fn open_workspace(dir: PathBuf, state: State<'_, AppState>) -> Result<Opened, String> {
    Ok(state.open(&dir))
}

/// The OS's folder picker; `None` when the user cancels.
#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> Result<Option<PathBuf>, String> {
    blocking(move || {
        app.dialog()
            .file()
            .blocking_pick_folder()
            .map(|p| p.into_path().map_err(|e| e.to_string()))
            .transpose()
    })
    .await
}

/// `thymbra init <folder>` for the open folder, which is then opened again.
#[tauri::command]
pub async fn init_workspace(state: State<'_, AppState>) -> Result<Opened, String> {
    let dir = state.workspace()?;
    let root = dir.clone();
    blocking(move || {
        let cli = cli::find()?;
        let out = cli::run(&cli, &[OsStr::new("init"), root.as_os_str()])
            .map_err(|e| format!("cannot run {}: {e}", cli.display()))?;
        if out.ok { Ok(()) } else { Err(out.error()) }
    })
    .await?;
    Ok(state.open(&dir))
}

/// Where the open workspace's daemon listens, read again at every call.
#[tauri::command]
pub async fn connection(state: State<'_, AppState>) -> Result<Connection, Problem> {
    let ws = state.workspace().map_err(|message| Problem {
        kind: "no_workspace",
        message,
    })?;
    let config_dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || daemon::read(&ws, config_dir.as_deref()))
        .await
        .map_err(|e| Problem {
            kind: "unreadable",
            message: e.to_string(),
        })?
}

/// `thymbra --workspace <folder> daemon start`: it starts the daemon in the
/// background and returns once the daemon answers.
#[tauri::command]
pub async fn start_daemon(state: State<'_, AppState>) -> Result<(), String> {
    let ws = state.workspace()?;
    blocking(move || {
        let cli = cli::find()?;
        let args = [
            OsStr::new("--workspace"),
            ws.as_os_str(),
            OsStr::new("daemon"),
            OsStr::new("start"),
        ];
        let out =
            cli::run(&cli, &args).map_err(|e| format!("cannot run {}: {e}", cli.display()))?;
        if out.ok { Ok(()) } else { Err(out.error()) }
    })
    .await
}

/// Opens a file or folder of the workspace with the OS's default app, for
/// "Open in editor" and "Open procedures folder". `path` is relative to the
/// workspace, as the daemon gives it.
#[tauri::command]
pub async fn open_path(
    path: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let root = state.workspace()?;
    let full = workspace::inside(&root, &path)
        .ok_or_else(|| format!("{path} is not inside the workspace"))?;
    app.opener()
        .open_path(full.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_theme(theme: Theme, state: State<'_, AppState>) -> Result<(), String> {
    let mut inner = state.lock();
    inner.settings.theme = theme;
    state.save(&inner.settings)
}
