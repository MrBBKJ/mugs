//! The RDP server the tests in `crates/rdp/tests/session.rs` drive `mugs-rdp` against: TLS +
//! NLA (user `admin` / `secret`), one bitmap and one pointer, resizes through display control,
//! sound (one PCM block, `image::SERVER_SOUND`, as soon as a client takes sound), and optionally
//! a clipboard that offers files or an image.
//!
//! `mugs-rdp-testserver <fixtures dir> [files|image|tiles|drives|printer|tls]` (`tiles`: the picture
//! comes as [`TILES`] x [`TILES`] touching squares, each its own update; `tls`: no NLA, the
//! credentials of the Client Info PDU are checked). It listens on a free port of 127.0.0.1
//! and reports on stdout, one line each:
//! - `port <n>` first, once it listens;
//! - `accepted` for each connection;
//! - `input <event>`: keyboard and mouse as the server's types print them (`Debug`);
//! - `clip <text>`: what the clipboard saw (`copy <n>`, `list <names>`, `got <text>`,
//!   `dib ok` / `dib other (<n> B)`);
//! - `display suppressed` / `display resumed`: the client's Suppress Output. Suppressed, the
//!   bitmap is sent once more all the same (the client must not pass it on).
//! - `drive <text>`: what was done with the client's shared folder.
//!
//! `printer`: one PDF is printed on the client's first printer.
//!
//! It ends when its standard input closes (the test drops it).

use std::io::Write as _;
use std::num::{NonZeroU16, NonZeroUsize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ironrdp_cliprdr::backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory};
use ironrdp_cliprdr::pdu as clip;
use ironrdp_pdu::PduResult;
use ironrdp_rdpdr::pdu::efs::{
    self, CreateDisposition, CreateOptions, DesiredAccess, DeviceAnnounceHeader,
};
use ironrdp_server::{
    BitmapUpdate, Credentials, DesktopSize, DisplayContext, DisplayUpdate, KeyboardEvent,
    MouseEvent, PixelFormat, RdpServer, RdpServerDisplay, RdpServerDisplayUpdates,
    RdpServerInputHandler, ServerEvent, ServerResult, TlsIdentityCtx,
};
use ironrdp_server::{RdpdrServerBackend, RdpdrServerMessage};
use tokio::sync::mpsc;

#[path = "../../rdp/tests/support/image.rs"]
mod image;

