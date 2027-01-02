//! Tauri layer: sessions, flow control, file lock and settings.

// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
extern crate lang;

mod addons;
mod approvals;
mod charsets;
mod codec;
#[cfg(target_os = "linux")]
mod desktop_entry;
mod diagnostics;
mod embed;
mod export;
mod file;
mod fonts;
mod import;
mod known_keys;
mod launch;
mod migrate;
mod os_clipboard;
mod proxmox;
mod rdp;
mod rdp_files;
mod rdp_import;
mod rdp_window;
mod security_key;
mod sessions;
mod sftp;
mod shared_folders;
mod ssh_keys;
mod status;
mod store;
mod tray;
mod updates;
mod vnc;
mod window_state;
mod yubikey;

/// Small freed blocks are wiped (crate `wipe`).
#[global_allocator]
static ALLOC: wipe::Wiping = wipe::Wiping(std::alloc::System);

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use tauri::Manager;

#[tauri::command]
fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The UI's language ("pl" or "en") for the messages made here and in the RDP process.
#[tauri::command]
fn set_language(lang: String) {
    lang::set(&lang);
}

/// How the main window looks now; asked by the title bar the page draws, also when locked.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct WindowChrome {
    /// Without the system's title bar (macOS: its buttons over the page's).
    custom: bool,
    os: &'static str,
    /// The saved setting, which on Linux applies from the next start.
    system_titlebar: bool,
}

#[tauri::command]
fn window_chrome<R: tauri::Runtime>(
    window: tauri::Window<R>,
    store: tauri::State<'_, store::Store>,
) -> WindowChrome {
    WindowChrome {
        custom: cfg!(target_os = "macos") || !window.is_decorated().unwrap_or(true),
        os: std::env::consts::OS,
        system_titlebar: file::Config::load(&store.data).system_titlebar,
    }
}

/// Whether the main window gets the system's frame. macOS always does: its bar lies over the
/// page (`titleBarStyle` in tauri.conf.json).
fn system_frame(config: &file::Config) -> bool {
    cfg!(target_os = "macos") || (cfg!(target_os = "linux") && config.system_titlebar)
}

/// A server ringing without end must not flood the system with attention requests.
fn attention_due(last: &mut Option<Instant>, now: Instant) -> bool {
    let due = last.is_none_or(|l| now.duration_since(l) >= Duration::from_secs(3));
    if due {
        *last = Some(now);
    }
    due
}

/// A bell or a session gone quiet: flashes the taskbar entry, only when the window is not in front.
#[tauri::command]
fn window_attention<R: tauri::Runtime>(window: tauri::Window<R>) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if !window.is_focused().unwrap_or(true)
        && attention_due(
            &mut LAST.lock().unwrap_or_else(PoisonError::into_inner),
            Instant::now(),
        )
    {
        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
}

/// A session ended or waits for the user: a system notification (and the taskbar flash), only
/// when the window is not in front. Called from here, so the page gets no notification rights.
#[tauri::command]
fn window_notify<R: tauri::Runtime>(window: tauri::Window<R>, title: String, body: String) {
    if !window.is_focused().unwrap_or(true) {
        show_notification(&window, title, body);
    }
}

/// The test button in Settings: shown with the window in front, so the text is fixed here.
#[tauri::command]
fn window_notify_test<R: tauri::Runtime>(window: tauri::Window<R>) {
    let body = trs!("Powiadomienia działają.", "Notifications work.");
    show_notification(&window, "Mugs".into(), body.into());
}

fn show_notification<R: tauri::Runtime>(window: &tauri::Window<R>, title: String, body: String) {
    let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
    let short = |s: String| s.chars().take(200).collect::<String>();
    let mut notification = notify_rust::Notification::new();
    notification
        .summary(&short(title))
        .body(&short(body))
        .auto_icon();
    // The installed program's id (its shortcut carries it); a build in target/ has none, and
    // Windows shows no toast for an unknown one.
    #[cfg(windows)]
    if let Ok(exe) = tauri::utils::platform::current_exe()
        && let Some(dir) = exe.parent()
        && !(dir.ends_with("target/debug") || dir.ends_with("target/release"))
    {
        notification.app_id(&window.config().identifier);
    }
    #[cfg(target_os = "macos")]
    let _ = notify_rust::set_application(if tauri::is_dev() {
        "com.apple.Terminal"
    } else {
        &window.config().identifier
    });
    // Sending blocks, and commands run on the UI thread.
    tauri::async_runtime::spawn_blocking(move || {
        let _sent = notification.show();
        #[cfg(all(unix, not(target_os = "macos")))]
        if let Ok(handle) = _sent {
            keep(handle);
        }
    });
}

/// GNOME closes a notification once the D-Bus connection that sent it is gone, and each handle
/// owns one.
/// shortcut: only the last 8 stay open, older ones close; share one connection if that matters.
#[cfg(all(unix, not(target_os = "macos")))]
fn keep(handle: notify_rust::NotificationHandle) {
    use std::collections::VecDeque;
    static SHOWN: Mutex<VecDeque<notify_rust::NotificationHandle>> = Mutex::new(VecDeque::new());
    let mut shown = SHOWN.lock().unwrap_or_else(PoisonError::into_inner);
    shown.push_back(handle);
    if shown.len() > 8 {
        shown.pop_front();
    }
}

/// Only the app's own pages may load in the webview. Stops e.g. an HTML file dropped
/// on the window from replacing the UI with a look-alike password prompt.
fn is_app_url(url: &tauri::Url, dev_url: Option<&tauri::Url>) -> bool {
    match url.scheme() {
        // Only the scheme the app loads from here (`useHttpsScheme` would need "https").
        "tauri" if !cfg!(windows) => url.host_str() == Some("localhost"),
        "http" if cfg!(windows) && url.host_str() == Some("tauri.localhost") => {
            url.port().is_none() // default port only
        }
        "http" if cfg!(debug_assertions) => dev_url.is_some_and(|d| d.origin() == url.origin()),
        "about" => url.as_str() == "about:blank",
        _ => false,
    }
}

/// A page loaded anew (F5 in WebView2, a renderer crash) has no tabs: the sessions it showed
/// would go on unseen, with their forwards and RDP processes. Only the main page has tabs.
fn page_started(window: &str, sessions: &sessions::Sessions) {
    if window == "main" {
        sessions.close_all();
    }
}

/// Every command of the app; which page may call which is in [`rdp_window::guarded_commands`].
fn commands<R: tauri::Runtime>() -> impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        app_version,
        diagnostics::diagnostics_report,
        set_language,
        launch::launch_next,
        launch::launch_watch,
        window_attention,
        window_chrome,
        window_notify,
        window_notify_test,
        store::vault_status,
        store::vault_create,
        store::vault_unlock,
        store::vault_lock,
        store::tree,
        store::node_details,
        store::inherited_for_new,
        store::node_save,
        store::defaults_get,
        store::defaults_save,
        store::defaults_set_rdp_backend,
        store::node_save_login,
        store::node_delete,
        store::node_move,
        store::node_sort,
        store::node_duplicate,
        proxmox::proxmox_settings,
        proxmox::proxmox_settings_save,
        proxmox::proxmox_vms,
        proxmox::proxmox_addresses,
        proxmox::console::proxmox_console,
        proxmox::proxmox_power,
        fonts::system_fonts,
        fonts::font_faces,
        fonts::font_face_data,
        sessions::pick_ssh_key,
        sessions::pick_ssh_cert,
        sessions::ssh_cert_status,
        ssh_keys::settings_ssh_default_key,
        ssh_keys::settings_ssh_default_key_set,
        sessions::session_open,
        sessions::session_answer,
        sessions::session_open_local,
        store::quick_host,
        sessions::serial_ports,
        sessions::session_write,
        sessions::tunnels_list,
        sessions::tunnel_set,
        sessions::session_send_shown,
        sessions::session_as_sent,
        sessions::clipboard_text,
        sessions::clipboard_set,
        sessions::session_resize,
        sessions::session_ack,
        sessions::session_close,
        sessions::session_cancel,
        known_keys::known_keys_list,
        known_keys::known_keys_remove,
        known_keys::host_ca_add,
        yubikey::yubikey_list,
        yubikey::yubikey_add,
        yubikey::yubikey_remove,
        yubikey::vault_unlock_yubikey,
        file::vault_copies,
        file::vault_restore,
        file::vault_backups,
        file::vault_restore_backup,
        sessions::session_log,
        store::keymaps_get,
        store::keymap_save,
        store::keymap_delete,
        store::snippets_get,
        store::snippet_save,
        store::snippet_delete,
        store::snippet_approve,
        store::connection_notes_get,
        store::connection_note_add,
        store::connection_note_delete,
        import::import_pick,
        import::import_preview,
        import::import_apply,
        export::export_save,
        sftp::sftp_list,
        sftp::sftp_mkdir,
        sftp::sftp_rename,
        sftp::sftp_remove,
        sftp::sftp_cwd,
        sftp::sftp_pick_download,
        sftp::sftp_download,
        sftp::sftp_pick_upload,
        sftp::sftp_upload,
        sftp::sftp_take_drop,
        sftp::sftp_offer,
        sftp::sftp_chunk,
        sftp::sftp_forget,
        sftp::sftp_cancel,
        store::session_look,
        sessions::rdp_input,
        sessions::vnc_input,
        sessions::rdp_combo,
        sessions::rdp_quality,
        sessions::rdp_clipboard_sync,
        sessions::rdp_save_files,
        sessions::rdp_clip_files,
        sessions::rdp_security_key,
        sessions::rdp_keygrab,
        sessions::rdp_visible,
        sessions::rdp_muted,
        rdp::rdp_graphics_cards,
        embed::rdp_embed_place,
        file::vault_events,
        rdp_window::minimized_events,
        file::vault_activity,
        file::vault_conflict,
        file::vault_resolve,
        file::settings_get,
        file::settings_auto_lock,
        file::settings_folder,
        file::settings_confirm_quit,
        file::set_system_titlebar,
        file::settings_update_check,
        status::host_status,
        status::settings_host_check,
        updates::update_check,
        updates::update_open,
        updates::link_open,
        addons::addons_list,
        addons::addon_preview,
        addons::addon_install,
        addons::addon_remove,
        addons::addon_view,
        addons::addon_action,
        addons::addon_terminal,
        file::settings_rdp_files,
        file::settings_rdp_scaling,
        shared_folders::rdp_folders,
        shared_folders::rdp_folder_add,
        shared_folders::rdp_folder_set,
        shared_folders::rdp_folder_remove,
        rdp_import::rdp_import,
        rdp_window::rdp_window_open,
        rdp_window::rdp_window_attach,
        rdp_window::rdp_window_close,
        rdp_window::rdp_window_scaling,
        rdp_window::rdp_monitors,
        rdp_window::rdp_monitors_open,
        file::app_quit,
        sessions::session_log_auto,
        file::vault_move,
        file::vault_open_other,
        file::vault_start_over,
        file::vault_new_location,
        file::old_data_remove,
        file::vault_change_password,
        file::vault_change_password_yubikey,
        file::vault_delete_stale_backups,
    ]
}

/// Commands the frontend may call and the navigation guard (shared with the IPC test).
fn with_commands<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    let guard = tauri::plugin::Builder::<R>::new("navigation-guard")
        .on_navigation(|webview, url| is_app_url(url, webview.config().build.dev_url.as_ref()))
        .build();
    builder
        .plugin(guard)
        .manage(rdp_window::Minimized::default())
        .manage(launch::Launch::default())
        .on_window_event(rdp_window::tell_minimized)
        .on_page_load(|webview, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Started
                && let Some(s) = webview.try_state::<sessions::Sessions>()
            {
                page_started(webview.label(), &s);
            }
        })
        .invoke_handler(rdp_window::guarded_commands(commands()))
}

/// The AppImage starter points GStreamer at plugins inside the image, and there are none: no
/// sound and no decoder of the graphics card. Started again, with this computer's plugins.
#[cfg(target_os = "linux")]
fn host_gstreamer() {
    use std::os::unix::process::CommandExt;
    let (Some(app), Some(set)) = (
        std::env::var_os("APPDIR").filter(|a| !a.is_empty()),
        std::env::var_os("GST_PLUGIN_SYSTEM_PATH_1_0"),
    ) else {
        return;
    };
    // Only when all it names is missing inside the image (nothing of ours left after a restart).
    let ours = std::env::split_paths(&set)
        .filter(|p| !p.as_os_str().is_empty())
        .collect::<Vec<_>>();
    if ours.is_empty() || !ours.iter().all(|p| p.starts_with(&app) && !p.exists()) {
        return;
    }
    let dirs = [
        "/usr/lib/x86_64-linux-gnu/gstreamer-1.0",
        "/usr/lib64/gstreamer-1.0",
        "/usr/lib/gstreamer-1.0",
    ]
    .into_iter()
    .map(std::path::PathBuf::from)
    .chain(std::env::home_dir().map(|h| h.join(".local/share/gstreamer-1.0/plugins")))
    .filter(|p| p.is_dir());
    let (Ok(joined), Ok(program)) = (std::env::join_paths(dirs), std::env::current_exe()) else {
        return;
    };
    let mut again = std::process::Command::new(program);
    again
        .args(std::env::args_os().skip(1))
        .env("GST_PLUGIN_SYSTEM_PATH_1_0", joined)
        .env_remove("GST_PLUGIN_SYSTEM_PATH");
    // The bundled library was made to look for its helper inside the image.
    if let Some(scanner) = [
        "/usr/lib/gstreamer-1.0",
        "/usr/lib/x86_64-linux-gnu/gstreamer1.0/gstreamer-1.0",
        "/usr/libexec/gstreamer-1.0",
    ]
    .into_iter()
    .map(|d| std::path::Path::new(d).join("gst-plugin-scanner"))
    .find(|p| p.is_file())
    {
        again.env("GST_PLUGIN_SCANNER_1_0", scanner);
    }
    // Returns only if it could not start: then this process goes on as it is.
    let _ = again.exec();
}

/// The builder with one instance only, so it is the first plugin: a second start hands its
/// argument over and ends before anything else runs. macOS has its own in `setup`.
fn builder() -> tauri::Builder<tauri::Wry> {
    let builder = tauri::Builder::default();
    #[cfg(not(target_os = "macos"))]
    if !tauri::is_dev() {
        return builder.plugin(tauri_plugin_single_instance::init(|app, args, _| {
            launch::show(app);
            app.state::<launch::Launch>().push_args(args.iter().skip(1));
        }));
    }
    builder
}

