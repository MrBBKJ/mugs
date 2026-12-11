//! Drives the real `mugs-rdp` binary over rdp-proto against an in-process
//! IronRDP server with TLS + NLA. The TLS key in tests/fixtures is test-only.

use std::num::{NonZeroU16, NonZeroUsize};
use std::time::Duration;

use ironrdp_server::{
    BitmapUpdate, Credentials, DesktopSize, DisplayUpdate, KeyboardEvent, MouseEvent, PixelFormat,
    RdpServer, RdpServerDisplay, RdpServerDisplayUpdates, RdpServerInputHandler, TlsIdentityCtx,
};
use rdp_proto::{Connect, Event, Input, Request};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;

/// BGRA as the server sends it; the client must deliver RGBA.
const BGRA: [u8; 4] = [0x40, 0x80, 0xC0, 0xFF];

/// Input as the server saw it (`Debug` text: the server's event types have no `PartialEq`).
type Seen = String;

struct Input_(mpsc::UnboundedSender<Seen>);

impl RdpServerInputHandler for Input_ {
    fn keyboard(&mut self, event: KeyboardEvent) {
        let _ = self.0.send(format!("{event:?}"));
    }
    fn mouse(&mut self, event: MouseEvent) {
        let _ = self.0.send(format!("{event:?}"));
    }
}

/// Takes the size the client asks for (display control) as the new desktop size.
struct Display {
    size: DesktopSize,
    layouts: mpsc::UnboundedSender<DesktopSize>,
    resized: std::sync::Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<DesktopSize>>>,
}

impl Display {
    fn new() -> Self {
        let (layouts, resized) = mpsc::unbounded_channel();
        Self {
            size: DesktopSize {
                width: 640,
                height: 480,
            },
            layouts,
            resized: std::sync::Arc::new(tokio::sync::Mutex::new(resized)),
        }
    }
}

/// Sends one bitmap, then one pointer shape, then a resize when the client asks for one
/// (after which the server reactivates and starts a new `OneUpdate`).
struct OneUpdate(
    u8,
    std::sync::Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<DesktopSize>>>,
);

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for OneUpdate {
    async fn next_update(&mut self) -> anyhow::Result<Option<DisplayUpdate>> {
        self.0 += 1;
        if self.0 == 2 {
            // 16x16 opaque red pointer, click point (3, 4).
            return Ok(Some(DisplayUpdate::RGBAPointer(
                ironrdp_server::RGBAPointer {
                    cache_index: 0,
                    width: 16,
                    height: 16,
                    hot_x: 3,
                    hot_y: 4,
                    // Despite the type's name the server puts these bytes into the 32 bpp RDP
                    // pointer as-is, and RDP's byte order there is BGRA: this is red.
                    data: [0x20u8, 0x20, 0xE0, 0xFF].repeat(16 * 16),
                },
            )));
        }
        if self.0 > 2 {
            return Ok(self.1.lock().await.recv().await.map(DisplayUpdate::Resize));
        }
        let (w, h) = (64u16, 48u16);
        let data: Vec<u8> = BGRA
            .iter()
            .copied()
            .cycle()
            .take(usize::from(w) * usize::from(h) * 4)
            .collect();
        Ok(Some(DisplayUpdate::Bitmap(BitmapUpdate {
            x: 10,
            y: 20,
            width: NonZeroU16::new(w).unwrap(),
            height: NonZeroU16::new(h).unwrap(),
            format: PixelFormat::BgrA32,
            data: data.into(),
            stride: NonZeroUsize::new(usize::from(w) * 4).unwrap(),
        })))
    }
}

#[async_trait::async_trait]
impl RdpServerDisplay for Display {
    async fn size(&mut self) -> DesktopSize {
        self.size
    }
    // As real servers do: the desktop the client asks for.
    async fn request_initial_size(&mut self, client_size: DesktopSize) -> DesktopSize {
        self.size = client_size;
        client_size
    }
    async fn updates(&mut self) -> anyhow::Result<Box<dyn RdpServerDisplayUpdates>> {
        Ok(Box::new(OneUpdate(0, self.resized.clone())))
    }
    fn request_layout(&mut self, layout: ironrdp_displaycontrol::pdu::DisplayControlMonitorLayout) {
        if let Some(m) = layout.monitors().first() {
            let (width, height) = m.dimensions();
            let _ = self.layouts.send(DesktopSize {
                width: width as u16,
                height: height as u16,
            });
        }
    }
}

