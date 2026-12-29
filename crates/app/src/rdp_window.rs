//! A built-in RDP session in a window of its own. The session stays the tab's: only the picture
//! and the input move. Windows are made here only, with the protections of the main one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;
use tauri::ipc::{Channel, Invoke, InvokeBody, InvokeResponseBody};
use tauri::{Manager, Runtime, State, WebviewUrl, WebviewWindowBuilder};

use crate::sessions::{Area, RdpWin, Sessions, Win, no_session};
use crate::store::Store;

/// What a desktop's window may call, and only about its own session. Capabilities do not cover
/// the app's own commands, so this list is the only limit.
const ALLOWED: &[&str] = &[
    "rdp_window_attach",
    "rdp_window_close",
    "rdp_window_scaling",
    "vault_activity",
    "session_ack",
    "session_resize",
    "rdp_input",
    "rdp_combo",
    "rdp_quality",
    "rdp_visible",
    "rdp_keygrab",
    "rdp_clipboard_sync",
    "rdp_save_files",
    "rdp_clip_files",
    "rdp_security_key",
    "minimized_events",
];

/// The only window of a session or the primary monitor's: `rdp-<id>`; another monitor's:
/// `rdp-<id>-<index>`.
fn label(id: u64, index: usize) -> String {
    match index {
        0 => format!("rdp-{id}"),
        _ => format!("rdp-{id}-{index}"),
    }
}

fn parse(label_of: &str) -> Option<(u64, usize)> {
    let rest = label_of.strip_prefix("rdp-")?;
    let (id, index) = rest.split_once('-').unwrap_or((rest, "0"));
    let (id, index) = (id.parse().ok()?, index.parse().ok()?);
    // One spelling per window.
    (label(id, index) == label_of).then_some((id, index))
}

/// The session of the window `label`.
pub fn window_id(label: &str) -> Option<u64> {
    parse(label).map(|(id, _)| id)
}

/// The windows of session `id`.
fn windows_of<R: Runtime>(app: &tauri::AppHandle<R>, id: u64) -> Vec<tauri::WebviewWindow<R>> {
    app.webview_windows()
        .into_iter()
        .filter(|(label, _)| window_id(label) == Some(id))
        .map(|(_, window)| window)
        .collect()
}

/// A monitor of this computer, in its pixels.
#[derive(Clone, Copy, Debug)]
struct Screen {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale: f64,
}

/// One monitor window: which of the given monitors it fills, what the server is told about it,
/// and its part of the desktop.
#[derive(Debug)]
struct Part {
    screen: usize,
    monitor: rdp_proto::Monitor,
    area: Area,
}

/// The largest desktop side a server takes.
const MAX_SIDE: i32 = crate::rdp::MAX_SIDE as i32;

