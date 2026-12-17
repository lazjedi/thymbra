//! The user config folder and the app's own settings in `ui.toml`
//! (`docs/spec/ui.md`, *App settings*).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Replaces the user config folder, as for the core.
pub const CONFIG_DIR_ENV: &str = "THYMBRA_CONFIG_DIR";
/// The app's settings, in the user config folder.
pub const SETTINGS_FILE: &str = "ui.toml";
/// The user's settings, shared with the core (`docs/spec/workspace.md`).
pub const USER_SETTINGS_FILE: &str = "settings.toml";
const MAX_RECENT: usize = 10;

/// The user config folder, the same as the core's (`docs/spec/workspace.md`):
/// Linux `~/.config/thymbra/` (or `$XDG_CONFIG_HOME/thymbra/`), macOS
/// `~/Library/Application Support/thymbra/`, Windows `%APPDATA%\thymbra\`.
/// The app does not depend on `thymbra-core`, so it repeats these lines.
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(CONFIG_DIR_ENV) {
        return Some(PathBuf::from(dir));
    }
    let base = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else if cfg!(target_os = "macos") {
        std::env::home_dir()?
            .join("Library")
            .join("Application Support")
    } else {
        match std::env::var_os("XDG_CONFIG_HOME") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => std::env::home_dir()?.join(".config"),
        }
    };
    Some(base.join("thymbra"))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    /// Follow the OS.
    #[default]
    System,
    Light,
    Dark,
}

/// What `ui.toml` holds. Every key may be left out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Workspaces opened before, newest first.
    pub recent: Vec<PathBuf>,
    pub theme: Theme,
    /// Closing the window keeps the app in the tray. Off on Linux, where
    /// GNOME shows no tray icon without an extension.
    pub close_to_tray: bool,
    /// The one-time "keeps running in the tray" note was shown.
    pub tray_hint_shown: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            recent: Vec::new(),
            theme: Theme::System,
            close_to_tray: !cfg!(target_os = "linux"),
            tray_hint_shown: false,
        }
    }
}

impl Settings {
    /// Puts `dir` first in `recent`, once, and keeps at most ten.
    pub fn remember(&mut self, dir: &Path) {
        self.recent.retain(|d| d != dir);
        self.recent.insert(0, dir.to_path_buf());
        self.recent.truncate(MAX_RECENT);
    }
}

/// Reads `ui.toml`. A missing file gives the defaults. So does an invalid
/// one, with the reason to show; the next save replaces it.
pub fn load(path: &Path) -> (Settings, Option<String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => match toml::from_str(&text) {
            Ok(settings) => (settings, None),
            Err(e) => (
                Settings::default(),
                Some(format!(
                    "{} is not valid, so the defaults apply: {e}",
                    path.display()
                )),
            ),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Settings::default(), None),
        Err(e) => (
            Settings::default(),
            Some(format!("cannot read {}: {e}", path.display())),
        ),
    }
}

/// Writes `ui.toml` through a temporary file, so that a crash never leaves
/// half a file.
pub fn save(path: &Path, settings: &Settings) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = toml::to_string(settings).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// `language` from the user's `settings.toml`; `en` when it is missing or
/// the file cannot be read (the core applies its defaults the same way).
pub fn language(config_dir: &Path) -> String {
    std::fs::read_to_string(config_dir.join(USER_SETTINGS_FILE))
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|table| table.get("language")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| "en".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join(SETTINGS_FILE);
        assert_eq!(load(&path), (Settings::default(), None));

        let mut s = Settings {
            theme: Theme::Dark,
            ..Settings::default()
        };
        s.remember(Path::new("/a"));
        save(&path, &s).unwrap();
        assert_eq!(load(&path), (s, None));

        // Unknown keys and left-out keys are fine.
        std::fs::write(&path, "theme = \"light\"\nlater = 1\n").unwrap();
        let (s, problem) = load(&path);
        assert_eq!((s.theme, s.recent.len(), problem), (Theme::Light, 0, None));
    }

    #[test]
    fn an_invalid_file_gives_the_defaults_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SETTINGS_FILE);
        std::fs::write(&path, "theme = \"purple\"").unwrap();
        let (s, problem) = load(&path);
        assert_eq!(s, Settings::default());
        assert!(problem.unwrap().contains("not valid"));
    }

    #[test]
    fn recent_keeps_ten_newest_first_without_repeats() {
        let mut s = Settings::default();
        for i in 0..12 {
            s.remember(&PathBuf::from(format!("/w{i}")));
        }
        s.remember(Path::new("/w5"));
        assert_eq!(s.recent.len(), 10);
        assert_eq!(s.recent[0], Path::new("/w5"));
        assert_eq!(s.recent[1], Path::new("/w11"));
        assert_eq!(
            s.recent.iter().filter(|d| *d == Path::new("/w5")).count(),
            1
        );
    }

    #[test]
    fn language_comes_from_the_user_settings() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(language(dir.path()), "en");
        std::fs::write(dir.path().join(USER_SETTINGS_FILE), "language = \"tr\"\n").unwrap();
        assert_eq!(language(dir.path()), "tr");
        std::fs::write(dir.path().join(USER_SETTINGS_FILE), "language = [").unwrap();
        assert_eq!(language(dir.path()), "en");
    }
}