/// The file the test server puts on its clipboard.
const SERVER_FILE: &[u8] = b"zawartosc pliku z serwera\n";

/// What the test server puts on its clipboard when ready.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Offer {
    Files,
    Image,
}

/// The test image: odd width, over 1 MiB as RGBA, every pixel different (a flipped row or a
/// swapped channel shows), opaque.
fn test_image() -> rdp_proto::image::Rgba {
    let (width, height) = (401u32, 701u32);
    let pixels = (0..width * height)
        .flat_map(|i| [(i * 3) as u8, (i * 5 + 1) as u8, (i / 7) as u8, 255])
        .collect();
    rdp_proto::image::Rgba {
        width,
        height,
        pixels,
    }
}

/// The test image as a DIB: `bits` 24 (rows padded to 4 bytes) or 32, bottom-up.
fn test_dib(bits: u16) -> Vec<u8> {
    let img = test_image();
    let (w, h) = (img.width as usize, img.height as usize);
    let px = usize::from(bits / 8);
    let stride = (w * px + 3) & !3;
    let mut d = Vec::new();
    d.extend_from_slice(&40u32.to_le_bytes());
    d.extend_from_slice(&(w as i32).to_le_bytes());
    d.extend_from_slice(&(h as i32).to_le_bytes());
    d.extend_from_slice(&1u16.to_le_bytes());
    d.extend_from_slice(&bits.to_le_bytes());
    d.extend_from_slice(&0u32.to_le_bytes());
    d.extend_from_slice(&((stride * h) as u32).to_le_bytes());
    d.extend_from_slice(&[0; 16]);
    for y in (0..h).rev() {
        let start = d.len();
        for p in img.pixels[y * w * 4..(y + 1) * w * 4].chunks(4) {
            d.extend_from_slice(&[p[2], p[1], p[0]]);
            if bits == 32 {
                d.push(0);
            }
        }
        d.resize(start + stride, 0);
    }
    d
}

/// The test server's clipboard: offers one file when ready, serves its contents, and fetches
/// the first file the client offers (what it gets goes to `seen`).
#[derive(Debug)]
struct ServerClip {
    events: Option<mpsc::UnboundedSender<ironrdp_server::ServerEvent>>,
    seen: std::sync::mpsc::Sender<String>,
    offer: Offer,
}

ironrdp_core::impl_as_any!(ServerClip);

impl ServerClip {
    fn send(&self, m: ironrdp_cliprdr::backend::ClipboardMessage) {
        if let Some(e) = &self.events {
            let _ = e.send(ironrdp_server::ServerEvent::Clipboard(m));
        }
    }
}