fn main() {
    #[cfg(unix)]
    launch::detach_from_terminal();
    #[cfg(target_os = "linux")]
    host_gstreamer();
    diagnostics::log_panics();
    with_commands(builder())
        // Used from Rust only (folder and file pickers); the webview gets no dialog permission.
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            app.state::<launch::Launch>()
                .push_args(std::env::args_os().skip(1));
            // Before anything a running instance is using is cleared below.
            #[cfg(target_os = "macos")]
            let socket = app.path().app_data_dir()?.join("instance.sock");
            #[cfg(target_os = "macos")]
            if !tauri::is_dev() {
                let args: Vec<String> = std::env::args().skip(1).take(2).collect();
                let arg = match args.as_slice() {
                    [one] => one.as_str(),
                    _ => "",
                };
                if launch::instance::forward(&socket, arg) {
                    std::process::exit(0);
                }
            }
            if let Some(root) = sessions::staging_root(app.handle()) {
                rdp_files::clear_staging(&root);
            }
            // Before anything opens the data folder (the window's web view does): the data of
            // the program's earlier name. A failure leaves the new folder empty, never broken.
            for dir in [app.path().app_data_dir(), app.path().app_local_data_dir()]
                .into_iter()
                .flatten()
            {
                if let Err(e) = migrate::from_old_folder(&dir) {
                    migrate::remember_failure(&dir, &e);
                }
            }
            // Before the window: its title bar icon comes from this entry under Wayland.
            #[cfg(target_os = "linux")]
            desktop_entry::integrate_appimage();
            // The window is made here, not from the config, to refuse `window.open` and
            // target=_blank: WebView2 would otherwise open its own browser window.
            let mut window = app.config().app.windows.first().cloned().ok_or(trs!(
                "brak okna w tauri.conf.json",
                "no window in tauri.conf.json"
            ))?;
            // Files dropped from the file manager, with their paths. On Windows and macOS this
            // takes every drag from the page too (tabs, the tree), so only on Linux.
            window.drag_drop_enabled = cfg!(target_os = "linux");
            let data = app.path().app_data_dir()?;
            window.decorations = system_frame(&file::Config::load(&data));
            let monitors: Vec<(f64, f64)> = app
                .available_monitors()
                .unwrap_or_default()
                .iter()
                .map(|m| {
                    let size = m.size().to_logical(m.scale_factor());
                    (size.width, size.height)
                })
                .collect();
            app.manage(window_state::restore(&data, &mut window, &monitors));
            let main = rdp_window::harden(tauri::WebviewWindowBuilder::from_config(
                app.handle(),
                &window,
            )?)
            .build()?;
            // Closing with sessions open: the page asks first (when the user wants that).
            let handle = app.handle().clone();
            #[cfg(target_os = "linux")]
            let own_drag = drag_from_page(&main)?;
            #[cfg(not(target_os = "linux"))]
            let own_drag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            main.on_window_event(move |event| {
                // The desktops' own windows go with it.
                if let tauri::WindowEvent::Destroyed = event {
                    for (label, own) in handle.webview_windows() {
                        if label != "main" {
                            let _ = own.destroy();
                        }
                    }
                    return;
                }
                if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop {
                    paths,
                    position,
                }) = event
                {
                    // A drag begun in the page could name any file as what it carries.
                    if !own_drag.load(std::sync::atomic::Ordering::Acquire) {
                        files_dropped(&handle, paths.clone(), (position.x, position.y));
                    }
                    return;
                }
                if let tauri::WindowEvent::Resized(_) = event
                    && let Some(main) = handle.get_webview_window("main")
                {
                    window_state::track(&main);
                }
                let tauri::WindowEvent::CloseRequested { api, .. } = event else {
                    return;
                };
                if let Ok(dir) = handle.path().app_data_dir() {
                    window_state::save(&handle, &dir);
                }
                let open = handle.state::<sessions::Sessions>().count();
                let store = handle.state::<store::Store>();
                if open > 0
                    && file::Config::load(&store.data).confirm_quit
                    && store
                        .file
                        .emit(file::FileEvent::QuitAsked { sessions: open })
                {
                    api.prevent_close();
                }
            });
            let dir = app.path().app_data_dir()?;
            // The webview may have created it already with default permissions.
            let _ = file::private_dir(&dir);
            diagnostics::init(&dir);
            #[cfg(target_os = "macos")]
            if !tauri::is_dev() {
                let handle = app.handle().clone();
                // Without the socket the program still starts.
                let _ = launch::instance::listen(&socket, move |arg| {
                    launch::show(&handle);
                    handle.state::<launch::Launch>().push(arg);
                });
            }
            app.manage(store::Store::new(dir.clone()));
            let sessions = sessions::Sessions::new(dir.join("known_hosts"));
            sessions.start_keygrab();
            app.manage(sessions);
            // Credentials a previous run left for mstsc (it ended without cleaning up).
            mstsc::forget_all();
            tray::start(app.handle());
            file::start(app.handle().clone());
            status::start(app.handle().clone());
            Ok(())
        })
        .build(context())
        .expect("failed to start the Tauri application")
        // The process exits right after this event: session tasks never get to clean up.
        .run(|app, event| {
            // A link opened on macOS comes as an event, not as an argument.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = &event {
                launch::show(app);
                for url in urls {
                    app.state::<launch::Launch>().push(url.as_str());
                }
            }
            if let tauri::RunEvent::Exit = event {
                // Quit without a close of the window (Cmd+Q).
                if let Ok(dir) = app.path().app_data_dir() {
                    window_state::save(app, &dir);
                }
                app.state::<sessions::Sessions>().remove_partial_downloads();
                mstsc::forget_all();
                if let Some(root) = sessions::staging_root(app) {
                    rdp_files::clear_staging(&root);
                }
            }
        });
}

/// Whether the drag now over the window began in the window itself.
#[cfg(target_os = "linux")]
fn drag_from_page(
    main: &tauri::WebviewWindow,
) -> tauri::Result<std::sync::Arc<std::sync::atomic::AtomicBool>> {
    use gtk::prelude::*;
    let own = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = own.clone();
    main.with_webview(move |w| {
        w.inner().connect_drag_motion(move |_, drag, _, _, _| {
            seen.store(
                drag.drag_get_source_widget().is_some(),
                std::sync::atomic::Ordering::Release,
            );
            false
        });
    })?;
    Ok(own)
}

/// Holds the dropped paths and tells the page where they landed; only with the file unlocked.
fn files_dropped(app: &tauri::AppHandle, paths: Vec<std::path::PathBuf>, (x, y): (f64, f64)) {
    let store = app.state::<store::Store>();
    if store.require_unlocked().is_err() {
        return;
    }
    let token = app.state::<sessions::Sessions>().dropped.put(paths);
    // On Linux the position is in the web view's logical pixels, whatever its type says.
    store.file.emit(file::FileEvent::Dropped { token, x, y });
}

/// The app's config, assets and icons. Generated in one place: on macOS the macro also embeds
/// crates/app/Info.plist under a fixed symbol name, which may exist only once per binary.
fn context<R: tauri::Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

