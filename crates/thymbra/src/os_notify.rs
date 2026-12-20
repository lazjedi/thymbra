//! Shows notifications with the OS (ADR-014), through `notify-rust`: D-Bus
//! on Linux, the notification center on macOS, toasts on Windows.
//!
//! On Windows and macOS a notification shows as coming from an app the OS
//! knows. `notify-rust` borrows PowerShell's (Windows) or Finder's (macOS)
//! unless it is told another one. The desktop app's installer makes the OS
//! know Thymbra's identifier: on Windows its Start Menu shortcut carries it,
//! on macOS `Thymbra.app` has it. When the app is installed, notifications
//! name that identifier and show as Thymbra, with the app's icon; without
//! the app (only the CLI, a development build) they keep the borrowed one,
//! since a toast under an identifier Windows does not know may not show.

use thymbra_faces::notify::{Notification, Notifier};

/// The desktop app's identifier (`ui/src-tauri/tauri.conf.json`).
const APP_ID: &str = "io.github.lazjedi.thymbra";

#[derive(Debug)]
pub struct OsNotifier {
    /// Windows: the identifier toasts name, when the app is installed.
    #[cfg_attr(not(windows), allow(dead_code))]
    app_id: Option<&'static str>,
}

impl OsNotifier {
    /// Looks for the installed app once, when the daemon starts.
    pub fn for_this_computer() -> OsNotifier {
        #[cfg(target_os = "macos")]
        {
            // Works only when an app with this identifier is installed;
            // otherwise notify-rust keeps its default.
            let _ = notify_rust::set_application(APP_ID);
        }
        OsNotifier {
            app_id: app_installed().then_some(APP_ID),
        }
    }
}

/// Windows: whether the app's installer made its Start Menu shortcut, for
/// the user (NSIS) or for everyone (MSI, or NSIS for all users), at the top
/// of the Start Menu's programs or in a folder of its own.
#[cfg(windows)]
fn app_installed() -> bool {
    let roots = [
        std::env::var_os("APPDATA").map(|d| std::path::PathBuf::from(d).join("Microsoft")),
        std::env::var_os("ProgramData").map(|d| std::path::PathBuf::from(d).join("Microsoft")),
    ];
    roots.into_iter().flatten().any(|root| {
        let programs = root.join("Windows").join("Start Menu").join("Programs");
        programs.join("Thymbra.lnk").is_file()
            || programs.join("Thymbra").join("Thymbra.lnk").is_file()
    })
}

#[cfg(not(windows))]
fn app_installed() -> bool {
    false
}

impl Notifier for OsNotifier {
    fn show(&self, n: &Notification) -> Result<(), String> {
        let mut note = notify_rust::Notification::new();
        note.appname("Thymbra").summary(&n.title).body(&n.body);
        #[cfg(windows)]
        if let Some(id) = self.app_id {
            note.app_id(id);
        }
        note.show().map(|_| ()).map_err(|e| e.to_string())
    }
}