/// One line on stdout, at once (the test reads them as they come).
fn report(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// BGRA as the server sends it; the client must deliver RGBA.
const BGRA: [u8; 4] = [0x40, 0x80, 0xC0, 0xFF];

struct Input;

impl RdpServerInputHandler for Input {
    fn keyboard(&mut self, event: KeyboardEvent) {
        report(&format!("input {event:?}"));
    }
    fn mouse(&mut self, event: MouseEvent) {
        report(&format!("input {event:?}"));
    }
}

/// Takes the size the client asks for (display control) as the new desktop size.
struct Display {
    size: DesktopSize,
    layouts: mpsc::UnboundedSender<DesktopSize>,
    resized: std::sync::Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<DesktopSize>>>,
    tiles: bool,
    display_control: bool,
}

impl Display {
    fn new(tiles: bool, display_control: bool) -> Self {
        let (layouts, resized) = mpsc::unbounded_channel();
        Self {
            size: DesktopSize {
                width: 640,
                height: 480,
            },
            layouts,
            resized: std::sync::Arc::new(tokio::sync::Mutex::new(resized)),
            tiles,
            display_control,
        }
    }
}

/// Sends one bitmap, then one pointer shape, then a resize when the client asks for one
/// (after which the server reactivates and starts a new `OneUpdate`).
struct OneUpdate {
    step: u32,
    resized: std::sync::Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<DesktopSize>>>,
    suppressed: Arc<AtomicBool>,
    was_suppressed: bool,
    tiles: bool,
    /// On a desktop as wide as two monitors: something also near its far corner, once.
    corner: Option<(u16, u16)>,
}

const TILES: u16 = 10;
const TILE: u16 = 32;

fn bitmap(x: u16, y: u16, w: u16, h: u16) -> DisplayUpdate {
    let data: Vec<u8> = BGRA
        .iter()
        .copied()
        .cycle()
        .take(usize::from(w) * usize::from(h) * 4)
        .collect();
    DisplayUpdate::Bitmap(BitmapUpdate {
        x,
        y,
        width: NonZeroU16::new(w).unwrap(),
        height: NonZeroU16::new(h).unwrap(),
        format: PixelFormat::BgrA32,
        data: data.into(),
        stride: NonZeroUsize::new(usize::from(w) * 4).unwrap(),
    })
}

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for OneUpdate {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        self.step += 1;
        if self.step == 2 {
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
        if self.tiles && self.step > 2 && self.step <= 2 + u32::from(TILES * TILES) {
            let n = (self.step - 3) as u16;
            let (x, y) = (n % TILES * TILE, n / TILES * TILE);
            return Ok(Some(bitmap(x, y, TILE, TILE)));
        }
        if self.step == 1 && !self.tiles {
            return Ok(Some(bitmap(10, 20, 64, 48)));
        }
        if self.step == 1 {
            // Out of the tiles' way.
            return Ok(Some(bitmap(400, 400, 8, 8)));
        }
        if let Some((x, y)) = self.corner.take() {
            return Ok(Some(bitmap(x, y, 64, 48)));
        }
        let mut resized = self.resized.lock().await;
        loop {
            let now = self.suppressed.load(Ordering::Relaxed);
            if now != self.was_suppressed {
                self.was_suppressed = now;
                if now {
                    report("display suppressed");
                    return Ok(Some(bitmap(10, 20, 64, 48)));
                }
                report("display resumed");
            }
            tokio::select! {
                size = resized.recv() => return Ok(size.map(DisplayUpdate::Resize)),
                () = tokio::time::sleep(std::time::Duration::from_millis(20)) => {}
            }
        }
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
    async fn updates(
        &mut self,
        context: DisplayContext,
    ) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        Ok(Box::new(OneUpdate {
            step: 0,
            resized: self.resized.clone(),
            suppressed: context.display_suppressed,
            was_suppressed: false,
            tiles: self.tiles,
            corner: (self.size.width >= 1600)
                .then(|| (self.size.width - 100, self.size.height - 100)),
        }))
    }
    fn request_layout(&mut self, layout: ironrdp_displaycontrol::pdu::DisplayControlMonitorLayout) {
        let monitors = layout.monitors();
        if monitors.len() > 1 {
            let list: Vec<String> = monitors
                .iter()
                .map(|m| {
                    let ((w, h), (x, y)) = (m.dimensions(), m.position().unwrap_or((0, 0)));
                    format!("{w}x{h}@{x},{y}")
                })
                .collect();
            report(&format!("display layout {}", list.join(" ")));
        }
        // The desktop around all of them.
        let (width, height) = layout.desktop_size();
        self.size = DesktopSize {
            width: width as u16,
            height: height as u16,
        };
        let _ = self.layouts.send(DesktopSize {
            width: width as u16,
            height: height as u16,
        });
    }
    async fn monitor_count(&mut self) -> u32 {
        4
    }
    async fn offers_display_control(&mut self) -> bool {
        self.display_control
    }
}

/// Says which monitors the client named as it connected.
struct Monitors;

impl ironrdp_server::ConnectionHandler for Monitors {
    fn on_connection_info(&mut self, info: &ironrdp_server::ConnectionInfo) {
        if info.client_monitors.len() > 1 {
            let list: Vec<String> = info
                .client_monitors
                .iter()
                .map(|m| {
                    let (w, h) = (m.right - m.left + 1, m.bottom - m.top + 1);
                    format!("{w}x{h}@{},{}", m.left, m.top)
                })
                .collect();
            report(&format!("display connect {}", list.join(" ")));
        }
    }
}

use image::{SERVER_FILE, SERVER_SOUND};

/// What the server puts on its clipboard when ready.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Offer {
    Files,
    Image,
}

/// The server's clipboard: offers one file (or the test image) when ready, serves its
/// contents, and fetches what the client offers.
#[derive(Debug)]
struct ServerClip {
    events: Option<mpsc::UnboundedSender<ServerEvent>>,
    offer: Offer,
}

ironrdp_core::impl_as_any!(ServerClip);

