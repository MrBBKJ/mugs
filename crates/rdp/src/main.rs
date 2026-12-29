//! Separate RDP process (IronRDP), driven by the app over `rdp-proto` on stdin/stdout.
//!
//! Protocol: the first request must be `Connect`; then any other `Request`.
//! Output is `Event`s. The process exits when the session ends or stdin closes.
//! Nothing secret is ever written to stderr.

#[macro_use]
extern crate lang;

mod cards;
mod clipboard;
mod devices;
mod dib;
mod drives;
mod graphics;
mod kerberos;
mod outbox;
mod printers;
mod sound;
mod tls;
mod webauthn;

/// Small freed blocks are wiped (crate `wipe`).
#[global_allocator]
static ALLOC: wipe::Wiping = wipe::Wiping(std::alloc::System);

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine as _;
use ironrdp_connector::connection_activation::ConnectionActivationState;
use ironrdp_connector::{
    ClientConnector, ConnectionResult, ConnectorResult, Credentials, DesktopSize, ServerName,
};
use ironrdp_core::{EncodeResult, ReadCursor, WriteBuf, decode_cursor};
use ironrdp_displaycontrol::client::DisplayControlClient;
use ironrdp_displaycontrol::pdu::{DisplayControlMonitorLayout, MonitorLayoutEntry};
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_input::{Database, MouseButton, MousePosition, Operation, Scancode, WheelRotations};
use ironrdp_pdu::fast_path::{FastPathHeader, FastPathUpdatePdu, Fragmentation};
use ironrdp_pdu::gcc;
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_pdu::rdp::autodetect::AutoDetectRequest;
use ironrdp_pdu::rdp::capability_sets::client_codecs_capabilities;
use ironrdp_pdu::rdp::client_info::{CompressionType, PerformanceFlags, TimezoneInfo};
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStageBuilder, ActiveStageOutput, fast_path};
use ironrdp_tokio::{NetworkClient, split_tokio_framed};
use rdp_proto::{Connect, Event, Input, MAX_FRAME_BYTES, Monitor, Quality, Request};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use zeroize::Zeroize;

/// Largest desktop accepted from a server (also the RDP display-control maximum).
const MAX_SIDE: u16 = 8192;

/// A desktop size from the server that can be shown: no side 0 (nothing to index) or above
/// [`MAX_SIDE`].
fn desktop_ok(width: u16, height: u16) -> bool {
    (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height)
}

trait Stream: AsyncRead + AsyncWrite + Send + Sync + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Sync + Unpin> Stream for T {}
type Framed = ironrdp_tokio::TokioFramed<Box<dyn Stream>>;

/// Ceiling on this process's data memory (heap and private mappings, Linux `RLIMIT_DATA`).
/// It parses untrusted server data; channel messages IronRDP joins are bounded by
/// [`ChannelGuard`], this is the ceiling for anything else: a hostile server then makes this
/// process fail an allocation and end, instead of taking the computer's memory. The largest desktop (8192 x 8192 RGBA,
/// 256 MiB) fits a few times over; a 640x480 session measured 30 MiB (see the test).
/// macOS refuses the call (seen on macOS 26, arm64), so there only the limits in the code hold.
/// Windows: the app's Job Object (`mstsc::contain`).
pub const MAX_DATA: u64 = 1536 * 1024 * 1024;

fn limit_memory() {
    // Not RLIMIT_AS on macOS: it counts reserved address space and could stop the start.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let _ = rlimit::setrlimit(rlimit::Resource::DATA, MAX_DATA, MAX_DATA);
        // Shared folders keep files open; macOS starts with 256 at most.
        let _ = rlimit::increase_nofile_limit(4096);
    }
}

fn main() {
    // Before the runtime and its threads exist.
    limit_memory();
    // For Settings: the graphics cards here and whether GStreamer has their plugin. Asked in a
    // process of its own, as loading GStreamer runs whatever plugins the system has.
    if std::env::args().nth(1).as_deref() == Some("--cards") {
        for (vendor, plugin) in h264::cards() {
            println!("{vendor} {}", u8::from(plugin));
        }
        return;
    }
    // The app passes its interface language (`pl` or `en`).
    lang::set(&std::env::var("MUGS_LANG").unwrap_or_default());
    run_main();
}

#[expect(
    deprecated,
    reason = "ring has no post-quantum key exchange; the other provider needs a C compiler"
)]
#[tokio::main]
async fn run_main() {
    // Only `ring` is used; must be explicit when tests also link aws-lc.
    let _ = rustls::crypto::ring::default_provider().install_default();

    // Bounded: if the app stops reading, this process stops reading from the server.
    let (events, mut outbox) = mpsc::channel::<Event>(4);
    // The pipes to the app are read and written on threads of their own, unbuffered: tokio's
    // stdin and stdout take two hops through its blocking pool per message (a round trip
    // 28 µs instead of 12) and keep copies in buffers that are not wiped (the password and
    // clipboard text pass here).
    let writer = tokio::task::spawn_blocking(move || {
        // Should the copy fail, std's own stdout (buffered, but flushed per message) still works.
        let mut stdout: Box<dyn std::io::Write> = match pipe(std::io::stdout()) {
            Ok(f) => Box::new(f),
            Err(_) => Box::new(std::io::stdout()),
        };
        while let Some(e) = outbox.blocking_recv() {
            if rdp_proto::write_blocking(&mut stdout, &e).is_err() {
                break;
            }
        }
    });
    let (requests_tx, mut requests) = mpsc::unbounded_channel();
    let locked = Arc::new(AtomicBool::new(false));
    let lock_flag = Arc::clone(&locked);
    // A plain thread: the runtime does not wait for its read when the session is over.
    std::thread::spawn(move || {
        let mut stdin: Box<dyn std::io::Read> = match pipe(std::io::stdin()) {
            Ok(f) => Box::new(f),
            Err(_) => Box::new(std::io::stdin()),
        };
        loop {
            match rdp_proto::read_blocking::<_, Request>(&mut stdin) {
                Ok(Some(r)) => {
                    // Here, not in the session loop: it holds during a reconnect too.
                    if let Request::Locked(on) = r {
                        lock_flag.store(on, Ordering::Release);
                    }
                    if requests_tx.send(r).is_err() {
                        break;
                    }
                }
                // App gone or garbage on stdin: end the session.
                _ => {
                    let _ = requests_tx.send(Request::Close);
                    break;
                }
            }
        }
    });

    let connect = match requests.recv().await {
        Some(Request::Connect(c)) => c,
        _ => {
            let _ = events
                .send(Event::Error {
                    message: "expected Connect".into(),
                })
                .await;
            drop(events);
            let _ = writer.await;
            return;
        }
    };

    let printing = printers::Budget::default();
    let reason = run(connect, requests, locked, printing.clone(), &events).await;
    // A document still on its way to `lp` must not be cut by the end of this process.
    // shortcut: not when the app kills it (a closed tab), and only this long.
    let _ = tokio::task::spawn_blocking(move || printing.wait(Duration::from_secs(10))).await;
    let _ = events.send(Event::Closed { reason }).await;
    drop(events);
    let _ = writer.await;
}

/// The process's stdin or stdout as a plain file, without std's buffer.
#[cfg(unix)]
fn pipe(s: impl std::os::fd::AsFd) -> std::io::Result<std::fs::File> {
    Ok(s.as_fd().try_clone_to_owned()?.into())
}

#[cfg(windows)]
fn pipe(s: impl std::os::windows::io::AsHandle) -> std::io::Result<std::fs::File> {
    Ok(s.as_handle().try_clone_to_owned()?.into())
}

/// Connects (again after a resize the server cannot do live) until the session ends.
async fn run(
    mut c: Connect,
    mut requests: mpsc::UnboundedReceiver<Request>,
    // The hosts file is locked (set as soon as the app says so).
    locked: Arc<AtomicBool>,
    // Print jobs' counters, kept over a reconnect.
    printing: printers::Budget,
    events: &mpsc::Sender<Event>,
) -> String {
    let mut size = DesktopSize {
        width: c.width.max(200),
        height: c.height.max(200),
    };
    // Survives reconnects: the clipboard text offered to the server and the backend's notes.
    let local = clipboard::Local::default();
    let (notes_tx, mut notes) = mpsc::unbounded_channel();
    let (sound_tx, mut sound) = mpsc::channel(sound::QUEUE);
    // Smart cards only for a host where the user turned them on.
    let cards = c.smart_cards.then(scard::open).flatten();
    // Smart card answers, and refusals about folders and printers, wait for the session loop.
    let cards_ready = std::sync::Arc::new(tokio::sync::Notify::new());
    // Shared folders, opened once; the limits are kept over a reconnect too.
    let roots = drives::open_roots(&c.drives);
    let budget = drives::Budget {
        written: Arc::default(),
        limit: c.write_limit,
        queued: Arc::default(),
    };
    // Print jobs that were lost, by their printer's name.
    let (failed_tx, mut failed) = mpsc::unbounded_channel();
    let mut keys = webauthn::Keys::new(Arc::clone(&locked));
    let mut reconnecting = false;
    // Not shown in the app (kept over a reconnect).
    let mut hidden = false;
    // The monitors of the desktop (kept over a reconnect); empty: one, of `size`.
    let mut monitors: Vec<Monitor> = Vec::new();
    // The app was told the link is weak (kept over a reconnect too).
    let mut weak = false;
    // Set by a sign-in that goes on with NTLM: its second attempt ends with the first's time.
    let mut deadline = None;
    loop {
        // The channel only for a host where security keys are on: else the server is refused.
        let security_keys = c.security_keys.then(|| keys.listener());
        let backend = clipboard::TextClipboard {
            notes: notes_tx.clone(),
            local: local.clone(),
            pending: None,
            ready: false,
            locks: std::collections::HashMap::new(),
        };
        let cards = cards
            .clone()
            .map(|service| cards::Cards::new(service, cards_ready.clone(), Arc::clone(&locked)));
        let drives = drives::Drives::new(
            &roots,
            cards_ready.clone(),
            Arc::clone(&locked),
            budget.clone(),
        );
        // Their device ids follow the folders'.
        let printers = printers::Printers::new(
            &c.printers,
            drives::FIRST_DEVICE + u32::try_from(roots.len()).unwrap_or(0),
            printers::lp(),
            cards_ready.clone(),
            Arc::clone(&locked),
            printing.clone(),
            failed_tx.clone(),
        );
        let devices = (cards.is_some() || drives.is_some() || printers.is_some())
            .then(|| devices::SafeRdpdr::new(cards, drives, printers));
        // The whole connect, not only TCP: a server that goes quiet after the TCP handshake
        // must not hang the tab (the app waits `connect_timeout` + 60 s).
        let limit = Duration::from_secs(u64::from(c.connect_timeout.clamp(5, 300)) + 45);
        let connecting = connect(
            &c,
            (size, &monitors),
            backend,
            &sound_tx,
            (devices, security_keys),
        );
        let end = deadline
            .take()
            .unwrap_or_else(|| tokio::time::Instant::now() + limit);
        let connected = match tokio::time::timeout_at(end, connecting)
            .await
            .unwrap_or_else(|_| {
                Err(trs!("przekroczono czas łączenia", "the connection timed out").into())
            }) {
            Ok(Connected::Ok(result, _, _))
                if !desktop_ok(result.desktop_size.width, result.desktop_size.height) =>
            {
                // Before anything (the app, the webview canvas) sizes itself by it.
                let message = trs!(
                    "serwer podał zbyt duży rozmiar pulpitu",
                    "the server gave a desktop size that is too large"
                )
                .to_string();
                let _ = events.send(Event::Error { message }).await;
                c.password.zeroize();
                return trs!("Nie udało się połączyć.", "Could not connect.").into();
            }
            Ok(Connected::Ok(result, framed, fingerprint)) => {
                let s = result.desktop_size;
                // The app expects `Connected` once; after a reconnect only the size changed.
                let event = if !reconnecting {
                    Event::Connected {
                        width: s.width,
                        height: s.height,
                        fingerprint: fingerprint.clone(),
                    }
                } else {
                    Event::Resized {
                        width: s.width,
                        height: s.height,
                    }
                };
                let _ = events.send(event).await;
                // Reconnects must present the same certificate.
                c.known_cert = Some(fingerprint);
                (result, framed)
            }
            Ok(Connected::NtlmInstead) => {
                // The same sign-in as without Kerberos, on a new connection. The domain the
                // host was given, else the Kerberos one.
                if let Some(k) = c.kerberos.take()
                    && c.domain.as_deref().is_none_or(str::is_empty)
                    && !c.username.contains(['@', '\\'])
                {
                    c.domain = k.realm;
                }
                deadline = Some(end);
                continue;
            }
            Ok(Connected::Rejected(event)) => {
                // In a session the app only shows errors: a changed certificate on reconnect
                // (resize) must not end it without a word.
                let event = match event {
                    Event::CertificateChanged { .. } if reconnecting => Event::Error {
                        message: trs!(
                            "certyfikat serwera zmienił się w trakcie sesji (możliwy podsłuch)",
                            "the server's certificate changed during the session (possible interception)"
                        )
                        .into(),
                    },
                    other => other,
                };
                let _ = events.send(event).await;
                c.password.zeroize();
                return trs!(
                    "Połączenie przerwane przed logowaniem.",
                    "Connection stopped before login."
                )
                .into();
            }
            Err(message) => {
                let _ = events.send(Event::Error { message }).await;
                c.password.zeroize();
                return trs!("Nie udało się połączyć.", "Could not connect.").into();
            }
        };
        match session(
            connected.0,
            connected.1,
            &mut requests,
            (&notes_tx, &mut notes),
            &local,
            (
                &mut sound,
                &cards_ready,
                &mut keys,
                &mut hidden,
                &*locked,
                c.quality,
                &mut weak,
                &mut failed,
                &mut monitors,
            ),
            events,
        )
        .await
        {
            Ok(Flow::Reconnect(w, h, scale, quality)) => {
                reconnecting = true;
                size = DesktopSize {
                    width: w,
                    height: h,
                };
                c.scale = scale.unwrap_or(c.scale);
                c.quality = quality.unwrap_or(c.quality);
                let _ = events.send(Event::MayReconnect).await;
                let state = (&mut size, &mut monitors);
                if !may_reconnect(&mut requests, state, &mut c, &mut hidden).await {
                    c.password.zeroize();
                    return trs!(
                        "Nie połączono ponownie: plik z hostami jest zablokowany albo zmieniły się ustawienia hosta lub klucz serwera.",
                        "Not reconnected: the hosts file is locked, or the host's settings or the server's key changed."
                    )
                    .into();
                }
            }
            Ok(Flow::Ended(reason)) => {
                c.password.zeroize();
                return reason;
            }
            Err(e) => {
                c.password.zeroize();
                if lost(&e) {
                    let _ = events.send(Event::Dropped).await;
                }
                return tr!(
                    "Sesja przerwana: {}",
                    "Session interrupted: {}",
                    error_chain(&e)
                );
            }
        }
    }
}

