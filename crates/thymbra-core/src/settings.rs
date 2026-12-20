//! The user's own settings: `settings.toml` in the user config folder
//! (`docs/spec/workspace.md`, *User settings*; ADR-014). They belong to the
//! person, not to a workspace.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::approvals::config_dir;
use crate::workspace::NotifyEvent;

pub const SETTINGS_FILE: &str = "settings.toml";

/// The daemon log's size limit, in MB (`daemon_log_mb`): at least this…
pub const MIN_LOG_MB: u32 = 1;
/// …and at most this.
pub const MAX_LOG_MB: u32 = 100;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserSettings {
    /// `en` or `tr`; more through `locales/<lang>.json` (ADR-014).
    pub language: String,
    /// Show OS notifications at all.
    pub os_notifications: bool,
    /// Which run changes give one.
    pub notify_on: Vec<NotifyEvent>,
    /// How large the daemon log may grow, in MB, before it is turned over;
    /// it keeps one older file of as much (`thymbra_faces::logfile`).
    pub daemon_log_mb: u32,
}

impl Default for UserSettings {
    fn default() -> Self {
        UserSettings {
            language: "en".into(),
            os_notifications: true,
            notify_on: vec![NotifyEvent::Waiting, NotifyEvent::Failed],
            daemon_log_mb: MIN_LOG_MB,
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
        let s: UserSettings = toml::from_str(src).map_err(|e| e.message().to_string())?;
        if !(MIN_LOG_MB..=MAX_LOG_MB).contains(&s.daemon_log_mb) {
            return Err(format!(
                "daemon_log_mb is {}; it must be from {MIN_LOG_MB} to {MAX_LOG_MB}",
                s.daemon_log_mb
            ));
        }
        Ok(s)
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
        Self::edit(file, |doc| {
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
        })
    }

    /// Sets `daemon_log_mb` in `file`, as [`set_notifications`] sets its
    /// keys. A size out of range is refused.
    ///
    /// [`set_notifications`]: UserSettings::set_notifications
    pub fn set_daemon_log_mb(file: &Path, mb: u32) -> Result<UserSettings, String> {
        Self::edit(file, |doc| {
            doc["daemon_log_mb"] = toml_edit::value(i64::from(mb))
        })
    }

    /// Changes `file` with `change`, keeping the rest of it, comments too. A
    /// missing file is made; an invalid one is refused, and so is a change
    /// that would make it invalid.
    fn edit(
        file: &Path,
        change: impl FnOnce(&mut toml_edit::DocumentMut),
    ) -> Result<UserSettings, String> {
        let src = match std::fs::read_to_string(file) {
            Ok(src) => src,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
        };
        let fix = |e: String| format!("{}: {e}; fix it first", file.display());
        Self::parse(&src).map_err(fix)?;
        let mut doc: toml_edit::DocumentMut = src.parse().map_err(|e| fix(format!("{e}")))?;
        change(&mut doc);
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
        let e = UserSettings::parse("daemon_log_mb = 0").unwrap_err();
        assert!(e.contains("from 1 to 100"), "{e}");
        assert!(UserSettings::parse("daemon_log_mb = 101").is_err());
        assert!(UserSettings::parse("daemon_log_mb = -1").is_err());
    }

    #[test]
    fn the_log_size_is_set_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.toml");
        assert_eq!(UserSettings::default().daemon_log_mb, 1);
        std::fs::write(&file, "# mine\nos_notifications = false\n").unwrap();
        let s = UserSettings::set_daemon_log_mb(&file, 20).unwrap();
        assert_eq!(s.daemon_log_mb, 20);
        assert!(!s.os_notifications);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "# mine\nos_notifications = false\ndaemon_log_mb = 20\n"
        );
        let e = UserSettings::set_daemon_log_mb(&file, 500).unwrap_err();
        assert!(e.contains("from 1 to 100"), "{e}");
        assert_eq!(UserSettings::load(&file).unwrap().daemon_log_mb, 20);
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
