//! The icon in the tray (menu bar): to the window, lock, quit. Never the only way to any of
//! them (GNOME shows no tray), and without it (no D-Bus) the program runs as before.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Manager};

use crate::file::{FileEvent, lock_now};
use crate::sessions::Sessions;
use crate::store::Store;

const SHOW: &str = "tray.show";
const LOCK: &str = "tray.lock";
const QUIT: &str = "tray.quit";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Look {
    Idle,
    Active,
    Locked,
}

impl Look {
    /// Locked wins: sessions go on behind the lock screen.
    fn of(locked: bool, sessions: usize) -> Look {
        match (locked, sessions) {
            (true, _) => Look::Locked,
            (false, 0) => Look::Idle,
            (false, _) => Look::Active,
        }
    }

    /// `dark_panel` takes light ink (the macOS template is made of the dark one).
    fn icon(self, dark_panel: bool) -> Image<'static> {
        macro_rules! pick {
            ($light:literal, $dark:literal) => {
                if dark_panel {
                    tauri::include_image!($light)
                } else {
                    tauri::include_image!($dark)
                }
            };
        }
        match self {
            Look::Idle => pick!("icons/tray/idle-light.png", "icons/tray/idle-dark.png"),
            Look::Active => pick!("icons/tray/active-light.png", "icons/tray/active-dark.png"),
            Look::Locked => pick!("icons/tray/locked-light.png", "icons/tray/locked-dark.png"),
        }
    }
}

struct Tray {
    icon: TrayIcon,
    show: MenuItem<tauri::Wry>,
    lock: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
    /// What was last drawn: look, dark panel, English.
    shown: Mutex<Option<(Look, bool, bool)>>,
}

/// The desktop's colour scheme is dark. Kept from the window's events: asking the window is a
/// D-Bus call on the main thread under Linux.
static DARK_SCHEME: AtomicBool = AtomicBool::new(false);

/// Whether the panel the icon lies on is dark; this is not always the windows' theme.
fn dark_panel() -> bool {
    if cfg!(target_os = "macos") {
        return false;
    }
    #[cfg(windows)]
    {
        // The taskbar has its own setting, apart from the applications' one. Missing: dark.
        winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .and_then(|k| k.get_value::<u32, _>("SystemUsesLightTheme"))
            .map_or(true, |light| light == 0)
    }
    #[cfg(not(windows))]
    {
        // GNOME's top bar is dark whatever the theme.
        // shortcut: elsewhere the desktop's colour scheme stands for the panel's (wrong with
        // a dark panel over light windows); a `-symbolic` themed icon would follow the panel.
        std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.contains("GNOME"))
            || DARK_SCHEME.load(Ordering::Relaxed)
    }
}

fn follow_scheme(app: &AppHandle) {
    let Some(main) = app.get_webview_window("main") else {
        return;
    };
    let dark = |theme| DARK_SCHEME.store(theme == tauri::Theme::Dark, Ordering::Relaxed);
    if let Ok(theme) = main.theme() {
        dark(theme);
    }
    main.on_window_event(move |event| {
        if let tauri::WindowEvent::ThemeChanged(theme) = event {
            dark(*theme);
        }
    });
}

/// Makes the icon; a system that refuses it (no D-Bus) is only noted. After `Store` and
/// `Sessions` are managed.
pub fn start(app: &AppHandle) {
    follow_scheme(app);
    if let Err(e) = build(app) {
        crate::diagnostics::record_os("tray.unavailable", &e.to_string());
    }
}

fn build(app: &AppHandle) -> tauri::Result<()> {
    let item = |id, text| MenuItem::with_id(app, id, text, true, None::<&str>);
    let show = item(SHOW, trs!("Pokaż okno", "Show window"))?;
    let lock = item(LOCK, trs!("Zablokuj", "Lock"))?;
    let quit = item(QUIT, trs!("Zakończ", "Quit"))?;
    let menu = Menu::with_items(
        app,
        &[&show, &lock, &PredefinedMenuItem::separator(app)?, &quit],
    )?;
    let builder = TrayIconBuilder::with_id("mugs")
        // A template is drawn by macOS in the menu bar's own colour; elsewhere as it is.
        .icon_templated(Look::Locked.icon(dark_panel()))
        .tooltip("Mugs")
        .menu(&menu)
        .on_menu_event(|app, event| match event.id().as_ref() {
            SHOW => crate::launch::show(app),
            LOCK => {
                // Off the main thread: the store lock may be held by a slow save.
                let app = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    lock_file(&app.state::<Store>(), &app.state::<Sessions>());
                    refresh(&app);
                });
            }
            // As the window's own close: asks about open sessions.
            QUIT => {
                if let Some(main) = app.get_webview_window("main") {
                    crate::launch::show(app);
                    let _ = main.close();
                }
            }
            _ => {}
        });
    // macOS opens the menu on a click; elsewhere the left one brings the window.
    #[cfg(not(target_os = "macos"))]
    let builder = builder
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                crate::launch::show(tray.app_handle());
            }
        });
    // The name in the desktop's list of icons (on macOS it would be text in the menu bar).
    #[cfg(target_os = "linux")]
    let builder = builder.title("Mugs");
    let icon = builder.build(app)?;
    app.manage(Tray {
        icon,
        show,
        lock,
        quit,
        shown: Mutex::default(),
    });
    Ok(())
}

/// Redraws what changed. Not on the main thread: it waits for the store lock.
pub fn refresh(app: &AppHandle) {
    let Some(tray) = app.try_state::<Tray>() else {
        return;
    };
    let now = (
        Look::of(
            app.state::<Store>().require_unlocked().is_err(),
            app.state::<Sessions>().count(),
        ),
        dark_panel(),
        lang::is_en(),
    );
    let mut shown = tray.shown.lock().unwrap_or_else(PoisonError::into_inner);
    if *shown == Some(now) {
        return;
    }
    let (look, dark, _) = now;
    let _ = tray.icon.set_icon_templated(Some(look.icon(dark)));
    let _ = tray.show.set_text(trs!("Pokaż okno", "Show window"));
    let _ = tray.lock.set_text(trs!("Zablokuj", "Lock"));
    let _ = tray.lock.set_enabled(look != Look::Locked);
    let _ = tray.quit.set_text(trs!("Zakończ", "Quit"));
    *shown = Some(now);
}

/// The menu's "Lock": as the auto-lock, the page is told (with no reason to show).
pub(crate) fn lock_file(store: &Store, sessions: &Sessions) {
    if store.require_unlocked().is_err() {
        return;
    }
    lock_now(store, sessions);
    store.file.emit(FileEvent::Locked {
        reason: String::new(),
    });
}

#[cfg(test)]
mod tests {
    use super::Look;

    #[test]
    fn a_locked_file_shows_so_whatever_runs() {
        assert_eq!(Look::of(true, 0), Look::Locked);
        assert_eq!(Look::of(true, 2), Look::Locked);
        assert_eq!(Look::of(false, 0), Look::Idle);
        assert_eq!(Look::of(false, 1), Look::Active);
    }
}
