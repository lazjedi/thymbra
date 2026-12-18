//! The tray icon and its menu (`docs/spec/ui.md`, *Tray*).
//!
//! JavaScript has the runs, so it says what the tray shows (`set_tray`):
//! the dot, the tooltip and the waiting steps, with every label in its own
//! strings. This side draws it and sends a chosen step back as the event
//! `tray-open`.

use serde::Deserialize;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};

/// The app's one tray icon.
const ID: &str = "main";
/// The window the tray opens.
pub const WINDOW: &str = "main";
/// Sent to the window with the `key` of the waiting step chosen in the menu.
pub const OPEN_EVENT: &str = "tray-open";
/// The menu lists at most this many waiting steps.
const MAX_ITEMS: usize = 5;

const OPEN_ID: &str = "open";
const QUIT_ID: &str = "quit";
const WAIT_PREFIX: &str = "wait:";

/// The dot on the icon: red, a run failed since the window was last open;
/// yellow, something waits for you; green, a run is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dot {
    None,
    Red,
    Yellow,
    Green,
}

/// The icon for `dot`: one of the PNGs in `icons/`, made by `icons/tray.py`.
fn icon(dot: Dot) -> tauri::Result<Image<'static>> {
    let png: &[u8] = match dot {
        Dot::None => include_bytes!("../icons/tray.png"),
        Dot::Red => include_bytes!("../icons/tray-red.png"),
        Dot::Yellow => include_bytes!("../icons/tray-yellow.png"),
        Dot::Green => include_bytes!("../icons/tray-green.png"),
    };
    Image::from_bytes(png)
}

/// What the tray shows, as JavaScript gives it.
#[derive(Debug, Deserialize)]
pub struct TrayView {
    pub dot: Dot,
    pub tooltip: String,
    /// The labels of "Open Thymbra" and "Quit Thymbra".
    pub open: String,
    pub quit: String,
    /// The waiting steps, the longest wait first; the menu shows five.
    pub items: Vec<TrayItem>,
}

#[derive(Debug, Deserialize)]
pub struct TrayItem {
    /// Given back in `tray-open` when it is chosen.
    pub key: String,
    pub label: String,
}

/// What a menu item does, from its id.
#[derive(Debug, PartialEq, Eq)]
enum Action<'a> {
    Open,
    Quit,
    /// A waiting step: open the window at it.
    Wait(&'a str),
}

fn action(id: &str) -> Option<Action<'_>> {
    match id {
        OPEN_ID => Some(Action::Open),
        QUIT_ID => Some(Action::Quit),
        _ => id.strip_prefix(WAIT_PREFIX).map(Action::Wait),
    }
}

/// Makes the tray icon, with no menu until JavaScript gives its labels.
/// A left click opens the window, except on macOS, where any click shows
/// the menu, as menu bar items do.
pub fn create(app: &AppHandle) -> tauri::Result<()> {
    TrayIconBuilder::with_id(ID)
        .icon(icon(Dot::None)?)
        .tooltip("Thymbra")
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, e| match action(e.id().as_ref()) {
            Some(Action::Open) => show_window(app),
            // The daemon is another process: it keeps running.
            Some(Action::Quit) => app.exit(0),
            Some(Action::Wait(key)) => {
                show_window(app);
                let _ = app.emit_to(WINDOW, OPEN_EVENT, key);
            }
            None => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                show_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

/// Shows `view`: the icon, the tooltip and a new menu.
pub fn apply(app: &AppHandle, view: &TrayView) -> tauri::Result<()> {
    let Some(tray) = app.tray_by_id(ID) else {
        return Ok(()); // no tray on this desktop: nothing to show
    };
    let menu = Menu::new(app)?;
    menu.append(&MenuItem::with_id(
        app,
        OPEN_ID,
        &view.open,
        true,
        None::<&str>,
    )?)?;
    if !view.items.is_empty() {
        menu.append(&PredefinedMenuItem::separator(app)?)?;
        for item in view.items.iter().take(MAX_ITEMS) {
            let id = format!("{WAIT_PREFIX}{}", item.key);
            menu.append(&MenuItem::with_id(
                app,
                id,
                &item.label,
                true,
                None::<&str>,
            )?)?;
        }
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(
        app,
        QUIT_ID,
        &view.quit,
        true,
        None::<&str>,
    )?)?;
    tray.set_menu(Some(menu))?;
    tray.set_icon(Some(icon(view.dot)?))?;
    tray.set_tooltip(Some(&view.tooltip))
}

/// Brings the window back from the tray, or from behind other windows.
pub fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(WINDOW) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// What closing the window does (`docs/spec/ui.md`, *Tray*).
#[derive(Debug, PartialEq, Eq)]
pub enum Close {
    /// Close it, which quits the app.
    Quit,
    /// Keep the app in the tray.
    Hide,
    /// The first time: the window says so first, then hides (`hide_to_tray`).
    Explain,
}

/// `menu_ready`: JavaScript gave the menu, so the tray has "Quit". Without
/// it, a hidden window could not be brought back or the app quit.
pub fn on_close(close_to_tray: bool, menu_ready: bool, hint_shown: bool) -> Close {
    match (close_to_tray && menu_ready, hint_shown) {
        (false, _) => Close::Quit,
        (true, true) => Close::Hide,
        (true, false) => Close::Explain,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_a_png_that_loads() {
        for dot in [Dot::None, Dot::Red, Dot::Yellow, Dot::Green] {
            let image = icon(dot).unwrap();
            assert_eq!((image.width(), image.height()), (64, 64), "{dot:?}");
        }
    }

    #[test]
    fn menu_ids_say_what_to_do() {
        assert_eq!(action("open"), Some(Action::Open));
        assert_eq!(action("quit"), Some(Action::Quit));
        assert_eq!(action("wait:01J/ask"), Some(Action::Wait("01J/ask")));
        assert_eq!(action("other"), None);
    }

    #[test]
    fn closing_quits_unless_the_tray_can_bring_the_window_back() {
        assert_eq!(on_close(false, true, true), Close::Quit);
        // No menu yet: no way back from the tray.
        assert_eq!(on_close(true, false, true), Close::Quit);
        assert_eq!(on_close(true, true, false), Close::Explain);
        assert_eq!(on_close(true, true, true), Close::Hide);
    }

    #[test]
    fn the_view_reads_as_javascript_sends_it() {
        let view: TrayView = serde_json::from_str(
            r#"{"dot":"yellow","tooltip":"Thymbra","open":"Open","quit":"Quit",
                "items":[{"key":"r/s","label":"Ask — Daily"}]}"#,
        )
        .unwrap();
        assert_eq!(view.dot, Dot::Yellow);
        assert_eq!(view.items[0].key, "r/s");
    }
}
