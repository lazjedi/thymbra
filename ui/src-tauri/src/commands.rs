//! The Tauri commands JavaScript calls (`window.__TAURI__.core.invoke`).
//!
//! The app's Rust side does five things: it keeps `ui.toml`, says where the
//! daemon is, runs the CLI, opens files and draws the tray. Everything else
//! goes from JavaScript to the daemon's local HTTP (`docs/spec/ui.md`).
//!
//! The commands are `async`, so they run off the main thread; blocking work
//! (files, the CLI, the folder dialog) goes to `spawn_blocking`.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::cli;
use crate::config::{self, Settings, Theme};
use crate::daemon::{self, Connection, Problem};
use crate::tray::{self, Close, TrayView};
use crate::workspace::{self, WorkspaceInfo};

/// The pages the app may open in the browser. JavaScript names one of them
/// and never passes a URL.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Link {
    /// "How to write a procedure" (`docs/spec/ui.md`, *Window*).
    Guide,
    Docs,
    Source,
    /// "Feedback": the repository's issues.
    Issues,
    License,
}

impl Link {
    fn url(self) -> &'static str {
        match self {
            Link::Guide => "https://lazjedi.github.io/thymbra/guides/writing-procedures/",
            Link::Docs => "https://lazjedi.github.io/thymbra/",
            Link::Source => "https://github.com/lazjedi/thymbra",
            Link::Issues => "https://github.com/lazjedi/thymbra/issues",
            Link::License => "https://github.com/lazjedi/thymbra/blob/main/LICENSE",
        }
    }
}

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
    /// The tray icon was made: the desktop has a tray.
    tray: bool,
    /// JavaScript gave the tray its menu, with "Quit".
    tray_menu: bool,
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
                tray: false,
                tray_menu: false,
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

    /// Notes that the tray icon was made (`main.rs`, at setup).
    pub fn tray_made(&self) {
        self.lock().tray = true;
    }

    /// What closing the window does now.
    pub fn on_close(&self) -> Close {
        let inner = self.lock();
        tray::on_close(
            inner.settings.close_to_tray,
            inner.tray && inner.tray_menu,
            inner.settings.tray_hint_shown,
        )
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
    /// "Keep running in the tray".
    close_to_tray: bool,
    /// The desktop has a tray; without one, closing the window quits.
    tray: bool,
    language: String,
    app_version: String,
    /// A note for the bar, such as an invalid `ui.toml`.
    problem: Option<String>,
}

#[tauri::command]
pub async fn startup(app: AppHandle, state: State<'_, AppState>) -> Result<Startup, String> {
    let (first, theme, close_to_tray, tray, mut problem) = {
        let mut inner = state.lock();
        // A reload of the page keeps the folder the user opened since.
        let first = inner
            .workspace
            .clone()
            .or_else(|| state.start_arg.clone())
            .or_else(|| inner.settings.recent.first().cloned());
        (
            first,
            inner.settings.theme,
            inner.settings.close_to_tray,
            inner.tray,
            inner.settings_problem.take(),
        )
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
        close_to_tray,
        tray,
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
    workspace_cli(&state, "daemon", vec!["start".into()])
        .await
        .map(drop)
}

/// `daemon status --json`, for the Daemon page (`docs/spec/ui.md`, *Daemon
/// page*): `{"daemon", "problem", "starts_at_login", "linger"}`.
#[tauri::command]
pub async fn daemon_status(state: State<'_, AppState>) -> Result<Value, String> {
    let args = vec!["status".into(), "--json".into()];
    let out = workspace_cli(&state, "daemon", args).await?;
    serde_json::from_str(&out).map_err(|e| format!("the CLI's answer is not JSON: {e}"))
}

/// `approvals --json`, for the Approvals page (`docs/spec/ui.md`,
/// *Approvals*): `{"procedures", "plans"}`.
#[tauri::command]
pub async fn approvals_list(state: State<'_, AppState>) -> Result<Value, String> {
    let out = workspace_cli(&state, "approvals", vec!["--json".into()]).await?;
    serde_json::from_str(&out).map_err(|e| format!("the CLI's answer is not JSON: {e}"))
}

/// `approvals revoke <procedure> --yes`, which cancels the procedure's open
/// runs, or with `plan`, `--plan <step>`: the app has asked already.
#[tauri::command]
pub async fn approvals_revoke(
    procedure: String,
    plan: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    workspace_cli(&state, "approvals", revoke_args(procedure, plan))
        .await
        .map(drop)
}

fn revoke_args(procedure: String, plan: Option<String>) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["revoke".into(), procedure.into()];
    if let Some(step) = plan {
        args.push("--plan".into());
        args.push(step.into());
    }
    args.push("--yes".into());
    args
}

