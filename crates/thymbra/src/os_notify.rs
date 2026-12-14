//! Shows notifications with the OS (ADR-014), through `notify-rust`: D-Bus
//! on Linux, the notification center on macOS, toasts on Windows.

use thymbra_faces::notify::{Notification, Notifier};

#[derive(Debug)]
pub struct OsNotifier;

impl Notifier for OsNotifier {
    fn show(&self, n: &Notification) -> Result<(), String> {
        notify_rust::Notification::new()
            .appname("Thymbra")
            .summary(&n.title)
            .body(&n.body)
            .show()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}