impl ServerClip {
    fn send(&self, m: ClipboardMessage) {
        if let Some(e) = &self.events {
            let _ = e.send(ServerEvent::Clipboard(m));
        }
    }
}

impl CliprdrBackend for ServerClip {
    fn temporary_directory(&self) -> &str {
        ""
    }
    fn client_capabilities(&self) -> clip::ClipboardGeneralCapabilityFlags {
        use clip::ClipboardGeneralCapabilityFlags as F;
        F::USE_LONG_FORMAT_NAMES
            | F::STREAM_FILECLIP_ENABLED
            | F::FILECLIP_NO_FILE_PATHS
            | F::CAN_LOCK_CLIPDATA
    }
    fn on_request_format_list(&mut self) {}
    fn on_process_negotiated_capabilities(&mut self, _: clip::ClipboardGeneralCapabilityFlags) {}
    // Offered once the channel is ready: the library refuses a file list before that.
    fn on_ready(&mut self) {
        if self.offer == Offer::Image {
            self.send(ClipboardMessage::SendInitiateCopy(vec![
                clip::ClipboardFormat::new(clip::ClipboardFormatId::CF_DIB),
            ]));
            return;
        }
        self.send(
            // A folder with an empty file and the one that can be fetched.
            ClipboardMessage::SendInitiateFileCopy(vec![
                clip::FileDescriptor::new("katalog")
                    .with_attributes(clip::ClipboardFileAttributes::DIRECTORY),
                clip::FileDescriptor::new("pusty.txt")
                    .with_relative_path("katalog\\2026")
                    .with_file_size(0),
                clip::FileDescriptor::new("raport.txt")
                    .with_relative_path("katalog")
                    .with_file_size(SERVER_FILE.len() as u64),
            ]),
        );
    }
    fn on_remote_copy(&mut self, formats: &[clip::ClipboardFormat]) {
        report(&format!("clip copy {}", formats.len()));
        if formats
            .iter()
            .any(|f| f.id == clip::ClipboardFormatId::CF_DIB)
        {
            self.send(ClipboardMessage::SendInitiatePaste(
                clip::ClipboardFormatId::CF_DIB,
            ));
            return;
        }
        if let Some(f) = formats
            .iter()
            .find(|f| f.name.as_ref() == Some(&clip::ClipboardFormatName::FILE_LIST))
        {
            self.send(ClipboardMessage::SendInitiatePaste(f.id));
        }
    }
    fn on_remote_file_list(&mut self, files: &[clip::FileDescriptor], clip: Option<u32>) {
        report(&format!(
            "clip list {}",
            files
                .iter()
                .map(|f| match &f.relative_path {
                    Some(folder) => format!("{folder}\\{}", f.name),
                    None => f.name.clone(),
                })
                .collect::<Vec<_>>()
                .join(",")
        ));
        // The first file (a folder has no contents).
        let Some((index, file)) = (0..)
            .zip(files)
            .find(|(_, f)| f.attributes != Some(clip::ClipboardFileAttributes::DIRECTORY))
        else {
            return;
        };
        self.send(ClipboardMessage::SendFileContentsRequest(
            clip::FileContentsRequest {
                stream_id: 77,
                index,
                flags: clip::FileContentsFlags::RANGE,
                position: 0,
                // Not past the end: the library refuses that (and the server would drop us).
                requested_size: file.file_size.unwrap_or(0) as u32,
                data_id: clip,
            },
        ));
    }
    fn on_format_data_request(&mut self, r: clip::FormatDataRequest) {
        use clip::OwnedFormatDataResponse as R;
        let response = if self.offer == Offer::Image && r.format == clip::ClipboardFormatId::CF_DIB
        {
            R::new_data(image::dib(24))
        } else {
            R::new_error()
        };
        self.send(ClipboardMessage::SendFormatData(response));
    }
    fn on_format_data_response(&mut self, r: clip::FormatDataResponse<'_>) {
        report(&if r.data() == image::dib(32).as_slice() {
            "clip dib ok".to_string()
        } else {
            format!("clip dib other ({} B)", r.data().len())
        });
    }
    fn on_file_contents_request(&mut self, r: clip::FileContentsRequest) {
        use clip::FileContentsResponse as R;
        if r.index != 2 {
            self.send(ClipboardMessage::SendFileContentsResponse(
                R::new_data_response(r.stream_id, b"not this one".to_vec()),
            ));
            return;
        }
        let from = (r.position as usize).min(SERVER_FILE.len());
        let to = (from + r.requested_size as usize).min(SERVER_FILE.len());
        self.send(ClipboardMessage::SendFileContentsResponse(
            R::new_data_response(r.stream_id, SERVER_FILE[from..to].to_vec()),
        ));
    }
    fn on_file_contents_response(&mut self, r: clip::FileContentsResponse<'_>) {
        report(&format!("clip got {}", String::from_utf8_lossy(r.data())));
    }
    fn on_lock(&mut self, _: clip::LockDataId) {}
    fn on_unlock(&mut self, _: clip::LockDataId) {}
}

