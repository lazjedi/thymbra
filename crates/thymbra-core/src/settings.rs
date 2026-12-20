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

    /// Changes the notification settings in `file`: `os_notifications` when
    /// `enabled` is given, `notify_on` when `events` is (in the order of
    /// [`NotifyEvent::ALL`], each once). The rest of the file stays as it
    /// is, comments too. A missing file is made; an invalid one is refused,
    /// so that a mistake in it is fixed by hand and not written over.
    /// Returns the settings as they are now.
    pub fn set_notifications(
        file: &Path,
        enabled: Option<bool>,
        events: Option<&[NotifyEvent]>,
    ) -> Result<UserSettings, String> {
        let src = match std::fs::read_to_string(file) {
            Ok(src) => src,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
        };
        let fix = |e: String| format!("{}: {e}; fix it first", file.display());
        Self::parse(&src).map_err(fix)?;
        let mut doc: toml_edit::DocumentMut = src.parse().map_err(|e| fix(format!("{e}")))?;
        if let Some(on) = enabled {
            doc["os_notifications"] = toml_edit::value(on);
        }
        if let Some(events) = events {
            let mut list = toml_edit::Array::new();
            for e in NotifyEvent::ALL.into_iter().filter(|e| events.contains(e)) {
                list.push(e.as_str());
            }
            doc["notify_on"] = toml_edit::value(list);
        }
        let text = doc.to_string();
        let settings = Self::parse(&text)?;
        crate::fsutil::write_private(file, &text)
            .map_err(|e| format!("cannot write {}: {e}", file.display()))?;
        Ok(settings)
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
    fn notifications_are_set_and_the_rest_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.toml");
        // A missing file is made.
        let s = UserSettings::set_notifications(&file, Some(false), None).unwrap();
        assert!(!s.os_notifications);
        assert_eq!(s.notify_on, UserSettings::default().notify_on);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "os_notifications = false\n"
        );

        // Comments and other keys stay; events come in their own order, once.
        std::fs::write(
            &file,
            "# mine\nlanguage = \"tr\" # Turkish\nos_notifications = false\n",
        )
        .unwrap();
        let events = [
            NotifyEvent::Cancelled,
            NotifyEvent::Waiting,
            NotifyEvent::Cancelled,
        ];
        let s = UserSettings::set_notifications(&file, Some(true), Some(&events)).unwrap();
        assert!(s.os_notifications);
        assert_eq!(s.notify_on, [NotifyEvent::Waiting, NotifyEvent::Cancelled]);
        assert_eq!(s.language, "tr");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "# mine\nlanguage = \"tr\" # Turkish\nos_notifications = true\n\
             notify_on = [\"waiting\", \"cancelled\"]\n"
        );

        // No events at all is allowed: only the ones that always show.
        let s = UserSettings::set_notifications(&file, None, Some(&[])).unwrap();
        assert!(s.notify_on.is_empty());
    }

    #[test]
    fn an_invalid_file_is_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.toml");
        std::fs::write(&file, "os_notification = false\n").unwrap();
        let e = UserSettings::set_notifications(&file, Some(true), None).unwrap_err();
        assert!(e.contains("fix it first"), "{e}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "os_notification = false\n"
        );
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
