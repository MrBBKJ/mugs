//! Windows' own RDP client in the tab (`mstsc::embed`): the controls live on the UI thread
//! (COM), so they are kept in a thread-local map there and reached by a handle.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use mstsc::embed::{Desktop, Rect, Settings};
use tauri::{Manager as _, Runtime};
use tokio::sync::oneshot;

thread_local! {
    static OPEN: RefCell<HashMap<u64, Desktop>> = RefCell::default();
}

static NEXT: AtomicU64 = AtomicU64::new(1);

/// The app window, kept by the first control: a lock hides the controls through it.
static HOST: OnceLock<Host> = OnceLock::new();

type Job = Box<dyn FnOnce() + Send>;

/// The app window: runs jobs on its UI thread; `parent` is its native handle (0 elsewhere).
#[derive(Clone)]
pub struct Host {
    run: Arc<dyn Fn(Job) -> Result<(), String> + Send + Sync>,
    parent: isize,
    /// Gives the keyboard back to the page (on the UI thread): a hidden control keeps it.
    focus_page: Arc<dyn Fn() + Send + Sync>,
}

impl Host {
    pub fn of<R: Runtime>(window: &tauri::Window<R>) -> Host {
        #[cfg(windows)]
        let parent = window.hwnd().map_or(0, |h| h.0 as isize);
        #[cfg(not(windows))]
        let parent = 0;
        let w = window.clone();
        let page = window.clone();
        Host {
            run: Arc::new(move |job| w.run_on_main_thread(job).map_err(|e| e.to_string())),
            parent,
            focus_page: Arc::new(move || {
                for webview in page.webviews() {
                    let _ = webview.set_focus();
                }
            }),
        }
    }
}

/// Starts the control; returns its handle, a sender that ends it (also when dropped) and a
/// receiver with the reason once it has ended.
pub async fn open(
    host: &Host,
    settings: Settings,
) -> Result<(u64, oneshot::Sender<()>, oneshot::Receiver<String>), String> {
    if !cfg!(windows) || host.parent == 0 {
        return Err(trs!(
            "Klient RDP Windows w karcie działa tylko na Windows. \
             Wybierz w ustawieniach hosta klienta wbudowanego.",
            "The Windows RDP client in a tab only works on Windows. \
             Choose the built-in client in the host's settings."
        )
        .into());
    }
    let _ = HOST.set(host.clone());
    let handle = NEXT.fetch_add(1, Ordering::Relaxed);
    let parent = host.parent;
    // The closer exists before the control: a connect cancelled or locked while it is being
    // made drops `kill_tx`, and the control (queued after its creation) is removed.
    let (kill_tx, kill_rx) = oneshot::channel::<()>();
    let run = host.run.clone();
    tauri::async_runtime::spawn(async move {
        // A send or a dropped sender: either way the session is over.
        let _ = kill_rx.await;
        let _ = run(Box::new(move || close(handle)));
    });
    let (ended_tx, ended_rx) = oneshot::channel();
    let (made_tx, made_rx) = oneshot::channel();
    (host.run)(Box::new(move || {
        let ended = Box::new(move |reason: String| {
            let _ = ended_tx.send(reason);
        });
        // Handles are never reused, so nothing is replaced.
        let made = Desktop::open(parent, settings, ended).map(|d| {
            OPEN.with_borrow_mut(|m| m.insert(handle, d));
        });
        let _ = made_tx.send(made);
    }))?;
    made_rx.await.map_err(|_| {
        trs!(
            "Okno programu zostało zamknięte.",
            "The program window was closed."
        )
        .to_string()
    })??;
    Ok((handle, kill_tx, ended_rx))
}

fn close(handle: u64) {
    // Dropped at the end, outside the borrow: disconnecting runs the control's events.
    let _desktop = OPEN.with_borrow_mut(|m| m.remove(&handle));
}

/// The hosts file was locked: every control is hidden and the keyboard goes back to the page
/// (sessions go on behind the lock screen, out of reach of the keyboard). The page hides them
/// too, but only while its script runs; this does not depend on it.
pub fn hide_all() {
    let Some(host) = HOST.get() else { return };
    let focus_page = host.focus_page.clone();
    let _ = (host.run)(Box::new(move || {
        let any = OPEN.with_borrow(|m| {
            m.values().for_each(|d| d.place(None));
            !m.is_empty()
        });
        if any {
            focus_page();
        }
    }));
}

/// Puts the desktop of `handle` over the tab (`rect` in physical pixels of the window's
/// client area) or hides it (`None`: tab hidden, a menu or dialog open). `desktop` asks the
/// server for that size and scale. `focus` gives it the keyboard. Unknown handles: ignored.
/// While the hosts file is locked nothing is shown (checked when the job runs on the UI
/// thread, after any hiding a lock queued before it).
#[tauri::command]
pub fn rdp_embed_place<R: Runtime>(
    window: tauri::Window<R>,
    handle: u64,
    rect: Option<[i32; 4]>,
    desktop: Option<[u32; 3]>,
    focus: Option<bool>,
) {
    let app = window.app_handle().clone();
    // shortcut: takes the store mutex on the UI thread per placement (a save holding it, e.g.
    // to a slow network share, stalls the window that long); a lock flag kept by lock and
    // unlock in `store.rs` would avoid it.
    let _ = window.run_on_main_thread(move || {
        let locked = app
            .state::<crate::store::Store>()
            .require_unlocked()
            .is_err();
        let rect = rect.filter(|_| !locked);
        OPEN.with_borrow(|m| {
            let Some(d) = m.get(&handle) else { return };
            d.place(rect.map(|[x, y, width, height]| Rect {
                x,
                y,
                width,
                height,
            }));
            if let Some([w, h, scale]) = desktop {
                d.resize(w, h, scale);
            }
            if focus == Some(true) && rect.is_some() {
                d.focus();
            }
        });
    });
}