/// Waits for the app's answer to [`Event::MayReconnect`]. A later resize still counts; other
/// input was for the connection that is gone.
async fn may_reconnect(
    requests: &mut mpsc::UnboundedReceiver<Request>,
    (size, monitors): (&mut DesktopSize, &mut Vec<Monitor>),
    c: &mut Connect,
    hidden: &mut bool,
) -> bool {
    loop {
        match requests.recv().await {
            Some(Request::Reconnect(yes)) => return yes,
            Some(Request::Resize {
                width,
                height,
                scale: s,
            }) => {
                *size = DesktopSize {
                    width: width.max(200),
                    height: height.max(200),
                };
                c.scale = s.clamp(100, 500);
                monitors.clear();
            }
            Some(Request::Monitors(list)) => {
                if let Some(bounds) = desktop_of(&list) {
                    (*size, *monitors) = (bounds, list);
                }
            }
            Some(Request::Visible(shown)) => *hidden = !shown,
            Some(Request::Quality(q)) => c.quality = q,
            Some(Request::Close) | None => return false,
            Some(_) => {}
        }
    }
}

/// Blocks come about five times a second: one this recent and sound is playing.
const PLAYING: std::time::Duration = std::time::Duration::from_secs(1);

/// How long the session waits for the server to end it after the app asked to close.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

enum Connected {
    Ok(Box<ConnectionResult>, Framed, String),
    /// Certificate unknown or changed: reported, nothing sent to the server.
    Rejected(Event),
    /// Kerberos cannot be used here and the host allows NTLM: connect again without it.
    NtlmInstead,
}

/// Whether the newer graphics channel is offered: it works in 32-bit colour only. A server that
/// does not know it goes on the older way. `MUGS_RDP_GFX=0` turns it off, to compare.
fn newer_graphics(c: &Connect) -> bool {
    !matches!(c.colors, 16 | 24) && std::env::var_os("MUGS_RDP_GFX").is_none_or(|v| v != "0")
}

/// Whether the picture comes on the newer graphics channel now.
fn on_newer_graphics(stage: &ironrdp_session::ActiveStage) -> bool {
    stage
        .get_dvc::<ironrdp_egfx::client::GraphicsPipelineClient>()
        .is_some_and(|g| g.processor().is_active())
}

/// The dynamic channels offered to the server: resizing, the newer graphics, and sound if it
/// plays here.
fn dynamic_channels(
    (sound, low): (Option<&mpsc::Sender<sound::Block>>, bool),
    graphics: bool,
) -> ironrdp_dvc::DrdynvcClient {
    let mut channels = ironrdp_dvc::DrdynvcClient::new()
        // Before any channel: the limit applies to those added after it.
        .with_max_message_size(MAX_DYNAMIC_MESSAGE)
        .with_dynamic_channel(DisplayControlClient::new(|_| Ok(Vec::new())));
    if graphics {
        // One only, opened again after it closes: each may hold 256 MiB of pictures.
        channels = channels.with_dynamic_channel(graphics::client());
    }
    let Some(sound) = sound.cloned() else {
        eprintln!("sound: off for this host");
        return channels;
    };
    eprintln!("sound: on");
    // A new one for each opening: one registered channel would be refused while it is open.
    let open = std::sync::Arc::new(());
    channels.with_dynamic_channel_factory(ironrdp_rdpsnd::client::DVC_CHANNEL_NAME, move || {
        sound::SafeRdpsndDvc::new(sound.clone(), open.clone(), low)
    })
}

/// NTLM works without network calls; a Kerberos sign-in is over before (kerberos.rs).
struct NoNetwork;

impl NetworkClient for NoNetwork {
    async fn send(
        &mut self,
        _: &ironrdp_connector::sspi::generator::NetworkRequest,
    ) -> ConnectorResult<Vec<u8>> {
        Err(ironrdp_connector::general_err!("Kerberos is not supported"))
    }
}

/// The desktop around these monitors; `None`: not a layout a server can be asked for.
fn desktop_of(monitors: &[Monitor]) -> Option<DesktopSize> {
    let primary = monitors.iter().filter(|m| m.primary).count();
    if !(2..=rdp_proto::MAX_MONITORS).contains(&monitors.len())
        || primary != 1
        || monitors.iter().any(|m| {
            m.width < 200
                || m.height < 200
                || !m.width.is_multiple_of(2)
                || (m.primary && (m.left, m.top) != (0, 0))
                // Far off: would overflow the sums below.
                || m.left.unsigned_abs() > u32::from(MAX_SIDE)
                || m.top.unsigned_abs() > u32::from(MAX_SIDE)
        })
    {
        return None;
    }
    let side = |edges: fn(&Monitor) -> (i32, u16)| {
        let start = monitors.iter().map(|m| edges(m).0).min()?;
        let end = monitors
            .iter()
            .map(|m| edges(m).0 + i32::from(edges(m).1))
            .max()?;
        u16::try_from(end - start).ok()
    };
    let width = side(|m| (m.left, m.width))?;
    let height = side(|m| (m.top, m.height))?;
    desktop_ok(width, height).then_some(DesktopSize { width, height })
}

/// The monitors as the connect tells them (GCC): inclusive right and bottom edges.
fn gcc_monitors(
    monitors: &[Monitor],
) -> (
    Option<gcc::ClientMonitorData>,
    Option<gcc::ClientMonitorExtendedData>,
) {
    if monitors.is_empty() {
        return (None, None);
    }
    let layout = monitors
        .iter()
        .map(|m| gcc::Monitor {
            left: m.left,
            top: m.top,
            right: m.left + i32::from(m.width) - 1,
            bottom: m.top + i32::from(m.height) - 1,
            flags: if m.primary {
                gcc::MonitorFlags::PRIMARY
            } else {
                gcc::MonitorFlags::empty()
            },
        })
        .collect();
    let extended = monitors
        .iter()
        .map(|m| gcc::ExtendedMonitorInfo {
            // Not known.
            physical_width: 0,
            physical_height: 0,
            orientation: gcc::MonitorOrientation::Landscape,
            desktop_scale_factor: m.scale.clamp(100, 500),
            device_scale_factor: 100,
        })
        .collect();
    (
        Some(gcc::ClientMonitorData { monitors: layout }),
        Some(gcc::ClientMonitorExtendedData {
            extended_monitors_info: extended,
        }),
    )
}

/// The same for a live change (Display Control).
fn live_monitors(monitors: &[Monitor]) -> EncodeResult<DisplayControlMonitorLayout> {
    let entries = monitors
        .iter()
        .map(|m| {
            let (w, h) = (m.width.into(), m.height.into());
            let entry = if m.primary {
                MonitorLayoutEntry::new_primary(w, h)?
            } else {
                MonitorLayoutEntry::new_secondary(w, h)?.with_position(m.left, m.top)?
            };
            entry.with_desktop_scale_factor(m.scale.clamp(100, 500))
        })
        .collect::<EncodeResult<Vec<_>>>()?;
    DisplayControlMonitorLayout::new(&entries)
}

