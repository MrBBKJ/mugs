//! The main window's size and whether it was maximized (`<data>/window.json`). The position
//! is left to the system: a monitor that is gone cannot strand the window.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use tauri::utils::config::WindowConfig;
use tauri::{Manager, Runtime};

const FILE: &str = "window.json";

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct State {
    /// Logical pixels, of the window when not maximized.
    width: f64,
    height: f64,
    maximized: bool,
}

pub struct Tracker(Mutex<State>);

/// Gives `window` the saved size, no larger than the largest of `monitors` (logical pixels).
pub fn restore(dir: &Path, window: &mut WindowConfig, monitors: &[(f64, f64)]) -> Tracker {
    let saved = std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<State>(&b).ok());
    if let Some(s) = saved {
        let largest = monitors
            .iter()
            .fold((0f64, 0f64), |a, m| (a.0.max(m.0), a.1.max(m.1)));
        let fit = |v: f64, min: Option<f64>, max: f64| {
            let max = if max > 0.0 { max } else { f64::MAX };
            // Not `clamp`: a monitor smaller than the minimum must not panic.
            v.min(max).max(min.unwrap_or(1.0))
        };
        window.width = fit(s.width, window.min_width, largest.0);
        window.height = fit(s.height, window.min_height, largest.1);
        window.maximized = s.maximized;
    }
    Tracker(Mutex::new(State {
        width: window.width,
        height: window.height,
        maximized: window.maximized,
    }))
}

/// Call on every resize of the main window.
pub fn track<R: Runtime>(window: &tauri::WebviewWindow<R>) {
    if window.is_minimized().unwrap_or(true) || window.is_fullscreen().unwrap_or(true) {
        return;
    }
    let Some(tracker) = window.try_state::<Tracker>() else {
        return;
    };
    let mut state = tracker.0.lock().unwrap_or_else(PoisonError::into_inner);
    state.maximized = window.is_maximized().unwrap_or(false);
    // shortcut: a resize and a maximize with no event between keep the size before them.
    if !state.maximized
        && let Some((width, height)) = size(window)
    {
        state.width = width;
        state.height = height;
    }
}

/// On Linux GTK's own size: Tauri's includes the header bar on Wayland, and the window would
/// grow at every start.
#[cfg(target_os = "linux")]
fn size<R: Runtime>(window: &tauri::WebviewWindow<R>) -> Option<(f64, f64)> {
    use gtk::prelude::GtkWindowExt as _;
    let (width, height) = window.gtk_window().ok()?.size();
    Some((width.into(), height.into()))
}

#[cfg(not(target_os = "linux"))]
fn size<R: Runtime>(window: &tauri::WebviewWindow<R>) -> Option<(f64, f64)> {
    let size = window
        .inner_size()
        .ok()?
        .to_logical(window.scale_factor().ok()?);
    Some((size.width, size.height))
}

pub fn save<R: Runtime>(app: &impl Manager<R>, dir: &Path) {
    if let Some(tracker) = app.try_state::<Tracker>() {
        let state = *tracker.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(json) = serde_json::to_vec(&state) {
            let _ = std::fs::write(dir.join(FILE), json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_size_is_restored_and_fitted_to_the_monitors() {
        let dir = tempfile::tempdir().unwrap();
        let config = || WindowConfig {
            width: 1280.0,
            height: 800.0,
            min_width: Some(800.0),
            min_height: Some(500.0),
            ..Default::default()
        };
        let restored = |json: &str, monitors: &[(f64, f64)]| {
            std::fs::write(dir.path().join(FILE), json).unwrap();
            let mut w = config();
            restore(dir.path(), &mut w, monitors);
            (w.width, w.height, w.maximized)
        };
        let big = r#"{"width":3000,"height":1900,"maximized":true}"#;
        assert_eq!(restored(big, &[(3840.0, 2160.0)]), (3000.0, 1900.0, true));
        // The big monitor is gone.
        assert_eq!(restored(big, &[(1920.0, 1080.0)]), (1920.0, 1080.0, true));
        assert_eq!(restored(big, &[]), (3000.0, 1900.0, true));
        assert_eq!(restored(big, &[(640.0, 480.0)]), (800.0, 500.0, true));
        assert_eq!(restored("junk", &[]), (1280.0, 800.0, false));
    }
}