struct ClipFactory {
    events: Option<mpsc::UnboundedSender<ServerEvent>>,
    offer: Offer,
}

impl CliprdrBackendFactory for ClipFactory {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        Box::new(ServerClip {
            events: self.events.clone(),
            offer: self.offer,
        })
    }
}

impl ironrdp_server::ServerEventSender for ClipFactory {
    fn set_sender(&mut self, sender: mpsc::UnboundedSender<ServerEvent>) {
        self.events = Some(sender);
    }
}

impl ironrdp_server::CliprdrServerFactory for ClipFactory {}

/// 16-bit stereo PCM at 44.1 kHz, the format `mugs-rdp` asks for first.
const PCM: ironrdp_rdpsnd::pdu::AudioFormat = ironrdp_rdpsnd::pdu::AudioFormat {
    format: ironrdp_rdpsnd::pdu::WaveFormat::PCM,
    n_channels: 2,
    n_samples_per_sec: 44_100,
    n_avg_bytes_per_sec: 176_400,
    n_block_align: 4,
    bits_per_sample: 16,
    data: None,
};
static FORMATS: [ironrdp_rdpsnd::pdu::AudioFormat; 1] = [PCM];

/// Plays `SERVER_SOUND` once the client agreed on a format.
#[derive(Debug)]
struct Sound(Option<mpsc::UnboundedSender<ServerEvent>>);

impl ironrdp_server::RdpsndServerHandler for Sound {
    fn get_formats(&self) -> &[ironrdp_rdpsnd::pdu::AudioFormat] {
        &FORMATS
    }
    fn choose_format<'a>(
        &mut self,
        common: &'a [ironrdp_rdpsnd::server::NegotiatedFormat],
    ) -> Option<&'a ironrdp_rdpsnd::server::NegotiatedFormat> {
        common.first()
    }
    fn start(
        &mut self,
        _: &ironrdp_rdpsnd::server::NegotiatedFormat,
    ) -> Result<(), Box<dyn ironrdp_rdpsnd::server::RdpsndError>> {
        if let Some(events) = &self.0 {
            let wave = ironrdp_server::RdpsndServerMessage::Wave(SERVER_SOUND.to_vec(), 0);
            let _ = events.send(ServerEvent::Rdpsnd(wave));
        }
        Ok(())
    }
    fn stop(&mut self) {}
}

struct SoundFactory(Option<mpsc::UnboundedSender<ServerEvent>>);

impl ironrdp_server::ServerEventSender for SoundFactory {
    fn set_sender(&mut self, sender: mpsc::UnboundedSender<ServerEvent>) {
        self.0 = Some(sender);
    }
}

impl ironrdp_server::SoundServerFactory for SoundFactory {
    fn build_backend(&self) -> Box<dyn ironrdp_server::RdpsndServerHandler> {
        Box::new(Sound(self.0.clone()))
    }
}

/// Uses the first shared folder: reads `hello.txt`, writes `new.txt`, then tries to get out.
/// What came of each step is reported.
#[derive(Debug)]
struct Shared {
    printer: bool,
    events: Option<mpsc::UnboundedSender<ServerEvent>>,
    device: u32,
    /// The request being waited for.
    step: u32,
    file: u32,
}