/// `daemon log --json`, for the Daemon page's log (`docs/spec/ui.md`,
/// *Daemon page*): the last `lines` lines, or with `after`, the lines after
/// that cursor of an earlier answer. `{"path", "size", "keep_mb", "lines",
/// "more", "cursor", "reset"}`.
#[tauri::command]
pub async fn daemon_log(
    lines: usize,
    after: Option<String>,
    state: State<'_, AppState>,
) -> Result<Value, String> {
    let out = workspace_cli(&state, "daemon", log_args(lines, after)).await?;
    serde_json::from_str(&out).map_err(|e| format!("the CLI's answer is not JSON: {e}"))
}

fn log_args(lines: usize, after: Option<String>) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "log".into(),
        "--json".into(),
        "-n".into(),
        lines.to_string().into(),
    ];
    if let Some(cursor) = after {
        args.push("--after".into());
        args.push(cursor.into());
    }
    args
}

/// `daemon log --keep <mb>`: the log's size limit, a user setting for every
/// workspace.
#[tauri::command]
pub async fn daemon_log_keep(mb: u32, state: State<'_, AppState>) -> Result<(), String> {
    let args = vec!["log".into(), "--keep".into(), mb.to_string().into()];
    workspace_cli(&state, "daemon", args).await.map(drop)
}

/// `daemon log --clear`: empties the log and removes its older file; the app
/// has asked already.
#[tauri::command]
pub async fn daemon_log_clear(state: State<'_, AppState>) -> Result<(), String> {
    let args = vec!["log".into(), "--clear".into()];
    workspace_cli(&state, "daemon", args).await.map(drop)
}

/// "Start at login": `daemon install` or `daemon uninstall`. Neither starts
/// nor stops the daemon.
#[tauri::command]
pub async fn daemon_login(on: bool, state: State<'_, AppState>) -> Result<(), String> {
    let arg = if on { "install" } else { "uninstall" };
    workspace_cli(&state, "daemon", vec![arg.into()])
        .await
        .map(drop)
}