impl ironrdp_cliprdr::backend::CliprdrBackend for ServerClip {
    fn temporary_directory(&self) -> &str {
        ""
    }
    fn client_capabilities(&self) -> ironrdp_cliprdr::pdu::ClipboardGeneralCapabilityFlags {
        use ironrdp_cliprdr::pdu::ClipboardGeneralCapabilityFlags as F;
        F::USE_LONG_FORMAT_NAMES
            | F::STREAM_FILECLIP_ENABLED
            | F::FILECLIP_NO_FILE_PATHS
            | F::CAN_LOCK_CLIPDATA
    }
    fn on_ready(&mut self) {}
    fn on_request_format_list(&mut self) {}
    fn on_process_negotiated_capabilities(
        &mut self,
        _: ironrdp_cliprdr::pdu::ClipboardGeneralCapabilityFlags,
    ) {
        if self.offer == Offer::Image {
            self.send(
                ironrdp_cliprdr::backend::ClipboardMessage::SendInitiateCopy(vec![
                    ironrdp_cliprdr::pdu::ClipboardFormat::new(
                        ironrdp_cliprdr::pdu::ClipboardFormatId::CF_DIB,
                    ),
                ]),
            );
            return;
        }
        self.send(
            // A folder first: the client shows only the file, but must ask for it by its
            // index on this list (1), not on the shown one (0).
            ironrdp_cliprdr::backend::ClipboardMessage::SendInitiateFileCopy(vec![
                ironrdp_cliprdr::pdu::FileDescriptor::new("katalog")
                    .with_attributes(ironrdp_cliprdr::pdu::ClipboardFileAttributes::DIRECTORY),
                ironrdp_cliprdr::pdu::FileDescriptor::new("raport.txt")
                    .with_file_size(SERVER_FILE.len() as u64),
            ]),
        );
    }
    fn on_remote_copy(&mut self, formats: &[ironrdp_cliprdr::pdu::ClipboardFormat]) {
        use ironrdp_cliprdr::pdu::ClipboardFormatName;
        let _ = self.seen.send(format!("copy {}", formats.len()));
        if formats
            .iter()
            .any(|f| f.id == ironrdp_cliprdr::pdu::ClipboardFormatId::CF_DIB)
        {
            self.send(
                ironrdp_cliprdr::backend::ClipboardMessage::SendInitiatePaste(
                    ironrdp_cliprdr::pdu::ClipboardFormatId::CF_DIB,
                ),
            );
            return;
        }
        if let Some(f) = formats
            .iter()
            .find(|f| f.name.as_ref() == Some(&ClipboardFormatName::FILE_LIST))
        {
            self.send(ironrdp_cliprdr::backend::ClipboardMessage::SendInitiatePaste(f.id));
        }
    }
    fn on_remote_file_list(
        &mut self,
        files: &[ironrdp_cliprdr::pdu::FileDescriptor],
        clip: Option<u32>,
    ) {
        let _ = self.seen.send(format!(
            "list {}",
            files
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>()
                .join(",")
        ));
        self.send(
            ironrdp_cliprdr::backend::ClipboardMessage::SendFileContentsRequest(
                ironrdp_cliprdr::pdu::FileContentsRequest {
                    stream_id: 77,
                    index: 0,
                    flags: ironrdp_cliprdr::pdu::FileContentsFlags::RANGE,
                    position: 0,
                    // Not past the end: the library refuses that (and the server would drop us).
                    requested_size: files.first().and_then(|f| f.file_size).unwrap_or(0) as u32,
                    data_id: clip,
                },
            ),
        );
    }
    fn on_format_data_request(&mut self, r: ironrdp_cliprdr::pdu::FormatDataRequest) {
        use ironrdp_cliprdr::pdu::OwnedFormatDataResponse as R;
        let response = if self.offer == Offer::Image
            && r.format == ironrdp_cliprdr::pdu::ClipboardFormatId::CF_DIB
        {
            R::new_data(test_dib(24))
        } else {
            R::new_error()
        };
        self.send(ironrdp_cliprdr::backend::ClipboardMessage::SendFormatData(
            response,
        ));
    }
    fn on_format_data_response(&mut self, r: ironrdp_cliprdr::pdu::FormatDataResponse<'_>) {
        let _ = self.seen.send(if r.data() == test_dib(32).as_slice() {
            "dib ok".to_string()
        } else {
            format!("dib other ({} B)", r.data().len())
        });
    }
    fn on_file_contents_request(&mut self, r: ironrdp_cliprdr::pdu::FileContentsRequest) {
        use ironrdp_cliprdr::pdu::FileContentsResponse as R;
        if r.index != 1 {
            self.send(
                ironrdp_cliprdr::backend::ClipboardMessage::SendFileContentsResponse(
                    R::new_data_response(r.stream_id, b"not this one".to_vec()),
                ),
            );
            return;
        }
        let from = (r.position as usize).min(SERVER_FILE.len());
        let to = (from + r.requested_size as usize).min(SERVER_FILE.len());
        self.send(
            ironrdp_cliprdr::backend::ClipboardMessage::SendFileContentsResponse(
                R::new_data_response(r.stream_id, SERVER_FILE[from..to].to_vec()),
            ),
        );
    }
    fn on_file_contents_response(&mut self, r: ironrdp_cliprdr::pdu::FileContentsResponse<'_>) {
        let _ = self
            .seen
            .send(format!("got {}", String::from_utf8_lossy(r.data())));
    }
    fn on_lock(&mut self, _: ironrdp_cliprdr::pdu::LockDataId) {}
    fn on_unlock(&mut self, _: ironrdp_cliprdr::pdu::LockDataId) {}
}