impl Shared {
    fn send(&self, m: RdpdrServerMessage) {
        if let Some(events) = &self.events {
            let _ = events.send(ServerEvent::Rdpdr(m));
        }
    }
    fn open(
        &self,
        path: &str,
        desired_access: DesiredAccess,
        create_disposition: CreateDisposition,
    ) {
        self.send(RdpdrServerMessage::Create {
            device_id: self.device,
            path: path.into(),
            desired_access,
            create_disposition,
            create_options: CreateOptions::empty(),
        });
    }
}

ironrdp_core::impl_as_any!(Shared);

impl RdpdrServerBackend for Shared {
    fn capabilities(&self) -> efs::Capabilities {
        let mut capabilities = efs::Capabilities::new();
        capabilities.add_drive();
        if self.printer {
            capabilities.add_printer();
        }
        capabilities
    }
    fn on_device_announce(&mut self, devices: &[DeviceAnnounceHeader]) -> Vec<(u32, bool)> {
        let wanted = if self.printer {
            efs::DeviceType::Print
        } else {
            efs::DeviceType::Filesystem
        };
        if let Some(first) = devices.iter().find(|d| d.device_type() == wanted) {
            self.device = first.device_id();
            self.step = 1;
            self.open(
                r"\hello.txt",
                DesiredAccess::GENERIC_READ,
                CreateDisposition::FILE_OPEN,
            );
        }
        devices.iter().map(|d| (d.device_id(), true)).collect()
    }
    fn on_device_remove(&mut self, _: &[u32]) {}
    fn on_client_name(&mut self, _: &str) {}
    fn on_create_complete(&mut self, r: &efs::DeviceCreateResponse) -> PduResult<()> {
        let status = u32::from(r.device_io_reply.io_status);
        self.file = r.file_id;
        if self.printer {
            self.send(RdpdrServerMessage::Write {
                device_id: self.device,
                file_id: self.file,
                data: b"%PDF-1.7\n%%EOF\n".to_vec(),
                offset: 0,
            });
            return Ok(());
        }
        match self.step {
            1 => self.send(RdpdrServerMessage::Read {
                device_id: self.device,
                file_id: self.file,
                length: 100,
                offset: 0,
            }),
            2 => self.send(RdpdrServerMessage::Write {
                device_id: self.device,
                file_id: self.file,
                data: b"from server".to_vec(),
                offset: 0,
            }),
            _ => report(&format!("drive outside {status:08x}")),
        }
        Ok(())
    }
    fn on_read_complete(&mut self, r: &efs::DeviceReadResponse) -> PduResult<()> {
        report(&format!(
            "drive read {}",
            String::from_utf8_lossy(&r.read_data)
        ));
        self.step = 2;
        self.open(
            r"\new.txt",
            DesiredAccess::GENERIC_WRITE,
            CreateDisposition::FILE_CREATE,
        );
        Ok(())
    }
    fn on_write_complete(&mut self, r: &efs::DeviceWriteResponse) -> PduResult<()> {
        report(&format!("drive wrote {}", r.length));
        self.send(RdpdrServerMessage::Close {
            device_id: self.device,
            file_id: self.file,
        });
        Ok(())
    }
    fn on_close_complete(&mut self, _: &efs::DeviceCloseResponse) -> PduResult<()> {
        if self.printer {
            return Ok(());
        }
        self.step = 3;
        self.open(
            r"\..\x",
            DesiredAccess::GENERIC_WRITE,
            CreateDisposition::FILE_CREATE,
        );
        Ok(())
    }
    fn on_flush_buffers_complete(&mut self, _: &efs::DeviceFlushBuffersResponse) -> PduResult<()> {
        Ok(())
    }
    fn on_device_control_complete(&mut self, _: &efs::DeviceControlResponse) -> PduResult<()> {
        Ok(())
    }
    fn on_query_information_complete(
        &mut self,
        _: &efs::ClientDriveQueryInformationResponse,
    ) -> PduResult<()> {
        Ok(())
    }
    fn on_set_information_complete(
        &mut self,
        _: &efs::ClientDriveSetInformationResponse,
    ) -> PduResult<()> {
        Ok(())
    }
    fn on_query_directory_complete(
        &mut self,
        _: &efs::ClientDriveQueryDirectoryResponse,
    ) -> PduResult<()> {
        Ok(())
    }
    fn on_notify_change_directory_complete(
        &mut self,
        _: &efs::ClientDriveNotifyChangeDirectoryResponse,
    ) -> PduResult<()> {
        Ok(())
    }
    fn on_query_volume_information_complete(
        &mut self,
        _: &efs::ClientDriveQueryVolumeInformationResponse,
    ) -> PduResult<()> {
        Ok(())
    }
    fn on_lock_control_complete(
        &mut self,
        _: &efs::ClientDriveLockControlResponse,
    ) -> PduResult<()> {
        Ok(())
    }
    fn on_query_security_complete(
        &mut self,
        _: &efs::ClientDriveQuerySecurityResponse,
    ) -> PduResult<()> {
        Ok(())
    }
    fn on_set_security_complete(
        &mut self,
        _: &efs::ClientDriveSetSecurityResponse,
    ) -> PduResult<()> {
        Ok(())
    }
}

