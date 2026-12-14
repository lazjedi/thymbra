//! The user's own settings: `settings.toml` in the user config folder
//! (`docs/spec/workspace.md`, *User settings*; ADR-014). They belong to the
//! person, not to a workspace.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::approvals::config_dir;
use crate::workspace::NotifyEvent;

pub const SETTINGS_FILE: &str = "settings.toml";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserSettings {
    /// `en` or `tr`; more through `locales/<lang>.json` (ADR-014).
    pub language: String,
    /// Show OS notifications at all.
    pub os_notifications: bool,
    /// Which run changes give one.
    pub notify_on: Vec<NotifyEvent>,
}

impl Default for UserSettings {
    fn default() -> Self {
        UserSettings {
            language: "en".into(),
            os_notifications: true,
            notify_on: vec![NotifyEvent::Waiting, NotifyEvent::Failed],
        }
    }
}

impl UserSettings {
    /// `settings.toml` in the user config folder, if there is one.
    pub fn default_path() -> Option<PathBuf> {
        config_dir().map(|d| d.join(SETTINGS_FILE))
    }

    /// Reads `file`. A missing file gives the defaults; an invalid one is an
    /// error that names the file.
    pub fn load(file: &Path) -> Result<UserSettings, String> {
        match std::fs::read_to_string(file) {
            Ok(src) => Self::parse(&src).map_err(|e| format!("{}: {e}", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(UserSettings::default()),
            Err(e) => Err(format!("cannot read {}: {e}", file.display())),
        }
    }

    pub fn parse(src: &str) -> Result<UserSettings, String> {
        toml::from_str(src).map_err(|e| e.message().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_values() {
        assert_eq!(UserSettings::parse("").unwrap(), UserSettings::default());
        let s = UserSettings::parse(
            "os_notifications = false\nnotify_on = [\"failed\", \"succeeded\"]\n",
        )
        .unwrap();
        assert!(!s.os_notifications);
        assert_eq!(s.notify_on, [NotifyEvent::Failed, NotifyEvent::Succeeded]);
        assert_eq!(s.language, "en");
    }

    #[test]
    fn mistakes_are_errors() {
        assert!(UserSettings::parse("os_notification = false").is_err());
        assert!(UserSettings::parse("notify_on = [\"sometimes\"]").is_err());
    }

    #[test]
    fn a_missing_file_gives_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            UserSettings::load(&dir.path().join("settings.toml")).unwrap(),
            UserSettings::default()
        );
        std::fs::write(dir.path().join("settings.toml"), "language = 1").unwrap();
        let e = UserSettings::load(&dir.path().join("settings.toml")).unwrap_err();
        assert!(e.contains("settings.toml"), "{e}");
    }
}