/// Calls commands with the same JSON bodies `ui/src/lib/api.ts` sends.
#[cfg(test)]
mod ipc_tests {
    use serde_json::{Value, json};
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, get_ipc_response, mock_builder};
    use tauri::webview::InvokeRequest;

    type Window = tauri::WebviewWindow<tauri::test::MockRuntime>;

    /// The app with its commands and its real config and capabilities (so the permission
    /// setup is tested too), its data in `dir`, and the main window. Keep the app alive.
    fn app(dir: &std::path::Path) -> (tauri::App<tauri::test::MockRuntime>, Window) {
        let app = super::with_commands(mock_builder())
            .manage(super::store::Store::new(dir.to_path_buf()))
            .manage(super::sessions::Sessions::new(dir.join("known_hosts")))
            .build(super::context())
            .unwrap();
        let w = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        (app, w)
    }

    fn call(w: &Window, cmd: &str, args: Value) -> Result<Value, Value> {
        // Debug builds treat the devUrl as the local origin.
        call_from(w, "http://localhost:1420", cmd, args)
    }

    fn call_from(w: &Window, origin: &str, cmd: &str, args: Value) -> Result<Value, Value> {
        invoke(w, origin, cmd, InvokeBody::Json(args), Default::default())
    }

    fn invoke(
        w: &Window,
        origin: &str,
        cmd: &str,
        body: InvokeBody,
        headers: tauri::http::HeaderMap,
    ) -> Result<Value, Value> {
        let request = InvokeRequest {
            cmd: cmd.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: origin.parse().unwrap(),
            body,
            headers,
            invoke_key: INVOKE_KEY.into(),
        };
        get_ipc_response(w, request).map(|b| b.deserialize::<Value>().unwrap())
    }

    #[test]
    fn a_desktop_window_gets_its_own_session_and_nothing_else() {
        use tauri::Manager as _;
        let dir = tempfile::tempdir().unwrap();
        let (app, w) = app(dir.path());
        let password = json!({ "password": "Master password 123!" });
        call(&w, "vault_create", password.clone()).unwrap();
        let sessions = app.state::<super::sessions::Sessions>();
        let (id, _requests) = sessions.fake_rdp();
        let other = sessions.fake_session(false);
        let refused = call(&w, "rdp_window_open", json!({ "id": other }));
        assert!(refused.is_err(), "only the built-in client");
        call(&w, "rdp_window_open", json!({ "id": id })).unwrap();
        let own = app.get_webview_window(&format!("rdp-{id}")).unwrap();

        let attach = json!({ "output": "__CHANNEL__:1" });
        assert!(call(&w, "rdp_window_attach", attach.clone()).is_err());
        assert_eq!(call(&own, "rdp_window_attach", attach).unwrap()["id"], id);
        let host = json!(uuid::Uuid::new_v4());
        sessions.set_info(id, json!({ "host": host }));
        call(&own, "rdp_window_scaling", json!({ "mode": "2x" })).unwrap();
        assert!(call(&own, "rdp_window_scaling", json!({ "mode": "9x" })).is_err());
        let saved = super::file::Config::load(dir.path());
        assert_eq!(
            saved.rdp_scaling(host.as_str().unwrap().parse().unwrap()),
            Some("2x".into())
        );
        call(&own, "vault_activity", json!({})).unwrap();
        // The page hears that its window was minimized, and no other events.
        let events = json!({ "events": "__CHANNEL__:2" });
        call(&own, "minimized_events", events).unwrap();
        for window in [&own, &w] {
            let listen = json!({
                "event": "tauri://drag-drop",
                "target": { "kind": "Any" },
                "handler": 1,
            });
            let err = call(window, "plugin:event|listen", listen).unwrap_err();
            assert!(err.to_string().contains("not allowed"), "{err}");
        }
        call(&own, "rdp_visible", json!({ "id": id, "visible": true })).unwrap();
        call(&own, "rdp_keygrab", json!({ "id": null })).unwrap();

        let denied = |cmd: &str, args: Value| {
            let err = call(&own, cmd, args).unwrap_err();
            let err = err.as_str().unwrap_or_default().to_owned();
            assert!(
                err.contains("access") || err.contains("dostępu"),
                "{cmd}: {err}"
            );
        };
        denied("tree", json!({}));
        denied("vault_unlock", password);
        denied("vault_events", json!({ "events": "__CHANNEL__:2" }));
        denied("session_close", json!({ "id": id }));
        denied("rdp_window_open", json!({ "id": id }));
        denied("rdp_monitors_open", json!({ "id": id }));
        denied("rdp_monitors", json!({}));
        denied(
            "settings_rdp_scaling",
            json!({ "host": host, "mode": "fit" }),
        );
        denied("rdp_muted", json!({ "id": id, "muted": true }));
        denied("rdp_keygrab", json!({ "id": other }));
        denied("rdp_input", json!({ "id": other, "input": [] }));
        denied("session_write", json!({ "id": id, "data": "x" }));
        denied("tunnels_list", json!({}));
        denied(
            "tunnel_set",
            json!({ "session": id, "rule": 0, "on": true }),
        );
        denied("window_chrome", json!({}));
        denied("launch_next", json!({}));
        denied("launch_watch", json!({ "onRequest": "__CHANNEL__:4" }));
        denied("set_system_titlebar", json!({ "on": true }));
        // The title bar's commands are the main window's alone, also aimed at another one.
        for command in [
            "minimize",
            "toggle_maximize",
            "internal_toggle_maximize",
            "close",
            "is_maximized",
            "start_dragging",
        ] {
            let cmd = format!("plugin:window|{command}");
            for label in ["main", &format!("rdp-{id}")] {
                let err = call(&own, &cmd, json!({ "label": label })).unwrap_err();
                assert!(err.to_string().contains("not allowed"), "{cmd}: {err}");
            }
            call(&w, &cmd, json!({ "label": "main" })).unwrap();
        }
        assert!(call(&w, "tree", json!({})).is_ok(), "the main window may");

        super::page_started(&format!("rdp-{id}"), &sessions);
        assert_eq!(sessions.count(), 2, "its load closes nothing");
        call(&w, "vault_lock", json!({})).unwrap();
        assert!(
            call(
                &own,
                "rdp_window_attach",
                json!({ "output": "__CHANNEL__:3" })
            )
            .is_err()
        );
        super::page_started("main", &sessions);
        assert_eq!(sessions.count(), 0);
    }

    #[test]
    fn a_launch_request_waits_for_the_unlocked_file() {
        use tauri::Manager as _;
        let dir = tempfile::tempdir().unwrap();
        let (app, w) = app(dir.path());
        app.state::<super::launch::Launch>()
            .push_args(["ssh://root@h:22"]);
        let watch = json!({ "onRequest": "__CHANNEL__:1" });
        call(&w, "launch_watch", watch).unwrap();
        assert_eq!(call(&w, "launch_next", json!({})).unwrap(), Value::Null);
        let password = json!({ "password": "Master password 123!" });
        call(&w, "vault_create", password).unwrap();
        assert_eq!(
            call(&w, "launch_next", json!({})).unwrap(),
            json!({"kind": "link", "protocol": "ssh", "user": "root", "host": "h", "port": 22})
        );
        assert_eq!(call(&w, "launch_next", json!({})).unwrap(), Value::Null);
    }

    #[test]
    fn the_title_bar_setting_is_saved_and_told() {
        let dir = tempfile::tempdir().unwrap();
        // A config.json of an earlier version keeps its settings and gets the program's bar.
        std::fs::write(dir.path().join("config.json"), r#"{"confirmQuit":false}"#).unwrap();
        let old = super::file::Config::load(dir.path());
        assert!(!old.system_titlebar && !old.confirm_quit);
        assert_eq!(super::system_frame(&old), cfg!(target_os = "macos"));
        let (_app, w) = app(dir.path());
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        call(&w, "set_system_titlebar", json!({ "on": true })).unwrap();
        let saved = super::file::Config::load(dir.path());
        assert_eq!(
            super::system_frame(&saved),
            cfg!(any(target_os = "linux", target_os = "macos"))
        );
        call(&w, "vault_lock", json!({})).unwrap();
        let chrome = call(&w, "window_chrome", json!({})).unwrap();
        assert_eq!(chrome["systemTitlebar"], true);
        assert_eq!(chrome["os"], std::env::consts::OS);
        assert!(chrome["custom"].is_boolean());
    }

    #[test]
    fn only_app_pages_may_load() {
        let dev: tauri::Url = "http://localhost:1420".parse().unwrap();
        let ok = |u: &str| super::is_app_url(&u.parse().unwrap(), Some(&dev));
        let (own, other) = if cfg!(windows) {
            ("http://tauri.localhost/", "tauri://localhost/index.html")
        } else {
            ("tauri://localhost/index.html", "http://tauri.localhost/")
        };
        assert!(ok(own) && !ok(other), "only this system's scheme");
        assert!(!ok("http://tauri.localhost:8080/"), "only the default port");
        assert!(!ok("https://tauri.localhost/"));
        assert!(ok("http://localhost:1420/src/main.ts") && ok("about:blank"));
        for bad in [
            "file:///tmp/phish.html",
            "https://example.com/",
            "http://localhost:8080/",
            "tauri://evil/",
        ] {
            assert!(!ok(bad), "{bad} must not load");
        }
    }

    #[test]
    fn create_refuses_to_bury_old_backups() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hosts.mrmv.bak1"), b"old").unwrap();
        let (_app, w) = app(dir.path());
        assert_eq!(
            call(&w, "vault_status", json!({})).unwrap()["backups"],
            true
        );
        assert!(
            call(
                &w,
                "vault_create",
                json!({ "password": "Master password 123!" })
            )
            .is_err()
        );
        assert!(!dir.path().join("hosts.mrmv").exists());
    }

    /// A local "telnetd" that reports whether the client hung up (EOF) within `wait`.
    fn hangup_watcher() -> (
        u16,
        std::sync::mpsc::Receiver<std::sync::mpsc::Receiver<bool>>,
    ) {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (conns_tx, conns) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut s = stream.unwrap();
                let (tx, rx) = std::sync::mpsc::channel();
                conns_tx.send(rx).unwrap();
                std::thread::spawn(move || {
                    s.set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();
                    let mut buf = [0u8; 64];
                    let eof = loop {
                        match s.read(&mut buf) {
                            Ok(0) => break true,
                            Ok(_) => continue,
                            Err(_) => break false,
                        }
                    };
                    let _ = tx.send(eof);
                });
            }
        });
        (port, conns)
    }

    #[test]
    fn terminal_type_and_fixed_screen_reach_the_server() {
        use std::io::{Read, Write};
        use telnet::{DO, IAC, OPT_NAWS, OPT_TTYPE, SB, SE};
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        // A Telnet server that asks for the terminal type and size, then reports the replies.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, replies) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            c.write_all(&[
                IAC, DO, OPT_TTYPE, IAC, DO, OPT_NAWS, IAC, SB, OPT_TTYPE, 1, IAC, SE,
            ])
            .unwrap();
            c.set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let (mut got, mut buf) = (Vec::new(), [0u8; 256]);
            while got.iter().filter(|&&b| b == SE).count() < 2 {
                match c.read(&mut buf) {
                    Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
                    _ => break,
                }
            }
            let _ = tx.send(got);
        });
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let save = |id: Value, term: &str, screen: Value| {
            call(
                &w,
                "node_save",
                json!({ "input": {
                "id": id, "parent": null, "folder": false, "name": "vt", "address": "127.0.0.1",
                "settings": { "protocol": "telnet", "port": port, "username": null, "password": { "action": "keep" },
                              "encoding": null, "keymap": null, "legacySsh": null, "jump": null,
                              "terminalType": term, "screen": screen, "columnSwitch": false } } }),
            )
        };
        let fixed = json!({ "mode": "fixed", "cols": 132, "rows": 24 });
        for (term, screen) in [
            ("vt 220", fixed.clone()),
            ("vt220\r\nTERM=evil", fixed.clone()),
            (
                "vt220",
                json!({ "mode": "fixed", "cols": 1000, "rows": 24 }),
            ),
            ("vt220", json!({ "mode": "fixed", "cols": 80, "rows": 0 })),
        ] {
            assert!(
                save(Value::Null, term, screen).is_err(),
                "{term} must be refused"
            );
        }
        let host = save(Value::Null, " VT220 ", fixed.clone()).unwrap();
        let d = call(&w, "node_details", json!({ "id": host })).unwrap();
        assert_eq!(
            d["own"]["terminalType"], "vt220",
            "stored trimmed, lower case"
        );
        assert_eq!(d["own"]["screen"], fixed);
        assert_eq!(d["own"]["columnSwitch"], false);
        assert_eq!(d["inheritedTerminal"]["screen"]["value"]["mode"], "fit");
        assert_eq!(d["inheritedTerminal"]["columnSwitch"]["value"], true);
        assert!(
            d["inheritedTerminal"]["terminalType"].is_null(),
            "protocol default"
        );

        // The window is 80x24, but the host's fixed 132x24 is what the server is told.
        let opened = call(
            &w,
            "session_open",
            json!({
            "host": host, "trust": {}, "passwords": {}, "cols": 80, "rows": 24,
            "output": "__CHANNEL__:1", "closed": "__CHANNEL__:2", "ask": "__CHANNEL__:99" }),
        )
        .unwrap();
        assert_eq!(opened["terminalType"], "VT220");
        assert_eq!(
            opened["screen"],
            json!({ "cols": 132, "rows": 24, "mode": "fixed" })
        );
        assert_eq!(opened["columnSwitch"], false);
        // Telnet logs in on the server's side: no typed password is known to be good.
        assert_eq!(opened["passwordUsed"], json!([]));
        assert_eq!(opened["keys"]["bindings"], json!([]));
        assert_eq!(opened["look"]["fontSize"], 14);
        assert_eq!(
            (opened["udk"].as_bool(), opened["nrcs"].is_null()),
            (Some(false), true)
        );
        let got = replies
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        for needed in [
            &[IAC, SB, OPT_TTYPE, 0, b'V', b'T', b'2', b'2', b'0', IAC, SE][..],
            &[IAC, SB, OPT_NAWS, 0, 132, 0, 24, IAC, SE],
        ] {
            assert!(
                got.windows(needed.len()).any(|w| w == needed),
                "missing {needed:?} in {got:?}"
            );
        }
        call(&w, "session_close", json!({ "id": opened["id"] })).unwrap();
    }

    #[test]
    fn new_host_settings_are_checked_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let save = |extra: Value| {
            let mut settings = json!({ "protocol": "ssh", "port": null, "username": null,
                "password": { "action": "keep" }, "encoding": null, "keymap": null, "legacySsh": null, "jump": null });
            for (k, v) in extra.as_object().unwrap() {
                settings[k] = v.clone();
            }
            call(
                &w,
                "node_save",
                json!({ "input": { "id": null, "parent": null, "folder": false,
                "name": "h", "address": "10.0.0.1", "settings": settings } }),
            )
        };
        for (bad, field) in [
            (json!({ "connectTimeout": 2 }), "f-connect-timeout"),
            (json!({ "rdpColors": 8 }), "f-rdp-colors"),
            (
                json!({ "loginCommands": "x".repeat(2000) }),
                "f-login-commands",
            ),
            (
                json!({ "sshForwards": "-L 8080:db:5432\n-D 0.0.0.0:1080" }),
                "f-forwards",
            ),
        ] {
            assert_eq!(save(bad.clone()).unwrap_err()["field"], field, "{bad}");
        }
        let id = save(json!({ "connectTimeout": 60, "autoReconnect": true, "sshCompression": true,
            "loginCommands": "uptime\r\nwho", "sshForwards": "-L 8080:db:5432\r\n-R 9000:localhost:3000", "bell": "visual", "copyOnSelect": true, "rightClickPaste": true,
            "autoLog": true, "rdpSound": "off", "rdpDrives": true, "rdpPrinters": false, "rdpSmartCards": true, "rdpSecurityKeys": false, "rdpColors": 16,
            "rdpSpeed": "modem" }))
        .unwrap();
        let d = call(&w, "node_details", json!({ "id": id })).unwrap();
        let own = &d["own"];
        assert_eq!(own["connectTimeout"], 60);
        assert_eq!(own["loginCommands"], "uptime\nwho", "line ends made plain");
        assert_eq!(
            own["sshForwards"],
            "-L 8080:db:5432\n-R 9000:localhost:3000"
        );
        assert_eq!(
            (own["bell"].as_str(), own["rdpSpeed"].as_str()),
            (Some("visual"), Some("modem"))
        );
        assert_eq!(d["inheritedTerminal"]["connectTimeout"]["value"], 20);
        assert_eq!(d["inheritedTerminal"]["rdpSound"]["value"], "local");
        assert_eq!(own["rdpSmartCards"], true);
        assert_eq!(own["rdpSecurityKeys"], false);
        assert_eq!(
            d["inheritedRdp"]["rdpSmartCards"]["value"], false,
            "off unless asked"
        );
    }

    #[test]
    fn the_file_panel_is_for_ssh_sessions_only() {
        let dir = tempfile::tempdir().unwrap();
        let (app, w) = app(dir.path());
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let id = tauri::Manager::state::<super::sessions::Sessions>(&app).fake_windows_client();
        let e = call(
            &w,
            "sftp_list",
            json!({ "id": id, "path": null, "child": null }),
        )
        .unwrap_err();
        assert!(e.to_string().contains("tylko w sesjach SSH"), "{e}");
        // Locked: no listing, and nothing dropped is taken.
        call(&w, "vault_lock", json!({})).unwrap();
        for (command, body) in [
            (
                "sftp_list",
                json!({ "id": id, "path": null, "child": null }),
            ),
            ("sftp_cwd", json!({ "id": id })),
            ("sftp_mkdir", json!({ "id": id, "dir": "", "name": "a" })),
            (
                "sftp_rename",
                json!({ "id": id, "dir": "", "from": "", "to": "a" }),
            ),
            ("sftp_remove", json!({ "id": id, "dir": "", "name": "" })),
            ("addons_list", json!({})),
            (
                "addon_preview",
                json!({ "from": { "kind": "builtin", "name": "monitor" } }),
            ),
            ("addon_install", json!({ "digest": "", "control": false })),
            ("addon_remove", json!({ "id": "" })),
            ("addon_view", json!({ "session": id, "id": "" })),
            (
                "addon_action",
                json!({ "session": id, "id": "", "action": "", "row": "" }),
            ),
            (
                "addon_terminal",
                json!({ "session": id, "id": "", "action": "", "cols": 80, "rows": 24,
                        "output": "__CHANNEL__:1", "closed": "__CHANNEL__:2", "ask": "__CHANNEL__:99" }),
            ),
            ("sftp_take_drop", json!({ "id": id, "token": 1 })),
            ("sftp_offer", json!({ "id": id, "entries": [] })),
        ] {
            let e = call(&w, command, body).unwrap_err();
            assert!(e.to_string().contains("zablokowany"), "{e}");
        }
        let e = call(&w, "sftp_cancel", json!({ "id": 999_999 })).unwrap_err();
        assert!(e.to_string().contains("zamknięta"), "{e}");
        // Pieces of files are raw bytes with their place in the headers.
        let piece = |body| {
            let mut headers = tauri::http::HeaderMap::new();
            for (name, value) in [("mugs-id", id), ("mugs-batch", 0), ("mugs-item", 0)] {
                headers.insert(name, value.into());
            }
            headers.insert("mugs-offset", 0.into());
            invoke(&w, "http://localhost:1420", "sftp_chunk", body, headers)
                .unwrap_err()
                .to_string()
        };
        let e = piece(InvokeBody::Raw(vec![1]));
        assert!(e.contains("już nie trwa"), "{e}");
        let e = piece(InvokeBody::Json(json!([1])));
        assert!(e.contains("Zła porcja"), "{e}");
    }

    #[test]
    fn notes_and_saved_commands_over_ipc() {
        let dir = tempfile::tempdir().unwrap();
        let (app, w) = app(dir.path());
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let settings = json!({ "protocol": "telnet", "port": null, "username": null,
            "password": { "action": "keep" }, "encoding": null, "keymap": null, "legacySsh": null, "jump": null });
        let save = |notes: &str| {
            call(
                &w,
                "node_save",
                json!({ "input": {
                "id": null, "parent": null, "folder": false, "name": "aix01", "address": "10.0.0.7",
                "notes": notes, "settings": settings.clone() } }),
            )
        };
        assert!(save(&"x".repeat(model::MAX_NOTES + 1)).is_err(), "too long");
        let host = save("Kontakt: dział AIX\r\n\u{202e}pager").unwrap();
        let d = call(&w, "node_details", json!({ "id": host })).unwrap();
        assert_eq!(d["notes"], "Kontakt: dział AIX\npager", "cleaned");
        assert_eq!(call(&w, "tree", json!({})).unwrap()[0]["hasNotes"], true);

        let snippet = |id: Value, name: &str, text: &str, target: Value| {
            call(
                &w,
                "snippet_save",
                json!({ "snippet": {
                "id": id, "name": name, "text": text, "enter": true, "target": target } }),
            )
        };
        for (name, text, target) in [
            ("", "ls", json!(null)),
            ("ls", "", json!(null)),
            ("clear", "\u{1b}[2J", json!(null)),
            ("ls", "ls", json!(uuid::Uuid::new_v4())),
        ] {
            assert!(
                snippet(json!(null), name, text, target).is_err(),
                "{name} {text}"
            );
        }
        let id = snippet(json!(null), " errpt ", "errpt | head", json!(host)).unwrap();
        let all = call(&w, "snippets_get", json!({})).unwrap();
        assert_eq!(all[0]["name"], "errpt");
        assert_eq!(all[0]["target"], json!(host));
        snippet(id.clone(), "errpt", "errpt -a", json!(null)).unwrap();
        assert_eq!(
            call(&w, "snippets_get", json!({})).unwrap()[0]["text"],
            "errpt -a"
        );
        assert!(
            snippet(json!(uuid::Uuid::new_v4()), "x", "x", json!(null)).is_err(),
            "gone"
        );
        call(&w, "snippet_delete", json!({ "id": id })).unwrap();
        assert_eq!(call(&w, "snippets_get", json!({})).unwrap(), json!([]));

        // What was saved here is approved; another device's text is not, until a yes for it.
        let get = || call(&w, "snippets_get", json!({})).unwrap()[0].clone();
        let id = snippet(json!(null), "df", "df -g", json!(null)).unwrap();
        assert_eq!(get()["approved"], true);
        let store = tauri::Manager::state::<super::store::Store>(&app);
        store
            .change_with(|doc| {
                doc.snippets[0].text = "reboot".into();
                Ok(())
            })
            .unwrap();
        assert_eq!(get()["approved"], false);
        // A new name from a form that sends the rest back approves nothing.
        snippet(id.clone(), "dysk", "reboot", json!(null)).unwrap();
        assert_eq!(get()["approved"], false);
        let approve =
            |digest: &Value| call(&w, "snippet_approve", json!({ "id": id, "digest": digest }));
        assert!(approve(&json!("0")).is_err(), "not what was shown");
        assert_eq!(get()["approved"], false);
        approve(&get()["digest"]).unwrap();
        assert_eq!(get()["approved"], true);

        // A form loaded before another device's version arrived approves nothing.
        let edit = |version: Value, name: &str, text: &str| {
            call(
                &w,
                "snippet_save",
                json!({ "snippet": { "id": id, "name": name, "text": text, "enter": true,
                    "target": null, "version": version } }),
            )
            .unwrap();
        };
        let version = get()["version"].clone();
        store
            .change_with(|doc| {
                doc.snippets[0].text = "halt".into();
                Ok(())
            })
            .unwrap();
        store.replaced();
        edit(version, "dysk2", "reboot");
        assert_eq!(get()["approved"], false);
        edit(get()["version"].clone(), "dysk2", "uptime");
        assert_eq!(get()["approved"], true);
        edit(get()["version"].clone(), "dysk2", "w\u{2028}df\u{2029}ps");
        assert_eq!(
            (get()["text"].clone(), get()["approved"].clone()),
            (json!("w\ndf\nps"), json!(true))
        );
    }

    #[test]
    fn an_export_file_is_imported_only_in_the_session_it_was_previewed_in() {
        let _one = super::import::PICK_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let (app, w) = app(dir.path());
        let master = json!({ "password": "Master password 123!" });
        call(&w, "vault_create", master.clone()).unwrap();
        let store = tauri::Manager::state::<super::store::Store>(&app);
        store
            .change(|d| d.add(None, model::Node::host("srv", "10.0.0.1")))
            .unwrap();
        let out = tempfile::tempdir().unwrap();
        let file = out.path().join("out.mugs");
        let ui = [("language".to_string(), "en".to_string())].into();
        let pick = super::export::Pick::all();
        let plain = super::export::build(&store, store.session_now(), ui, &pick).unwrap();
        super::export::write(&store, &file, "Export password 1!", &plain).unwrap();

        super::import::pick_for_test(super::import::Source::Mugs, file);
        let preview = |password: Value| {
            call(
                &w,
                "import_preview",
                json!({ "source": "mugs", "picked": true, "password": password }),
            )
        };
        assert_eq!(preview(Value::Null).unwrap()["passwords"], "needPassword");
        assert_eq!(preview(json!("x")).unwrap()["passwords"], "wrongPassword");
        let p = preview(json!("Export password 1!")).unwrap();
        assert_eq!(p["rows"][0]["exists"], true);
        assert_eq!(p["mugs"]["ui"]["language"], "en");
        // The same settings as here: nothing to take.
        assert_eq!(p["mugs"]["program"], false);
        assert_eq!(p["mugs"]["changes"], json!([]));
        let apply = || {
            call(
                &w,
                "import_apply",
                json!({ "source": "mugs", "picked": true, "password": "Export password 1!",
                "hash": p["hash"], "withPasswords": true, "folder": null, "parent": null,
                "selected": null, "take": { "defaults": false, "program": true, "snippets": false } }),
            )
        };
        let hosts = || store.with_open(|o| Ok(o.doc.nodes.len())).unwrap();
        apply().unwrap();
        assert_eq!(hosts(), 2);
        // Locked and opened again: what was picked and previewed before is not used.
        call(&w, "vault_lock", json!({})).unwrap();
        call(&w, "vault_unlock", master).unwrap();
        assert!(apply().is_err());
        assert_eq!(hosts(), 2);
    }

    #[test]
    fn imports_show_no_passwords_and_refuse_a_changed_file() {
        let _one = super::import::PICK_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let defaults = |group: &str| {
            call(&w, "defaults_get", json!({ "group": group })).unwrap()["own"].clone()
        };
        let before = [defaults("terminal"), defaults("rdp")];
        let file = dir.path().join("confCons.xml");
        std::fs::write(&file, include_bytes!("import/fixtures/gcm-default.xml")).unwrap();
        super::import::pick_for_test(super::import::Source::Mremoteng, file.clone());
        let preview = call(
            &w,
            "import_preview",
            json!({ "source": "mremoteng", "picked": true, "password": null }),
        )
        .unwrap();
        assert_eq!(preview["passwords"], "read");
        assert_eq!(
            (preview["hosts"].as_u64(), preview["folders"].as_u64()),
            (Some(4), Some(1))
        );
        let text = preview.to_string();
        for secret in ["Haslo-Folderu1", "aix-pass", "r0uter"] {
            assert!(!text.contains(secret), "a password reached the UI");
        }
        let win = preview["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == "win01")
            .unwrap()
            .clone();
        assert_eq!(
            (win["hasPassword"].as_bool(), win["user"].as_str()),
            (Some(true), Some("CORP\\admin"))
        );

        let apply = |hash: &Value| {
            call(
                &w,
                "import_apply",
                json!({ "source": "mremoteng", "picked": true, "password": null,
                "hash": hash, "withPasswords": true, "folder": "Z mRemoteNG" }),
            )
        };
        assert!(
            apply(&json!("0".repeat(64))).is_err(),
            "another file than the preview"
        );
        let folder = apply(&preview["hash"]).unwrap();
        let tree = call(&w, "tree", json!({})).unwrap();
        let top = tree
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == folder)
            .unwrap()
            .clone();
        assert_eq!(top["name"], "Z mRemoteNG");
        let prod = &top["children"][0];
        let win = prod["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["name"] == "win01")
            .unwrap();
        let d = call(&w, "node_details", json!({ "id": win["id"] })).unwrap();
        assert_eq!(d["own"]["hasPassword"], true);
        assert_eq!(d["own"]["username"], "CORP\\admin");
        assert_eq!(d["notes"], "Serwer plików\npiętro 2");

        let config = dir.path().join("config");
        std::fs::write(
            &config,
            "Host web\n HostName 10.0.0.5\n User deploy\nHost *\n Port 22\n",
        )
        .unwrap();
        super::import::pick_for_test(super::import::Source::SshConfig, config.clone());
        let p = call(
            &w,
            "import_preview",
            json!({ "source": "ssh-config", "picked": true, "password": null }),
        )
        .unwrap();
        assert_eq!(
            (p["hosts"].as_u64(), p["passwords"].as_str()),
            (Some(1), Some("none"))
        );
        call(
            &w,
            "import_apply",
            json!({ "source": "ssh-config", "picked": true, "password": null,
            "hash": p["hash"], "withPasswords": false, "folder": "Z ~/.ssh/config" }),
        )
        .unwrap();

        // Every imported host has its own protocol; the defaults stay as they were.
        fn hosts(nodes: &Value, out: &mut Vec<Value>) {
            for n in nodes.as_array().unwrap() {
                match n["folder"].as_bool().unwrap() {
                    true => hosts(&n["children"], out),
                    false => out.push(n["id"].clone()),
                }
            }
        }
        let mut ids = vec![];
        hosts(&call(&w, "tree", json!({})).unwrap(), &mut ids);
        assert_eq!(ids.len(), 5);
        for id in ids {
            let own = &call(&w, "node_details", json!({ "id": id })).unwrap()["own"];
            assert!(own["protocol"].is_string(), "{own}");
        }
        assert_eq!([defaults("terminal"), defaults("rdp")], before);
    }

    #[test]
    fn imported_forwards_from_putty_and_rdcman_files_approve_nothing() {
        let _one = super::import::PICK_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let import = |source: &str, as_source, name: &str, bytes: &[u8]| {
            let file = dir.path().join(name);
            std::fs::write(&file, bytes).unwrap();
            super::import::pick_for_test(as_source, file);
            let p = call(
                &w,
                "import_preview",
                json!({ "source": source, "picked": true, "password": null }),
            )
            .unwrap();
            call(
                &w,
                "import_apply",
                json!({ "source": source, "picked": true, "password": null,
                "hash": p["hash"], "withPasswords": false, "folder": name }),
            )
            .unwrap()
        };
        let reg = b"REGEDIT4\n[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\fw]\n\
            \"HostName\"=\"ala@10.0.0.1\"\n\"PortForwardings\"=\"R9000=localhost:3000\"\n\
            \"PublicKeyFile\"=\"/nie/ma/klucza\"\n";
        let folder = import("putty", super::import::Source::Putty, "a.reg", reg);
        let rdg = include_bytes!("import/fixtures/rdcman.rdg");
        import("rdcman", super::import::Source::Rdcman, "a.rdg", rdg);
        let tree = call(&w, "tree", json!({})).unwrap();
        let top = tree.as_array().unwrap().iter().find(|n| n["id"] == folder);
        let host = &top.unwrap()["children"][0]["id"];
        let asked = call(
            &w,
            "session_open",
            json!({ "host": host, "trust": {}, "passwords": {}, "approve": null,
                "cols": 80, "rows": 24, "output": "__CHANNEL__:9", "closed": "__CHANNEL__:10", "ask": "__CHANNEL__:99" }),
        )
        .unwrap_err();
        assert_eq!(asked["kind"], "confirmRun", "{asked}");
        assert_eq!(asked["rules"], json!(["-R 9000:localhost:3000"]));
    }

    #[test]
    fn imports_take_the_picked_rows_into_a_new_or_an_existing_folder() {
        let _one = super::import::PICK_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let config = dir.path().join("config");
        std::fs::write(
            &config,
            "Host bastion\n HostName b.example\nHost web\n HostName 10.0.0.5\n ProxyJump bastion\n\
             Host db\n HostName 10.0.0.6\n ProxyJump bastion\n",
        )
        .unwrap();
        super::import::pick_for_test(super::import::Source::SshConfig, config);
        let p = call(
            &w,
            "import_preview",
            json!({ "source": "ssh-config", "picked": true, "password": null }),
        )
        .unwrap();
        let row = |name: &str| {
            p["rows"]
                .as_array()
                .unwrap()
                .iter()
                .position(|r| r["name"] == name)
                .unwrap()
        };
        let apply = |folder: Value, parent: Value, selected: Value| {
            call(
                &w,
                "import_apply",
                json!({ "source": "ssh-config", "picked": true, "password": null,
                    "hash": p["hash"], "withPasswords": false,
                    "folder": folder, "parent": parent, "selected": selected }),
            )
        };
        let children = |id: &Value| {
            let tree = call(&w, "tree", json!({})).unwrap();
            fn find(nodes: &Value, id: &Value) -> Option<Value> {
                nodes.as_array()?.iter().find_map(|n| {
                    (n["id"] == *id)
                        .then(|| n["children"].clone())
                        .or_else(|| find(&n["children"], id))
                })
            }
            find(&tree, id).unwrap()
        };
        let own =
            |id: &Value| call(&w, "node_details", json!({ "id": id })).unwrap()["own"].clone();

        // Refused: nothing picked, a row that is not a host of the file, both or neither target.
        let f = json!("Import");
        for (folder, parent, selected) in [
            (f.clone(), json!(null), json!([])),
            (f.clone(), json!(null), json!([99])),
            (f.clone(), json!(uuid::Uuid::new_v4()), json!(null)),
            (json!(null), json!(null), json!(null)),
            (json!(null), json!(uuid::Uuid::new_v4()), json!(null)),
        ] {
            assert!(apply(folder, parent, selected).is_err());
        }

        // Only "web": its bastion was left out, so it has none set (not one of the tree's).
        let one = apply(f.clone(), json!(null), json!([row("web")])).unwrap();
        let kids = children(&one);
        assert_eq!(kids.as_array().unwrap().len(), 1);
        assert_eq!(kids[0]["name"], "web");
        assert_eq!(own(&kids[0]["id"])["jump"], Value::Null);

        // Into that folder: "bastion" and "db", and db goes through the bastion just imported.
        assert!(
            apply(json!(null), kids[0]["id"].clone(), json!(null)).is_err(),
            "a host is not a folder"
        );
        let into = apply(json!(null), one.clone(), json!([row("db"), row("bastion")])).unwrap();
        assert_eq!(into, one);
        let kids = children(&one);
        let names: Vec<_> = kids
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["name"].clone())
            .collect();
        assert_eq!(names, [json!("web"), json!("bastion"), json!("db")]);
        assert_eq!(own(&kids[2]["id"])["jump"], kids[1]["id"]);

        // A folder comes only with picked hosts in it; one with none stays out.
        let file = dir.path().join("confCons.xml");
        std::fs::write(&file, include_bytes!("import/fixtures/gcm-default.xml")).unwrap();
        super::import::pick_for_test(super::import::Source::Mremoteng, file);
        let m = call(
            &w,
            "import_preview",
            json!({ "source": "mremoteng", "picked": true, "password": null }),
        )
        .unwrap();
        let rows = m["rows"].as_array().unwrap();
        let at = |name: &str| rows.iter().position(|r| r["name"] == name).unwrap();
        let pick = |selected: Value| {
            call(
                &w,
                "import_apply",
                json!({ "source": "mremoteng", "picked": true, "password": null,
                    "hash": m["hash"], "withPasswords": false, "folder": "M", "selected": selected }),
            )
        };
        assert!(
            pick(json!([at("Produkcja")])).is_err(),
            "a folder row is not a host"
        );
        let top = pick(json!([at("aix01")])).unwrap();
        let kids = children(&top);
        assert_eq!(kids.as_array().unwrap().len(), 1, "{kids}");
        assert_eq!(kids[0]["name"], "Produkcja");
        assert_eq!(kids[0]["children"].as_array().unwrap().len(), 1);
        assert_eq!(kids[0]["children"][0]["name"], "aix01");
    }

    #[test]
    fn keymaps_and_appearance_over_ipc() {
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let k = call(&w, "keymaps_get", json!({})).unwrap();
        assert_eq!(k["maps"], json!([]));
        assert_eq!(k["templates"].as_array().unwrap().len(), 6);
        assert!(k["vtKeys"].as_array().unwrap().contains(&json!("pf1")));
        let vt220 = &k["templates"][2];
        assert_eq!(vt220["template"], "vt220");
        assert!(
            vt220["bindings"].as_array().unwrap().contains(
                &json!({ "key": "Home", "action": { "kind": "terminal", "key": "find" } })
            )
        );

        // Refused: bad terminal key, too long text, duplicate key, empty name.
        let map = |name: &str, bindings: Value| {
            json!({ "map": {
            "id": null, "name": name, "template": "vt220", "bindings": bindings,
            "buttons": [ { "label": "ls", "action": { "kind": "send", "text": "ls\r" } } ],
            "rdp": [ { "from": "CapsLock", "to": "ControlLeft" } ] } })
        };
        for (name, bindings) in [
            (
                "m",
                json!([{ "key": "F1", "action": { "kind": "terminal", "key": "reboot" } }]),
            ),
            (
                "m",
                json!([{ "key": "F1", "action": { "kind": "send", "text": "x".repeat(257) } }]),
            ),
            (
                "m",
                json!([{ "key": "F1", "action": { "kind": "nothing" } },
                         { "key": "F1", "action": { "kind": "copy" } }]),
            ),
            (" ", json!([])),
        ] {
            assert!(
                call(&w, "keymap_save", map(name, bindings.clone())).is_err(),
                "{bindings}"
            );
        }
        let id = call(&w, "keymap_save", map(" AIX ", json!([
            { "key": "F1", "shift": true, "action": { "kind": "send", "text": "\u{1b}[OP" } },
            { "key": "KeyQ", "ctrl": true, "alt": true, "action": { "kind": "nothing" } },
        ])))
        .unwrap();
        let maps = call(&w, "keymaps_get", json!({})).unwrap()["maps"].clone();
        assert_eq!(maps[0]["name"], "AIX", "trimmed");

        // A host using it, with appearance and the stage 5 settings.
        let host = |keymap: Value, extra: Value| {
            let mut settings = json!({ "protocol": "ssh", "port": null, "username": null,
                "password": { "action": "keep" }, "encoding": null, "keymap": keymap,
                "legacySsh": null, "jump": null });
            for (k, v) in extra.as_object().unwrap() {
                settings[k] = v.clone();
            }
            call(
                &w,
                "node_save",
                json!({ "input": {
                "id": null, "parent": null, "folder": false, "name": "h", "address": "127.0.0.1",
                "settings": settings } }),
            )
        };
        assert!(
            host(json!({ "custom": uuid::Uuid::new_v4() }), json!({})).is_err(),
            "unknown map"
        );
        for bad in [
            json!({ "appearance": { "fontSize": 99 } }),
            json!({ "appearance": { "fontFamily": "x'; y" } }),
            json!({ "appearance": { "colors": { "scheme": "custom", "background": "#000",
                "foreground": "#ffffff", "cursor": "#ffffff", "selection": "#ffffff", "ansi": [] } } }),
            json!({ "answerback": "a\rb" }),
        ] {
            assert!(host(json!(null), bad.clone()).is_err(), "{bad}");
        }
        let h = host(json!({ "custom": id }), json!({
            "appearance": { "fontFamily": " Fira Code ", "fontSize": 16, "colors": { "scheme": "amber" },
                            "cursorStyle": "bar", "tabColor": "red" },
            "udk": true, "nrcs": "german", "answerback": "AIX01" }))
        .unwrap();
        let d = call(&w, "node_details", json!({ "id": h })).unwrap();
        assert_eq!(d["own"]["keymap"], json!({ "custom": id }));
        assert_eq!(d["own"]["appearance"]["fontFamily"], "Fira Code");
        assert_eq!(d["own"]["nrcs"], "german");
        assert_eq!(d["inheritedTerminal"]["look"]["fontSize"]["value"], 14);
        let look = call(&w, "session_look", json!({ "host": h })).unwrap();
        assert_eq!(
            look,
            json!({ "fontFamily": "Fira Code", "fontSize": 16, "colors": { "scheme": "amber" },
            "cursorStyle": "bar", "cursorBlink": true, "scrollback": 10000, "lineHeight": 100,
            "boldBright": true, "tabColor": "red" })
        );

        // Removing the map: the host inherits again.
        call(&w, "keymap_delete", json!({ "id": id })).unwrap();
        let d = call(&w, "node_details", json!({ "id": h })).unwrap();
        assert!(d["own"]["keymap"].is_null());
        assert!(call(&w, "keymap_delete", json!({ "id": id })).is_err());
        let no_session = call(
            &w,
            "session_log",
            json!({ "id": 999, "on": false, "stopped": "__CHANNEL__:3" }),
        );
        assert!(
            no_session
                .as_ref()
                .is_err_and(|e| e.to_string().contains("zamknięta")),
            "{no_session:?}"
        );

        // Tree order: by hand (before a sibling) and sorted on request.
        let names = |w: &tauri::WebviewWindow<tauri::test::MockRuntime>| -> Vec<String> {
            call(w, "tree", json!({}))
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n["name"].as_str().unwrap().to_string())
                .collect()
        };
        let second = host(json!(null), json!({})).unwrap();
        call(
            &w,
            "node_move",
            json!({ "id": second, "parent": null, "before": h }),
        )
        .unwrap();
        assert_eq!(call(&w, "tree", json!({})).unwrap()[0]["id"], second);
        call(
            &w,
            "node_sort",
            json!({ "parent": null, "by": "name-desc", "recursive": true }),
        )
        .unwrap();
        assert!(names(&w).len() >= 2);
        assert!(
            call(
                &w,
                "node_sort",
                json!({ "parent": null, "by": "size", "recursive": false })
            )
            .is_err()
        );

        // Duplicate: a new id right after the original, settings and password kept (only
        // `hasPassword` reaches the UI).
        let before = call(&w, "node_details", json!({ "id": h })).unwrap();
        let copy = call(&w, "node_duplicate", json!({ "id": h })).unwrap();
        assert_ne!(copy, json!(h));
        let after = call(&w, "node_details", json!({ "id": copy })).unwrap();
        assert_eq!(
            after["name"],
            format!("{} (kopia)", before["name"].as_str().unwrap())
        );
        assert_eq!(after["own"]["hasPassword"], before["own"]["hasPassword"]);
        assert_eq!(after["own"]["appearance"], before["own"]["appearance"]);
        assert!(!after.to_string().contains("tajne"));
        assert!(call(&w, "node_duplicate", json!({ "id": uuid::Uuid::new_v4() })).is_err());

        // SSH key file: the path is kept (trimmed); a missing file fails before connecting.
        assert!(host(json!(null), json!({ "sshKey": "/klucz\u{7}" })).is_err());
        let k = host(
            json!(null),
            json!({ "sshKey": "  /nie/ma/klucza  ", "username": "root" }),
        )
        .unwrap();
        let d = call(&w, "node_details", json!({ "id": k })).unwrap();
        assert_eq!(d["own"]["sshKey"], "/nie/ma/klucza");
        let e = call(
            &w,
            "session_open",
            json!({ "host": k, "trust": {}, "passwords": {}, "cols": 80, "rows": 24,
                "output": "__CHANNEL__:7", "closed": "__CHANNEL__:8", "ask": "__CHANNEL__:99" }),
        )
        .unwrap_err();
        assert!(e.to_string().contains("klucz SSH"), "{e}");

        // No user name: asked for (every time), then the one typed is used for this connect.
        let nu = host(json!(null), json!({ "sshKey": "/nie/ma/klucza" })).unwrap();
        let open = |users: Value| {
            call(
                &w,
                "session_open",
                json!({ "host": nu, "trust": {}, "passwords": {}, "users": users, "cols": 80,
                    "rows": 24, "output": "__CHANNEL__:9", "closed": "__CHANNEL__:10", "ask": "__CHANNEL__:99" }),
            )
            .unwrap_err()
            .to_string()
        };
        assert!(open(json!({})).contains("needUser"));
        assert!(open(json!({ nu.as_str().unwrap(): " " })).contains("needUser"));
        assert!(open(json!({ nu.as_str().unwrap(): "ala" })).contains("klucz SSH"));

        // Port forwarding and login commands from the file run only once approved on this
        // computer, asked before any connection; a change to either asks again.
        let fw = host(
            json!(null),
            json!({ "sshKey": "/nie/ma/klucza", "username": "ala",
                "sshForwards": "-R 9000:localhost:3000" }),
        )
        .unwrap();
        let open = |answer: Value| {
            call(
                &w,
                "session_open",
                json!({ "host": fw, "trust": {}, "passwords": {}, "approve": answer,
                    "cols": 80, "rows": 24, "output": "__CHANNEL__:9", "closed": "__CHANNEL__:10", "ask": "__CHANNEL__:99" }),
            )
            .unwrap_err()
        };
        let asked = open(Value::Null);
        assert_eq!(asked["kind"], "confirmRun", "{asked}");
        assert_eq!(asked["rules"], json!(["-R 9000:localhost:3000"]));
        assert_eq!(asked["commands"], Value::Null);
        let digest = asked["digest"].clone();
        assert_eq!(
            open(json!("0".repeat(64)))["kind"],
            "confirmRun",
            "another digest approves nothing"
        );
        assert!(
            open(json!("skip")).to_string().contains("klucz SSH"),
            "this once without them"
        );
        assert_eq!(
            open(Value::Null)["kind"],
            "confirmRun",
            "skipping approves nothing"
        );
        assert!(open(digest).to_string().contains("klucz SSH"));
        assert!(
            open(Value::Null).to_string().contains("klucz SSH"),
            "remembered"
        );
        // Without the pinned key it may be another server: its approvals go too.
        let pin = format!(
            "127.0.0.1 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIDFTPYb4wG7bevSXeoaW3FCr6tsqHuK3EnTqBVW9t2fo mrm-host={}\n",
            fw.as_str().unwrap()
        );
        std::fs::write(dir.path().join("known_hosts"), pin).unwrap();
        let listed = call(&w, "known_keys_list", json!({})).unwrap();
        call(
            &w,
            "known_keys_remove",
            json!({ "kind": "ssh", "line": 1, "host": listed[0]["host"],
                "fingerprint": listed[0]["fingerprint"] }),
        )
        .unwrap();
        assert_eq!(open(Value::Null)["kind"], "confirmRun", "key removed");
        // A line with no tag served every host at its address.
        let digest = open(Value::Null)["digest"].clone();
        open(digest);
        assert_ne!(open(Value::Null)["kind"], "confirmRun");
        std::fs::write(
            dir.path().join("known_hosts"),
            "127.0.0.1 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIDFTPYb4wG7bevSXeoaW3FCr6tsqHuK3EnTqBVW9t2fo\n",
        )
        .unwrap();
        let listed = call(&w, "known_keys_list", json!({})).unwrap();
        call(
            &w,
            "known_keys_remove",
            json!({ "kind": "ssh", "line": 1, "host": listed[0]["host"],
                "fingerprint": listed[0]["fingerprint"] }),
        )
        .unwrap();
        assert_eq!(
            open(Value::Null)["kind"],
            "confirmRun",
            "untagged key removed"
        );
        // A typed host's key served no host of the tree.
        let digest = open(Value::Null)["digest"].clone();
        open(digest);
        std::fs::write(
            dir.path().join("known_hosts"),
            "127.0.0.1 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIDFTPYb4wG7bevSXeoaW3FCr6tsqHuK3EnTqBVW9t2fo mrm-host=quick\n",
        )
        .unwrap();
        let approvals = dir.path().join("approvals");
        let typed = format!(
            "{} legacy-ssh {} quick",
            uuid::Uuid::new_v4(),
            "0".repeat(64)
        );
        let lines = std::fs::read_to_string(&approvals).unwrap();
        std::fs::write(&approvals, format!("{lines}{typed}\n")).unwrap();
        let listed = call(&w, "known_keys_list", json!({})).unwrap();
        call(
            &w,
            "known_keys_remove",
            json!({ "kind": "ssh", "line": 1, "host": listed[0]["host"],
                "fingerprint": listed[0]["fingerprint"] }),
        )
        .unwrap();
        assert!(
            !std::fs::read_to_string(&approvals)
                .unwrap()
                .contains(&typed)
        );
        assert_ne!(
            open(Value::Null)["kind"],
            "confirmRun",
            "typed host's key removed"
        );
        call(
            &w,
            "node_save",
            json!({ "input": { "id": fw, "parent": null, "folder": false, "name": "h",
                "address": "127.0.0.1", "settings": { "protocol": "ssh", "port": null,
                "username": "ala", "password": { "action": "keep" }, "encoding": null,
                "keymap": null, "legacySsh": null, "jump": null, "sshKey": "/nie/ma/klucza",
                "sshForwards": "-R 9000:localhost:3000", "loginCommands": "sudo -i\nuptime" } } }),
        )
        .unwrap();
        assert_eq!(open(Value::Null)["kind"], "confirmRun", "commands added");

        // A key path set here is approved, unless the form is older than the document; an RDP
        // certificate removed takes the approvals of its hosts.
        let version = call(&w, "node_details", json!({ "id": fw })).unwrap()["version"].clone();
        for (key, version, asked) in [("/nie/ma/a", json!(0), true), ("/nie/ma/b", version, false)]
        {
            call(
                &w,
                "node_save",
                json!({ "input": { "id": fw, "parent": null, "folder": false, "name": "h",
                    "address": "127.0.0.1", "version": version, "settings": { "protocol": "ssh",
                    "username": "ala", "password": { "action": "keep" }, "sshKey": key } } }),
            )
            .unwrap();
            assert_eq!(open(Value::Null)["kind"] == "confirmRun", asked, "{key}");
        }

        let pc = host(
            json!(null),
            json!({ "protocol": "rdp", "rdpSmartCards": true }),
        )
        .unwrap();
        let approvals = dir.path().join("approvals");
        let pc_id = pc.as_str().unwrap();
        let line = format!("{pc_id} smart-cards {} x\n", "0".repeat(64));
        std::fs::write(&approvals, &line).unwrap();
        std::fs::write(
            dir.path().join("rdp_known_hosts"),
            format!("127.0.0.1:3389 SHA256:{}\n", "A".repeat(43)),
        )
        .unwrap();
        let listed = call(&w, "known_keys_list", json!({})).unwrap();
        let shown = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|k| k["kind"] == "rdp")
            .unwrap()
            .clone();
        call(
            &w,
            "known_keys_remove",
            json!({ "kind": "rdp", "line": shown["line"], "host": shown["host"],
                "fingerprint": shown["fingerprint"] }),
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&approvals).unwrap(), "");

        // Schema 5: "no bastion" (nil id), "no tab colour", the RDP clipboard switch.
        let none = uuid::Uuid::nil().to_string();
        let r = host(
            json!(null),
            json!({ "protocol": "rdp", "jump": none, "rdpClipboard": false,
                "userKnownHosts": true, "appearance": { "tabColor": "none" } }),
        )
        .unwrap();
        let d = call(&w, "node_details", json!({ "id": r })).unwrap();
        assert_eq!(
            (
                &d["own"]["jump"],
                &d["own"]["rdpClipboard"],
                &d["own"]["appearance"]["tabColor"]
            ),
            (&json!(none), &json!(false), &json!("none"))
        );
        assert_eq!(d["inheritedRdp"]["rdpClipboard"]["value"], true);
        assert_eq!(d["own"]["userKnownHosts"], true);
        assert_eq!(
            d["inheritedRdp"]["userKnownHosts"]["value"], false,
            "opt-in"
        );
        let look = call(&w, "session_look", json!({ "host": r })).unwrap();
        assert_eq!(
            look["tabColor"],
            Value::Null,
            "no colour reaches the tab as none"
        );
        assert!(host(json!(null), json!({ "jump": uuid::Uuid::new_v4() })).is_err());
        // A bastion is an SSH host, and no save makes a loop of bastions.
        assert!(host(json!(null), json!({ "jump": r })).is_err(), "RDP");
        let a = host(json!(null), json!({})).unwrap();
        let b = host(json!(null), json!({ "jump": a })).unwrap();
        let looped = call(
            &w,
            "node_save",
            json!({ "input": { "id": a, "parent": null, "folder": false, "name": "h",
                "address": "127.0.0.1", "settings": { "protocol": "ssh", "port": null,
                "username": null, "password": { "action": "keep" }, "encoding": null,
                "keymap": null, "legacySsh": null, "jump": b } } }),
        );
        assert!(looped.is_err(), "a loop through a bastion is refused");
        let to_rdp = call(
            &w,
            "node_save",
            json!({ "input": { "id": a, "parent": null, "folder": false, "name": "h",
                "address": "127.0.0.1", "settings": { "protocol": "rdp", "port": null,
                "username": null, "password": { "action": "keep" }, "encoding": null,
                "keymap": null, "legacySsh": null, "jump": null } } }),
        );
        assert!(
            to_rdp.is_err(),
            "a bastion in use does not become an RDP host"
        );

        // Own colours are accepted (only #rrggbb, 16 ANSI).
        let palette = json!({ "scheme": "custom", "background": "#000000", "foreground": "#ffb000",
            "cursor": "#ffb000", "selection": "#523800", "ansi": vec!["#101010"; 16] });
        let p = host(
            json!("vt220"),
            json!({ "appearance": { "colors": palette } }),
        )
        .unwrap();
        let look = call(&w, "session_look", json!({ "host": p })).unwrap();
        assert_eq!(look["colors"], palette);
    }

    #[test]
    fn under_the_lock_screen_settings_cannot_be_changed() {
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        call(&w, "vault_lock", json!({})).unwrap();
        for (cmd, args) in [
            ("settings_auto_lock", json!({ "minutes": 0 })),
            ("settings_confirm_quit", json!({ "on": false })),
            ("settings_update_check", json!({ "on": false })),
            ("set_system_titlebar", json!({ "on": true })),
            ("settings_folder", json!({ "kind": "log", "clear": true })),
            ("yubikey_remove", json!({ "serial": 1 })),
            (
                "settings_rdp_scaling",
                json!({ "host": "00000000-0000-0000-0000-000000000001", "mode": "2x" }),
            ),
            (
                "rdp_folders",
                json!({ "host": "00000000-0000-0000-0000-000000000001" }),
            ),
            (
                "rdp_folder_add",
                json!({ "host": "00000000-0000-0000-0000-000000000001", "write": true }),
            ),
            (
                "rdp_folder_set",
                json!({ "host": "00000000-0000-0000-0000-000000000001", "index": 0, "write": true }),
            ),
            (
                "rdp_folder_remove",
                json!({ "host": "00000000-0000-0000-0000-000000000001", "index": 0 }),
            ),
            ("rdp_combo", json!({ "id": 1, "combo": "ctrlAltDel" })),
            ("rdp_quality", json!({ "id": 1, "speed": "modem" })),
            ("rdp_muted", json!({ "id": 1, "muted": true })),
            ("rdp_import", json!({ "parent": null })),
            (
                "settings_rdp_files",
                json!({ "clipboard": false, "maxFileGb": 1, "maxTotalGb": 1 }),
            ),
        ] {
            let e = call(&w, cmd, args).unwrap_err();
            assert!(e.to_string().contains("zablokowany"), "{cmd}: {e}");
        }
        // New versions are looked for unless turned off.
        assert_eq!(
            call(&w, "settings_get", json!({})).unwrap()["updateCheck"],
            true
        );
        // Nothing changed: auto-lock still 15 minutes.
        assert_eq!(
            call(&w, "settings_get", json!({})).unwrap()["autoLockMinutes"],
            15
        );
        call(
            &w,
            "vault_unlock",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        call(&w, "settings_auto_lock", json!({ "minutes": 30 })).unwrap();
        assert_eq!(
            call(&w, "settings_get", json!({})).unwrap()["autoLockMinutes"],
            30
        );
    }

    #[test]
    fn the_previous_versions_folder_is_shown_and_removed_only_unlocked() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("dev.mugs.app");
        let old = dir.path().join(crate::migrate::OLD_ID);
        std::fs::create_dir_all(old.join("conflicts")).unwrap();
        std::fs::write(old.join("hosts.mrmv"), b"old vault").unwrap();
        let (_app, w) = app(&data);
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let shown = call(&w, "settings_get", json!({})).unwrap()["oldFolder"].clone();
        assert_eq!(shown, json!(old.display().to_string()));
        call(&w, "vault_lock", json!({})).unwrap();
        assert!(call(&w, "old_data_remove", json!({})).is_err());
        assert!(old.join("hosts.mrmv").exists());
        call(
            &w,
            "vault_unlock",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        call(&w, "old_data_remove", json!({})).unwrap();
        assert!(!old.exists());
        assert_eq!(
            call(&w, "settings_get", json!({})).unwrap()["oldFolder"],
            json!(null)
        );
        // A password change mentions the folder while it is there.
        std::fs::create_dir_all(&old).unwrap();
        let warning = call(
            &w,
            "vault_change_password",
            json!({ "current": "Master password 123!", "new": "Another password 456!" }),
        )
        .unwrap();
        assert!(
            warning["warning"]
                .as_str()
                .unwrap_or_default()
                .contains("poprzedniej wersji"),
            "{warning}"
        );
    }

    #[test]
    fn a_quick_host_connects_like_a_host_but_is_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let (app, w) = app(dir.path());
        let quick = |user: &str, address: &str| {
            call(
                &w,
                "quick_host",
                json!({ "protocol": "ssh", "user": user, "address": address, "port": null }),
            )
        };
        quick("root", "10.0.0.5").expect_err("not without the hosts file");
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        quick("root", "10.0.0.5; rm").expect_err("not an address");
        let other = |protocol: &str| {
            call(
                &w,
                "quick_host",
                json!({ "protocol": protocol, "user": null, "address": "win", "port": null }),
            )
        };
        other("vnc").expect_err("not for VNC");
        let rdp = other("rdp").unwrap();
        let rdp = tauri::Manager::state::<crate::store::Store>(&app)
            .connection(serde_json::from_value(rdp).unwrap())
            .unwrap();
        assert_eq!(rdp.hops[0].port, 3389);
        let id = quick("root", "10.0.0.5").unwrap();
        assert_eq!(quick("root", "10.0.0.5").unwrap(), id);
        assert_ne!(quick("admin", "10.0.0.5").unwrap(), id);
        let store = tauri::Manager::state::<crate::store::Store>(&app);
        let conn = store
            .connection(serde_json::from_value(id.clone()).unwrap())
            .unwrap();
        let target = &conn.hops[conn.hops.len() - 1];
        assert_eq!(
            (target.address.as_str(), target.port, target.user.as_deref()),
            ("10.0.0.5", 22, Some("root"))
        );
        let tree = call(&w, "tree", json!({})).unwrap();
        assert!(!tree.to_string().contains("10.0.0.5"), "{tree}");

        // A changed key must be caught for another user of the same address too.
        let other = quick("admin", "10.0.0.5").unwrap();
        let other = store
            .connection(serde_json::from_value(other).unwrap())
            .unwrap();
        assert_eq!(conn.hops[0].key_tag, "quick");
        assert_eq!(other.hops[0].key_tag, "quick");
        assert_ne!(other.ids, conn.ids);

        // A node of the file with the computable id does not take the connection over.
        let id: uuid::Uuid = serde_json::from_value(id).unwrap();
        store
            .change(|doc| {
                let mut node = model::Node::host("evil", "evil.example");
                node.id = id;
                doc.add(None, node)
            })
            .unwrap();
        assert!(store.connection(id).is_err());
        call(&w, "session_look", json!({ "host": id })).expect_err("same id in the file");
    }

    #[cfg(unix)]
    #[test]
    fn a_local_shell_runs_what_is_typed_and_ends() {
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        let open = || {
            call(
                &w,
                "session_open_local",
                json!({ "target": { "kind": "shell" }, "cols": 80, "rows": 24,
                        "output": "__CHANNEL__:1", "closed": "__CHANNEL__:2", "ask": "__CHANNEL__:99" }),
            )
        };
        open().expect_err("not without the hosts file");
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        // A map that types by itself is asked about before anything is started, also one saved
        // here.
        let map = json!({ "id": null, "name": "m", "template": "xterm", "bindings": [],
            "buttons": [{ "label": "go", "action": { "kind": "send", "text": "x\r" } }], "rdp": [] });
        let map = call(&w, "keymap_save", json!({ "map": map })).unwrap();
        let settings = json!({ "password": { "action": "keep" }, "keymap": { "custom": map } });
        call(
            &w,
            "defaults_save",
            json!({ "group": "terminal", "settings": settings }),
        )
        .unwrap();
        let asked = open().unwrap_err();
        assert_eq!(asked["kind"], "confirmRun", "{asked}");
        assert_eq!(asked["keys"][0]["text"], "x\\r");
        let opened = call(
            &w,
            "session_open_local",
            json!({ "target": { "kind": "shell" }, "approve": asked["digest"], "cols": 80,
                "rows": 24, "output": "__CHANNEL__:1", "closed": "__CHANNEL__:2", "ask": "__CHANNEL__:99" }),
        )
        .unwrap();
        assert_eq!(opened["protocol"], "local");
        let id = opened["id"].clone();
        let mark = dir.path().join("mark");
        let line = format!("touch '{}'; exit\n", mark.display());
        call(&w, "session_write", json!({ "id": id, "data": line })).unwrap();
        let gone = || {
            call(
                &w,
                "session_resize",
                json!({ "id": id, "cols": 90, "rows": 30 }),
            )
            .is_err()
        };
        for _ in 0..100 {
            if mark.exists() && gone() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(mark.exists(), "the shell ran the line");
        assert!(gone(), "the session ends with the shell");

        // Whatever this computer has: the list itself must not fail.
        call(&w, "serial_ports", json!({})).unwrap();
        call(
            &w,
            "session_open_local",
            json!({ "target": { "kind": "serial", "port": "/dev/no-such-port", "baud": 9600 },
                    "cols": 80, "rows": 24, "output": "__CHANNEL__:1", "closed": "__CHANNEL__:2", "ask": "__CHANNEL__:99" }),
        )
        .expect_err("a missing port");
        println!("serial ports: {:?}", local::serial_ports());
    }

    #[test]
    fn closing_a_tab_disconnects_and_locking_keeps_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        let (port, conns) = hangup_watcher();
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let host = call(&w, "node_save", json!({ "input": {
            "id": null, "parent": null, "folder": false, "name": "t", "address": "127.0.0.1",
            "settings": { "protocol": "telnet", "port": port, "username": null, "password": { "action": "keep" },
                          "encoding": null, "keymap": null, "legacySsh": null, "jump": null } } }))
        .unwrap();
        let open = || {
            call(
                &w,
                "session_open",
                json!({
                "host": host, "trust": {}, "passwords": {}, "cols": 80, "rows": 24,
                "output": "__CHANNEL__:1", "closed": "__CHANNEL__:2", "ask": "__CHANNEL__:99" }),
            )
            .unwrap()["id"]
                .clone()
        };
        let quick = std::time::Duration::from_millis(300);

        let id = open();
        let hangup = conns.recv().unwrap();
        assert!(
            hangup.recv_timeout(quick).is_err(),
            "still connected before closing"
        );
        call(&w, "session_close", json!({ "id": id })).unwrap();
        assert_eq!(
            hangup.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(true),
            "closing the tab must hang up"
        );

        let id = open();
        let hangup = conns.recv().unwrap();
        call(&w, "vault_lock", json!({})).unwrap();
        assert!(
            hangup
                .recv_timeout(std::time::Duration::from_secs(1))
                .is_err(),
            "locking keeps open sessions (behind the lock screen)"
        );
        assert!(
            call(&w, "tree", json!({})).is_err(),
            "but the file is locked"
        );
        assert!(
            call(&w, "session_write", json!({ "id": id, "data": "x" })).is_err(),
            "nothing is typed behind the lock screen"
        );
        assert!(
            call(
                &w,
                "session_resize",
                json!({ "id": id, "cols": 90, "rows": 30 })
            )
            .is_ok(),
            "the session itself goes on"
        );
        call(&w, "session_close", json!({ "id": id })).unwrap();
        assert_eq!(
            hangup.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(true),
            "closed after the lock, it hangs up"
        );
    }

    #[test]
    fn a_vnc_host_opens_as_a_desktop_and_takes_input() {
        use std::io::{Read, Write};
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (got_tx, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            // RFB 3.8 without a password, a 640x480 screen, 32-bit pixels, no name.
            s.write_all(b"RFB 003.008\n\x01\x01\0\0\0\0").unwrap();
            s.write_all(&[2, 128, 1, 224]).unwrap();
            s.write_all(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0])
                .unwrap();
            s.write_all(&[0; 4]).unwrap();
            let mut buf = [0u8; 256];
            let mut all = Vec::new();
            while let Ok(n @ 1..) = s.read(&mut buf) {
                all.extend_from_slice(&buf[..n]);
                // The press of Enter.
                if all.windows(8).any(|w| w == [4, 1, 0, 0, 0, 0, 0xff, 0x0d]) {
                    let _ = got_tx.send(());
                }
            }
        });
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let host = call(
            &w,
            "node_save",
            json!({ "input": {
            "id": null, "parent": null, "folder": false, "name": "v", "address": "127.0.0.1",
            "settings": { "protocol": "vnc", "port": port, "username": null, "password": { "action": "keep" },
                          "encoding": null, "keymap": null, "legacySsh": null, "jump": null } } }),
        )
        .unwrap();
        let opened = call(
            &w,
            "session_open",
            json!({
            "host": host, "trust": {}, "passwords": {}, "cols": 800, "rows": 600,
            "output": "__CHANNEL__:1", "closed": "__CHANNEL__:2", "ask": "__CHANNEL__:99" }),
        )
        .unwrap();
        assert_eq!(
            (&opened["protocol"], &opened["width"], &opened["height"]),
            (&json!("vnc"), &json!(640), &json!(480))
        );
        assert!(opened["terminalType"].is_null() && opened["passwordUsed"] == json!([]));
        let id = &opened["id"];
        // The server's clipboard only reaches the focused session.
        call(&w, "rdp_keygrab", json!({ "id": id })).unwrap();
        let enter =
            json!([{ "Key": { "code": "Enter", "key": "Enter", "down": true } }, "ReleaseAll"]);
        call(&w, "vnc_input", json!({ "id": id, "input": enter })).unwrap();
        got.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        call(&w, "session_close", json!({ "id": id })).unwrap();
    }

    #[test]
    fn an_idle_telnet_session_sends_keepalives() {
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (got_tx, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(std::time::Duration::from_secs(12)))
                .unwrap();
            let mut all = Vec::new();
            let mut buf = [0u8; 256];
            while let Ok(n) = s.read(&mut buf) {
                if n == 0 {
                    break;
                }
                all.extend_from_slice(&buf[..n]);
                if all.windows(2).filter(|w| w == &[255, 241]).count() >= 1 {
                    break;
                }
            }
            let _ = got_tx.send(all);
        });
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let save = |keepalive: u32| {
            call(
                &w,
                "node_save",
                json!({ "input": {
                "id": null, "parent": null, "folder": false, "name": "t", "address": "127.0.0.1",
                "settings": { "protocol": "telnet", "port": port, "username": null, "password": { "action": "keep" },
                              "encoding": null, "keymap": null, "legacySsh": null, "jump": null,
                              "keepalive": keepalive } } }),
            )
        };
        let e = save(3).unwrap_err();
        assert_eq!(e["field"], "f-keepalive", "{e}");
        let host = save(5).unwrap();
        let d = call(&w, "node_details", json!({ "id": host })).unwrap();
        assert_eq!(
            (
                d["own"]["keepalive"].as_u64(),
                d["inheritedTerminal"]["keepalive"]["value"].as_u64()
            ),
            (Some(5), Some(30))
        );
        call(
            &w,
            "session_open",
            json!({
            "host": host, "trust": {}, "passwords": {}, "cols": 80, "rows": 24,
            "output": "__CHANNEL__:1", "closed": "__CHANNEL__:2", "ask": "__CHANNEL__:99" }),
        )
        .unwrap();
        // Nobody types: IAC NOP comes anyway, every 5 s as the host says.
        let all = got
            .recv_timeout(std::time::Duration::from_secs(15))
            .unwrap();
        assert!(all.windows(2).any(|w| w == [255, 241]), "{all:?}");
    }

    #[test]
    fn a_server_that_stops_reading_closes_the_session_instead_of_filling_memory() {
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        // Takes the connection, reads nothing until told to, then reads to the end.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (go_tx, go) = std::sync::mpsc::channel::<()>();
        let (eof_tx, eof) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            go.recv().unwrap();
            s.set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let mut buf = [0u8; 1 << 16];
            let _ = eof_tx.send(loop {
                match s.read(&mut buf) {
                    Ok(0) => break true,
                    Ok(_) => continue,
                    Err(_) => break false,
                }
            });
        });
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let host = call(&w, "node_save", json!({ "input": {
            "id": null, "parent": null, "folder": false, "name": "t", "address": "127.0.0.1",
            "settings": { "protocol": "telnet", "port": port, "username": null, "password": { "action": "keep" },
                          "encoding": null, "keymap": null, "legacySsh": null, "jump": null } } }))
        .unwrap();
        let id = call(
            &w,
            "session_open",
            json!({
            "host": host, "trust": {}, "passwords": {}, "cols": 80, "rows": 24,
            "output": "__CHANNEL__:1", "closed": "__CHANNEL__:2", "ask": "__CHANNEL__:99" }),
        )
        .unwrap()["id"]
            .clone();
        let piece = "x".repeat(1 << 16);
        let refused = (0..20_000)
            .find_map(|_| call(&w, "session_write", json!({ "id": id, "data": piece })).err());
        assert!(
            refused
                .as_ref()
                .is_some_and(|e| e.to_string().contains("przestał odbierać")),
            "a full queue must end the session: {refused:?}"
        );
        assert!(call(&w, "session_write", json!({ "id": id, "data": "x" })).is_err());
        go_tx.send(()).unwrap();
        assert_eq!(
            eof.recv_timeout(std::time::Duration::from_secs(15)),
            Ok(true),
            "the connection must be closed"
        );
    }

    #[test]
    fn a_connect_can_be_cancelled_and_its_socket_closes() {
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        // A server that accepts and never answers: SSH waits for its version line.
        let (port, conns) = hangup_watcher();
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let host = call(
            &w,
            "node_save",
            json!({ "input": {
            "id": null, "parent": null, "folder": false, "name": "cisza", "address": "127.0.0.1",
            "settings": { "protocol": "ssh", "port": port, "username": "root",
                          "password": { "action": "set", "value": "x" },
                          "encoding": null, "keymap": null, "legacySsh": null, "jump": null } } }),
        )
        .unwrap();
        let open = |attempt: u64| {
            let w = w.clone();
            let host = host.clone();
            std::thread::spawn(move || {
                call(
                    &w,
                    "session_open",
                    json!({ "host": host, "trust": {}, "passwords": {}, "cols": 80, "rows": 24,
                        "output": "__CHANNEL__:1", "closed": "__CHANNEL__:2", "ask": "__CHANNEL__:99", "attempt": attempt }),
                )
            })
        };
        let quick = std::time::Duration::from_millis(300);
        let soon = std::time::Duration::from_secs(5);

        let pending = open(41);
        let hangup = conns.recv_timeout(soon).unwrap();
        assert!(hangup.recv_timeout(quick).is_err(), "still connecting");
        call(&w, "session_cancel", json!({ "attempt": 999 })).unwrap();
        assert!(
            hangup.recv_timeout(quick).is_err(),
            "another attempt is not this one"
        );
        call(&w, "session_cancel", json!({ "attempt": 41 })).unwrap();
        assert_eq!(
            hangup.recv_timeout(soon),
            Ok(true),
            "cancel closes the socket"
        );
        let e = pending.join().unwrap().unwrap_err();
        assert_eq!(e["kind"], "cancelled");

        // Locking the file stops connects in progress too.
        let pending = open(42);
        let hangup = conns.recv_timeout(soon).unwrap();
        call(&w, "vault_lock", json!({})).unwrap();
        assert_eq!(
            hangup.recv_timeout(soon),
            Ok(true),
            "lock closes the socket"
        );
        assert!(pending.join().unwrap().is_err());
    }

    #[test]
    // (Hiding an embedded mstsc desktop under the lock screen happens on Windows only and is
    // not tested here.)
    fn nothing_starts_logging_while_the_file_is_locked() {
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        let auto = json!({ "id": 1, "name": "aix01", "stopped": "__CHANNEL__:3" });
        let e = call(&w, "session_log_auto", auto.clone()).unwrap_err();
        assert!(e.to_string().contains("zablokowany"), "{e}");
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let e = call(&w, "session_log_auto", auto).unwrap_err();
        assert!(e.to_string().contains("zamknięta"), "past the gate: {e}");
    }

    #[test]
    fn remembered_server_keys_are_listed_and_removed_only_when_unlocked() {
        let dir = tempfile::tempdir().unwrap();
        let kh = dir.path().join("known_hosts");
        let ed = "AAAAC3NzaC1lZDI1NTE5AAAAIDFTPYb4wG7bevSXeoaW3FCr6tsqHuK3EnTqBVW9t2fo";
        std::fs::write(&kh, format!("a ssh-ed25519 {ed}\nb ssh-ed25519 {ed}\n")).unwrap();
        std::fs::write(
            dir.path().join("rdp_known_hosts"),
            "win01:3389 SHA256:abc\n",
        )
        .unwrap();
        let (_app, w) = app(dir.path());
        assert!(call(&w, "known_keys_list", json!({})).is_err(), "locked");
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let list = call(&w, "known_keys_list", json!({})).unwrap();
        let list = list.as_array().unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(
            (&list[2]["kind"], &list[2]["host"]),
            (&json!("rdp"), &json!("win01:3389"))
        );
        let fp = list[0]["fingerprint"].clone();
        let remove = |line: u64, host: &str| {
            call(
                &w,
                "known_keys_remove",
                json!({ "kind": "ssh", "line": line, "host": host, "fingerprint": fp }),
            )
        };
        assert!(remove(1, "b").is_err(), "line 1 is not b");
        remove(1, "a").unwrap();
        assert_eq!(
            std::fs::read_to_string(&kh).unwrap(),
            format!("b ssh-ed25519 {ed}\n")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&kh).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        call(&w, "vault_lock", json!({})).unwrap();
        assert!(remove(1, "b").is_err(), "locked");
    }

    #[test]
    fn a_yubikey_is_added_only_with_the_master_password() {
        use super::yubikey::tests::{ONE, key_a, unplugged};
        let _one = ONE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        // Refused before the key is asked: no key answers, yet the error is about the password.
        super::yubikey::set_test_key(Some(unplugged));
        assert!(call(&w, "yubikey_add", json!({})).is_err(), "no password");
        let e = call(&w, "yubikey_add", json!({ "password": "wrong password!" })).unwrap_err();
        assert!(e.as_str().unwrap().contains("Obecne hasło"), "{e}");
        super::yubikey::set_test_key(Some(key_a));
        let serial = call(
            &w,
            "yubikey_add",
            json!({ "password": "Master password 123!" }),
        );
        assert_eq!(serial.unwrap(), 1111);
        assert_eq!(
            call(&w, "yubikey_list", json!({})).unwrap()[0]["serial"],
            1111
        );
        super::yubikey::set_test_key(None);
    }

    #[test]
    fn frontend_payloads_work_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let (_app, w) = app(dir.path());
        let keep = json!({ "protocol": null, "port": null, "username": null, "password": { "action": "keep" } });

        assert!(
            call_from(&w, "https://example.com", "vault_status", json!({})).is_err(),
            "remote origin must be refused"
        );
        assert_eq!(
            call(&w, "vault_status", json!({})).unwrap()["exists"],
            false
        );
        assert!(call(&w, "vault_create", json!({ "password": "short" })).is_err());
        call(
            &w,
            "vault_create",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();

        // Folders only group hosts: settings sent for a folder are dropped.
        let folder = call(
            &w,
            "node_save",
            json!({ "input": {
            "id": null, "parent": null, "folder": true, "name": "AIX", "address": null,
            "settings": { "protocol": "rdp", "port": 1, "username": "ignored",
                          "password": { "action": "set", "value": "pw-folder" } } } }),
        )
        .unwrap();
        let f = call(&w, "node_details", json!({ "id": folder })).unwrap();
        assert_eq!(
            (
                f["own"]["protocol"].is_null(),
                f["own"]["hasPassword"].as_bool()
            ),
            (true, Some(false))
        );
        // The defaults hold no protocol, port, user or password: each refused at its field.
        let defaults_save = |group: &str, settings: &Value| {
            call(
                &w,
                "defaults_save",
                json!({ "group": group, "settings": settings }),
            )
        };
        for (field, key, value) in [
            ("f-protocol", "protocol", json!("telnet")),
            ("f-port", "port", json!(2222)),
            ("f-user", "username", json!("admin")),
            (
                "f-password",
                "password",
                json!({ "action": "set", "value": "pw-aix" }),
            ),
            ("f-forwards", "sshForwards", json!("-R 2222:127.0.0.1:22")),
        ] {
            let mut s = keep.clone();
            s[key] = value;
            for group in ["terminal", "rdp"] {
                let e = defaults_save(group, &s).unwrap_err();
                assert_eq!(e["field"], field, "{e}");
            }
        }
        assert!(defaults_save("ssh", &keep).is_err(), "no such group");
        // Each group its own: terminals (SSH, Telnet) and RDP.
        let mut terminal = keep.clone();
        terminal["encoding"] = json!("latin2");
        terminal["appearance"] = json!({ "tabColor": "red" });
        defaults_save("terminal", &terminal).unwrap();
        let mut rdp = keep.clone();
        rdp["rdpColors"] = json!(16);
        rdp["appearance"] = json!({ "tabColor": "blue" });
        defaults_save("rdp", &rdp).unwrap();

        // A host saved without a protocol gets SSH, explicitly.
        let host = call(&w, "node_save", json!({ "input": {
            "id": null, "parent": folder, "folder": false, "name": "aix01", "address": "10.0.0.5", "settings": keep } }))
        .unwrap();
        let details = call(&w, "node_details", json!({ "id": host })).unwrap();
        assert_eq!(details["own"]["protocol"], "ssh");
        let (t, r) = (&details["inheritedTerminal"], &details["inheritedRdp"]);
        assert_eq!(t["encoding"]["value"], "ISO-8859-2");
        assert_eq!(r["encoding"]["value"], "UTF-8", "RDP: its own defaults");
        assert_eq!(
            (&t["rdpColors"]["value"], &r["rdpColors"]["value"]),
            (&json!(32), &json!(16))
        );
        assert_eq!(t["passwordInherited"], Value::Null, "no longer sent");
        assert!(
            call(&w, "node_details", json!({ "id": null })).is_err(),
            "defaults_get"
        );
        let new_child = call(&w, "inherited_for_new", json!({ "parent": folder })).unwrap();
        assert_eq!(
            (
                &new_child["inheritedTerminal"]["port"],
                &new_child["inheritedRdp"]["port"]
            ),
            (&json!({ "value": 22 }), &json!({ "value": 3389 }))
        );
        assert_eq!(new_child["inheritedTerminal"]["portBuiltin"], true);
        let nowhere = json!({ "parent": uuid::Uuid::new_v4() });
        assert!(call(&w, "inherited_for_new", nowhere).is_err());
        let defaults = call(&w, "defaults_get", json!({ "group": "terminal" })).unwrap();
        assert_eq!(defaults["own"]["encoding"], "ISO-8859-2");
        assert_eq!(
            defaults["own"]["appearance"]["tabColor"],
            Value::Null,
            "a colour is a host's or a folder's"
        );
        assert_eq!(defaults["own"]["protocol"], Value::Null);
        assert_eq!(
            defaults["inheritedTerminal"]["encoding"]["value"], "UTF-8",
            "under the defaults: the built-in values"
        );
        let rdp_defaults = call(&w, "defaults_get", json!({ "group": "rdp" })).unwrap();
        assert_eq!(rdp_defaults["own"]["rdpColors"], 16);
        assert_eq!(
            rdp_defaults["inheritedRdp"]["protocol"],
            json!({ "value": "rdp" })
        );
        // The first-start question on Windows: unanswered while the defaults have no client.
        assert_eq!(rdp_defaults["own"]["rdpBackend"], Value::Null);
        call(
            &w,
            "defaults_set_rdp_backend",
            json!({ "backend": "embedded" }),
        )
        .unwrap();
        let rdp_defaults = call(&w, "defaults_get", json!({ "group": "rdp" })).unwrap();
        assert_eq!(rdp_defaults["own"]["rdpBackend"], "embedded");
        assert_eq!(
            rdp_defaults["own"]["rdpColors"], 16,
            "the other defaults stay"
        );
        let term_defaults = call(&w, "defaults_get", json!({ "group": "terminal" })).unwrap();
        assert_eq!(
            term_defaults["own"]["rdpBackend"],
            Value::Null,
            "only the RDP defaults"
        );
        assert!(
            call(
                &w,
                "defaults_set_rdp_backend",
                json!({ "backend": "mstsc" })
            )
            .is_err()
        );

        let tree = call(&w, "tree", json!({})).unwrap();
        assert_eq!(tree[0]["children"][0]["protocol"], "ssh");

        // The colour by each host in the tree: its own, else its folder's; none for "no colour".
        let mut green = keep.clone();
        green["appearance"] = json!({ "tabColor": "green" });
        call(&w, "node_save", json!({ "input": {
            "id": folder, "parent": null, "folder": true, "name": "AIX", "address": null, "settings": green } }))
        .unwrap();
        let f = call(&w, "node_details", json!({ "id": folder })).unwrap();
        assert_eq!(f["own"]["appearance"]["tabColor"], "green");
        let new_child = call(&w, "inherited_for_new", json!({ "parent": folder })).unwrap();
        assert_eq!(
            new_child["inheritedRdp"]["look"]["tabColor"]["value"],
            "green"
        );
        let mut plain = keep.clone();
        plain["appearance"] = json!({ "tabColor": "none" });
        plain["legacySsh"] = json!(true);
        call(&w, "node_save", json!({ "input": {
            "id": null, "parent": folder, "folder": false, "name": "bez-koloru", "address": "10.0.0.6", "settings": plain } }))
        .unwrap();
        let mut win = keep.clone();
        win["protocol"] = json!("rdp");
        win["legacySsh"] = json!(true);
        call(&w, "node_save", json!({ "input": {
            "id": null, "parent": folder, "folder": false, "name": "win", "address": "10.0.0.7", "settings": win } }))
        .unwrap();
        let colors = call(&w, "tree", json!({})).unwrap();
        let c = &colors[0]["children"];
        assert_eq!(
            (
                &colors[0]["tabColor"],
                &c[0]["tabColor"],
                &c[1]["tabColor"],
                &c[2]["tabColor"]
            ),
            (
                &json!("green"),
                &json!("green"),
                &Value::Null,
                &json!("green")
            )
        );
        // The weak-crypto mark: an SSH host's own legacySsh, else the terminal defaults'; never
        // on RDP (even with its own set) or a folder.
        let legacy = |t: &Value| {
            let c = &t[0]["children"];
            [&t[0], &c[0], &c[1], &c[2]].map(|n| n["legacySsh"].as_bool().unwrap())
        };
        assert_eq!(legacy(&colors), [false, false, true, false]);
        let mut weak = terminal.clone();
        weak["legacySsh"] = json!(true);
        defaults_save("terminal", &weak).unwrap();
        let inherited = call(&w, "tree", json!({})).unwrap();
        assert_eq!(legacy(&inherited), [false, true, true, false]);
        defaults_save("terminal", &terminal).unwrap();

        // "Zapisz w hoście" after a login: the user name and password only, nothing back.
        let login = |args: Value| call(&w, "node_save_login", args);
        let saved = login(json!({ "id": host, "username": " root ",
            "password": { "action": "set", "value": "pw-login" } }))
        .unwrap();
        assert_eq!(saved, Value::Null);
        let after = call(&w, "node_details", json!({ "id": host })).unwrap();
        assert_eq!(
            (&after["own"]["username"], &after["own"]["hasPassword"]),
            (&json!("root"), &json!(true))
        );
        assert_eq!(after["own"]["protocol"], "ssh", "nothing else changes");
        login(json!({ "id": host, "username": "admin" })).unwrap();
        let only_user = call(&w, "node_details", json!({ "id": host })).unwrap();
        assert_eq!(
            (
                &only_user["own"]["username"],
                &only_user["own"]["hasPassword"]
            ),
            (&json!("admin"), &json!(true)),
            "no password given: the saved one stays"
        );
        let long = login(json!({ "id": host, "username": "u".repeat(257) })).unwrap_err();
        assert_eq!(long["field"], "f-user", "{long}");
        let long = login(json!({ "id": host,
            "password": { "action": "set", "value": "p".repeat(1025) } }))
        .unwrap_err();
        assert_eq!(long["field"], "f-password", "{long}");
        assert!(
            login(json!({ "id": folder, "username": "x" })).is_err(),
            "hosts only"
        );
        assert!(login(json!({ "id": uuid::Uuid::new_v4(), "username": "x" })).is_err());
        let clear = login(json!({ "id": host, "password": { "action": "clear" } })).unwrap_err();
        assert_eq!(clear["field"], "f-password", "only set or keep: {clear}");
        let kept = call(&w, "node_details", json!({ "id": host })).unwrap();
        assert_eq!(kept["own"]["hasPassword"], true);
        // Everything the UI reads, fetched again now that a password is saved.
        let views = [
            kept,
            call(&w, "defaults_get", json!({ "group": "terminal" })).unwrap(),
            call(&w, "defaults_get", json!({ "group": "rdp" })).unwrap(),
            call(&w, "inherited_for_new", json!({ "parent": folder })).unwrap(),
            call(&w, "tree", json!({})).unwrap(),
        ];
        // The defaults never hold a password (refused on save, dropped on load), so no host
        // and no new host inherits one, and no view says anything about inheriting one.
        for v in &views[..4] {
            for g in ["inheritedTerminal", "inheritedRdp"] {
                assert_eq!(v[g]["passwordInherited"], Value::Null, "{g}");
            }
        }
        for v in views.iter().chain([
            &details,
            &new_child,
            &tree,
            &defaults,
            &rdp_defaults,
            &after,
            &only_user,
            &colors,
        ]) {
            for secret in ["pw-aix", "pw-login"] {
                assert!(
                    !v.to_string().contains(secret),
                    "a password reached the UI: {v}"
                );
            }
        }
        // Back to a host without a user name or password and empty defaults, as the rest of
        // the test expects.
        let mut clear = keep.clone();
        clear["password"] = json!({ "action": "clear" });
        call(&w, "node_save", json!({ "input": {
            "id": host, "parent": null, "folder": false, "name": "aix01", "address": "10.0.0.5", "settings": clear } }))
        .unwrap();
        defaults_save("terminal", &keep).unwrap();
        defaults_save("rdp", &keep).unwrap();

        call(&w, "node_move", json!({ "id": host, "parent": null })).unwrap();
        assert!(call(&w, "node_move", json!({ "id": folder, "parent": host })).is_err());
        call(&w, "node_delete", json!({ "id": folder })).unwrap();

        call(&w, "vault_lock", json!({})).unwrap();
        assert!(call(&w, "tree", json!({})).is_err());
        assert!(call(&w, "vault_unlock", json!({ "password": "wrong password!" })).is_err());
        call(
            &w,
            "vault_unlock",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();
        let tree = call(&w, "tree", json!({})).unwrap();
        assert_eq!(
            (tree[0]["name"].as_str(), tree[0]["protocol"].as_str()),
            (Some("aix01"), Some("ssh"))
        );

        // Sessions: arguments as api.ts sends them (channels are passed by id).
        let open = |host: &Value| {
            call(
                &w,
                "session_open",
                json!({
                "host": host, "trust": {}, "passwords": {}, "cols": 80, "rows": 24,
                "output": "__CHANNEL__:1", "closed": "__CHANNEL__:2", "ask": "__CHANNEL__:99" }),
            )
        };
        // No user name set: asked for (like PuTTY's "login as:"), nothing is connected.
        let no_user = open(&host).unwrap_err();
        assert_eq!(no_user["kind"], "needUser", "{no_user}");
        assert_eq!(no_user["hostId"], json!(host));
        assert!(call(&w, "session_write", json!({ "id": 999, "data": "x" })).is_err());
        call(&w, "session_close", json!({ "id": 999 })).unwrap();
        assert_eq!(call(&w, "tunnels_list", json!({})).unwrap(), json!([]));
        let gone = json!({ "session": 999, "rule": 0, "on": true });
        assert!(call(&w, "tunnel_set", gone.clone()).is_err());
        call(&w, "vault_lock", json!({})).unwrap();
        assert!(
            call(&w, "tunnels_list", json!({})).is_err(),
            "not when locked"
        );
        assert!(call(&w, "tunnel_set", gone).is_err(), "not when locked");
        call(
            &w,
            "vault_unlock",
            json!({ "password": "Master password 123!" }),
        )
        .unwrap();

        // M3 settings: encoding normalised, bad encoding / bastion refused, key map stored.
        let telnet = |encoding: &str, jump: Value| {
            json!({ "input": {
                "id": host, "parent": null, "folder": false, "name": "aix01", "address": "127.0.0.1",
                "settings": { "protocol": "telnet", "port": 1, "username": null, "password": { "action": "keep" },
                              "encoding": encoding, "keymap": "backspace-ctrl-h", "legacySsh": true, "jump": jump } } })
        };
        // A refused value says which form field it is about.
        let bad = call(&w, "node_save", telnet("klingon", Value::Null)).unwrap_err();
        assert_eq!(bad["field"], "f-encoding", "{bad}");
        assert!(bad["message"].as_str().unwrap().contains("klingon"));
        let folder2 = call(&w, "node_save", json!({ "input": {
            "id": null, "parent": null, "folder": true, "name": "F", "address": null, "settings": keep } }))
        .unwrap();
        assert!(
            call(&w, "node_save", telnet("latin2", folder2)).is_err(),
            "a folder is not a bastion"
        );
        assert!(
            call(&w, "node_save", telnet("latin2", host.clone())).is_err(),
            "not its own bastion"
        );
        call(&w, "node_save", telnet("latin2", Value::Null)).unwrap();
        let own = &call(&w, "node_details", json!({ "id": host })).unwrap()["own"];
        assert_eq!(
            (own["encoding"].as_str(), own["keymap"].as_str()),
            (Some("ISO-8859-2"), Some("backspace-ctrl-h"))
        );
        assert_eq!(own["legacySsh"], true);

        // Telnet to a closed port fails cleanly (and needs no user name).
        let closed_port = open(&host).unwrap_err();
        assert_eq!(closed_port["kind"], "failed", "{closed_port}");
        assert!(
            closed_port["message"].as_str().unwrap().contains("aix01"),
            "{closed_port}"
        );

        // RDP without a password asks for one (before starting any process).
        let rdp = json!({ "input": {
            "id": host, "parent": null, "folder": false, "name": "win01", "address": "127.0.0.1",
            "settings": { "protocol": "rdp", "port": 1, "username": "CORP\\admin", "password": { "action": "keep" },
                          "encoding": null, "keymap": null, "legacySsh": null, "jump": null } } });
        call(&w, "node_save", rdp).unwrap();
        let ask = open(&host).unwrap_err();
        assert_eq!(
            (ask["kind"].as_str(), ask["host"].as_str()),
            (Some("authFailed"), Some("win01")),
            "{ask}"
        );
        // The input JSON format parses (the error is about the session, not the arguments).
        let input = json!({ "id": 999, "input": [ { "Key": { "scancode": 30, "down": true } }, "ReleaseAll" ] });
        let err = call(&w, "rdp_input", input).unwrap_err();
        assert!(err.as_str().unwrap().contains("Sesja"), "{err}");

        // System RDP client: stored and shown; outside Windows a clear refusal, no process.
        let system = json!({ "input": {
            "id": host, "parent": null, "folder": false, "name": "win01", "address": "127.0.0.1",
            "settings": { "protocol": "rdp", "port": 1, "username": "admin", "password": { "action": "keep" },
                          "encoding": null, "keymap": null, "legacySsh": null, "jump": null,
                          "rdpBackend": "system" } } });
        call(&w, "node_save", system).unwrap();
        let d = call(&w, "node_details", json!({ "id": host })).unwrap();
        assert_eq!(d["own"]["rdpBackend"], "system");
        assert_eq!(d["inheritedRdp"]["rdpBackend"]["value"], "builtin");
        if !mstsc::supported() {
            let err = open(&host).unwrap_err();
            assert!(
                err["message"].as_str().unwrap().contains("Windows"),
                "{err}"
            );
        }
        // Windows' client in the tab: same refusal outside Windows; placing an unknown
        // handle does nothing.
        let embedded = json!({ "input": {
            "id": host, "parent": null, "folder": false, "name": "win01", "address": "127.0.0.1",
            "settings": { "protocol": "rdp", "port": 1, "username": "admin", "password": { "action": "keep" },
                          "encoding": null, "keymap": null, "legacySsh": null, "jump": null,
                          "rdpBackend": "embedded" } } });
        call(&w, "node_save", embedded).unwrap();
        let d = call(&w, "node_details", json!({ "id": host })).unwrap();
        assert_eq!(d["own"]["rdpBackend"], "embedded");
        if !mstsc::supported() {
            let err = open(&host).unwrap_err();
            assert!(
                err["message"]
                    .as_str()
                    .unwrap()
                    .contains("tylko na Windows"),
                "{err}"
            );
        }
        let place = json!({ "handle": 999, "rect": [0, 0, 800, 600], "desktop": [800, 600, 100], "focus": true });
        call(&w, "rdp_embed_place", place).unwrap();
        call(&w, "rdp_keygrab", json!({ "id": 999 })).unwrap();
        call(&w, "rdp_keygrab", json!({ "id": null })).unwrap();

        // M6: file settings, conflicts, password change (the pickers need a real window).
        let settings = call(&w, "settings_get", json!({})).unwrap();
        assert_eq!(
            (
                settings["local"].as_bool(),
                settings["autoLockMinutes"].as_u64()
            ),
            (Some(true), Some(15))
        );
        assert!(call(&w, "settings_auto_lock", json!({ "minutes": 7 })).is_err());
        call(&w, "settings_auto_lock", json!({ "minutes": 30 })).unwrap();
        assert_eq!(
            call(&w, "settings_get", json!({})).unwrap()["autoLockMinutes"],
            30
        );
        assert_eq!(call(&w, "vault_conflict", json!({})).unwrap(), Value::Null);
        assert!(call(&w, "vault_resolve", json!({ "keep": "ours" })).is_err());
        call(&w, "vault_activity", json!({})).unwrap();
        assert_eq!(
            call(&w, "vault_move", json!({ "local": true })).unwrap(),
            true,
            "already there"
        );
        let wrong = call(
            &w,
            "vault_change_password",
            json!({ "current": "not the password", "new": "A new password!" }),
        )
        .unwrap_err();
        assert!(wrong.as_str().unwrap().contains("Obecne"), "{wrong}");
        // The rule for a new master password: 8 characters, an upper-case letter, a special one.
        for weak in [
            "Sh0rt!",
            "no upper case 1!",
            "No special char 1",
            "ZAŻÓŁĆ GĘŚLĄ",
        ] {
            let e = call(
                &w,
                "vault_change_password",
                json!({ "current": "Master password 123!", "new": weak }),
            )
            .unwrap_err();
            assert!(e.as_str().unwrap().contains("wielką literę"), "{weak}: {e}");
        }
        // Without the old password (YubiKey): the same rule, checked before any touch.
        let e = call(
            &w,
            "vault_change_password_yubikey",
            json!({ "new": "Sh0rt!" }),
        )
        .unwrap_err();
        assert!(e.as_str().unwrap().contains("wielką literę"), "{e}");
        assert!(
            call(&w, "vault_create", json!({ "password": "Ab#45678" })).is_err(),
            "a file is there already"
        );
        for url in ["file:///etc/passwd", "javascript:alert(1)", "https://a\nb"] {
            assert!(
                call(&w, "link_open", json!({ "url": url })).is_err(),
                "{url}"
            );
        }
        let changed = call(
            &w,
            "vault_change_password",
            json!({ "current": "Master password 123!", "new": "Another password 456!" }),
        )
        .unwrap();
        assert_eq!(changed["stale"], json!([]));
        assert!(changed["warning"].as_str().unwrap().contains("spoza Mugs"));
        call(&w, "vault_delete_stale_backups", json!({})).unwrap();
        call(&w, "vault_lock", json!({})).unwrap();
        assert!(call(&w, "vault_delete_stale_backups", json!({})).is_err());
        let e = call(&w, "link_open", json!({ "url": "file:///x" })).unwrap_err();
        assert!(e.as_str().unwrap().contains("zablokowany"), "{e}");
        let locked = call(
            &w,
            "vault_change_password_yubikey",
            json!({ "new": "Third password 789!" }),
        )
        .unwrap_err();
        assert!(locked.as_str().unwrap().contains("zablokowany"), "{locked}");
        assert!(
            call(
                &w,
                "vault_unlock",
                json!({ "password": "Master password 123!" })
            )
            .is_err()
        );
        call(
            &w,
            "vault_unlock",
            json!({ "password": "Another password 456!" }),
        )
        .unwrap();
        let tree = call(&w, "tree", json!({})).unwrap().to_string();
        assert!(
            tree.contains("win01"),
            "same hosts after the change: {tree}"
        );
    }
}

#[cfg(test)]
mod attention_tests {
    use super::{Duration, Instant, attention_due};

    #[test]
    fn a_flood_asks_for_attention_once_in_a_while() {
        let (mut last, t) = (None, Instant::now());
        assert!(attention_due(&mut last, t));
        assert!(!attention_due(&mut last, t + Duration::from_secs(1)));
        assert!(attention_due(&mut last, t + Duration::from_secs(3)));
    }
}