struct SharedFactory(Option<mpsc::UnboundedSender<ServerEvent>>, bool);

impl ironrdp_server::ServerEventSender for SharedFactory {
    fn set_sender(&mut self, sender: mpsc::UnboundedSender<ServerEvent>) {
        self.0 = Some(sender);
    }
}

impl ironrdp_server::RdpdrServerFactory for SharedFactory {
    fn build_backend(&self) -> Box<dyn RdpdrServerBackend> {
        Box::new(Shared {
            events: self.0.clone(),
            printer: self.1,
            device: 0,
            step: 0,
            file: 0,
        })
    }
}

// The server future is not `Send`: one thread is enough.
#[expect(deprecated, reason = "test server only")]
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let fixtures = std::path::PathBuf::from(args.next().expect("fixtures dir"));
    let mode = args.next();
    let tiles = mode.as_deref() == Some("tiles");
    let drives = mode.as_deref() == Some("drives");
    let printer = mode.as_deref() == Some("printer");
    // No display control: a new size only at a connect.
    let fixed = mode.as_deref() == Some("fixed");
    let offer = match mode.as_deref() {
        None | Some("tiles" | "drives" | "printer" | "fixed" | "tls") => None,
        Some("files") => Some(Offer::Files),
        Some("image") => Some(Offer::Image),
        Some(other) => anyhow::bail!("unknown offer {other}"),
    };

    let _ = rustls::crypto::ring::default_provider().install_default();
    let identity =
        TlsIdentityCtx::init_from_paths(&fixtures.join("cert.pem"), &fixtures.join("key.pem"))?;
    let acceptor = identity.make_acceptor()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let builder = RdpServer::builder().with_addr(([127, 0, 0, 1], port));
    let secured = if mode.as_deref() == Some("tls") {
        builder.with_tls(acceptor)
    } else {
        builder.with_hybrid(acceptor, identity.pub_key)
    };
    let mut server = secured
        .with_input_handler(Input)
        .with_display_handler(Display::new(tiles, !fixed))
        .with_connection_handler(Some(Box::new(Monitors)))
        .with_honor_client_monitor_layout(true)
        // The protocol's largest desktop: the test chooses the size.
        .with_honor_client_desktop_size(Some(DesktopSize {
            width: 8192,
            height: 8192,
        }))
        .with_sound_factory(Some(Box::new(SoundFactory(None))))
        .with_rdpdr_factory((drives || printer).then(|| {
            Box::new(SharedFactory(None, printer)) as Box<dyn ironrdp_server::RdpdrServerFactory>
        }))
        .with_cliprdr_factory(offer.map(|offer| {
            Box::new(ClipFactory {
                events: None,
                offer,
            }) as Box<dyn ironrdp_server::CliprdrServerFactory>
        }))
        .build();
    server.set_credentials(Some(Credentials {
        username: "admin".into(),
        password: "secret".into(),
        domain: None,
    }));

    // Ends the process when the test closes our stdin (or dies).
    std::thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        std::process::exit(0);
    });

    report(&format!("port {port}"));
    // One connection at a time is enough for these tests.
    while let Ok((stream, _)) = listener.accept().await {
        report("accepted");
        let _ = server.run_connection(stream).await;
    }
    Ok(())
}