fn config(
    c: &Connect,
    size: DesktopSize,
    monitors: &[Monitor],
) -> Result<ironrdp_connector::Config, String> {
    let codecs = client_codecs_capabilities(&[]).map_err(|e| format!("codecs: {e}"))?;
    let (monitor_layout, monitor_extended_layout) = gcc_monitors(monitors);
    Ok(ironrdp_connector::Config {
        // shortcut: ironrdp-connector 0.14 keeps `Credentials` (and sspi its copies)
        // in plain Strings it never wipes, so the password stays in this process's freed
        // memory for the session; upgrade when IronRDP zeroizes credentials.
        credentials: Credentials::UsernamePassword {
            username: c.username.clone(),
            password: c.password.clone(),
        },
        domain: c.domain.clone(),
        enable_tls: true,
        enable_credssp: true,
        enable_standard_rdp_security: false,
        keyboard_type: ironrdp_pdu::gcc::KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_layout: 0,
        keyboard_functional_keys_count: 12,
        ime_file_name: String::new(),
        dig_product_id: String::new(),
        desktop_size: size,
        monitor_layout,
        monitor_extended_layout,
        desktop_physical_size: None,
        desktop_orientation: None,
        // None sends 100, as the connector did before it was a setting.
        device_scale_factor: None,
        relative_mouse_input: false,
        // What the connector sent before it was a setting.
        connection_type: ironrdp_pdu::gcc::ConnectionType::Lan,
        // Windows accepts 100..=500 %; it scales its UI instead of drawing tiny text on HiDPI.
        desktop_scale_factor: c.scale.clamp(100, 500),
        bitmap: Some(ironrdp_connector::BitmapConfig {
            color_depth: if matches!(c.colors, 16 | 24 | 32) {
                c.colors.into()
            } else {
                32
            },
            lossy_compression: true,
            codecs,
            // Off: nothing here renders drawing orders.
            drawing_orders: false,
        }),
        client_build: 0,
        client_name: "mugs".into(),
        client_dir: String::new(),
        platform: ironrdp_pdu::rdp::capability_sets::MajorPlatformType::UNSPECIFIED,
        hardware_id: None,
        license_cache: None,
        enable_server_pointer: true,
        // Without NLA the Client Info PDU is the only sign-in: ask the server to use it.
        autologon: c.without_nla,
        // Off: the server is told not to play sound for this session at all.
        #[expect(
            deprecated,
            reason = "the struct has no default, the field must be named"
        )]
        enable_audio_playback: c.sound,
        audio_playback_mode: None,
        redirect_multiple_audio_devices: false,
        dynamic_time_zone: None,
        rdp_version: ironrdp_pdu::gcc::RdpVersion::V5_PLUS,
        enable_audio_capture: false,
        request_data: None,
        pointer_software_rendering: false,
        multitransport_flags: None,
        compression_type: Some(CompressionType::K64),
        performance_flags: PerformanceFlags::from_bits_truncate(c.quality.performance_flags),
        timezone_info: TimezoneInfo::default(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: ironrdp_pdu::rdp::capability_sets::RailSupportLevel::empty(),
        support_dyn_vc_gfx_protocol: newer_graphics(c),
    })
}

/// The refusal of a server without NLA. Not worded like a failed login
/// ([`rdp_proto::is_auth_failure`]): the app would drop the password and ask again forever.
const NO_NLA: [&str; 2] = [
    "serwer nie wymaga NLA; połączenie odrzucone (opcja hosta „Pozwól bez NLA”)",
    "the server does not require NLA; connection refused (host option “Allow without NLA”)",
];

fn no_nla() -> &'static str {
    NO_NLA[usize::from(lang::is_en())]
}

/// Whether the server's choice is NLA; `None`: refused. Without NLA (CredSSP) the password goes
/// to the server inside the TLS session before the server proved more than its certificate:
/// only where the host allows it, and never without TLS.
fn security(selected: ironrdp_pdu::nego::SecurityProtocol, without_nla: bool) -> Option<bool> {
    use ironrdp_pdu::nego::SecurityProtocol as P;
    if selected.intersects(P::HYBRID | P::HYBRID_EX) {
        return Some(true);
    }
    (without_nla && selected == P::SSL).then_some(false)
}

/// SHA-256 of the server's TLS public key as CredSSP binds it (the subjectPublicKey BIT
/// STRING of the certificate, not the whole SubjectPublicKeyInfo), as `SHA256:<base64>`
/// (same style as SSH).
fn fingerprint(public_key: &[u8]) -> String {
    format!(
        "SHA256:{}",
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(Sha256::digest(public_key))
    )
}

async fn connect(
    c: &Connect,
    (size, monitors): (DesktopSize, &[Monitor]),
    clipboard: clipboard::TextClipboard,
    sound: &mpsc::Sender<sound::Block>,
    (devices, security_keys): (Option<devices::SafeRdpdr>, Option<webauthn::Listener>),
) -> Result<Connected, String> {
    let stream = tokio::time::timeout(
        Duration::from_secs(c.connect_timeout.clamp(5, 300).into()),
        tcp::connect(&c.host, c.port),
    )
    .await
    .map_err(|_| trs!("przekroczono czas łączenia", "connection timed out").to_string())?
    .map_err(|e| tr!("nie można połączyć: {e}", "cannot connect: {e}"))?;
    let every = (c.keepalive > 0).then(|| Duration::from_secs(c.keepalive.into()));
    tcp::tune(&stream, every);
    let client_addr = stream.local_addr().map_err(|e| e.to_string())?;
    let mut framed = ironrdp_tokio::TokioFramed::new(stream);
    let low = c.quality.low_sound;
    let mut drdynvc = dynamic_channels((c.sound.then_some(sound), low), newer_graphics(c));
    if let Some(listener) = security_keys {
        drdynvc = drdynvc.with_listener(listener);
    }
    let mut connector =
        ClientConnector::new(config(c, size, monitors)?, client_addr).with_static_channel(drdynvc);
    // Clipboard off for this host: no CLIPRDR channel, so the server can neither read nor set it.
    if c.clipboard {
        connector = connector.with_static_channel(SafeCliprdr(
            ironrdp_cliprdr::CliprdrClient::new(Box::new(clipboard)),
        ));
    }
    // Sound off for this host: no RDPSND channel (and the client info says no playback). But
    // a server talks on RDPDR only with RDPSND there too (MS-RDPEFS, Appendix A <1>): with
    // smart cards, shared folders or printers it is there, and what comes on it is dropped.
    if c.sound {
        connector = connector.with_static_channel(sound::SafeRdpsnd::new(sound.clone(), low));
    } else if devices.is_some() {
        let (nowhere, _) = mpsc::channel(1);
        connector = connector.with_static_channel(sound::SafeRdpsnd::new(nowhere, low));
    }

    // Without an RDPDR channel some Windows servers send no sound either: their Remote Audio is
    // there, but nothing comes on any sound channel. With nothing shared (and no smart cards, or
    // no PC/SC here) it offers no device.
    if let Some(devices) = devices.or_else(|| c.sound.then(devices::SafeRdpdr::empty)) {
        connector = connector.with_static_channel(devices);
    }

    let should_upgrade = ironrdp_tokio::connect_begin(&mut framed, &mut connector)
        .await
        .map_err(|e| e.to_string())?;
    let mut nla = true;
    if let ironrdp_connector::ClientConnectorState::EnhancedSecurityUpgrade { selected_protocol } =
        connector.state
    {
        nla = security(selected_protocol, c.without_nla).ok_or_else(|| no_nla().to_string())?;
    }
    // Kerberos signs in only through NLA.
    if !nla && c.kerberos.as_ref().is_some_and(|k| !k.fallback) {
        return Err(trs!(
            "serwer nie wymaga NLA, a host dopuszcza tylko Kerberos; połączenie odrzucone",
            "the server does not require NLA and the host allows only Kerberos; connection refused"
        )
        .into());
    }
    let (initial, leftover) = framed.into_inner();
    // Nothing may come between the X.224 confirm and TLS: unencrypted bytes must never pass
    // for data from inside the TLS session.
    if !leftover.is_empty() {
        return Err(trs!(
            "serwer wysłał dane przed TLS; połączenie odrzucone",
            "the server sent data before TLS; connection refused"
        )
        .into());
    }
    // The certificate chain is not validated; the pinned key below is the check, and it
    // happens before any credential is sent (CredSSP or the Client Info PDU come after).
    let (tls, public_key) = tls::upgrade(initial, &c.server_name)
        .await
        .map_err(|e| format!("TLS: {e}"))?;
    let fp = fingerprint(&public_key);
    match (&c.known_cert, &c.trust_cert) {
        (Some(known), _) if *known != fp => {
            return Ok(Connected::Rejected(Event::CertificateChanged {
                fingerprint: fp,
            }));
        }
        (None, trust) if trust.as_deref() != Some(fp.as_str()) => {
            return Ok(Connected::Rejected(Event::UnknownCertificate {
                fingerprint: fp,
            }));
        }
        _ => {}
    }

    let upgraded = ironrdp_tokio::mark_as_upgraded(should_upgrade, &mut connector);
    let erased: Box<dyn Stream> = Box::new(tls);
    let mut framed = ironrdp_tokio::TokioFramed::new(erased);
    // Done here, before `connect_finalize`, which then leaves CredSSP out.
    if let Some(k) = c.kerberos.as_ref().filter(|_| nla) {
        match kerberos::sign_in(&mut framed, &mut connector, k, c, public_key.clone()).await {
            Ok(()) => {}
            Err(kerberos::Refusal::NtlmInstead) => return Ok(Connected::NtlmInstead),
            Err(kerberos::Refusal::Failed(message)) => return Err(message),
        }
    }
    let result = ironrdp_tokio::connect_finalize(
        upgraded,
        connector,
        &mut framed,
        &mut NoNetwork,
        ServerName::new(&c.server_name),
        public_key,
        None,
    )
    .await
    .map_err(|e| e.to_string())?;
    match result {
        ironrdp_connector::ConnectionOutcome::Connected(result) => {
            Ok(Connected::Ok(Box::new(result), framed, fp))
        }
        // A broker sending us to another host (load balancing): not followed, as before.
        ironrdp_connector::ConnectionOutcome::Redirected(_) => Err(trs!(
            "serwer przekierowuje połączenie do innego komputera; tego Mugs nie obsługuje",
            "the server redirects the connection to another computer; Mugs does not support that"
        )
        .into()),
    }
}

enum Flow {
    /// Connect again at this size; the scale or the mode, if it is another now.
    Reconnect(u16, u16, Option<u32>, Option<Quality>),
    Ended(String),
}

/// Largest static-channel message (a clipboard bitmap and its header, with room to spare).
const MAX_CHANNEL_MESSAGE: usize = clipboard::MAX_DIB_BYTES + 64 * 1024;
/// Largest dynamic-channel message a server may announce: a part of the picture on the graphics
/// channel, compressed (the largest desktop is 256 MB uncompressed).
const MAX_DYNAMIC_MESSAGE: usize = 32 * 1024 * 1024;
/// Largest request about a shared folder or a printer (a write): 64 of the folders' may wait.
const MAX_FOLDER_MESSAGE: usize = 4 * 1024 * 1024;

/// Fragments one fast-path update may come in. IronRDP joins them without a limit; each holds at
/// most 64 KiB (see [`ChannelGuard::fragments`]), so this is 128 MiB. Servers send pieces of about
/// 16 KiB: 32 MiB fit, four times the 8 MiB the client announces where the server names no size.
/// shortcut: a server's own larger size is announced back; raise this if a real one passes it.
const MAX_FRAGMENTS: usize = 2048;

/// Longest a deactivation-reactivation sequence may take: the session loop does nothing else
/// meanwhile (a lock of the hosts file waits for it too).
const REACTIVATION_WAIT: Duration = Duration::from_secs(60);