struct ClipFactory {
    events: Option<mpsc::UnboundedSender<ironrdp_server::ServerEvent>>,
    seen: std::sync::mpsc::Sender<String>,
    offer: Offer,
}

impl ironrdp_cliprdr::backend::CliprdrBackendFactory for ClipFactory {
    fn build_cliprdr_backend(&self) -> Box<dyn ironrdp_cliprdr::backend::CliprdrBackend> {
        Box::new(ServerClip {
            events: self.events.clone(),
            seen: self.seen.clone(),
            offer: self.offer,
        })
    }
}

impl ironrdp_server::ServerEventSender for ClipFactory {
    fn set_sender(&mut self, sender: mpsc::UnboundedSender<ironrdp_server::ServerEvent>) {
        self.events = Some(sender);
    }
}

impl ironrdp_server::CliprdrServerFactory for ClipFactory {}

/// Connections each test server (by port) accepted.
static ACCEPTED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<u16, usize>>> =
    std::sync::LazyLock::new(Default::default);

fn accepted(port: u16) -> usize {
    ACCEPTED.lock().unwrap().get(&port).copied().unwrap_or(0)
}

/// Starts a TLS+NLA server (user `admin` / `secret`); returns its port and the input it sees.
/// The server future is not `Send`, so it runs on its own single-threaded runtime.
async fn server() -> (u16, mpsc::UnboundedReceiver<Seen>) {
    let (port, rx, _) = server_with(None).await;
    (port, rx)
}

/// The same with a clipboard (files), whose doings come out of the third value.
async fn server_with(
    clip: Option<Offer>,
) -> (
    u16,
    mpsc::UnboundedReceiver<Seen>,
    std::sync::mpsc::Receiver<String>,
) {
    let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    std_listener.set_nonblocking(true).unwrap();
    let port = std_listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::unbounded_channel();
    let (seen_tx, seen) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let _ = rustls::crypto::ring::default_provider().install_default();
            let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
            let cert = std::path::PathBuf::from(format!("{dir}/cert.pem"));
            let key = std::path::PathBuf::from(format!("{dir}/key.pem"));
            let identity = TlsIdentityCtx::init_from_paths(&cert, &key).unwrap();
            let acceptor = identity.make_acceptor().unwrap();
            let mut server = RdpServer::builder()
                .with_addr(([127, 0, 0, 1], port))
                .with_hybrid(acceptor, identity.pub_key)
                .with_input_handler(Input_(tx))
                .with_display_handler(Display::new())
                .with_honor_client_desktop_size(true)
                .with_cliprdr_factory(clip.map(|offer| {
                    Box::new(ClipFactory {
                        events: None,
                        seen: seen_tx,
                        offer,
                    }) as Box<dyn ironrdp_server::CliprdrServerFactory>
                }))
                .build();
            server.set_credentials(Some(Credentials {
                username: "admin".into(),
                password: "secret".into(),
                domain: None,
            }));
            let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            // One connection at a time is enough for these tests.
            while let Ok((stream, _)) = listener.accept().await {
                *ACCEPTED.lock().unwrap().entry(port).or_default() += 1;
                let _ = server.run_connection(stream).await;
            }
        });
    });
    (port, rx, seen)
}

struct Proc {
    stdin: ChildStdin,
    stdout: ChildStdout,
    // Read only by the Linux memory test; kept everywhere so the process dies with it.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    child: tokio::process::Child,
}

fn spawn() -> Proc {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mugs-rdp"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    Proc {
        stdin: child.stdin.take().unwrap(),
        stdout: child.stdout.take().unwrap(),
        child,
    }
}

impl Proc {
    async fn send(&mut self, r: Request) {
        rdp_proto::write(&mut self.stdin, &r).await.unwrap();
    }
    async fn next(&mut self) -> Event {
        tokio::time::timeout(
            Duration::from_secs(15),
            rdp_proto::read::<_, Event>(&mut self.stdout),
        )
        .await
        .expect("timed out waiting for an event")
        .unwrap()
        .expect("process ended")
    }
}