/// The desktop over `screens`, the primary one (`primary`) first and at 0,0 for the server.
/// Edges are rounded down to even numbers (a server takes no odd width): a shared edge stays
/// shared. With different scalings the pixel places do not fit together, so then the monitors
/// go in a row, left to right.
fn layout(screens: &[Screen], primary: usize) -> Result<Vec<Part>, String> {
    if screens.len() < 2 {
        return Err(trs!(
            "Ten komputer ma tylko jeden monitor.",
            "This computer has only one monitor."
        )
        .into());
    }
    if screens.len() > rdp_proto::MAX_MONITORS {
        return Err(trs!("Za dużo monitorów.", "Too many monitors.").into());
    }
    let even = |v: i32| v & !1;
    // left, top, right, bottom.
    let mut rects: Vec<[i32; 4]> = screens
        .iter()
        .map(|s| {
            let (w, h) = (s.width.min(1 << 20) as i32, s.height.min(1 << 20) as i32);
            [even(s.x), even(s.y), even(s.x + w), even(s.y + h)]
        })
        .collect();
    let overlap =
        |a: &[i32; 4], b: &[i32; 4]| a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
    let mixed = screens.iter().any(|s| s.scale != screens[0].scale)
        || rects
            .iter()
            .enumerate()
            .any(|(i, a)| rects[i + 1..].iter().any(|b| overlap(a, b)));
    if mixed {
        let mut order: Vec<usize> = (0..screens.len()).collect();
        order.sort_by_key(|&i| (screens[i].x, screens[i].y));
        let mut left = 0;
        for i in order {
            let [l, t, r, b] = rects[i];
            rects[i] = [left, 0, left + (r - l), b - t];
            left += r - l;
        }
    }
    let min = |k: usize| rects.iter().map(|r| r[k]).min().unwrap_or(0);
    let max = |k: usize| rects.iter().map(|r| r[k]).max().unwrap_or(0);
    let (left, top) = (min(0), min(1));
    let (width, height) = (max(2) - left, max(3) - top);
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(tr!(
            "Monitory razem mają {width}×{height} px, a pulpit może mieć najwyżej 8192×8192 px.",
            "The monitors together are {width}×{height} px, and a desktop can be at most 8192×8192 px."
        ));
    }
    let primary = primary.min(screens.len() - 1);
    let origin = rects[primary];
    let mut order: Vec<usize> = (0..screens.len()).collect();
    order.sort_by_key(|&i| i != primary);
    Ok(order
        .into_iter()
        .map(|i| {
            let [l, t, r, b] = rects[i];
            // Within 0..=8192 (checked above).
            let (w, h) = ((r - l) as u16, (b - t) as u16);
            Part {
                screen: i,
                monitor: rdp_proto::Monitor {
                    left: l - origin[0],
                    top: t - origin[1],
                    width: w,
                    height: h,
                    scale: (screens[i].scale * 100.0).round().clamp(100.0, 500.0) as u32,
                    primary: i == primary,
                },
                area: Area {
                    x: (l - left) as u16,
                    y: (t - top) as u16,
                    w,
                    h,
                },
            }
        })
        .collect())
}

fn allowed(window: &str, command: &str, args: &InvokeBody) -> bool {
    let (Some(own), InvokeBody::Json(args)) = (window_id(window), args) else {
        return false;
    };
    ALLOWED.contains(&command)
        && args
            .get("id")
            .is_none_or(|id| id.is_null() || id.as_u64() == Some(own))
}

/// `commands` for the main window; any other gets [`ALLOWED`].
pub fn guarded_commands<R: Runtime>(
    commands: impl Fn(Invoke<R>) -> bool + Send + Sync + 'static,
) -> impl Fn(Invoke<R>) -> bool + Send + Sync + 'static {
    move |invoke| {
        let message = &invoke.message;
        let window = message.webview_ref().label();
        if window != "main" && !allowed(window, message.command(), message.payload()) {
            invoke.resolver.reject(trs!(
                "To okno nie ma do tego dostępu.",
                "This window has no access to this."
            ));
            return true;
        }
        commands(invoke)
    }
}

/// What every window of the app has: no `window.open` or target=_blank (WebView2 would open its
/// own browser window), and no WebView2 "Suggestions", which would keep what is typed in fields
/// (a password shown as text included) and ignores autocomplete=off. Password autosave is off by
/// default in WebView2 and wry never turns it on. Nor WebView2's own keys (F5, Ctrl+R: a
/// reload closes every session); the menu with "Reload" is the page's to block (`main.ts`).
pub fn harden<'a, R: Runtime, M: Manager<R>>(
    window: WebviewWindowBuilder<'a, R, M>,
) -> WebviewWindowBuilder<'a, R, M> {
    window
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .general_autofill_enabled(false)
        .browser_accelerator_keys(false)
}

/// Each window's channel for `minimized` and what it last got, by label.
#[derive(Default)]
pub struct Minimized(Mutex<HashMap<String, (Channel<bool>, bool)>>);

impl Minimized {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (Channel<bool>, bool)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends `now` to the window `label` alone, and only on a change.
    fn tell(&self, label: &str, now: bool) {
        if let Some((to, said)) = self.lock().get_mut(label)
            && *said != now
        {
            *said = now;
            let _ = to.send(now);
        }
    }
}

/// The window's page hears on `events` whether it is minimized: now, if it is, and on every
/// change. Which window is the caller's label, never the page's word.
#[tauri::command]
pub fn minimized_events<R: Runtime>(
    webview: tauri::Webview<R>,
    told: State<'_, Minimized>,
    events: Channel<bool>,
) {
    told.lock()
        .insert(webview.label().to_owned(), (events, false));
    minimized_now(&webview.window());
}