/// What IronRDP holds while joining static channel messages, counted before it sees each piece:
/// `ironrdp-svc` appends pieces up to the length the first one declares (up to 4 GiB). Dynamic
/// channels are limited by `ironrdp-dvc` itself ([`MAX_DYNAMIC_MESSAGE`], after decompression).
struct ChannelGuard {
    io: u16,
    message: Option<u16>,
    /// Per static channel: bytes since the last piece marked last; `None` while a message
    /// announced as too large is left out.
    held: std::collections::HashMap<u16, Option<usize>>,
    /// The channel of shared folders and printers: its requests are smaller (folders' wait
    /// in a queue), and one left out is still answered.
    devices: Option<(u16, Arc<devices::Refuser>)>,
    /// Fragments of the fast-path update IronRDP is joining.
    fragments: usize,
}

impl ChannelGuard {
    /// Whether IronRDP gets the frame; an error ends the session.
    fn check(
        &mut self,
        action: ironrdp_pdu::Action,
        frame: &[u8],
    ) -> ironrdp_session::SessionResult<bool> {
        if action != ironrdp_pdu::Action::X224 {
            return self
                .fragments(frame)
                .map(|()| true)
                .map_err(|e| ironrdp_session::general_err!(e));
        }
        // Not channel data, or malformed: IronRDP reports it.
        let Ok(d) = ironrdp_pdu::mcs::decode_send_data_indication(frame) else {
            return Ok(true);
        };
        if d.channel_id == self.io || Some(d.channel_id) == self.message {
            return Ok(true);
        }
        self.piece(d.channel_id, d.user_data)
            .map_err(|e| ironrdp_session::general_err!(e))
    }

    /// Counts the fragments of a fast-path frame. Only the compression the client asked for
    /// (64K, or the older 8K) is let through: its output is at most 64 KiB, the others' more.
    fn fragments(&mut self, frame: &[u8]) -> Result<(), &'static str> {
        let mut frame = ReadCursor::new(frame);
        // Malformed: IronRDP reports it.
        if decode_cursor::<FastPathHeader>(&mut frame).is_err() {
            return Ok(());
        }
        while !frame.is_empty() {
            let Ok(update) = decode_cursor::<FastPathUpdatePdu<'_>>(&mut frame) else {
                break;
            };
            if update.compression_flags.is_some_and(|f| !f.is_empty())
                && !matches!(
                    update.compression_type,
                    Some(CompressionType::K8 | CompressionType::K64)
                )
            {
                return Err("the server used compression the client did not offer");
            }
            self.fragments = match update.fragmentation {
                Fragmentation::First => 1,
                Fragmentation::Next => self.fragments + 1,
                Fragmentation::Single | Fragmentation::Last => 0,
            };
            if self.fragments > MAX_FRAGMENTS {
                return Err("screen update from the server is in too many pieces");
            }
        }
        Ok(())
    }

    /// One piece: CHANNEL_PDU_HEADER (total length, flags) and its data. A message announced
    /// as too large (a big copy on the server) is left out whole, as the clipboard would
    /// refuse it anyway; one that grows past what it announced ends the session.
    fn piece(&mut self, channel: u16, piece: &[u8]) -> Result<bool, &'static str> {
        let (Some(total), Some(flags), Some(data)) =
            (piece.get(..4), piece.get(4..8), piece.get(8..))
        else {
            return Ok(true); // too short for a header: IronRDP refuses it
        };
        let total = u32::from_le_bytes([total[0], total[1], total[2], total[3]]);
        let first = flags[0] & 0x01 != 0; // CHANNEL_FLAG_FIRST
        let last = flags[0] & 0x02 != 0; // CHANNEL_FLAG_LAST
        let devices = self.devices.as_ref().filter(|d| d.0 == channel);
        let most = if devices.is_some() {
            MAX_FOLDER_MESSAGE
        } else {
            MAX_CHANNEL_MESSAGE
        };
        let held = self.held.entry(channel).or_insert(Some(0));
        // A new message, whatever came before it: its announced length is checked.
        if first {
            *held = Some(0);
            if usize::try_from(total).map_or(true, |t| t > most) {
                // CHANNEL_PACKET_COMPRESSED (second byte 0x20): no header to read.
                if let Some((_, refuser)) = devices {
                    if flags[2] & 0x20 == 0 {
                        refuser.refuse(data);
                    } else {
                        refuser.lost();
                    }
                }
                if !last {
                    *held = None;
                }
                return Ok(false);
            }
        }
        match *held {
            None => {
                if last {
                    *held = Some(0);
                }
                Ok(false)
            }
            // Neither first nor after a first: a whole message by itself (or one IronRDP
            // refuses), nothing to count.
            Some(0) if !first => Ok(true),
            Some(n) => {
                let n = n + data.len();
                if n > most {
                    return Err("channel message from the server is too large");
                }
                *held = Some(if last { 0 } else { n });
                Ok(true)
            }
        }
    }
}

/// One PDU of a deactivation-reactivation sequence, or channel data around it.
enum Step {
    Activation(ironrdp_connector::Written),
    /// Virtual channel data (clipboard, dynamic channels) the server sent meanwhile: not part
    /// of the sequence, which would fail on it; the session handles it as usual.
    Channel(Vec<Vec<u8>>),
    /// A fast-path update: Windows starts drawing the new screen before the sequence ends
    /// (a pointer split into fragments, say), so it is kept for after.
    FastPath(Vec<u8>),
}

async fn reactivation_step<R: ironrdp_tokio::FramedRead>(
    reader: &mut ironrdp_tokio::Framed<R>,
    seq: &mut ironrdp_connector::connection_activation::ConnectionActivationSequence,
    buf: &mut WriteBuf,
    stage: &mut ironrdp_session::ActiveStage,
    image: &mut DecodedImage,
    guard: &mut ChannelGuard,
) -> ironrdp_session::SessionResult<Step> {
    use ironrdp_connector::Sequence as _;
    buf.clear();
    let written = match seq.next_pdu_hint() {
        Some(_) => {
            let (action, pdu) = reader
                .read_pdu()
                .await
                .map_err(|e| ironrdp_session::custom_err!("reactivation read", e))?;
            if action == ironrdp_pdu::Action::FastPath {
                return Ok(Step::FastPath(pdu.to_vec()));
            }
            if ironrdp_pdu::mcs::decode_send_data_indication(&pdu)
                .is_ok_and(|d| d.channel_id != seq.io_channel_id())
            {
                if !guard.check(ironrdp_pdu::Action::X224, &pdu)? {
                    return Ok(Step::Channel(Vec::new()));
                }
                let frames = stage
                    .process(
                        image,
                        ironrdp_pdu::Action::X224,
                        &pdu,
                        reader.last_read_at(),
                    )?
                    .into_iter()
                    .filter_map(|o| match o {
                        ActiveStageOutput::ResponseFrame(f) => Some(f),
                        _ => None,
                    })
                    .collect();
                return Ok(Step::Channel(frames));
            }
            seq.step(&pdu, reader.last_read_at(), buf)
        }
        None => seq.step_no_input(buf),
    };
    written
        .map(Step::Activation)
        .map_err(|e| ironrdp_session::custom_err!("reactivation", e))
}

/// Maps app input to IronRDP operations. `Database` tracks pressed keys and buttons.
fn operations(
    db: &mut Database,
    input: &[Input],
) -> smallvec::SmallVec<[ironrdp_pdu::input::fast_path::FastPathInputEvent; 2]> {
    let mut out = smallvec::SmallVec::new();
    let mut ops = Vec::new();
    for i in input {
        match *i {
            Input::MouseMove { x, y } => ops.push(Operation::MouseMove(MousePosition { x, y })),
            Input::MouseButton { button, down } => {
                if let Some(b) = MouseButton::from_idx(button.into()) {
                    ops.push(if down {
                        Operation::MouseButtonPressed(b)
                    } else {
                        Operation::MouseButtonReleased(b)
                    });
                }
            }
            Input::Wheel { units, horizontal } => {
                ops.push(Operation::WheelRotations(WheelRotations {
                    is_vertical: !horizontal,
                    rotation_units: units,
                }))
            }
            Input::Key { scancode, down } => {
                let s = Scancode::from_u16(scancode);
                ops.push(if down {
                    Operation::KeyPressed(s)
                } else {
                    Operation::KeyReleased(s)
                });
            }
            Input::ReleaseAll => {
                out.extend(db.apply(std::mem::take(&mut ops)));
                out.extend(db.release_all());
            }
            Input::Locks { caps, num, scroll } => {
                out.extend(db.apply(std::mem::take(&mut ops)));
                // Not while a key is down: Windows' key hook (Win) goes past the page.
                if !db.keyboard_state().any() {
                    out.push(ironrdp_input::synchronize_event(scroll, num, caps, false));
                }
            }
        }
    }
    out.extend(db.apply(ops));
    out
}

/// The server's pointer image, or the default pointer if it is too big or malformed
/// (it comes from the server: untrusted).
fn pointer(p: &ironrdp_graphics::pointer::DecodedPointer) -> rdp_proto::Pointer {
    let max = rdp_proto::MAX_POINTER_SIDE;
    let size_ok = (1..=max).contains(&p.width) && (1..=max).contains(&p.height);
    if !size_ok || p.bitmap_data.len() != usize::from(p.width) * usize::from(p.height) * 4 {
        return rdp_proto::Pointer::Default;
    }
    rdp_proto::Pointer::Bitmap {
        width: p.width,
        height: p.height,
        hot_x: p.hotspot_x.min(p.width - 1),
        hot_y: p.hotspot_y.min(p.height - 1),
        rgba: p.bitmap_data.clone(),
    }
}