fn connect(port: u16, password: &str, known: Option<String>, trust: Option<String>) -> Request {
    Request::Connect(Connect {
        host: "127.0.0.1".into(),
        port,
        server_name: "127.0.0.1".into(),
        username: "admin".into(),
        password: password.into(),
        domain: None,
        width: 800,
        height: 600,
        scale: 100,
        known_cert: known,
        trust_cert: trust,
        clipboard: true,
        keepalive: 30,
        connect_timeout: 20,
        colors: 32,
        performance_flags: 0,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn certificate_is_pinned_then_screen_and_input_flow() {
    let (port, mut seen) = server().await;

    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    assert!(fingerprint.starts_with("SHA256:"));
    assert!(matches!(p.next().await, Event::Closed { .. }));

    let mut p = spawn();
    p.send(connect(port, "secret", None, Some(fingerprint.clone())))
        .await;
    let Event::Connected {
        width,
        height,
        fingerprint: fp,
    } = p.next().await
    else {
        panic!("expected Connected")
    };
    assert_eq!((width, height, fp), (800, 600, fingerprint.clone()));

    // Wait for the server's rectangle; colours may be slightly off (lossy codec).
    // The server's rectangle (colours may be slightly off: lossy codec) and its pointer.
    let (mut frame_seen, mut pointer_seen) = (false, false);
    while !(frame_seen && pointer_seen) {
        match p.next().await {
            Event::Frame {
                width,
                height,
                rgba,
                ..
            } => {
                assert_eq!(rgba.len(), usize::from(width) * usize::from(height) * 4);
                let close =
                    |a: &[u8], b: [u8; 4]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 24);
                frame_seen |= rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|px| close(px, [0xC0, 0x80, 0x40, 0xFF]));
            }
            Event::Pointer(rdp_proto::Pointer::Bitmap {
                width,
                height,
                hot_x,
                hot_y,
                rgba,
            }) => {
                assert_eq!((width, height, hot_x, hot_y), (16, 16, 3, 4));
                assert_eq!(
                    &rgba[..4],
                    &[0xE0, 0x20, 0x20, 0xFF],
                    "RGBA, not premultiplied"
                );
                pointer_seen = true;
            }
            _ => {}
        }
    }

    p.send(Request::Input(vec![
        Input::MouseMove { x: 100, y: 50 },
        Input::Key {
            scancode: 0x1E,
            down: true,
        },
        Input::Key {
            scancode: 0xE048,
            down: true,
        },
        Input::ReleaseAll,
    ]))
    .await;
    let mut got = Vec::new();
    while got.len() < 5 {
        got.push(
            tokio::time::timeout(Duration::from_secs(10), seen.recv())
                .await
                .unwrap()
                .unwrap(),
        );
    }
    for expected in [
        "Move { x: 100, y: 50 }",
        "Pressed { code: 30, extended: false }",
        "Pressed { code: 72, extended: true }",
        "Released { code: 30, extended: false }",
    ] {
        assert!(
            got.iter().any(|g| g == expected),
            "missing {expected} in {got:?}"
        );
    }

    p.send(Request::Close).await;
    loop {
        if let Event::Closed { .. } = p.next().await {
            break;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_password_and_changed_certificate_are_refused() {
    let (port, _seen) = server().await;

    // Learn the real fingerprint first.
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!()
    };

    let mut p = spawn();
    p.send(connect(port, "wrong", Some(fingerprint), None))
        .await;
    let Event::Error { message } = p.next().await else {
        panic!("a bad password must fail")
    };
    eprintln!("bad password message: {message}");
    // The app turns this into "ask for the password" (see crates/app sessions.rs).
    assert!(rdp_proto::is_auth_failure(&message), "{message}");

    let mut p = spawn();
    p.send(connect(
        port,
        "secret",
        Some("SHA256:someone-else".into()),
        Some("SHA256:ignored".into()),
    ))
    .await;
    let Event::CertificateChanged { fingerprint } = p.next().await else {
        panic!("a changed key must be refused")
    };
    assert_ne!(fingerprint, "SHA256:someone-else");
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_come_in_the_language_the_app_passes() {
    // A port nothing listens on.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mugs-rdp"))
        .env("MUGS_LANG", "en")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut p = Proc {
        stdin: child.stdin.take().unwrap(),
        stdout: child.stdout.take().unwrap(),
        child,
    };
    p.send(connect(port, "secret", None, None)).await;
    let Event::Error { message } = p.next().await else {
        panic!("a closed port must fail")
    };
    assert!(message.starts_with("cannot connect: "), "{message}");
    let Event::Closed { reason } = p.next().await else {
        panic!("the process must say why it ends")
    };
    assert_eq!(reason, "Could not connect.");
}

/// The process limits its own data memory (Linux): a session stays far below the ceiling.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn the_process_runs_under_a_memory_ceiling() {
    let (port, _seen) = server().await;
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    let mut p = spawn();
    p.send(connect(port, "secret", None, Some(fingerprint)))
        .await;
    assert!(matches!(p.next().await, Event::Connected { .. }));
    // Until the first picture has arrived.
    while !matches!(p.next().await, Event::Frame { .. }) {}
    let pid = p.child.id().unwrap();
    let limits = std::fs::read_to_string(format!("/proc/{pid}/limits")).unwrap();
    let data = limits
        .lines()
        .find(|l| l.starts_with("Max data size"))
        .unwrap();
    assert!(data.contains("1610612736"), "{data}");
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let kib = |key: &str| -> u64 {
        status
            .lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap()
            .parse()
            .unwrap()
    };
    let (vm_data, rss) = (kib("VmData:"), kib("VmHWM:"));
    eprintln!("RDP process at 800x600: VmData {vm_data} KiB, peak RSS {rss} KiB");
    assert!(vm_data < 512 * 1024, "far below the ceiling: {vm_data} KiB");
}

/// Files both ways through the clipboard: the server's list arrives by itself, its contents
/// only when asked; the client's file is read only when the server asks for it.
#[tokio::test(flavor = "multi_thread")]
async fn files_move_through_the_clipboard_only_when_asked() {
    let (port, _seen, clip) = server_with(Some(Offer::Files)).await;
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    let mut p = spawn();
    p.send(connect(port, "secret", None, Some(fingerprint)))
        .await;
    assert!(matches!(p.next().await, Event::Connected { .. }));

    let files = loop {
        let e = p.next().await;
        if let Event::RemoteFiles(f) = e {
            break f;
        }
    };
    assert_eq!(
        files,
        vec![rdp_proto::ClipFile {
            name: "raport.txt".into(),
            size: SERVER_FILE.len() as u64
        }]
    );

    p.send(Request::FileChunkWanted {
        index: 0,
        position: 0,
    })
    .await;
    let chunk = loop {
        let e = p.next().await;
        if let Event::FileChunk { index, data } = e {
            break (index, data);
        }
    };
    assert_eq!(chunk, (0, Some(SERVER_FILE.to_vec())));
    p.send(Request::FileChunkWanted {
        index: 5,
        position: 0,
    })
    .await;
    let refused = loop {
        if let Event::FileChunk { index, data } = p.next().await {
            break (index, data);
        }
    };
    assert_eq!(refused, (5, None), "no such file on the server's list");

    // The client offers a file; the server pastes it and asks for the contents.
    p.send(Request::ClipboardFiles(vec![rdp_proto::ClipFile {
        name: "z-klienta.txt".into(),
        size: 11,
    }]))
    .await;
    let (stream_id, index, position) = loop {
        let e = p.next().await;
        if let Event::FileRead {
            stream_id,
            index,
            position,
            size,
        } = e
        {
            assert!(size <= rdp_proto::FILE_CHUNK);
            break (stream_id, index, position);
        }
    };
    assert_eq!((index, position), (0, 0));
    p.send(Request::FileData {
        stream_id,
        data: Some(b"hello world".to_vec()),
    })
    .await;
    let mut got = Vec::new();
    while let Ok(m) = clip.recv_timeout(Duration::from_secs(10)) {
        got.push(m);
        if got.iter().any(|m| m.starts_with("got")) {
            break;
        }
    }
    assert!(got.contains(&"list z-klienta.txt".to_string()), "{got:?}");
    assert!(got.contains(&"got hello world".to_string()), "{got:?}");

    // Ending the offer (focus gone): the server's clipboard is emptied once; a second
    // end has nothing to end and leaves the server's clipboard alone.
    p.send(Request::ClipboardFiles(Vec::new())).await;
    p.send(Request::ClipboardFiles(Vec::new())).await;
    let mut copies = Vec::new();
    while let Ok(m) = clip.recv_timeout(Duration::from_secs(2)) {
        copies.push(m);
    }
    assert_eq!(copies, vec!["copy 0".to_string()]);
}

/// Images both ways: the server's bitmap (24-bit, padded rows) arrives as a PNG of exactly its
/// pixels; a local PNG reaches the server as a 32-bit bitmap of the same pixels; something that
/// is not an image ends the offer instead of being sent cut or broken.
#[tokio::test(flavor = "multi_thread")]
async fn images_move_through_the_clipboard_both_ways() {
    let (port, _seen, clip) = server_with(Some(Offer::Image)).await;
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    let mut p = spawn();
    p.send(connect(port, "secret", None, Some(fingerprint)))
        .await;
    assert!(matches!(p.next().await, Event::Connected { .. }));

    let png = loop {
        if let Event::ClipboardImage(png) = p.next().await {
            break png;
        }
    };
    assert_eq!(
        rdp_proto::image::from_png(&png),
        Some(test_image()),
        "the server's pixels, top row first"
    );

    p.send(Request::ClipboardImage(
        rdp_proto::image::to_png(&test_image()).unwrap(),
    ))
    .await;
    let mut got = Vec::new();
    while let Ok(m) = clip.recv_timeout(Duration::from_secs(10)) {
        got.push(m);
        if got.iter().any(|m| m.starts_with("dib")) {
            break;
        }
    }
    assert!(got.contains(&"dib ok".to_string()), "{got:?}");

    // Not a PNG: nothing is offered (an empty list), never a broken bitmap.
    p.send(Request::ClipboardImage(b"not a png".to_vec())).await;
    let mut after = Vec::new();
    while let Ok(m) = clip.recv_timeout(Duration::from_secs(3)) {
        after.push(m);
    }
    assert_eq!(after, vec!["copy 0".to_string()]);
}

/// Connects to the test server (already trusted) and waits for the first frame.
async fn connected(port: u16) -> Proc {
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    let mut p = spawn();
    p.send(connect(port, "secret", None, Some(fingerprint)))
        .await;
    assert!(matches!(p.next().await, Event::Connected { .. }));
    while !matches!(p.next().await, Event::Pointer(_)) {}
    // Display control opens a moment after logon.
    tokio::time::sleep(Duration::from_millis(500)).await;
    p
}

/// After a resize the session goes on at the new size: a `Resized` (never a second
/// `Connected`, which the app does not expect), then frames and input as before.
async fn resized_and_alive(p: &mut Proc, seen: &mut mpsc::UnboundedReceiver<Seen>, w: u16, h: u16) {
    loop {
        match p.next().await {
            Event::Resized { width, height } => {
                assert_eq!((width, height), (w, h));
                break;
            }
            Event::Frame { .. } | Event::Pointer(_) => {}
            other => panic!("unexpected after resize: {other:?}"),
        }
    }
    while !matches!(p.next().await, Event::Frame { .. }) {}
    while seen.try_recv().is_ok() {}
    // A new position each time: the client sends only changes.
    p.send(Request::Input(vec![Input::MouseMove {
        x: w / 2,
        y: h / 2,
    }]))
    .await;
    let got = tokio::time::timeout(Duration::from_secs(10), seen.recv())
        .await
        .expect("no input after the resize")
        .unwrap();
    assert_eq!(got, format!("Move {{ x: {}, y: {} }}", w / 2, h / 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_desktop_follows_the_window_size() {
    let (port, mut seen) = server().await;
    let mut p = connected(port).await;
    // Live, on the same connection (the server reactivates).
    for (w, h) in [(1024, 768), (1280, 720), (802, 601)] {
        p.send(Request::Resize {
            width: w,
            height: h,
            scale: 100,
        })
        .await;
        // An odd width is made even (display control requires it).
        let w = w & !1;
        resized_and_alive(&mut p, &mut seen, w, h).await;
    }
    assert_eq!(accepted(port), 2, "the certificate probe and one session");
    p.send(Request::Close).await;
    loop {
        if let Event::Closed { .. } = p.next().await {
            break;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resize_before_display_control_reconnects_at_the_new_size() {
    let (port, mut seen) = server().await;
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    // A resize queued with the connection usually comes before display control is up (then
    // the process reconnects); sometimes the channel wins and it is live. Try until it
    // reconnects.
    for _ in 0..10 {
        let before = accepted(port);
        let mut p = spawn();
        p.send(connect(port, "secret", None, Some(fingerprint.clone())))
            .await;
        p.send(Request::Resize {
            width: 1000,
            height: 700,
            scale: 100,
        })
        .await;
        assert!(matches!(p.next().await, Event::Connected { .. }));
        resized_and_alive(&mut p, &mut seen, 1000, 700).await;
        if accepted(port) - before == 2 {
            return;
        }
    }
    panic!("the resize never took the reconnect path");
}

/// Against a real server, by hand (never in CI):
/// `MRM_RDP_LIVE=host:port MRM_RDP_USER=… MRM_RDP_PASSWORD=… cargo test … -- --ignored live`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real RDP server"]
async fn live_server_follows_the_window_size() {
    let var = |n| std::env::var(n).unwrap_or_else(|_| panic!("set {n}"));
    let live = var("MRM_RDP_LIVE");
    let (host, port) = live.rsplit_once(':').expect("host:port");
    let request = |trust: Option<String>| {
        let Request::Connect(mut c) = connect(port.parse().unwrap(), "", None, trust) else {
            unreachable!()
        };
        c.host = host.into();
        c.server_name = host.into();
        c.username = var("MRM_RDP_USER");
        c.password = var("MRM_RDP_PASSWORD");
        c.width = 1024;
        c.height = 768;
        Request::Connect(c)
    };
    let mut p = spawn();
    p.send(request(None)).await;
    let fingerprint = match p.next().await {
        Event::UnknownCertificate { fingerprint } => fingerprint,
        other => panic!("{other:?}"),
    };
    let mut p = spawn();
    p.send(request(Some(fingerprint))).await;
    let Event::Connected { width, height, .. } = p.next().await else {
        panic!("expected Connected")
    };
    eprintln!("connected {width}x{height}");
    // Let the logon finish and the screen arrive.
    let until = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < until {
        if let Ok(e) = tokio::time::timeout(
            Duration::from_millis(200),
            rdp_proto::read::<_, Event>(&mut p.stdout),
        )
        .await
        {
            match e.unwrap() {
                Some(Event::Frame { .. } | Event::Pointer(_)) => {}
                other => panic!("before resizing: {other:?}"),
            }
        }
    }
    for (w, h) in [(1280, 720), (900, 700), (1366, 768), (1024, 768)] {
        eprintln!("resize to {w}x{h}");
        p.send(Request::Resize {
            width: w,
            height: h,
            scale: 100,
        })
        .await;
        let (mut size, mut frames) = (None, 0);
        let until = tokio::time::Instant::now() + Duration::from_secs(6);
        while tokio::time::Instant::now() < until {
            if let Ok(e) = tokio::time::timeout(
                Duration::from_millis(200),
                rdp_proto::read::<_, Event>(&mut p.stdout),
            )
            .await
            {
                match e.unwrap() {
                    Some(Event::Frame {
                        x,
                        y,
                        width,
                        height,
                        ..
                    }) => {
                        if let Some((sw, sh)) = size {
                            assert!(x + width <= sw && y + height <= sh, "outside {sw}x{sh}");
                            frames += 1;
                        }
                    }
                    Some(Event::Pointer(_)) => {}
                    Some(Event::Resized { width, height }) => {
                        eprintln!("  resized {width}x{height}");
                        size = Some((width, height));
                    }
                    other => panic!("after resizing to {w}x{h}: {other:?}"),
                }
            }
        }
        assert_eq!(size, Some((w, h)), "no resize to {w}x{h}");
        assert!(frames > 0, "nothing drawn at {w}x{h}");
    }
    p.send(Request::Close).await;
}