/// For every window of the app.
pub fn tell_minimized<R: Runtime>(window: &tauri::Window<R>, event: &tauri::WindowEvent) {
    use tauri::WindowEvent as E;
    match event {
        // Linux and Windows resize on both; macOS only moves the focus.
        E::Resized(_) | E::Focused(_) => minimized_now(window),
        E::Destroyed => {
            if let Some(told) = window.try_state::<Minimized>() {
                told.lock().remove(window.label());
            }
        }
        _ => {}
    }
    // macOS: the focus goes before the window is in the Dock, so look again after the animation.
    #[cfg(target_os = "macos")]
    if let E::Focused(_) = event {
        let window = window.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(1));
            minimized_now(&window);
        });
    }
}

fn minimized_now<R: Runtime>(window: &tauri::Window<R>) {
    if let (Ok(now), Some(told)) = (window.is_minimized(), window.try_state::<Minimized>()) {
        told.tell(window.label(), now);
    }
}

/// Where a monitor's window goes: the system's number of the monitor and its place.
type Place = (i32, tauri::PhysicalPosition<i32>);

/// Full screen on that monitor.
fn fill<R: Runtime>(window: &tauri::WebviewWindow<R>, (number, at): Place) {
    // GTK picks the monitor itself; a Wayland compositor does not let a window be moved.
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::GtkWindowExt as _;
        let _ = at;
        let own = window.clone();
        let _ = window.run_on_main_thread(move || {
            if let Ok(gtk) = own.gtk_window()
                && let Some(screen) = gtk.screen()
            {
                gtk.fullscreen_on_monitor(&screen, number);
            }
        });
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = number;
        let _ = window.set_position(at);
        let _ = window.set_fullscreen(true);
    }
}

/// What the session does with its windows. They are looked up by label each time: it is made
/// before them, as a page may attach while the next window is still being built.
fn control<R: Runtime>(app: tauri::AppHandle<R>, id: u64, places: Vec<Option<Place>>) -> RdpWin {
    Arc::new(move |what| {
        for (index, place) in places.iter().enumerate() {
            let Some(window) = app.get_webview_window(&label(id, index)) else {
                continue;
            };
            // Setters only: a getter waits for the main thread, and this runs under a lock.
            let _ = match what {
                Win::Show => {
                    let shown = window.show();
                    if let Some(place) = place {
                        fill(&window, *place);
                    }
                    shown
                }
                Win::Hide => window.hide(),
                Win::Close => window.destroy(),
            };
        }
    })
}

/// Makes the window `index` of session `id`, hidden, with the protections of the main one.
fn build<R: Runtime>(
    app: &tauri::AppHandle<R>,
    (id, index): (u64, usize),
    info: &Value,
    own: &RdpWin,
) -> Result<(), String> {
    let title = info["title"].as_str().unwrap_or("Mugs");
    let host = host_of(info);
    // Hidden until the session knows it: a lock meanwhile must not leave it on screen.
    let window = harden(WebviewWindowBuilder::new(
        app,
        label(id, index),
        WebviewUrl::App("index.html".into()),
    ))
    .title(title)
    .inner_size(1280.0, 800.0)
    .visible(false)
    // It takes no files: without this the page would be told the paths dragged over it.
    .disable_drag_drop_handler()
    .build()
    .map_err(|e| {
        tr!(
            "Nie udało się otworzyć okna: {e}",
            "Could not open the window: {e}"
        )
    })?;
    let (handle, own) = (app.clone(), own.clone());
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::Destroyed = event {
            let store = handle.state::<Store>();
            let scaling = host.and_then(|h| crate::file::Config::load(&store.data).rdp_scaling(h));
            handle.state::<Sessions>().window_closed(id, &own, scaling);
        }
    });
    Ok(())
}

/// Opens (or brings to the front) the window of session `id`. Async: WebView2 deadlocks when a
/// window is made in a sync command.
#[tauri::command]
pub async fn rdp_window_open<R: Runtime>(
    app: tauri::AppHandle<R>,
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    id: u64,
) -> Result<(), String> {
    store.require_unlocked()?;
    let info = sessions.window_info(id)?;
    if let Some(open) = windows_of(&app, id).first() {
        return open.set_focus().map_err(|e| e.to_string());
    }
    let own = control(app.clone(), id, vec![None]);
    open_windows(&app, &sessions, id, &info, &own, &[])
}