/// Whether the connection itself went away. Not what the server said (a sign-out, another user
/// taking the session over: those end it cleanly) and not what it sent wrong.
fn lost(e: &(dyn std::error::Error + 'static)) -> bool {
    use std::io::ErrorKind as K;
    std::iter::successors(Some(e), |e| e.source())
        .filter_map(|e| e.downcast_ref::<std::io::Error>())
        .any(|e| {
            matches!(
                e.kind(),
                K::UnexpectedEof
                    | K::ConnectionReset
                    | K::ConnectionAborted
                    | K::BrokenPipe
                    | K::NotConnected
                    | K::TimedOut
                    | K::NetworkDown
                    | K::NetworkUnreachable
                    | K::HostUnreachable
            )
        })
}

/// "top: cause: root" for an error and its sources (the top level alone says only "PDU error").
fn error_chain(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut src = e.source();
    while let Some(s) = src {
        out.push_str(&format!(": {s}"));
        src = s.source();
    }
    out
}

/// CLIPRDR that drops a PDU it cannot process instead of failing the whole session.
#[derive(Debug)]
struct SafeCliprdr(ironrdp_cliprdr::CliprdrClient);

impl ironrdp_core::AsAny for SafeCliprdr {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl ironrdp_svc::SvcProcessor for SafeCliprdr {
    fn channel_name(&self) -> ironrdp_pdu::gcc::ChannelName {
        self.0.channel_name()
    }
    fn compression_condition(&self) -> ironrdp_svc::CompressionCondition {
        self.0.compression_condition()
    }
    fn start(&mut self) -> ironrdp_pdu::PduResult<Vec<ironrdp_svc::SvcMessage>> {
        self.0.start()
    }
    fn process(&mut self, payload: &[u8]) -> ironrdp_pdu::PduResult<Vec<ironrdp_svc::SvcMessage>> {
        self.0.process(payload).or_else(|e| {
            eprintln!("cliprdr: skipped a PDU: {}", error_chain(&e));
            Ok(Vec::new())
        })
    }
}

impl ironrdp_svc::SvcClientProcessor for SafeCliprdr {}

/// Runs a clipboard backend request on the CLIPRDR channel.
fn cliprdr(
    stage: &mut ironrdp_session::ActiveStage,
    message: ironrdp_cliprdr::backend::ClipboardMessage,
) -> ironrdp_session::SessionResult<Vec<ActiveStageOutput>> {
    use ironrdp_cliprdr::backend::ClipboardMessage as M;
    let Some(c) = stage.get_svc_processor_mut::<SafeCliprdr>() else {
        return Ok(Vec::new());
    };
    let c = &mut c.0;
    let messages = match message {
        M::SendInitiateCopy(formats) => c.initiate_copy(&formats),
        M::SendFormatData(response) => c.submit_format_data(response),
        M::SendInitiatePaste(format) => c.initiate_paste(format),
        M::SendInitiateFileCopy(files) => c.initiate_file_copy(files),
        M::SendFileContentsRequest(request) => c.request_file_contents(request),
        M::SendFileContentsResponse(response) => c.submit_file_contents(response),
        _ => return Ok(Vec::new()),
    };
    // A clipboard step the server does not support (e.g. files) ends nothing but that step.
    let messages = match messages {
        Ok(m) => m,
        Err(_) => return Ok(Vec::new()),
    };
    let frame = stage.process_svc_processor_messages(ironrdp_svc::SvcProcessorMessages::<
        SafeCliprdr,
    >::new(messages.into()))?;
    Ok(vec![ActiveStageOutput::ResponseFrame(frame)])
}

/// Rows of `width` RGBA pixels that fit in one frame message (at least 1, at most u16::MAX).
fn rows_per_band(width: u16) -> u16 {
    let row_bytes = usize::from(width.max(1)) * 4;
    (MAX_FRAME_BYTES / row_bytes).clamp(1, usize::from(u16::MAX)) as u16
}

/// Whether the link, as the server measured it, is one to suggest a slower mode on: an answer
/// after 150 ms or more, or under 2 Mbit/s (none or 0: not measured).
fn weak_link(rtt_ms: u32, kbps: Option<u32>) -> bool {
    rtt_ms >= 150 || kbps.is_some_and(|k| (1..2000).contains(&k))
}

/// The smallest rectangle with both.
fn around(a: &InclusiveRectangle, b: &InclusiveRectangle) -> InclusiveRectangle {
    InclusiveRectangle {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

/// Two changed rectangles as one, if that sends little that neither of them has.
fn joined(a: &InclusiveRectangle, b: &InclusiveRectangle) -> Option<InclusiveRectangle> {
    /// Pixels more than the two have: cheaper than one more message to the app.
    const SLACK: u64 = 4096;
    let area = |r: &InclusiveRectangle| {
        u64::from(r.right.saturating_sub(r.left) + 1)
            * u64::from(r.bottom.saturating_sub(r.top) + 1)
    };
    let both = around(a, b);
    (area(&both) <= area(a) + area(b) + SLACK).then_some(both)
}

/// The longest a changed rectangle waits for more to join it.
const MAX_HOLD: Duration = Duration::from_millis(8);

/// Sends the changed rectangle as RGBA bands no larger than `MAX_FRAME_BYTES`.
async fn send_rect(
    image: &DecodedImage,
    r: &InclusiveRectangle,
    events: &mpsc::Sender<Event>,
) -> bool {
    let (w, h) = (image.width(), image.height());
    if w == 0 || h == 0 {
        return true;
    }
    let (left, top) = (
        r.left.min(w.saturating_sub(1)),
        r.top.min(h.saturating_sub(1)),
    );
    let (right, bottom) = (
        r.right.min(w.saturating_sub(1)),
        r.bottom.min(h.saturating_sub(1)),
    );
    if right < left || bottom < top {
        return true;
    }
    let width = right - left + 1;
    let rows_per_band = rows_per_band(width);
    let row_bytes = usize::from(width) * 4;
    let stride = image.stride();
    let mut y = top;
    while y <= bottom {
        let rows = rows_per_band.min(bottom - y + 1);
        let mut rgba = Vec::with_capacity(row_bytes * usize::from(rows));
        for row in y..y + rows {
            let start = usize::from(row) * stride + usize::from(left) * 4;
            rgba.extend_from_slice(&image.data()[start..start + row_bytes]);
        }
        if events
            .send(Event::Frame {
                x: left,
                y,
                width,
                height: rows,
                rgba,
            })
            .await
            .is_err()
        {
            return false;
        }
        y += rows;
    }
    true
}

#[expect(clippy::type_complexity, reason = "the loop's sources, one tuple")]
async fn session(
    result: Box<ConnectionResult>,
    framed: Framed,
    requests: &mut mpsc::UnboundedReceiver<Request>,
    // The sender: image conversions run off this loop and report back as notes.
    (notes_tx, notes): (
        &mpsc::UnboundedSender<clipboard::Note>,
        &mut mpsc::UnboundedReceiver<clipboard::Note>,
    ),
    local: &clipboard::Local,
    // What comes off this loop besides notes: sound to play, smart card answers to send, and
    // requests for a security key.
    (sound, cards_ready, keys, hidden, locked, quality, weak, failed, monitors): (
        &mut mpsc::Receiver<sound::Block>,
        &tokio::sync::Notify,
        &mut webauthn::Keys,
        &mut bool,
        // The hosts file is locked.
        &AtomicBool,
        Quality,
        &mut bool,
        &mut mpsc::UnboundedReceiver<String>,
        &mut Vec<Monitor>,
    ),
    events: &mpsc::Sender<Event>,
) -> ironrdp_session::SessionResult<Flow> {
    let (mut reader, writer) = split_tokio_framed(framed);
    // Everything for the server from here on goes through this, in order.
    let mut outbox = outbox::Outbox::new(writer.into_inner_no_leftover(), MAX_CHANNEL_MESSAGE);
    let unwritten = |e: std::io::Error| ironrdp_session::custom_err!("write", e);
    let size = result.desktop_size;
    if !desktop_ok(size.width, size.height) {
        return Err(ironrdp_session::general_err!(
            "desktop size from the server is too large"
        ));
    }
    let mut image = DecodedImage::new(PixelFormat::RgbA32, size.width, size.height);
    // The size the app was told.
    let mut shown = (size.width, size.height);
    let activation = result.activation_factory;
    // What the fast-path processor was built for (see the reactivation below).
    let mut built_for = (
        result.io_channel_id,
        result.user_channel_id,
        result.share_id,
        result.enable_server_pointer,
        result.pointer_software_rendering,
    );
    let mut guard = ChannelGuard {
        io: result.io_channel_id,
        message: result.message_channel_id,
        held: std::collections::HashMap::new(),
        devices: None,
        fragments: 0,
    };
    let rdpdr = result
        .static_channels
        .get_channel_id_by_type::<devices::SafeRdpdr>();
    let mut stage = ActiveStageBuilder {
        static_channels: result.static_channels,
        user_channel_id: result.user_channel_id,
        io_channel_id: result.io_channel_id,
        message_channel_id: result.message_channel_id,
        share_id: result.share_id,
        compression_type: result.compression_type,
        enable_server_pointer: result.enable_server_pointer,
        pointer_software_rendering: result.pointer_software_rendering,
    }
    .build();
    guard.devices = rdpdr.zip(
        stage
            .get_svc_processor_mut::<devices::SafeRdpdr>()
            .and_then(devices::SafeRdpdr::refuser),
    );
    let mut db = Database::new();
    // Server files on offer: the lock to fetch them with, and the pieces asked for (stream ->
    // file index); one at a time, the app asks for the next after the last arrived.
    let mut remote_lock: Option<u32> = None;
    // The size of each file on the server's list, if given.
    let mut remote: Vec<Option<u64>> = Vec::new();
    let mut wanted: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    let mut next_stream: u32 = 1;
    // Image conversions, one at a time each way (a flood keeps only the newest image).
    let from_server = std::sync::Arc::new(rdp_proto::image::Newest::default());
    let to_server = std::sync::Arc::new(rdp_proto::image::Newest::default());

    // The last live resize asked for: a reactivation that fails after it reconnects at that size.
    let mut asked: Option<(u16, u16, u32)> = None;
    // Fast-path updates that came during a reactivation, for the new screen.
    let mut held: std::collections::VecDeque<Vec<u8>> = std::collections::VecDeque::new();

    // The app was told what the newer graphics channel lacks here, if anything.
    let mut told = false;
    // When the last block of sound came.
    let mut heard: Option<std::time::Instant> = None;
    // When the app asked to close: the server's answer is waited for this long.
    let mut closing_since: Option<tokio::time::Instant> = None;
    // The picture changed here and not sent yet (with others that came at once), and since when.
    let mut changed: Option<InclusiveRectangle> = None;
    let mut since = std::time::Instant::now();
    // A slower mode: the picture goes to the app only this often, as one rectangle.
    let every = Duration::from_millis(quality.frame_ms.into());
    let mut sent = tokio::time::Instant::now();
    let mut blocks = sound::Rate::default();
    // Some of the desktop came: there is something to show again after being hidden.
    let mut drawn = false;
    let mut suppressible = result.suppress_output_support;
    if *hidden && suppressible {
        outbox
            .push(stage.encode_suppress_output(None)?)
            .map_err(unwritten)?;
    }
    let closed_by_app =
        || trs!("Aplikacja zamknęła sesję.", "The app closed the session.").to_string();
    let reason = 'outer: loop {
        // More of the picture here already joins what waits; else that goes now.
        let mut early = None;
        if changed.is_some() && held.is_empty() {
            if since.elapsed() < MAX_HOLD {
                early = tokio::select! {
                    biased;
                    frame = reader.read_pdu() => Some(frame),
                    () = std::future::ready(()) => None,
                };
            }
            if early.is_none()
                && sent.elapsed() >= every
                && let Some(r) = changed.take()
            {
                sent = tokio::time::Instant::now();
                if !send_rect(&image, &r, events).await {
                    break closed_by_app();
                }
            }
        }
        // The hold is counted from the last turn that listened to everything: rectangles that do
        // not join must not keep the app's requests and the sound waiting.
        let listens = early.is_none();
        let outputs = if let Some(frame) = early {
            let (action, payload) =
                frame.map_err(|e| ironrdp_session::custom_err!("read frame", e))?;
            if guard.check(action, &payload)? {
                stage.process(&mut image, action, &payload, reader.last_read_at())?
            } else {
                Vec::new()
            }
        } else if let Some(payload) = held.pop_front() {
            // Held during a reactivation; its arrival time is not kept (IronRDP uses it only for
            // the server's network autodetection, which runs on X.224 frames, not fast-path).
            guard.check(ironrdp_pdu::Action::FastPath, &payload)?;
            stage.process(&mut image, ironrdp_pdu::Action::FastPath, &payload, None)?
        } else {
            tokio::select! {
                frame = reader.read_pdu() => {
                    let (action, payload) = frame.map_err(|e| ironrdp_session::custom_err!("read frame", e))?;
                    if guard.check(action, &payload)? {
                        stage.process(&mut image, action, &payload, reader.last_read_at())?
                    } else {
                        Vec::new()
                    }
                }
                request = requests.recv(), if closing_since.is_none() => match request.unwrap_or(Request::Close) {
                    Request::Input(input) => {
                        let events = operations(&mut db, &input);
                        stage.process_fastpath_input(&mut image, &events)?
                    }
                    Request::Resize { width, height, scale } => {
                        monitors.clear();
                        let (w, h) = MonitorLayoutEntry::adjust_display_size(width.into(), height.into());
                        let scale = scale.clamp(100, 500);
                        // Windows sends no more sound after a live resize that came while it
                        // was playing, until the next connection: connect again at once.
                        // On the newer graphics channel a resize does not stop the session.
                        if !on_newer_graphics(&stage) && heard.is_some_and(|t| t.elapsed() < PLAYING) {
                            return Ok(Flow::Reconnect(w as u16, h as u16, Some(scale), None));
                        }
                        match stage.encode_resize(w, h, Some(scale), None) {
                            Some(Ok(frame)) => {
                                asked = Some((w as u16, h as u16, scale));
                                vec![ActiveStageOutput::ResponseFrame(frame)]
                            }
                            // Not sent: the session goes on at its size (the next resize tries again).
                            Some(Err(_)) => Vec::new(),
                            // No live resize on this server: reconnect at the new size.
                            None => return Ok(Flow::Reconnect(w as u16, h as u16, Some(scale), None)),
                        }
                    }
                    Request::Monitors(list) => match desktop_of(&list) {
                        // Not a layout to ask for: the app checks before it sends one.
                        None => Vec::new(),
                        Some(bounds) => {
                            let count = list.len() as u32;
                            *monitors = list;
                            let (w, h) = (bounds.width, bounds.height);
                            let again = || Ok(Flow::Reconnect(w, h, None, None));
                            // As on a resize (above): sound that is playing would stop.
                            if !on_newer_graphics(&stage) && heard.is_some_and(|t| t.elapsed() < PLAYING) {
                                return again();
                            }
                            // Display control that takes this many, else at the connect. A server
                            // that takes fewer would be sent a cut layout.
                            let takes = stage
                                .display_control_capabilities()
                                .is_some_and(|c| c.max_num_monitors() >= count);
                            let sent = takes
                                .then(|| live_monitors(monitors).ok())
                                .flatten()
                                .and_then(|layout| stage.encode_monitor_layout(&layout));
                            match sent {
                                Some(Ok(frame)) => {
                                    let primary = monitors.iter().find(|m| m.primary);
                                    asked = Some((w, h, primary.map_or(100, |m| m.scale)));
                                    vec![ActiveStageOutput::ResponseFrame(frame)]
                                }
                                Some(Err(_)) | None => return again(),
                            }
                        }
                    },
                    // Sent before the lock, read after it: not offered any more.
                    r if locked.load(Ordering::Acquire) && clipboard::offers(&r) => Vec::new(),
                    // Without a CLIPRDR channel (clipboard off) `cliprdr` does nothing; the app
                    // does not send the local text then anyway.
                    Request::ClipboardText(text) => {
                        if text.len() <= rdp_proto::MAX_CLIPBOARD_BYTES {
                            let mut l = local.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            // Empty text only ends our own offer: with none, the server's clipboard
                            // (copied there since) stays as it is.
                            if text.is_empty() && l.text.is_none() && l.files.is_empty() && l.image.is_none() {
                                // Still ends an image being converted (it is no longer copied here).
                                l.offer += 1;
                                Vec::new()
                            } else {
                                l.renew();
                                l.text = (!text.is_empty()).then_some(text);
                                drop(l);
                                cliprdr(&mut stage, clipboard::TextClipboard::advertise(local))?
                            }
                        } else {
                            Vec::new()
                        }
                    }
                    // Refused whole, never cut (the app sends no longer list).
                    Request::ClipboardFiles { files, .. } if files.len() > rdp_proto::MAX_CLIPBOARD_FILES => Vec::new(),
                    Request::ClipboardFiles { offer, files } => {
                        let mut l = local.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        // An empty list only ends our own offer: the server's clipboard (copied
                        // there since) stays as it is.
                        if files.is_empty() && l.files.is_empty() {
                            l.offer += 1; // as for empty text
                            Vec::new()
                        } else if !files.is_empty() && !l.files.is_empty() && l.files_offer == offer {
                            // The same list as before, still on offer: a paste may be under way.
                            Vec::new()
                        } else {
                            l.renew();
                            l.files_offer = offer;
                            l.files = files;
                            drop(l);
                            cliprdr(&mut stage, clipboard::TextClipboard::advertise(local))?
                        }
                    }
                    // At the end of a file of known size (an empty one too): an empty piece, without
                    // asking the server (which refuses a range past the end).
                    Request::FileChunkWanted { index, position }
                        if remote.get(index as usize).is_some_and(|s| s.is_some_and(|s| position >= s)) =>
                    {
                        let _ = events.send(Event::FileChunk { index, data: Some(Vec::new()) }).await;
                        Vec::new()
                    }
                    Request::FileChunkWanted { index, position } if (index as usize) < remote.len() => {
                        // The app asks one piece at a time: an older piece still waited for is
                        // given up (a server that never answers does not block the next file).
                        wanted.clear();
                        let size = remote[index as usize];
                        // Not past the end of a file of known size.
                        let requested = size.map_or(rdp_proto::FILE_CHUNK, |s| (s - position).min(rdp_proto::FILE_CHUNK.into()) as u32);
                        let stream_id = next_stream;
                        next_stream = next_stream.wrapping_add(1).max(1);
                        let out = cliprdr(&mut stage, ironrdp_cliprdr::backend::ClipboardMessage::SendFileContentsRequest(
                            ironrdp_cliprdr::pdu::FileContentsRequest {
                                stream_id,
                                index: i32::try_from(index).unwrap_or(i32::MAX),
                                flags: ironrdp_cliprdr::pdu::FileContentsFlags::RANGE,
                                position,
                                requested_size: requested,
                                data_id: remote_lock,
                            },
                        ))?;
                        if out.is_empty() {
                            // Not sent (the library refused it, or no clipboard channel): say so now.
                            let _ = events.send(Event::FileChunk { index, data: None }).await;
                        } else {
                            wanted.insert(stream_id, index);
                        }
                        out
                    }
                    Request::FileChunkWanted { index, .. } => {
                        let _ = events.send(Event::FileChunk { index, data: None }).await;
                        Vec::new()
                    }
                    Request::FileData { stream_id, data } => {
                        use ironrdp_cliprdr::pdu::FileContentsResponse as R;
                        let response = match data {
                            Some(d) if d.len() <= rdp_proto::FILE_CHUNK as usize => R::new_data_response(stream_id, d),
                            _ => R::new_error(stream_id),
                        };
                        cliprdr(&mut stage, outbox.bounded(ironrdp_cliprdr::backend::ClipboardMessage::SendFileContentsResponse(response)))?
                    }
                    Request::Quality(q) if q != quality => {
                        // At the size last asked for, even if the server has not answered yet.
                        let (w, h, scale) = match asked {
                            Some((w, h, scale)) => (w, h, Some(scale)),
                            None => (image.width(), image.height(), None),
                        };
                        return Ok(Flow::Reconnect(w, h, scale, Some(q)));
                    }
                    Request::Quality(_) => Vec::new(),
                    // Asked once: a closed stdin would otherwise make every turn of this loop
                    // send another Shutdown Request. The server's answer ends the session;
                    // `CLOSE_WAIT` after it ends it if none comes.
                    Request::Close => {
                        keys.close();
                        closing_since = Some(tokio::time::Instant::now());
                        stage.graceful_shutdown()?
                    }
                    // Converted off this loop (a large PNG takes a while); offered when ready,
                    // unless something else was copied meanwhile.
                    Request::ClipboardImage(png) => {
                        let offer = local.lock().unwrap_or_else(std::sync::PoisonError::into_inner).renew();
                        let tx = notes_tx.clone();
                        to_server.submit((offer, png), |w| drop(tokio::task::spawn_blocking(w)), move |(offer, png)| {
                            let dib = rdp_proto::image::from_png(&png).and_then(|i| dib::from_rgba(&i));
                            let _ = tx.send(clipboard::Note::LocalImage(offer, dib));
                        });
                        Vec::new()
                    }
                    Request::SecurityKey { id, answer } => {
                        let messages = keys.answer(id, answer);
                        if messages.is_empty() {
                            Vec::new()
                        } else {
                            vec![ActiveStageOutput::ResponseFrame(stage.encode_dvc_messages(messages)?)]
                        }
                    }
                    Request::SecurityKeyBySystem(id) => {
                        keys.pass_on(id);
                        Vec::new()
                    }
                    // The stdin thread has set the flag already: here the open cards are let go.
                    Request::Locked(on) => {
                        if on
                            && let Some(devices) =
                                stage.get_svc_processor_mut::<devices::SafeRdpdr>()
                        {
                            devices.lock();
                        }
                        let withdrawn = on && local.lock().unwrap_or_else(std::sync::PoisonError::into_inner).withdraw();
                        if withdrawn {
                            cliprdr(&mut stage, clipboard::TextClipboard::advertise(local))?
                        } else {
                            Vec::new()
                        }
                    }
                    Request::Visible(shown) if shown == *hidden => {
                        *hidden = !shown;
                        // The whole desktop as it is here, also from a server that cannot be
                        // asked to stop or to draw again.
                        changed = (shown && drawn).then(|| InclusiveRectangle {
                            left: 0,
                            top: 0,
                            right: image.width() - 1,
                            bottom: image.height() - 1,
                        });
                        if suppressible {
                            let desktop = shown.then(|| (image.width(), image.height()));
                            vec![ActiveStageOutput::ResponseFrame(
                                stage.encode_suppress_output(desktop)?,
                            )]
                        } else {
                            Vec::new()
                        }
                    }
                    Request::Visible(_) | Request::Connect(_) | Request::Reconnect(_) => Vec::new(),
                },
                e = outbox.failed() => return Err(unwritten(e)),
                // Never `None`: `keys` holds a sender.
                Some((id, response)) = keys.done.recv() => {
                    let messages = keys.send(id, response);
                    if messages.is_empty() {
                        Vec::new()
                    } else {
                        vec![ActiveStageOutput::ResponseFrame(stage.encode_dvc_messages(messages)?)]
                    }
                }
                // Never `None`: `keys` holds a sender.
                Some(event) = keys.events.recv() => {
                    let _ = events.send(event).await;
                    Vec::new()
                }
                // Never `None`: `run` keeps a sender for the next connection.
                Some(block) = sound.recv() => {
                    let now = std::time::Instant::now();
                    heard = Some(now);
                    if blocks.allows(now) {
                        let _ = events.send(Event::Audio { rate: block.rate, channels: block.channels, pcm: block.pcm }).await;
                    }
                    Vec::new()
                }
                () = cards_ready.notified() => devices::replies(&mut stage)?,
                // Never `None`: `run` keeps a sender.
                Some(printer) = failed.recv() => {
                    let _ = events.send(Event::PrintFailed(printer)).await;
                    Vec::new()
                }
                // What waited for its turn goes even when the server has gone quiet.
                () = tokio::time::sleep_until(sent + every), if changed.is_some() && !every.is_zero() => Vec::new(),
                note = notes.recv() => match note {
                    Some(clipboard::Note::Cliprdr(m)) => cliprdr(&mut stage, outbox.bounded(m))?,
                    Some(clipboard::Note::RemoteText(text)) => {
                        let _ = events.send(Event::ClipboardText(text)).await;
                        Vec::new()
                    }
                    // Parsed and made a PNG off this loop; a bitmap that is not acceptable is dropped.
                    Some(clipboard::Note::RemoteImage(bits)) => {
                        let events = events.clone();
                        from_server.submit(bits, |w| drop(tokio::task::spawn_blocking(w)), move |bits| {
                            if let Some(png) = dib::to_rgba(&bits).and_then(|i| rdp_proto::image::to_png(&i)) {
                                let _ = events.blocking_send(Event::ClipboardImage(png));
                            }
                        });
                        Vec::new()
                    }
                    Some(clipboard::Note::Serve(format)) => {
                        let response = local.lock().unwrap_or_else(std::sync::PoisonError::into_inner).serve(format);
                        cliprdr(&mut stage, outbox.bounded(ironrdp_cliprdr::backend::ClipboardMessage::SendFormatData(response)))?
                    }
                    Some(clipboard::Note::Advertise) => cliprdr(&mut stage, clipboard::TextClipboard::advertise(local))?,
                    Some(clipboard::Note::LocalImage(offer, bits)) => {
                        let mut l = local.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if l.offer == offer {
                            l.image = bits;
                            drop(l);
                            cliprdr(&mut stage, clipboard::TextClipboard::advertise(local))?
                        } else {
                            Vec::new()
                        }
                    }
                    Some(clipboard::Note::RemoteFiles(files, lock)) => {
                        remote_lock = lock;
                        remote = files.iter().map(|(_, size)| *size).collect();
                        wanted.clear();
                        let _ = events.send(Event::RemoteFiles(files.into_iter().map(|(f, _)| f).collect())).await;
                        Vec::new()
                    }
                    Some(clipboard::Note::FileChunk { stream_id, data }) => {
                        // Only answers to what was asked (a server cannot push data on its own).
                        if let Some(index) = wanted.remove(&stream_id) {
                            let _ = events.send(Event::FileChunk { index, data }).await;
                        }
                        Vec::new()
                    }
                    Some(clipboard::Note::FileRead { stream_id, offer, index, position, size }) => {
                        let _ = events.send(Event::FileRead { stream_id, offer, index, position, size }).await;
                        Vec::new()
                    }
                    None => Vec::new(),
                },
                _ = tokio::time::sleep_until(closing_since.unwrap_or_else(tokio::time::Instant::now) + CLOSE_WAIT), if closing_since.is_some() => {
                    break 'outer trs!(
                        "Serwer nie odpowiedział na zamknięcie sesji.",
                        "The server did not answer the request to close the session."
                    )
                    .to_string();
                }
            }
        };

        if listens {
            since = std::time::Instant::now();
        }

        // Resized on the newer graphics channel: the image has its new size already.
        if (image.width(), image.height()) != shown {
            shown = (image.width(), image.height());
            // Places of the old size.
            changed = None;
            let (width, height) = shown;
            if !desktop_ok(width, height) {
                return Err(ironrdp_session::general_err!(
                    "desktop size from the server is too large"
                ));
            }
            let _ = events.send(Event::Resized { width, height }).await;
        }

        if !told && on_newer_graphics(&stage) {
            told = true;
            if let Some(missing) = graphics::missing_plugin() {
                let _ = events.send(missing).await;
            }
        }

        for out in outputs {
            match out {
                ActiveStageOutput::ResponseFrame(frame) => outbox.push(frame).map_err(unwritten)?,
                ActiveStageOutput::GraphicsUpdate(region) => {
                    drawn = true;
                    if *hidden {
                        continue;
                    }
                    // Held for longer: one rectangle around all of it.
                    if !every.is_zero() {
                        changed = Some(changed.map_or(region.clone(), |c| around(&c, &region)));
                        continue;
                    }
                    match changed.as_ref().map(|c| joined(c, &region)) {
                        Some(Some(both)) => changed = Some(both),
                        apart => {
                            if apart.is_some()
                                && let Some(before) = changed.take()
                                && !send_rect(&image, &before, events).await
                            {
                                break 'outer closed_by_app();
                            }
                            changed = Some(region);
                        }
                    }
                }
                ActiveStageOutput::DeactivateAll => {
                    if let Some(r) = changed.take()
                        && !send_rect(&image, &r, events).await
                    {
                        break 'outer closed_by_app();
                    }
                    let mut seq = activation.create();
                    let mut buf = WriteBuf::new();
                    // PDUs around the sequence (updates held, channel data handled): a server
                    // that sends only those never finishes it, so their number is bounded.
                    let mut around = 0u32;
                    let end = tokio::time::Instant::now() + REACTIVATION_WAIT;
                    loop {
                        let step = reactivation_step(
                            &mut reader,
                            &mut seq,
                            &mut buf,
                            &mut stage,
                            &mut image,
                            &mut guard,
                        );
                        let step = tokio::time::timeout_at(end, step)
                            .await
                            .unwrap_or_else(|_| {
                                Err(ironrdp_session::general_err!(trs!(
                                    "serwer nie dokończył zmiany rozmiaru",
                                    "the server did not finish the resize"
                                )))
                            });
                        let written = match step {
                            Ok(Step::Activation(w)) => w,
                            Ok(Step::FastPath(_) | Step::Channel(_)) if around >= 4096 => {
                                return Err(ironrdp_session::general_err!(
                                    "too many messages during reactivation"
                                ));
                            }
                            // A fast-path PDU is at most 32 KiB: this bounds what a server can
                            // make the process hold.
                            Ok(Step::FastPath(pdu)) if held.len() < 1024 => {
                                around += 1;
                                held.push_back(pdu);
                                continue;
                            }
                            Ok(Step::FastPath(_)) => {
                                return Err(ironrdp_session::general_err!(
                                    "too many updates during reactivation"
                                ));
                            }
                            Ok(Step::Channel(frames)) => {
                                around += 1;
                                for frame in frames {
                                    outbox.push(frame).map_err(unwritten)?;
                                }
                                continue;
                            }
                            // After our resize: try the new size by connecting again.
                            Err(e) => match asked {
                                Some((w, h, scale)) => {
                                    return Ok(Flow::Reconnect(w, h, Some(scale), None));
                                }
                                None => return Err(e),
                            },
                        };
                        if written.size().is_some() {
                            outbox.push(buf.filled().to_vec()).map_err(unwritten)?;
                        }
                        // A broker sending the session to another host: not followed (as when
                        // connecting); said plainly instead of IronRDP's "consumed" error.
                        if matches!(
                            seq.connection_activation_state(),
                            ConnectionActivationState::Redirected { .. }
                        ) {
                            return Err(ironrdp_session::general_err!(trs!(
                                "serwer przekierowuje sesję do innego komputera; tego Mugs nie obsługuje",
                                "the server redirects the session to another computer; Mugs does not support that"
                            )));
                        }
                        if let ConnectionActivationState::Finalized {
                            desktop_size,
                            share_id,
                            static_channel_chunk_size,
                            enable_server_pointer,
                            pointer_software_rendering,
                            suppress_output_support,
                            ..
                        } = seq.connection_activation_state()
                        {
                            suppressible = suppress_output_support;
                            if !desktop_ok(desktop_size.width, desktop_size.height) {
                                return Err(ironrdp_session::general_err!(
                                    "desktop size from the server is too large"
                                ));
                            }
                            // On the newer graphics channel the picture may have come already,
                            // during the sequence: it is kept, and shown below.
                            let kept = on_newer_graphics(&stage)
                                && (image.width(), image.height())
                                    == (desktop_size.width, desktop_size.height);
                            if !kept {
                                image = DecodedImage::new(
                                    PixelFormat::RgbA32,
                                    desktop_size.width,
                                    desktop_size.height,
                                );
                            }
                            // Windows goes on with the same pointer cache after a resize, and a
                            // new processor starts with an empty one: it is kept, and replaced
                            // only when what it was built for changed. (The compression history
                            // lives in the stage and always carries over.)
                            let now = (
                                seq.io_channel_id(),
                                seq.user_channel_id(),
                                share_id,
                                enable_server_pointer,
                                pointer_software_rendering,
                            );
                            if now != built_for {
                                built_for = now;
                                stage.set_fastpath_processor(
                                    fast_path::ProcessorBuilder {
                                        io_channel_id: now.0,
                                        user_channel_id: now.1,
                                        share_id,
                                        enable_server_pointer,
                                        pointer_software_rendering,
                                    }
                                    .build(),
                                );
                            }
                            if !stage.set_static_channel_chunk_size(static_channel_chunk_size) {
                                return Err(ironrdp_session::general_err!(
                                    "invalid channel chunk size from the server"
                                ));
                            }
                            stage.set_share_id(share_id);
                            stage.set_enable_server_pointer(enable_server_pointer);
                            shown = (desktop_size.width, desktop_size.height);
                            let _ = events
                                .send(Event::Resized {
                                    width: desktop_size.width,
                                    height: desktop_size.height,
                                })
                                .await;
                            // The server starts anew: ask again.
                            if *hidden && suppressible {
                                outbox
                                    .push(stage.encode_suppress_output(None)?)
                                    .map_err(unwritten)?;
                            }
                            if kept && !*hidden {
                                let all = InclusiveRectangle {
                                    left: 0,
                                    top: 0,
                                    right: image.width() - 1,
                                    bottom: image.height() - 1,
                                };
                                send_rect(&image, &all, events).await;
                            }
                            // Done: a later failure is not this resize's.
                            asked = None;
                            break;
                        }
                    }
                }
                ActiveStageOutput::AutoDetect(
                    AutoDetectRequest::NetworkCharacteristicsResult {
                        bandwidth_kbps,
                        average_rtt_ms,
                        ..
                    },
                ) => {
                    let now = weak_link(average_rtt_ms, bandwidth_kbps);
                    if now != *weak {
                        *weak = now;
                        let _ = events.send(Event::WeakLink(now)).await;
                    }
                }
                ActiveStageOutput::Terminate(reason) => {
                    break 'outer tr!(
                        "Serwer zakończył sesję ({reason}).",
                        "The server ended the session ({reason})."
                    );
                }
                ActiveStageOutput::PointerDefault => {
                    let _ = events
                        .send(Event::Pointer(rdp_proto::Pointer::Default))
                        .await;
                }
                ActiveStageOutput::PointerHidden => {
                    let _ = events
                        .send(Event::Pointer(rdp_proto::Pointer::Hidden))
                        .await;
                }
                ActiveStageOutput::PointerBitmap(p) => {
                    let _ = events.send(Event::Pointer(pointer(&p))).await;
                }
                _ => {}
            }
        }
    };
    // The last answer to a server that ended the session.
    outbox.finish(Duration::from_secs(1)).await;
    Ok(Flow::Ended(reason))
}

#[cfg(test)]
mod tests {
    use ironrdp_svc::SvcProcessor as _;

    #[test]
    fn touching_rectangles_are_joined_far_ones_are_not() {
        use super::{InclusiveRectangle, joined};
        let r = |left, top, right, bottom| InclusiveRectangle {
            left,
            top,
            right,
            bottom,
        };
        let row = joined(&r(0, 0, 63, 63), &r(64, 0, 127, 63)).unwrap();
        assert_eq!(row, r(0, 0, 127, 63));
        // Two small ones a little apart, and one inside the other.
        assert!(joined(&r(0, 0, 9, 9), &r(20, 0, 29, 9)).is_some());
        assert!(joined(&row, &r(10, 10, 20, 20)).is_some());
        // Opposite corners would send the whole desktop.
        assert!(joined(&r(0, 0, 63, 63), &r(1856, 1016, 1919, 1079)).is_none());
        let all = around(&r(0, 0, 63, 63), &r(1856, 1016, 1919, 1079));
        assert_eq!(all, r(0, 0, 1919, 1079));
        assert!(weak_link(150, None) && weak_link(10, Some(1999)));
        assert!(!weak_link(149, Some(0)) && !weak_link(10, Some(2000)));
        // The largest desktop does not overflow.
        let all = r(0, 0, 8191, 8191);
        assert_eq!(joined(&all, &all), Some(all.clone()));
    }

    /// Windows may open the sound channel anew (the desktop changed its size) before it closes
    /// the old one: refused, the session stayed silent until the next connection.
    #[test]
    fn the_sound_channel_can_be_opened_again_while_open() {
        use ironrdp_svc::SvcProcessor as _;
        let (tx, _rx) = mpsc::channel(sound::QUEUE);
        let mut channels = dynamic_channels((Some(&tx), false), true);
        let open = |channels: &mut ironrdp_dvc::DrdynvcClient, id: u8| {
            let request = [&[0x10, id][..], b"AUDIO_PLAYBACK_DVC\0"].concat();
            let sent = channels.process(&request).unwrap();
            let answer = sent.last().unwrap().encode_unframed_pdu().unwrap();
            assert_eq!(answer[..2], [0x10, id]);
            answer[2..6] == [0; 4]
        };
        assert!(open(&mut channels, 3), "opened");
        assert!(open(&mut channels, 4), "opened again");
        channels.process(&[0x40, 3]).unwrap(); // the old one closes
        assert!(open(&mut channels, 3), "and again");
        // But not without end: each holds memory.
        assert!(open(&mut channels, 5) && open(&mut channels, 6));
        assert!(!open(&mut channels, 7), "a fifth one is refused");
        channels.process(&[0x40, 5]).unwrap();
        assert!(open(&mut channels, 7));
        // Sound off: refused.
        assert!(!open(&mut dynamic_channels((None, false), true), 3));
    }

    #[test]
    fn the_graphics_channel_is_open_once_at_a_time() {
        use ironrdp_svc::SvcProcessor as _;
        let mut channels = dynamic_channels((None, false), true);
        let open = |channels: &mut ironrdp_dvc::DrdynvcClient, id: u8| {
            let request = [&[0x10, id][..], ironrdp_egfx::CHANNEL_NAME.as_bytes(), &[0]].concat();
            let sent = channels.process(&request).unwrap();
            sent.iter().any(|m| {
                let m = m.encode_unframed_pdu().unwrap();
                m[..2] == [0x10, id] && m[2..6] == [0; 4]
            })
        };
        assert!(open(&mut channels, 3));
        assert!(!open(&mut channels, 4), "refused while open");
        channels.process(&[0x40, 3]).unwrap();
        assert!(open(&mut channels, 5), "opened again after it closed");
        assert!(
            !open(&mut dynamic_channels((None, false), false), 3),
            "turned off"
        );
    }

    #[test]
    fn malformed_cliprdr_pdu_is_skipped() {
        let mut c = super::SafeCliprdr(ironrdp_cliprdr::CliprdrClient::new(Box::new(
            crate::clipboard::TextClipboard {
                notes: mpsc::unbounded_channel().0,
                local: Default::default(),
                pending: None,
                ready: false,
                locks: std::collections::HashMap::new(),
            },
        )));
        // Unknown message type, then a truncated header: both must not error.
        assert!(
            c.process(&[0xff, 0xff, 0, 0, 0, 0, 0, 0])
                .unwrap()
                .is_empty()
        );
        assert!(c.process(&[1]).unwrap().is_empty());
    }

    use super::*;

    #[test]
    fn lock_keys_go_between_the_releases_and_the_keys() {
        use ironrdp_pdu::input::fast_path::FastPathInputEvent as Event;
        let locks = Input::Locks {
            caps: true,
            num: true,
            scroll: false,
        };
        let key = Input::Key {
            scancode: 0x1E,
            down: true,
        };
        let events = operations(&mut Database::new(), &[Input::ReleaseAll, locks, key]);
        let expected = ironrdp_input::synchronize_event(false, true, true, false);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], expected);
        assert!(matches!(events[1], Event::KeyboardEvent(..)));
        // Win held from Windows' hook: a sync would let it go.
        let win = Input::Key {
            scancode: 0xE05B,
            down: true,
        };
        let events = operations(&mut Database::new(), &[win, locks, key]);
        assert!(!events.contains(&expected));
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn refusing_a_server_without_nla_is_not_a_failed_login() {
        for m in NO_NLA {
            assert!(!rdp_proto::is_auth_failure(m), "{m}");
        }
    }

    #[test]
    fn without_nla_only_where_the_host_allows_it_and_only_over_tls() {
        use ironrdp_pdu::nego::SecurityProtocol as P;
        assert_eq!(security(P::HYBRID, false), Some(true));
        assert_eq!(security(P::HYBRID_EX, true), Some(true));
        assert_eq!(security(P::SSL, false), None);
        assert_eq!(security(P::SSL, true), Some(false));
        // Standard RDP security (no TLS): never.
        assert_eq!(security(P::empty(), true), None);
    }

    #[test]
    fn fast_path_updates_are_not_joined_without_end() {
        let mut g = ChannelGuard {
            io: 1003,
            message: None,
            held: std::collections::HashMap::new(),
            devices: None,
            fragments: 0,
        };
        // One update: bitmap code (1) with the fragmentation, optionally compressed, 1 byte.
        let update = |fragmentation: u8, compression: Option<u8>| {
            let mut u = vec![0x01 | fragmentation << 4];
            if let Some(flags) = compression {
                u[0] |= 0x80;
                u.push(flags);
            }
            u.extend([1, 0, 0]);
            u
        };
        let frame = |updates: &[Vec<u8>]| {
            let data = updates.concat();
            [vec![0, (data.len() + 2) as u8], data].concat()
        };
        let (single, last, first, next) = (0, 1, 2, 3);
        let mut check = |updates: &[Vec<u8>]| g.fragments(&frame(updates));
        // A whole update of the most pieces passes, and the count starts again after it.
        for end in [last, single] {
            assert_eq!(check(&[update(first, None)]), Ok(()));
            for _ in 0..MAX_FRAGMENTS - 1 {
                assert_eq!(check(&[update(next, None)]), Ok(()));
            }
            assert_eq!(check(&[update(end, None)]), Ok(()));
        }
        // Several in one frame count each.
        assert_eq!(check(&[update(first, None)]), Ok(()));
        for _ in 0..MAX_FRAGMENTS / 4 - 1 {
            assert_eq!(check(&vec![update(next, None); 4]), Ok(()));
        }
        assert!(check(&vec![update(next, None); 4]).is_err());
        // 64K compression passes; RDP 6.0 and 6.1, which give more, do not.
        assert_eq!(check(&[update(single, Some(0x21))]), Ok(()));
        for kind in [0x22, 0x23] {
            assert!(check(&[update(single, Some(kind))]).is_err());
        }
    }

    #[test]
    fn channel_messages_are_bounded_before_ironrdp_joins_them() {
        let mut g = ChannelGuard {
            io: 1003,
            message: None,
            held: std::collections::HashMap::new(),
            devices: None,
            fragments: 0,
        };
        // CHANNEL_PDU_HEADER: total length (as announced), flags; then the data.
        let piece = |total: usize, flags: u32, data: &[u8]| {
            [
                &(total as u32).to_le_bytes()[..],
                &flags.to_le_bytes(),
                data,
            ]
            .concat()
        };
        let chunk = vec![0u8; 1600];
        let n = MAX_CHANNEL_MESSAGE / 1600;
        // A whole clipboard bitmap passes, piece by piece, and the count starts again after it.
        for _ in 0..2 {
            let total = n * 1600;
            assert_eq!(g.piece(1004, &piece(total, 0x01, &chunk)), Ok(true));
            for _ in 0..n - 2 {
                assert_eq!(g.piece(1004, &piece(total, 0, &chunk)), Ok(true));
            }
            assert_eq!(g.piece(1004, &piece(total, 0x02, &chunk)), Ok(true));
        }
        // A larger copy, announced as such: left out whole, then the channel goes on.
        let big = MAX_CHANNEL_MESSAGE + 1;
        for flags in [0x01, 0, 0, 0x02] {
            assert_eq!(g.piece(1004, &piece(big, flags, &chunk)), Ok(false));
        }
        assert_eq!(g.piece(1004, &piece(4, 0x03, b"text")), Ok(true));
        // Announced small, but the pieces never end: stopped at the limit.
        let mut ended = None;
        for i in 0..=n + 1 {
            if g.piece(1006, &piece(16, u32::from(i == 0), &chunk))
                .is_err()
            {
                ended = Some(i);
                break;
            }
        }
        assert_eq!(ended, Some(n));
        assert_eq!(
            g.piece(1007, &[1, 2]),
            Ok(true),
            "too short: IronRDP refuses it"
        );

        // A new first piece over a message still open is checked like any first piece.
        assert_eq!(g.piece(1008, &piece(16, 0x01, &chunk[..8])), Ok(true));
        assert_eq!(g.piece(1008, &piece(big, 0x03, &chunk)), Ok(false));
        // Whole messages with neither flag do not add up.
        for _ in 0..=n + 1 {
            assert_eq!(g.piece(1009, &piece(1600, 0, &chunk)), Ok(true));
        }
    }

    #[test]
    fn an_oversized_dynamic_channel_message_closes_its_channel() {
        use ironrdp_svc::SvcProcessor as _;
        let mut channels = dynamic_channels((None, false), true);
        // Capabilities (version 3), then the server opens the graphics channel, id 7.
        channels
            .process(&[0x50, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0])
            .unwrap();
        let open = [&[0x10u8, 7][..], b"Microsoft::Windows::RDS::Graphics\0"].concat();
        channels.process(&open).unwrap();
        // DataFirst with a 4-byte total.
        let first =
            |total: usize| [&[0x28u8, 7][..], &(total as u32).to_le_bytes(), b"data"].concat();
        assert!(
            channels
                .process(&first(MAX_DYNAMIC_MESSAGE))
                .unwrap()
                .is_empty()
        );
        assert!(
            !channels
                .process(&first(MAX_DYNAMIC_MESSAGE + 1))
                .unwrap()
                .is_empty(),
            "refused: the client closes the channel"
        );
    }

    #[test]
    fn band_height_never_truncates_to_zero() {
        // 4 MiB / (4 * w) is a multiple of 65536 for these widths: must not wrap to 0.
        for w in [1, 2, 4, 8, 16] {
            assert_eq!(rows_per_band(w), u16::MAX, "width {w}");
        }
        assert_eq!(rows_per_band(8192), 128);
        assert!(rows_per_band(u16::MAX) >= 1);
    }

    #[test]
    fn oversized_or_malformed_pointers_fall_back_to_default() {
        use ironrdp_graphics::pointer::DecodedPointer;
        let p = |w: u16, h: u16, len: usize| DecodedPointer {
            width: w,
            height: h,
            hotspot_x: 40,
            hotspot_y: 1,
            bitmap_data: vec![0; len],
        };
        assert_eq!(
            pointer(&p(300, 10, 300 * 10 * 4)),
            rdp_proto::Pointer::Default
        );
        assert_eq!(pointer(&p(16, 16, 10)), rdp_proto::Pointer::Default);
        let rdp_proto::Pointer::Bitmap { hot_x, .. } = pointer(&p(16, 16, 16 * 16 * 4)) else {
            panic!()
        };
        assert_eq!(hot_x, 15, "hotspot clamped into the image");
    }
}