/// `daemon stop`, for "Restart daemon": the connection loop starts it again
/// (`js/connection.js`). Running steps are interrupted; the app has asked
/// already.
#[tauri::command]
pub async fn stop_daemon(state: State<'_, AppState>) -> Result<(), String> {
    workspace_cli(&state, "daemon", vec!["stop".into()])
        .await
        .map(drop)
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

/// `thymbra --workspace <folder> new <id> --title <title>`. The daemon,
/// told by the CLI, reloads its procedures. Returns the new file's path
/// relative to the workspace, as the daemon gives procedure paths.
#[tauri::command]
pub async fn new_procedure(
    id: String,
    title: String,
    state: State<'_, AppState>,
) -> Result<PathBuf, String> {
    let ws = state.workspace()?;
    blocking(move || {
        let cli = cli::find()?;
        let args = [
            OsStr::new("--workspace"),
            ws.as_os_str(),
            OsStr::new("new"),
            OsStr::new(&id),
            OsStr::new("--title"),
            OsStr::new(&title),
        ];
        let out =
            cli::run(&cli, &args).map_err(|e| format!("cannot run {}: {e}", cli.display()))?;
        if !out.ok {
            return Err(out.error());
        }
        Ok(Path::new("procedures").join(format!("{id}.md")))
    })
    .await
}

/// `thymbra --workspace <folder> plugin <args>`, for the plugins page
/// (`docs/spec/ui.md`, *Plugins*). Returns what the CLI printed.
async fn plugin_cli(state: &AppState, args: Vec<OsString>) -> Result<String, String> {
    workspace_cli(state, "plugin", args).await
}

/// `thymbra --workspace <folder> <command> <args>` for the open workspace.
/// Returns what the CLI printed.
async fn workspace_cli(
    state: &AppState,
    command: &'static str,
    args: Vec<OsString>,
) -> Result<String, String> {
    let ws = state.workspace()?;
    blocking(move || {
        let cli = cli::find()?;
        let mut all: Vec<&OsStr> = vec![
            OsStr::new("--workspace"),
            ws.as_os_str(),
            OsStr::new(command),
        ];
        all.extend(args.iter().map(OsString::as_os_str));
        let out = cli::run(&cli, &all).map_err(|e| format!("cannot run {}: {e}", cli.display()))?;
        if out.ok {
            Ok(out.stdout)
        } else {
            Err(out.error())
        }
    })
    .await
}

/// What installing the plugin in `folder` would install, without copying
/// anything: `plugin add <folder> --dry-run --json`, as `{"id", "manifest"}`.
#[tauri::command]
pub async fn plugin_check(folder: PathBuf, state: State<'_, AppState>) -> Result<Value, String> {
    let args = vec![
        "add".into(),
        folder.into_os_string(),
        "--dry-run".into(),
        "--json".into(),
    ];
    let out = plugin_cli(&state, args).await?;
    serde_json::from_str(&out).map_err(|e| format!("the CLI's answer is not JSON: {e}"))
}

/// `plugin add <folder>`, with `--trust` when "Trust it now" is on.
#[tauri::command]
pub async fn plugin_add(
    folder: PathBuf,
    trust: bool,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let mut args = vec!["add".into(), folder.into_os_string()];
    if trust {
        args.push("--trust".into());
    }
    plugin_cli(&state, args).await.map(drop)
}

/// `plugin trust <id>`: steps waiting for it continue.
#[tauri::command]
pub async fn plugin_trust(id: String, state: State<'_, AppState>) -> Result<(), String> {
    plugin_cli(&state, vec!["trust".into(), id.into()])
        .await
        .map(drop)
}

/// `plugin untrust <id>`: its next attempts wait again.
#[tauri::command]
pub async fn plugin_untrust(id: String, state: State<'_, AppState>) -> Result<(), String> {
    plugin_cli(&state, vec!["untrust".into(), id.into()])
        .await
        .map(drop)
}

/// `plugin rm <id> --yes`: the app has asked already.
#[tauri::command]
pub async fn plugin_remove(id: String, state: State<'_, AppState>) -> Result<(), String> {
    plugin_cli(&state, vec!["rm".into(), id.into(), "--yes".into()])
        .await
        .map(drop)
}

/// `thymbra <command> <args>` for what belongs to the user, not to a
/// workspace: `secret` (`docs/spec/ui.md`, *Secrets*) and `notifications`
/// (*Notifications*); `input` goes to its stdin.
async fn user_cli(
    command: &'static str,
    args: Vec<String>,
    input: Option<String>,
) -> Result<(), String> {
    blocking(move || {
        let cli = cli::find()?;
        let mut all: Vec<&OsStr> = vec![OsStr::new(command)];
        all.extend(args.iter().map(OsStr::new));
        let out = cli::run_with_input(&cli, &all, input.as_deref())
            .map_err(|e| format!("cannot run {}: {e}", cli.display()))?;
        if out.ok { Ok(()) } else { Err(out.error()) }
    })
    .await
}

/// `secret set <name>`, the value on stdin, never in the arguments
/// (ADR-008). It replaces a value the name had.
#[tauri::command]
pub async fn secret_set(name: String, value: String) -> Result<(), String> {
    user_cli("secret", vec!["set".into(), name], Some(value)).await
}

/// `secret rm <name>`: the app has asked already.
#[tauri::command]
pub async fn secret_remove(name: String) -> Result<(), String> {
    user_cli("secret", vec!["rm".into(), name], None).await
}

/// `notifications on | off`: OS notifications for every workspace.
#[tauri::command]
pub async fn notifications_turn(on: bool) -> Result<(), String> {
    let arg = if on { "on" } else { "off" };
    user_cli("notifications", vec![arg.into()], None).await
}

/// `notifications events <list>`: the run changes that give one; the CLI
/// checks the names. None of them is `none`.
#[tauri::command]
pub async fn notifications_events(events: Vec<String>) -> Result<(), String> {
    user_cli(
        "notifications",
        vec!["events".into(), events_arg(&events)],
        None,
    )
    .await
}

fn events_arg(events: &[String]) -> String {
    if events.is_empty() {
        "none".into()
    } else {
        events.join(",")
    }
}

/// Opens one of the app's links in the browser.
#[tauri::command]
pub async fn open_link(link: Link, app: AppHandle) -> Result<(), String> {
    app.opener()
        .open_url(link.url(), None::<&str>)
        .map_err(|e| e.to_string())
}

/// The operating system for the About page, such as
/// `Windows 11 (10.0.26200) · x64`.
#[tauri::command]
pub async fn system_name() -> String {
    let info = os_info::get();
    let version = info.version().to_string();
    describe_system(
        info.edition(),
        &info.os_type().to_string(),
        &version,
        std::env::consts::ARCH,
    )
}

/// Windows has an edition ("Windows 11 CoreSingleLanguage"), of which the
/// name up to its number is enough, and a build; the others have a name and
/// a version.
fn describe_system(edition: Option<&str>, name: &str, version: &str, arch: &str) -> String {
    let arch = match arch {
        "x86_64" => "x64",
        "aarch64" => "ARM64",
        other => other,
    };
    match edition {
        Some(edition) => {
            let words: Vec<&str> = edition.split(' ').collect();
            let end = words
                .iter()
                .position(|w| w.starts_with(|c: char| c.is_ascii_digit()))
                .map_or(words.len(), |i| i + 1);
            format!("{} ({version}) · {arch}", words[..end].join(" "))
        }
        None if version == "Unknown" => format!("{name} · {arch}"),
        None => format!("{name} {version} · {arch}"),
    }
}

/// What the tray shows. Once it has a menu, with "Quit", closing the window
/// may keep the app in the tray.
#[tauri::command]
pub async fn set_tray(
    view: TrayView,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    if !state.lock().tray {
        return Ok(());
    }
    tray::apply(&app, &view).map_err(|e| e.to_string())?;
    state.lock().tray_menu = true;
    Ok(())
}

/// "Keep running in the tray".
#[tauri::command]
pub async fn set_close_to_tray(on: bool, state: State<'_, AppState>) -> Result<(), String> {
    let mut inner = state.lock();
    inner.settings.close_to_tray = on;
    state.save(&inner.settings)
}

/// After the first close's note: it is not shown again, and the window
/// goes to the tray.
#[tauri::command]
pub async fn hide_to_tray(window: WebviewWindow, state: State<'_, AppState>) -> Result<(), String> {
    let saved = {
        let mut inner = state.lock();
        inner.settings.tray_hint_shown = true;
        state.save(&inner.settings)
    };
    window.hide().map_err(|e| e.to_string())?;
    saved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_is_read_from_the_end_or_after_a_cursor() {
        assert_eq!(
            log_args(200, None),
            ["log", "--json", "-n", "200"].map(OsString::from)
        );
        assert_eq!(
            log_args(700, Some("12.0.0".into())),
            ["log", "--json", "-n", "700", "--after", "12.0.0"].map(OsString::from)
        );
    }

    #[test]
    fn the_system_is_named_with_its_version_and_architecture() {
        assert_eq!(
            describe_system(
                Some("Windows 11 CoreSingleLanguage"),
                "Windows",
                "10.0.26200",
                "x86_64"
            ),
            "Windows 11 (10.0.26200) · x64"
        );
        assert_eq!(
            describe_system(None, "Ubuntu", "24.4.0", "aarch64"),
            "Ubuntu 24.4.0 · ARM64"
        );
        assert_eq!(
            describe_system(None, "Linux", "Unknown", "riscv64"),
            "Linux · riscv64"
        );
    }

    #[test]
    fn a_link_is_named_and_never_a_url() {
        let link: Link = serde_json::from_str("\"issues\"").unwrap();
        assert_eq!(link.url(), "https://github.com/lazjedi/thymbra/issues");
        assert!(serde_json::from_str::<Link>("\"https://example.com\"").is_err());
    }

    #[test]
    fn revoking_asks_the_cli_without_its_question() {
        assert_eq!(
            revoke_args("gate".into(), None),
            ["revoke", "gate", "--yes"].map(OsString::from)
        );
        assert_eq!(
            revoke_args("gate".into(), Some("look".into())),
            ["revoke", "gate", "--plan", "look", "--yes"].map(OsString::from)
        );
    }

    #[test]
    fn events_for_the_cli() {
        assert_eq!(events_arg(&[]), "none");
        assert_eq!(
            events_arg(&["waiting".into(), "failed".into()]),
            "waiting,failed"
        );
    }
}