/// Registers the windows, builds them and shows them; none stays if one cannot be made.
fn open_windows<R: Runtime>(
    app: &tauri::AppHandle<R>,
    sessions: &Sessions,
    id: u64,
    info: &Value,
    own: &RdpWin,
    areas: &[Area],
) -> Result<(), String> {
    sessions.set_window(id, own.clone(), areas)?;
    for index in 0..areas.len().max(1) {
        if let Err(e) = build(app, (id, index), info, own) {
            own(Win::Close);
            sessions.window_closed(id, own, None);
            return Err(e);
        }
    }
    // Shown now that they are there (and closed if the session ended meanwhile).
    let shown = sessions.set_window(id, own.clone(), areas);
    if shown.is_err() {
        own(Win::Close);
    }
    shown
}

/// This computer's monitors (in the system's order) and which one is the primary.
fn screens<R: Runtime>(app: &tauri::AppHandle<R>) -> (Vec<Screen>, usize) {
    let screen = |m: &tauri::Monitor| Screen {
        x: m.position().x,
        y: m.position().y,
        width: m.size().width,
        height: m.size().height,
        scale: m.scale_factor(),
    };
    let all: Vec<Screen> = app
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .map(screen)
        .collect();
    let at = |x, y| all.iter().position(|s| (s.x, s.y) == (x, y));
    // Wayland names no primary monitor: the one at 0,0, else the first.
    let primary = app
        .primary_monitor()
        .ok()
        .flatten()
        .and_then(|m| at(m.position().x, m.position().y))
        .or_else(|| at(0, 0))
        .unwrap_or(0);
    (all, primary)
}

/// Whether this computer has several monitors, so a desktop can take all of them.
#[tauri::command]
pub async fn rdp_monitors<R: Runtime>(
    app: tauri::AppHandle<R>,
    store: State<'_, Store>,
) -> Result<bool, String> {
    store.require_unlocked()?;
    Ok(app.available_monitors().is_ok_and(|m| m.len() > 1))
}

/// The desktop of session `id` over every monitor: a full screen window on each, all of one
/// session.
#[tauri::command]
pub async fn rdp_monitors_open<R: Runtime>(
    app: tauri::AppHandle<R>,
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    id: u64,
) -> Result<(), String> {
    store.require_unlocked()?;
    let info = sessions.window_info(id)?;
    if !windows_of(&app, id).is_empty() {
        return Err(trs!(
            "Ten pulpit ma już swoje okno.",
            "This desktop has a window already."
        )
        .into());
    }
    let (screens, primary) = screens(&app);
    let parts = layout(&screens, primary)?;
    let places = parts
        .iter()
        .map(|p| {
            let s = screens[p.screen];
            Some((p.screen as i32, tauri::PhysicalPosition::new(s.x, s.y)))
        })
        .collect();
    let areas: Vec<Area> = parts.iter().map(|p| p.area).collect();
    let own = control(app.clone(), id, places);
    open_windows(&app, &sessions, id, &info, &own, &areas)?;
    sessions.monitors(id, parts.into_iter().map(|p| p.monitor).collect())
}

fn host_of(info: &Value) -> Option<uuid::Uuid> {
    info["host"].as_str()?.parse().ok()
}

/// Called by the window itself: its session's output goes to `output`. Which session is the
/// window's label, never the page's word.
#[tauri::command]
pub fn rdp_window_attach<R: Runtime>(
    webview: tauri::Webview<R>,
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    output: Channel<InvokeResponseBody>,
) -> Result<Value, String> {
    store.require_unlocked()?;
    let (id, index) = parse(webview.label()).ok_or_else(no_session)?;
    let mut info = sessions.attach(id, index, output)?;
    let config = crate::file::Config::load(&store.data);
    info["id"] = id.into();
    info["rdpScaling"] = host_of(&info).and_then(|h| config.rdp_scaling(h)).into();
    info["filesClipboard"] = config.rdp_files_clipboard.into();
    // shortcut: as of the attach (the window shows them; every save checks the current ones).
    let limits = config.rdp_limits();
    info["maxFileGb"] = (limits.file >> 30).into();
    info["maxTotalGb"] = (limits.total >> 30).into();
    Ok(info)
}

/// The window's own `settings_rdp_scaling`: only for the host of its session.
#[tauri::command]
pub fn rdp_window_scaling<R: Runtime>(
    webview: tauri::Webview<R>,
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    mode: String,
) -> Result<(), String> {
    let id = window_id(webview.label()).ok_or_else(no_session)?;
    let host = host_of(&sessions.window_info(id)?).ok_or_else(no_session)?;
    crate::file::settings_rdp_scaling(store, host, mode)
}

/// Back to the tab: closes the windows of session `id`.
#[tauri::command]
pub fn rdp_window_close<R: Runtime>(app: tauri::AppHandle<R>, id: u64) -> Result<(), String> {
    for window in windows_of(&app, id) {
        // One destroyed closes the others too.
        window.destroy().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimized_goes_to_its_window_on_a_change_only() {
        let got = Arc::new(Mutex::new(Vec::new()));
        let seen = got.clone();
        let channel = Channel::new(move |body| {
            seen.lock()
                .unwrap()
                .push(body.deserialize::<bool>().unwrap());
            Ok(())
        });
        let told = Minimized::default();
        told.lock().insert("main".into(), (channel, false));
        told.tell("main", false);
        told.tell("main", true);
        told.tell("rdp-1", false);
        told.tell("main", true);
        told.tell("main", false);
        assert_eq!(*got.lock().unwrap(), [true, false]);
    }

    fn screen(x: i32, y: i32, width: u32, height: u32, scale: f64) -> Screen {
        Screen {
            x,
            y,
            width,
            height,
            scale,
        }
    }

    /// Which monitor, where the server has it, where it is in the picture, its size.
    type Placed = (usize, (i32, i32), (u16, u16), (u16, u16));

    fn places(parts: &[Part]) -> Vec<Placed> {
        parts
            .iter()
            .map(|p| {
                let (m, a) = (p.monitor, p.area);
                (p.screen, (m.left, m.top), (a.x, a.y), (a.w, a.h))
            })
            .collect()
    }

    #[test]
    fn monitors_go_into_one_desktop_around_the_primary_one() {
        // The second is left of the primary and lower.
        let two = [
            screen(0, 120, 1280, 1024, 1.0),
            screen(1280, 0, 1920, 1080, 1.0),
        ];
        let parts = layout(&two, 1).unwrap();
        assert_eq!(
            places(&parts),
            [
                (1, (0, 0), (1280, 0), (1920, 1080)),
                (0, (-1280, 120), (0, 120), (1280, 1024)),
            ]
        );
        assert!(parts[0].monitor.primary && !parts[1].monitor.primary);
        // An odd edge moves for both monitors that share it.
        let odd = [
            screen(0, 0, 1367, 768, 1.0),
            screen(1367, 0, 1367, 768, 1.0),
        ];
        let parts = layout(&odd, 0).unwrap();
        assert_eq!(
            places(&parts),
            [
                (0, (0, 0), (0, 0), (1366, 768)),
                (1, (1366, 0), (1366, 0), (1368, 768)),
            ]
        );
    }

    #[test]
    fn monitors_of_different_scalings_go_in_a_row() {
        let mixed = [
            screen(3840, 0, 3840, 2160, 2.0),
            screen(0, 0, 1920, 1080, 1.0),
        ];
        let parts = layout(&mixed, 1).unwrap();
        assert_eq!(
            places(&parts),
            [
                (1, (0, 0), (0, 0), (1920, 1080)),
                (0, (1920, 0), (1920, 0), (3840, 2160)),
            ]
        );
        assert_eq!(parts[1].monitor.scale, 200);
    }

    #[test]
    fn too_large_a_desktop_and_one_monitor_are_refused() {
        let wide = [
            screen(0, 0, 5120, 1440, 1.0),
            screen(5120, 0, 5120, 1440, 1.0),
        ];
        assert!(layout(&wide, 0).unwrap_err().contains("10240×1440"));
        assert!(layout(&wide[..1], 0).is_err());
    }

    #[test]
    fn a_window_label_names_its_session_and_monitor_one_way() {
        assert_eq!(parse("rdp-7"), Some((7, 0)));
        assert_eq!(parse("rdp-7-2"), Some((7, 2)));
        for bad in ["rdp-7-0", "rdp-07", "rdp-+7", "rdp-7-2-1", "rdp-", "main"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
