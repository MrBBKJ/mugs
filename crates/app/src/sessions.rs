//! Live terminal sessions (SSH and Telnet, optionally through SSH bastions).
//! Per session: one task pumps output to the webview (with flow control), one task owns
//! the connection and applies input/resize in the order received.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use model::{Protocol, RdpBackend, Screen};
use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{Manager as _, State};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::codec::{self, Decoder};
use crate::proxmox::console;
use crate::rdp::{self, KnownCerts, Outcome};
use crate::store::{Hop, Store};

/// Output the webview has not acknowledged yet. Reading from the server pauses above
/// this, so a flood (`cat` of a huge file) cannot swamp the UI; TCP pushes back instead.
const MAX_UNACKED: usize = 1024 * 1024;

type Map = Arc<Mutex<HashMap<u64, Arc<Live>>>>;

pub struct Sessions {
    known_hosts: PathBuf,
    rdp_certs: KnownCerts,
    /// What the user let hosts do by themselves at connect, on this computer.
    approved: crate::approvals::Approved,
    next_id: AtomicU64,
    /// Bumped by every lock: a session that finishes connecting after a lock is not kept.
    epoch: AtomicU64,
    live: Map,
    /// Built-in RDP sessions with shared folders: their host and the folders they got.
    sharing: Mutex<HashMap<u64, (Uuid, Vec<rdp_proto::SharedFolder>)>>,
    /// The RDP session that has keyboard focus: gets the system keys `keygrab` captures.
    grab_target: Arc<Mutex<Option<u64>>>,
    /// The page that asked for them: monitor windows share one session.
    grab_page: Mutex<String>,
    grab: std::sync::OnceLock<keygrab::Grab>,
    /// Connects in progress, by the UI's attempt number: firing one abandons that connect.
    pending: Mutex<HashMap<u64, oneshot::Sender<()>>>,
    /// SSH login questions on screen, by their number (see [`session_answer`]).
    questions: Questions,
    turns: Arc<AtomicU64>,
    /// Set by a lock, until the file is unlocked again.
    was_locked: AtomicBool,
    /// The user's home folder, for the default key of `~/.ssh` (tests set their own).
    home: Option<PathBuf>,
    /// Files dropped on the window, not yet taken by a file panel.
    pub(crate) dropped: crate::sftp::Dropped,
}

/// What a lock, an unlock and the session's end do with its own window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Win {
    Show,
    Hide,
    Close,
}

pub(crate) type RdpWin = Arc<dyn Fn(Win) + Send + Sync>;

/// Where a session's output goes: its tab, or (built-in RDP) a window of its own.
pub(crate) struct View {
    /// The tab's channel, from the connect on.
    home: Channel<InvokeResponseBody>,
    /// The windows' channels once they attached: the output goes there instead. By window: 0
    /// is the only one, or the primary monitor's.
    away: BTreeMap<usize, Channel<InvokeResponseBody>>,
    /// The desktop over several monitors: each window's part of it, the primary first; empty:
    /// one window with the whole desktop.
    monitors: Vec<Area>,
    /// Set from the moment the window is made until it is gone.
    window: Option<RdpWin>,
    /// RDP: the last size, pointer, question about a security key, server's file list, weak
    /// link and mute, told to a new receiver.
    replay: BTreeMap<u8, Vec<u8>>,
    /// RDP: what the window needs to show the session (from the connect).
    info: serde_json::Value,
}

pub(crate) type Sink = Arc<Mutex<View>>;

/// A monitor window's part of the desktop, in its pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Area {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

/// What of a message goes to the monitor window `index`, which shows `area`: the picture cut to
/// it, its size, the pointer, the question about a security key; everything else (sound, files)
/// only to the primary one.
fn part_for(frame: &[u8], index: usize, area: Area) -> Option<Vec<u8>> {
    let word = |at: usize| u16::from_le_bytes([frame[at], frame[at + 1]]);
    match *frame.first()? {
        rdp::RESIZED => Some(rdp::frame(rdp::RESIZED, 0, 0, area.w, area.h, &[])),
        rdp::FRAME if frame.len() >= 12 => {
            let (x, y, w, h) = (word(4), word(6), word(8), word(10));
            let rgba = &frame[12..];
            if rgba.len() != usize::from(w) * usize::from(h) * 4 {
                return None;
            }
            let (left, top) = (x.max(area.x), y.max(area.y));
            let right = x.saturating_add(w).min(area.x.saturating_add(area.w));
            let bottom = y.saturating_add(h).min(area.y.saturating_add(area.h));
            if left >= right || top >= bottom {
                return None;
            }
            let (width, height) = (right - left, bottom - top);
            let row = usize::from(width) * 4;
            let mut cut = rdp::frame(rdp::FRAME, left - area.x, top - area.y, width, height, &[]);
            cut.reserve(row * usize::from(height));
            for line in top - y..bottom - y {
                let from = (usize::from(line) * usize::from(w) + usize::from(left - x)) * 4;
                cut.extend_from_slice(&rgba[from..from + row]);
            }
            Some(cut)
        }
        rdp::POINTER | rdp::POINTER_DEFAULT | rdp::POINTER_HIDDEN => Some(frame.to_vec()),
        // Every window holds its input while it is asked; x = 1: the dialog is in another one.
        rdp::SECURITY_KEY if index > 0 => {
            let mut told = frame.to_vec();
            *told.get_mut(4)? = 1;
            Some(told)
        }
        _ => (index == 0).then(|| frame.to_vec()),
    }
}

enum Sent {
    /// So many bytes left (less or more than given with monitor windows): each is acknowledged.
    Ok(usize),
    /// The window takes nothing any more (to be closed): the session goes back to the tab.
    Lost(Option<RdpWin>),
    /// The tab takes nothing any more: the session ends.
    Dead,
}

impl View {
    fn sink(home: Channel<InvokeResponseBody>) -> Sink {
        Arc::new(Mutex::new(View {
            home,
            away: BTreeMap::new(),
            monitors: Vec::new(),
            window: None,
            replay: BTreeMap::new(),
            info: serde_json::Value::Null,
        }))
    }

    fn remember(&mut self, frame: &[u8]) {
        let slot = match frame.first() {
            Some(
                &kind @ (rdp::RESIZED
                | rdp::SECURITY_KEY
                | rdp::FILES
                | rdp::WEAK_LINK
                | rdp::MUTED),
            ) => kind,
            Some(&(rdp::POINTER | rdp::POINTER_DEFAULT | rdp::POINTER_HIDDEN)) => rdp::POINTER,
            _ => return,
        };
        let mut kept = frame.to_vec();
        // A list told again (x = 1) is not copied to the clipboard by itself a second time.
        if slot == rdp::FILES {
            kept[4] = 1;
        }
        self.replay.insert(slot, kept);
    }

    fn send(&mut self, chunk: Vec<u8>) -> Sent {
        let mut sent = 0;
        let mut lost = false;
        if self.monitors.is_empty() || self.away.is_empty() {
            sent = chunk.len();
            let to = self.away.get(&0).unwrap_or(&self.home);
            lost = to.send(InvokeResponseBody::Raw(chunk)).is_err();
        } else {
            for (&index, to) in &self.away {
                let area = self.monitors.get(index);
                if let Some(part) = area.and_then(|&a| part_for(&chunk, index, a)) {
                    sent += part.len();
                    lost |= to.send(InvokeResponseBody::Raw(part)).is_err();
                }
            }
        }
        match lost {
            false => Sent::Ok(sent),
            true if !self.away.is_empty() => {
                self.away.clear();
                Sent::Lost(self.window.clone())
            }
            true => Sent::Dead,
        }
    }

    /// A new receiver (the tab, or the window `index`): told what it missed (the size first; the
    /// slots are in this order).
    fn repeat(&self, index: Option<usize>) {
        for frame in self.replay.values() {
            let (to, frame) = match index {
                None => (Some(&self.home), Some(frame.clone())),
                Some(i) => (
                    self.away.get(&i),
                    match self.monitors.get(i) {
                        Some(&area) => part_for(frame, i, area),
                        None => Some(frame.clone()),
                    },
                ),
            };
            if let (Some(to), Some(frame)) = (to, frame) {
                let _ = to.send(InvokeResponseBody::Raw(frame));
            }
        }
    }

    /// Whether the question about a security key is on screen.
    fn asking(&self) -> bool {
        let told = self.replay.get(&rdp::SECURITY_KEY);
        told.and_then(|f| f.get(12..))
            .is_some_and(|p| !p.is_empty() && p != b"null")
    }

    /// Tells the windows to cover the desktop, or to show it again: hiding them may fail.
    fn cover(&self, on: bool) {
        for to in self.away.values() {
            let frame = rdp::frame(rdp::LOCKED, on.into(), 0, 0, 0, &[]);
            let _ = to.send(InvokeResponseBody::Raw(frame));
        }
    }

    /// Tells the tab whether the picture left for the window (`true`) or is its own again, then
    /// with what the window may have changed (JSON).
    fn tell_home(&self, away: bool, now: &[u8]) {
        let frame = rdp::frame(rdp::VIEW, away.into(), 0, 0, 0, now);
        let _ = self.home.send(InvokeResponseBody::Raw(frame));
    }

    /// Whether the page `label` is one that shows the session now.
    fn shown_in(&self, label: &str) -> bool {
        (label == "main") == self.away.is_empty()
    }
}

pub(crate) fn no_session() -> &'static str {
    trs!("To okno nie ma sesji.", "This window has no session.")
}

fn view_of(sink: &Sink) -> MutexGuard<'_, View> {
    sink.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The map owns the only command sender and `_stop`: removing the entry (tab closed, file
/// locked, input piling up) stops the writer task, even mid-write, which closes the
/// connection and signals `ended`.
struct Live {
    commands: mpsc::Sender<Command>,
    /// What typed text is encoded in.
    encoding: codec::Charset,
    _stop: oneshot::Sender<()>,
    flow: Arc<Flow>,
    /// Built-in RDP: the only kind that can take captured system keys.
    rdp: bool,
    /// A desktop (RDP or VNC): frames, no terminal to log.
    binary: bool,
    /// The key map's RDP swaps as scancodes, applied to captured system keys too.
    swaps: Vec<(u16, u16)>,
    /// RDP clipboard sharing allowed for this host.
    clipboard: bool,
    /// Built-in RDP: files through the clipboard.
    files: Option<Arc<crate::rdp_files::RdpFiles>>,
    /// Built-in RDP: a security key for programs on the server.
    security_keys: Option<Arc<crate::security_key::SecurityKeys>>,
    /// Terminal output being saved to a file (shared with the output task).
    log: Arc<Mutex<Option<Logger>>>,
    /// Windows' own client (mstsc window or the control in the tab): its input never
    /// reaches the page, so while it is open it counts as activity for the auto-lock.
    windows_client: bool,
    /// See [`Session::ends_on_lock`].
    ends_on_lock: bool,
    /// See [`Session::window`].
    window: Option<watch::Sender<bool>>,
    view: Sink,
    /// SSH: the file panel (SFTP). Shared with transfers, which must not hold `Live` (its
    /// command sender keeps the connection open).
    sftp: Arc<crate::sftp::Slot>,
    /// See [`Session::tunnels`]; holds nothing that keeps the connection.
    tunnels: Option<(String, Arc<ssh::Tunnels>)>,
}

impl Live {
    /// Built-in RDP: the picture is sent or not (through the queue that never fills up).
    fn visible(&self, shown: bool) {
        if let Some(files) = &self.files {
            let _ = files.requests.send(rdp_proto::Request::Visible(shown));
        } else if self.binary {
            // A full queue keeps the picture coming, nothing worse.
            let _ = self.commands.try_send(Command::Visible(shown));
        }
    }
}

/// Windows narrows a file's access only after it is there, and a handle opened before that
/// keeps reading: the (still empty) log is made again, private from the start.
fn private_from_birth(path: &Path, file: std::fs::File) -> std::io::Result<std::fs::File> {
    #[cfg(windows)]
    return mstsc::files::recreate_private(path, file);
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(file)
    }
}

/// Largest session log; logging stops there.
const MAX_LOG_BYTES: u64 = 1 << 30;

/// Free space below which no automatic log starts.
const MIN_FREE_FOR_AUTO_LOG: u64 = 200 << 20;

/// How much an automatic log writes between two looks at the free space.
const LOG_SPACE_CHECK: u64 = 16 << 20;

/// Bytes free for this user on the disk of `dir`; `None` when the system cannot say.
fn free_space(dir: &std::path::Path) -> Option<u64> {
    #[cfg(unix)]
    {
        let s = rustix::fs::statvfs(dir).ok()?;
        // Some network file systems report nothing at all.
        (s.f_blocks > 0).then(|| s.f_bavail.saturating_mul(s.f_frsize))
    }
    #[cfg(windows)]
    return mstsc::files::free_space(dir);
}

/// Saves terminal output (as decoded UTF-8, escape sequences included, like `script`) to a
/// file the user picked. Writes happen on a thread of their own, so a slow disk never
/// holds up the session; if it falls behind by more than 256 chunks, chunks are dropped
/// and the log says so.
pub struct Logger {
    tx: std::sync::mpsc::SyncSender<Vec<u8>>,
    written: u64,
    dropped: bool,
    /// Told why, when logging stops by itself (the UI shows it).
    stopped: Option<Channel<String>>,
    /// Set by the writer thread when the disk of an automatic log is running out.
    low: Arc<AtomicBool>,
}

impl Logger {
    pub fn create(path: &std::path::Path) -> std::io::Result<Logger> {
        // Also an existing file picked in the dialog (often 0644, made 0600): the log may show
        // what the server printed (passwords, keys). Checked again on the descriptor: the path
        // `log_target` approved may have been swapped for a link since.
        let file = vault::replace_private(path)?;
        Ok(Logger::from_file(private_from_birth(path, file)?))
    }

    /// The hosts file was locked: the log ends, with a note in the file and in the UI.
    fn locked(mut self) {
        let note = trs!(
            "\r\n[Menedzer sesji: plik z hostami zablokowany, zapis przerwany]\r\n",
            "\r\n[Session manager: hosts file locked, log stopped]\r\n"
        );
        let _ = self.tx.try_send(note.as_bytes().to_vec());
        self.stop(trs!(
            "Zapis sesji przerwany: plik z hostami został zablokowany.",
            "Session log stopped: the hosts file was locked."
        ));
    }

    /// Logs into a file already open for writing (made private by its creator).
    pub fn from_file(file: std::fs::File) -> Logger {
        Logger::writer(file, None)
    }

    /// `watch`: a folder and the free space below which the log stops.
    fn writer(mut file: std::fs::File, watch: Option<(std::path::PathBuf, u64)>) -> Logger {
        use std::io::Write as _;
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(256);
        let low = Arc::new(AtomicBool::new(false));
        let full = low.clone();
        // The space is looked at here: a hung share must not hold up the session.
        std::thread::spawn(move || {
            let mut unchecked = 0;
            for chunk in rx {
                if file.write_all(&chunk).is_err() {
                    break;
                }
                unchecked += chunk.len() as u64;
                if unchecked >= LOG_SPACE_CHECK
                    && let Some((dir, min)) = &watch
                {
                    unchecked = 0;
                    if free_space(dir).is_some_and(|free| free < *min) {
                        let note = trs!(
                            "\r\n[Menedzer sesji: malo miejsca na dysku, zapis przerwany]\r\n",
                            "\r\n[Session manager: low disk space, log stopped]\r\n"
                        );
                        let _ = file.write_all(note.as_bytes());
                        full.store(true, Ordering::SeqCst);
                        break;
                    }
                }
            }
            let _ = file.flush();
        });
        Logger {
            tx,
            written: 0,
            dropped: false,
            stopped: None,
            low,
        }
    }

    fn stop(&mut self, why: &str) -> bool {
        if let Some(c) = self.stopped.take() {
            let _ = c.send(why.into());
        }
        false
    }

    fn stop_low(&mut self) -> bool {
        self.stop(trs!(
            "Zapis sesji przerwany: mało miejsca na dysku (poniżej 200 MiB).",
            "Session log stopped: low disk space (under 200 MiB)."
        ))
    }

    /// `false` once the log is full or its file failed: stop logging.
    pub fn write(&mut self, bytes: &[u8]) -> bool {
        if self.low.load(Ordering::SeqCst) {
            return self.stop_low();
        }
        if self.written + bytes.len() as u64 > MAX_LOG_BYTES {
            let note = trs!(
                "\r\n[Menedzer sesji: limit 1 GiB, zapis przerwany]\r\n",
                "\r\n[Session manager: 1 GiB limit, log stopped]\r\n"
            );
            let _ = self.tx.try_send(note.as_bytes().to_vec());
            return self.stop(trs!(
                "Zapis sesji przerwany: plik osiągnął limit 1 GiB.",
                "Session log stopped: the file reached the 1 GiB limit."
            ));
        }
        match self.tx.try_send(bytes.to_vec()) {
            Ok(()) => {
                self.written += bytes.len() as u64;
                if std::mem::take(&mut self.dropped) {
                    // Never blocks: if even this does not fit, the gap stays unmarked.
                    let note = trs!(
                        "\r\n[Menedzer sesji: dysk nie nadazal, czesc wyjscia pominieta]\r\n",
                        "\r\n[Session manager: the disk could not keep up, some output skipped]\r\n"
                    );
                    let _ = self.tx.try_send(note.as_bytes().to_vec());
                }
                true
            }
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                self.dropped = true;
                true
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_))
                if self.low.load(Ordering::SeqCst) =>
            {
                self.stop_low()
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => self.stop(trs!(
                "Zapis sesji przerwany: nie udało się pisać do pliku.",
                "Session log stopped: could not write to the file."
            )),
        }
    }
}

/// Output flow control, shared with the output task (which must NOT hold the sender).
struct Flow {
    unacked: AtomicUsize,
    acked: Notify,
    /// The session was closed because the server stopped taking input.
    stuck: AtomicBool,
}

/// Commands waiting for the connection (keys, pastes, terminal replies, RDP input): a server
/// that stops reading would otherwise let them grow without end. Full = the session closes,
/// rather than dropping some (half a command would reach the server).
const MAX_QUEUED: usize = 1024;

/// Queues `command` for session `id`; a full queue ends the session.
fn push(map: &Map, id: u64, live: &Live, command: Command) -> Result<(), String> {
    match live.commands.try_send(command) {
        Ok(()) => Ok(()),
        Err(mpsc::error::TrySendError::Full(_)) => {
            live.flow.stuck.store(true, Ordering::Release);
            lock(map).remove(&id);
            Err(stuck().into())
        }
        Err(mpsc::error::TrySendError::Closed(_)) => Err(trs!(
            "Sesja jest już zamknięta.",
            "The session is already closed."
        )
        .into()),
    }
}

/// The host's RDP options for Windows' own client.
fn windows_extras(conn: &crate::store::Connection) -> mstsc::Extras {
    mstsc::Extras {
        sound: match conn.rdp_sound {
            model::RdpSound::Local => 0,
            model::RdpSound::Server => 1,
            model::RdpSound::Off => 2,
        },
        drives: conn.rdp_drives,
        printers: conn.rdp_printers,
        smart_cards: conn.rdp_smart_cards,
        security_keys: conn.rdp_security_keys,
        colors: conn.rdp_colors,
        performance_flags: conn.rdp_speed.flags(),
    }
}

/// Windows' own client cannot stop sharing in a live session, so a lock closes one that
/// shares this computer's smart cards, drives or printers.
fn ends_on_lock(extras: &mstsc::Extras) -> bool {
    extras.smart_cards || extras.drives || extras.printers
}

/// The host's keepalive setting (seconds, 0: off) as an interval.
fn keepalive(seconds: u32) -> Option<Duration> {
    (seconds > 0).then(|| Duration::from_secs(seconds.into()))
}

/// The connection went away by itself (not logged out, not closed here): the UI may connect
/// again when the host asks for it. The UI matches this text.
pub fn dropped() -> &'static str {
    trs!("Połączenie zostało zerwane.", "The connection was dropped.")
}

/// Before the words of a session's end that the UI may connect again after
/// (`ui/src/lib/retry.ts`), in either language.
const DROPPED_CODE: &str = "[dropped] ";

pub(crate) fn dropped_reason() -> String {
    format!("{DROPPED_CODE}{}", dropped())
}

/// A session the app closed itself was not dropped, however its server took that.
fn end_reason(reason: String, closed_here: bool) -> String {
    if closed_here && reason.starts_with(DROPPED_CODE) {
        trs!("Sesja zamknięta.", "Session closed.").into()
    } else {
        reason
    }
}

fn stuck() -> &'static str {
    trs!(
        "Serwer przestał odbierać dane: sesja zamknięta.",
        "The server stopped taking data: session closed."
    )
}

enum Command {
    Text(String),
    /// Terminal: columns and rows. RDP: physical pixels and the scale factor in percent.
    Resize(u32, u32, u32),
    Rdp(Vec<rdp_proto::Input>),
    Vnc(Vec<crate::vnc::Input>),
    /// VNC: the tab is shown or not.
    Visible(bool),
    /// Offer the local clipboard text to an RDP or VNC server.
    Clipboard(String),
    /// Anything else for the RDP process (files through the clipboard).
    Request(rdp_proto::Request),
    /// SSH: open a channel with the SFTP subsystem on this connection.
    Sftp(oneshot::Sender<Result<ssh::Stream, String>>),
    /// SSH: run a command on this connection (see [`ssh::Input::exec`]).
    Exec(Run, oneshot::Sender<Result<ssh::Ran, ssh::ExecError>>),
    /// SSH: run a command in a terminal on a channel of its own (see [`ssh::Input::terminal`]).
    Terminal(TerminalRequest),
    /// SSH: turn a forwarding rule on or off (see [`ssh::Input::set_tunnel`]).
    Tunnel(usize, bool, oneshot::Sender<()>),
    /// Telnet: something harmless now and then, so firewalls and NAT keep an idle session
    /// (SSH has its own keepalive; RDP's TCP keepalive is in the RDP process).
    Keepalive,
}

/// A terminal asked for on a session's connection.
struct TerminalRequest {
    command: String,
    cols: u32,
    rows: u32,
    reply: oneshot::Sender<Result<NewTerminal, ssh::ExecError>>,
}

/// With the character set of the session it belongs to.
type NewTerminal = (ssh::Terminal, ssh::Output, codec::Charset);

/// What [`Sessions::exec`] runs.
pub(crate) struct Run {
    /// Fixed in the program, at most with a checked row id and parameters of an add-on: nothing
    /// else from the page, the server or a file (that goes on `stdin`).
    pub command: String,
    pub stdin: Option<Vec<u8>>,
    /// Most bytes of stdout.
    pub limit: usize,
    pub timeout: Duration,
}

fn lock(map: &Map) -> MutexGuard<'_, HashMap<u64, Arc<Live>>> {
    map.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Sessions {
    /// Pinned Proxmox certificates, `host:port SHA256:…` like the RDP ones.
    pub(crate) fn proxmox_certs_file(&self) -> PathBuf {
        self.rdp_certs.0.with_file_name("proxmox_known_hosts")
    }

    /// The files of remembered server keys: SSH (`known_hosts`) and RDP (`rdp_known_hosts`).
    pub(crate) fn key_files(&self) -> (&Path, &Path) {
        (&self.known_hosts, &self.rdp_certs.0)
    }

    pub(crate) fn approved(&self) -> &crate::approvals::Approved {
        &self.approved
    }

    pub(crate) fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    pub fn new(known_hosts: PathBuf) -> Self {
        Sessions {
            rdp_certs: KnownCerts(known_hosts.with_file_name("rdp_known_hosts")),
            approved: crate::approvals::Approved::new(known_hosts.with_file_name("approvals")),
            known_hosts,
            next_id: AtomicU64::new(1),
            epoch: AtomicU64::new(0),
            live: Map::default(),
            sharing: Mutex::default(),
            grab_target: Arc::default(),
            grab_page: Mutex::default(),
            grab: std::sync::OnceLock::new(),
            pending: Mutex::default(),
            questions: Questions::default(),
            turns: Arc::default(),
            was_locked: AtomicBool::new(false),
            home: std::env::home_dir().filter(|_| !cfg!(test)),
            dropped: Default::default(),
        }
    }

    /// Windows: captures Win, Alt+Tab, Alt+Esc and Ctrl+Esc for the focused RDP session
    /// (elsewhere a no-op). Once per process, from the app's setup.
    pub fn start_keygrab(&self) {
        let (live, target) = (self.live.clone(), self.grab_target.clone());
        self.grab.get_or_init(|| {
            // `true` only if a live session took the key; otherwise the system gets it.
            keygrab::Grab::start(move |k: keygrab::Key| {
                let Some(id) = *target.lock().unwrap_or_else(PoisonError::into_inner) else {
                    return false;
                };
                let Some(l) = lock(&live).get(&id).cloned() else {
                    return false;
                };
                if !l.rdp {
                    return false;
                }
                // Asked about a security key: the system gets the press.
                if k.down && view_of(&l.view).asking() {
                    return false;
                }
                let k = keygrab::swapped(k, &l.swaps);
                let key = rdp_proto::Input::Key {
                    scancode: k.scancode,
                    down: k.down,
                };
                push(&live, id, &l, Command::Rdp(vec![key])).is_ok()
            })
        });
    }

    fn get(&self, id: u64) -> Result<Arc<Live>, String> {
        lock(&self.live).get(&id).cloned().ok_or_else(|| {
            trs!(
                "Sesja jest już zamknięta.",
                "The session is already closed."
            )
            .into()
        })
    }

    fn send(&self, id: u64, command: Command) -> Result<(), String> {
        push(&self.live, id, &*self.get(id)?, command)
    }

    /// [`Sessions::send`] for text the user did not type key by key (saved commands, key
    /// maps): refused when the server would read something else than is shown.
    fn send_shown(&self, id: u64, text: String) -> Result<(), String> {
        let encoding = self.get(id)?.encoding;
        if !codec::sent_as_shown(encoding, &text) {
            let name = encoding.name();
            return Err(tr!(
                "Nie wysłano: w kodowaniu {name} serwer odczytałby inne znaki niż pokazane.",
                "Not sent: in the {name} encoding the server would read other characters than shown."
            ));
        }
        self.send(id, Command::Text(text))
    }

    fn as_sent(&self, id: u64, text: &str) -> Result<Option<String>, String> {
        Ok(codec::read_as(self.get(id)?.encoding, text))
    }

    /// The file panel side of a session.
    /// At exit: files of downloads still running are removed (the process ends at once).
    pub fn remove_partial_downloads(&self) {
        for l in lock(&self.live).values() {
            l.sftp.remove_partial();
        }
    }

    pub(crate) fn sftp_slot(&self, id: u64) -> Result<Arc<crate::sftp::Slot>, String> {
        Ok(self.get(id)?.sftp.clone())
    }

    /// Asks the session's writer to open an SFTP channel on its connection.
    pub(crate) fn open_sftp(
        &self,
        id: u64,
    ) -> Result<oneshot::Receiver<Result<ssh::Stream, String>>, String> {
        let (tx, rx) = oneshot::channel();
        self.send(id, Command::Sftp(tx))?;
        Ok(rx)
    }

    /// Asks the session's writer to run a command (see [`ssh::Input::exec`]).
    pub(crate) fn exec(
        &self,
        id: u64,
        run: Run,
    ) -> Result<oneshot::Receiver<Result<ssh::Ran, ssh::ExecError>>, String> {
        let (tx, rx) = oneshot::channel();
        self.send(id, Command::Exec(run, tx))?;
        Ok(rx)
    }

    /// The forwarding rules of the open SSH sessions, oldest session first.
    fn tunnels(&self) -> Vec<TunnelRow> {
        let mut rows: Vec<TunnelRow> = lock(&self.live)
            .iter()
            .filter_map(|(id, l)| l.tunnels.as_ref().map(|t| (*id, t)))
            .flat_map(|(session, (host, tunnels))| {
                (0..).zip(tunnels.list()).map(move |(rule, t)| TunnelRow {
                    session,
                    rule,
                    host: host.clone(),
                    kind: match (&t.forward.target, t.forward.remote) {
                        (None, _) => "dynamic",
                        (_, true) => "remote",
                        (_, false) => "local",
                    },
                    listen: t.forward.listen(),
                    target: t.forward.destination(),
                    state: match (t.on, &t.error) {
                        (true, _) => "on",
                        (false, Some(_)) => "error",
                        (false, None) => "off",
                    },
                    error: t.error,
                })
            })
            .collect();
        rows.sort_by_key(|r| (r.session, r.rule));
        rows
    }

    /// Only a rule the session was opened with, by its number: nothing of the rule itself
    /// comes from the page.
    async fn set_tunnel(&self, id: u64, rule: u32, on: bool) -> Result<(), String> {
        let count = self.get(id)?.tunnels.as_ref().map(|t| t.1.list().len());
        if count.is_none_or(|n| rule as usize >= n) {
            return Err(trs!("Nie ma takiego tunelu.", "There is no such tunnel.").into());
        }
        let (reply, done) = oneshot::channel();
        self.send(id, Command::Tunnel(rule as usize, on, reply))?;
        done.await.map_err(|_| {
            trs!(
                "Sesja jest już zamknięta.",
                "The session is already closed."
            )
            .into()
        })
    }

    /// A session in Windows' own client is open (it counts as activity for the auto-lock).
    pub fn windows_client_open(&self) -> bool {
        lock(&self.live).values().any(|l| l.windows_client)
    }

    /// Open sessions (asked before the window closes).
    pub fn count(&self) -> usize {
        lock(&self.live).len()
    }

    /// A file transfer (SFTP) is running: it counts as activity for the auto-lock too.
    pub fn transferring(&self) -> bool {
        lock(&self.live).values().any(|l| l.sftp.busy())
    }

    /// A stand-in for an open session in Windows' own client (no connection behind it).
    #[cfg(test)]
    pub(crate) fn fake_windows_client(&self) -> u64 {
        self.fake_session(true)
    }

    /// A stand-in for an open session with no connection behind it.
    #[cfg(test)]
    pub(crate) fn fake_session(&self, windows_client: bool) -> u64 {
        self.fake_live(windows_client, false, None)
    }

    #[cfg(test)]
    pub(crate) fn set_info(&self, id: u64, info: serde_json::Value) {
        view_of(&self.get(id).unwrap().view).info = info;
    }

    /// A stand-in for a built-in RDP session, with what would reach its RDP process.
    #[cfg(test)]
    pub(crate) fn fake_rdp(&self) -> (u64, mpsc::UnboundedReceiver<rdp_proto::Request>) {
        let id = self.fake_session(false);
        let (tx, rx) = mpsc::unbounded_channel();
        let mut live = lock(&self.live);
        let entry = Arc::into_inner(live.remove(&id).unwrap()).unwrap();
        let files = Some(Arc::new(crate::rdp_files::RdpFiles::new(tx)));
        live.insert(
            id,
            Arc::new(Live {
                rdp: true,
                files,
                ..entry
            }),
        );
        (id, rx)
    }

    #[cfg(test)]
    fn fake_live(
        &self,
        windows_client: bool,
        smart_cards: bool,
        window: Option<watch::Sender<bool>>,
    ) -> u64 {
        let (commands, _) = mpsc::channel(1);
        let (stop, _) = oneshot::channel();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        lock(&self.live).insert(
            id,
            Arc::new(Live {
                commands,
                encoding: codec::Charset::UTF8,
                _stop: stop,
                flow: Arc::new(Flow {
                    unacked: AtomicUsize::new(0),
                    acked: Notify::new(),
                    stuck: AtomicBool::new(false),
                }),
                rdp: false,
                binary: false,
                swaps: Vec::new(),
                clipboard: false,
                files: None,
                security_keys: None,
                log: Arc::default(),
                windows_client,
                ends_on_lock: smart_cards,
                window,
                view: View::sink(Channel::new(|_| Ok(()))),
                sftp: Arc::default(),
                tunnels: None,
            }),
        );
        id
    }

    /// What the window of session `id` needs to show it; only the built-in client has one.
    pub(crate) fn window_info(&self, id: u64) -> Result<serde_json::Value, String> {
        built_in(self, id)?;
        Ok(view_of(&self.get(id)?.view).info.clone())
    }

    /// The window of session `id` was made (hidden), or its monitor windows (`monitors`: the
    /// part each shows): shown unless the file is locked. The picture stays in the tab until a
    /// window attaches. Called again (with `own`'s clone) once more windows are built.
    pub(crate) fn set_window(&self, id: u64, own: RdpWin, monitors: &[Area]) -> Result<(), String> {
        built_in(self, id)?;
        let live = self.get(id)?;
        {
            let mut view = view_of(&live.view);
            view.window = Some(own.clone());
            view.monitors = monitors.to_vec();
            // Under the view's lock, which a lock takes after setting the flag.
            if !self.was_locked.load(Ordering::Acquire) {
                own(Win::Show);
            }
        }
        // The session ended meanwhile: its tasks may have looked for a window already.
        if !lock(&self.live).contains_key(&id) {
            own(Win::Close);
        }
        Ok(())
    }

    /// The page of the window `index` is ready: the output goes to `output` from now on. Also
    /// after a reload of that page.
    pub(crate) fn attach(
        &self,
        id: u64,
        index: usize,
        output: Channel<InvokeResponseBody>,
    ) -> Result<serde_json::Value, String> {
        let live = self.get(id)?;
        let mut view = view_of(&live.view);
        if view.window.is_none() || index >= view.monitors.len().max(1) {
            return Err(no_session().into());
        }
        if view.away.is_empty() {
            view.tell_home(true, &[]);
        }
        view.away.insert(index, output);
        self.repaint(&live, &mut view, Some(index));
        let mut info = view.info.clone();
        if let Some(area) = view.monitors.get(index) {
            let side = |end: fn(&Area) -> u16| view.monitors.iter().map(end).max();
            info["monitor"] = serde_json::json!({
                "x": area.x,
                "y": area.y,
                "deskWidth": side(|a| a.x + a.w),
                "deskHeight": side(|a| a.y + a.h),
            });
        }
        drop(view);
        // The tab's blur no longer counts: the window takes the keys when it has the focus.
        self.release_keys(Some(id));
        Ok(info)
    }

    /// The window of session `id` (or one of its monitor windows) is gone: the picture goes
    /// back to the tab, with the speed mode in use and the host's `scaling` as saved now. The
    /// session goes on. `own` closes the others; false for one of windows replaced since.
    pub(crate) fn window_closed(&self, id: u64, own: &RdpWin, scaling: Option<String>) {
        let Ok(live) = self.get(id) else { return };
        {
            let mut view = view_of(&live.view);
            if !view.window.as_ref().is_some_and(|w| Arc::ptr_eq(w, own)) {
                return;
            }
            view.window = None;
            view.away.clear();
            view.monitors.clear();
            let now = serde_json::json!({
                "rdpSpeed": view.info["rdpSpeed"],
                "rdpScaling": scaling,
            });
            view.tell_home(false, now.to_string().as_bytes());
            self.repaint(&live, &mut view, None);
        }
        // Its other monitor windows (not under the view's lock).
        own(Win::Close);
        self.release_keys(Some(id));
    }

    /// The desktop of session `id` over these monitors (the process is told; a resize goes back
    /// to one).
    pub(crate) fn monitors(&self, id: u64, list: Vec<rdp_proto::Monitor>) -> Result<(), String> {
        if list.is_empty() {
            return Ok(());
        }
        self.send(id, Command::Request(rdp_proto::Request::Monitors(list)))
    }

    /// The tab muted or unmuted its sound: the window follows, now or when it attaches.
    pub(crate) fn set_muted(&self, id: u64, muted: bool) -> Result<(), String> {
        built_in(self, id)?;
        let live = self.get(id)?;
        let mut view = view_of(&live.view);
        let frame = rdp::frame(rdp::MUTED, muted.into(), 0, 0, 0, &[]);
        view.remember(&frame);
        // Not `send`: a window that is gone is noticed by the output, which closes it.
        if let Some(window) = view.away.get(&0) {
            let _ = window.send(InvokeResponseBody::Raw(frame));
        }
        Ok(())
    }

    /// Output goes to another receiver: flow control starts over, it is told the size, pointer
    /// and question, and the whole desktop is drawn again (not behind a lock).
    fn repaint(&self, live: &Live, view: &mut View, index: Option<usize>) {
        // What the old receiver did not acknowledge never will be.
        live.flow.unacked.store(0, Ordering::Release);
        view.repeat(index);
        live.flow.acked.notify_one();
        live.visible(false);
        if !self.was_locked.load(Ordering::Acquire) {
            live.visible(true);
        } else if let Some(to) = index.and_then(|i| view.away.get(&i)) {
            let frame = rdp::frame(rdp::LOCKED, 1, 0, 0, 0, &[]);
            let _ = to.send(InvokeResponseBody::Raw(frame));
        }
    }

    /// Nobody gets the captured system keys, if session `of` (or any: `None`) has them.
    fn release_keys(&self, of: Option<u64>) {
        let before = {
            let mut target = self
                .grab_target
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if of.is_some() && *target != of {
                return;
            }
            target.take()
        };
        if let Some(left) = before {
            end_offer_when_idle(self.live.clone(), self.grab_target.clone(), left);
        }
        if let Some(g) = self.grab.get() {
            g.set_active(false);
        }
    }

    /// Changes with every lock: a connect begun before one is refused.
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Ends every session (another hosts file was opened).
    pub fn close_all(&self) {
        // First: a connect finishing after this is refused, one finishing before it is cleared
        // below (whether or not the caller locked first).
        self.cancel_pending();
        // Dropping the senders makes each writer task disconnect.
        lock(&self.live).clear();
    }

    /// Stops connects still in progress (the lock: open sessions stay, but nothing new starts
    /// behind the lock screen). A connect that finishes anyway is closed (`epoch`).
    pub fn cancel_pending(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        // Their sockets close now, not at their time limit.
        for (_, cancel) in self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
        {
            let _ = cancel.send(());
        }
    }

    /// Closes the sessions of `host` that share more than `now` allows: a folder no longer
    /// listed, or one they may write to that is read-only now. The RDP process takes no
    /// change to its drives.
    pub(crate) fn stop_sharing(&self, host: Uuid, now: &[crate::shared_folders::Folder]) {
        let mut live = lock(&self.live);
        self.sharing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|id, (of, shared)| {
                let allowed = *of != host
                    || shared.iter().all(|s| {
                        now.iter()
                            .any(|f| f.path == s.path && (f.write || !s.write))
                    });
                if !allowed {
                    live.remove(id);
                }
                live.contains_key(id)
            });
    }

    /// The hosts file is open again after a lock.
    pub fn unlocked(&self) {
        if !self.was_locked.swap(false, Ordering::AcqRel) {
            return;
        }
        for l in lock(&self.live).values() {
            if let Some(files) = &l.files {
                let _ = files.requests.send(rdp_proto::Request::Locked(false));
            }
            let view = view_of(&l.view);
            view.cover(false);
            if let Some(own) = &view.window {
                own(Win::Show);
                l.visible(true);
            }
            // Its windows stay as they are; new ones are left alone again.
            if let Some(window) = &l.window {
                window.send_replace(false);
            }
        }
    }

    /// The hosts file was locked: sessions go on, but session logs stop and offers of local
    /// files to RDP servers end (nothing more leaves or is saved without the password).
    /// Windows' own client cannot drop what a live session shares, so one with smart cards,
    /// drives or printers is closed; the window of mstsc without them is minimized.
    pub fn locked(&self) {
        self.was_locked.store(true, Ordering::Release);
        self.dropped.clear();
        // No session gets the captured system keys behind the lock screen (the canvas takes
        // them back on focus after unlocking).
        *self
            .grab_target
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        if let Some(g) = self.grab.get() {
            g.set_active(false);
        }
        let live: Vec<Arc<Live>> = {
            let mut map = lock(&self.live);
            let all = map.values().cloned().collect();
            // Dropped with its entry: the writer task ends the client.
            map.retain(|_, l| !l.ends_on_lock);
            all
        };
        for l in live {
            // VNC: keys are let go, and the clipboard is no longer on offer.
            if l.binary && !l.rdp {
                let release = Command::Vnc(vec![crate::vnc::Input::ReleaseAll]);
                let _ = l.commands.try_send(release);
                let _ = l.commands.try_send(Command::Clipboard(String::new()));
            }
            view_of(&l.view).cover(true);
            if let Some(own) = &view_of(&l.view).window {
                own(Win::Hide);
                l.visible(false);
            }
            if let Some(window) = &l.window {
                window.send_replace(true);
            }
            if let Some(log) = l.log.lock().unwrap_or_else(PoisonError::into_inner).take() {
                log.locked();
            }
            if let Some(files) = &l.files {
                files.end_offer_now();
                // Built-in RDP: no smart card calls behind the lock screen.
                let _ = files.requests.send(rdp_proto::Request::Locked(true));
            }
            // Its question is behind the lock screen now.
            if let Some(keys) = &l.security_keys {
                keys.cancel();
            }
        }
    }
}

/// The write side of a connection.
enum Conn {
    Ssh(ssh::Input),
    /// The bastions (if any) carry the tunnel and must live as long as the session.
    Telnet(telnet::Input, #[allow(dead_code)] Option<ssh::Bastions>),
    /// Its task keeps the bastions and ends when this is dropped.
    Vnc(mpsc::Sender<crate::vnc::Cmd>),
    Rdp(tokio::process::ChildStdin, Box<tokio::process::Child>),
    /// Windows' own client (mstsc window or the control in the tab); sending (or
    /// dropping) ends it.
    External(Option<oneshot::Sender<()>>),
    /// This computer's shell or serial port.
    Local(local::Input),
    /// The terminal of a Proxmox container.
    Console(console::Input),
    /// A further terminal on the connection of an SSH session (an add-on's action); closing it
    /// leaves the connection.
    Channel(ssh::Terminal),
}

impl Conn {
    async fn apply(&mut self, command: Command, encoding: codec::Charset) -> bool {
        let clamp = |v: u32| v.min(u16::MAX.into()) as u16;
        match (self, command) {
            (Conn::Ssh(i), Command::Text(t)) => i.send(&codec::encode(encoding, &t)).await.is_ok(),
            (Conn::Telnet(i, _), Command::Text(t)) => {
                i.send(&codec::encode(encoding, &t)).await.is_ok()
            }
            (Conn::Ssh(i), Command::Resize(c, r, _)) => i.resize(c, r).await.is_ok(),
            (Conn::Telnet(i, _), Command::Resize(c, r, _)) => {
                i.resize(clamp(c), clamp(r)).await.is_ok()
            }
            (Conn::Rdp(stdin, ..), Command::Resize(w, h, scale)) => {
                rdp::send(
                    stdin,
                    rdp_proto::Request::Resize {
                        width: clamp(w),
                        height: clamp(h),
                        scale,
                    },
                )
                .await
            }
            (Conn::Rdp(stdin, ..), Command::Rdp(input)) => {
                rdp::send(stdin, rdp_proto::Request::Input(input)).await
            }
            (Conn::Rdp(stdin, ..), Command::Clipboard(text)) => {
                rdp::send(stdin, rdp_proto::Request::ClipboardText(text)).await
            }
            (Conn::Rdp(stdin, ..), Command::Request(r)) => rdp::send(stdin, r).await,
            (Conn::Telnet(i, _), Command::Keepalive) => i.keepalive().await.is_ok(),
            (Conn::Vnc(c), Command::Vnc(input)) => {
                c.send(crate::vnc::Cmd::Input(input)).await.is_ok()
            }
            (Conn::Vnc(c), Command::Clipboard(text)) => {
                c.send(crate::vnc::Cmd::Clipboard(text)).await.is_ok()
            }
            // VNC carries text only: an image copied since ends the offer of the text before.
            (Conn::Vnc(c), Command::Request(rdp_proto::Request::ClipboardImage(_))) => c
                .send(crate::vnc::Cmd::Clipboard(String::new()))
                .await
                .is_ok(),
            (Conn::Vnc(c), Command::Visible(shown)) => {
                c.send(crate::vnc::Cmd::Visible(shown)).await.is_ok()
            }
            (Conn::Ssh(i), Command::Sftp(reply)) => {
                let stream = i.sftp().await.map_err(|e| match e {
                    ssh::Error::Network(m) if m.contains("refused") => trs!(
                        "Serwer nie pozwala na SFTP.",
                        "The server does not allow SFTP."
                    )
                    .to_string(),
                    _ => trs!(
                        "Serwer nie otworzył SFTP na czas.",
                        "The server did not open SFTP in time."
                    )
                    .to_string(),
                });
                let _ = reply.send(stream);
                true
            }
            (Conn::Ssh(i), Command::Exec(r, reply)) => {
                // Beside this loop, not in it: keys typed meanwhile must not wait.
                let run = i.exec(r.command, r.stdin, r.limit, r.timeout);
                tauri::async_runtime::spawn(async move {
                    let _ = reply.send(run.await);
                });
                true
            }
            (Conn::Ssh(i), Command::Terminal(r)) => {
                let open = i.terminal(r.command, TERMINAL_TYPE, r.cols, r.rows);
                tauri::async_runtime::spawn(async move {
                    let opened = open.await.map(|(t, out)| (t, out, encoding));
                    // Nobody waits for it any more: it must not run unseen.
                    if let Err(Ok((t, ..))) = r.reply.send(opened) {
                        t.close().await;
                    }
                });
                true
            }
            (Conn::Channel(i), Command::Text(t)) => {
                i.send(&codec::encode(encoding, &t)).await.is_ok()
            }
            (Conn::Channel(i), Command::Resize(c, r, _)) => i.resize(c, r).await.is_ok(),
            (Conn::Local(i), Command::Text(t)) => i.send(&codec::encode(encoding, &t)).await,
            (Conn::Local(i), Command::Resize(c, r, _)) => i.resize(clamp(c), clamp(r)),
            (Conn::Console(i), Command::Text(t)) => i.data(codec::encode(encoding, &t)).await,
            (Conn::Console(i), Command::Resize(c, r, _)) => i.resize(clamp(c), clamp(r)).await,
            (Conn::Console(i), Command::Keepalive) => i.ping().await,
            (Conn::Ssh(i), Command::Tunnel(rule, on, reply)) => {
                let set = i.set_tunnel(rule, on);
                tauri::async_runtime::spawn(async move {
                    set.await;
                    let _ = reply.send(());
                });
                true
            }
            // Text for RDP / pointer input for terminals: not applicable, ignore.
            _ => true,
        }
    }

    async fn close(&mut self) {
        match self {
            Conn::Ssh(i) => i.close().await,
            Conn::Telnet(i, _) => i.close().await,
            Conn::Rdp(stdin, child) => rdp::close(stdin, child).await,
            Conn::External(kill) => {
                kill.take().map(|k| k.send(()));
            }
            Conn::Local(i) => i.close(),
            Conn::Channel(i) => i.close().await,
            // Ended by the drop.
            Conn::Vnc(_) | Conn::Console(_) => {}
        }
    }
}

/// Whether the session may set the local clipboard now (focused, clipboard on); shared, so
/// work finished later (an image decoded) can ask again.
pub type Focused = Arc<dyn Fn() -> bool + Send + Sync>;

enum Out {
    Ssh(ssh::Output),
    Telnet(Box<telnet::Output>),
    /// With why it ended, once said.
    Vnc(mpsc::Receiver<crate::vnc::Msg>, Option<String>),
    /// The process's own words on why the session ended, once it said.
    Rdp(
        tokio::process::ChildStdout,
        Arc<crate::rdp_files::RdpFiles>,
        Arc<crate::security_key::SecurityKeys>,
        Option<String>,
        // Answers the process when it asks to connect again.
        Box<dyn Fn() + Send + Sync>,
    ),
    /// No output; fires with the reason when Windows' own client has ended.
    External(oneshot::Receiver<String>, Option<String>),
    Local(local::Output),
    Console(console::Output),
}

impl Out {
    /// `focused`: the session has keyboard focus and may set the local clipboard; `seen`: it has
    /// the focus.
    async fn next(&mut self, focused: &Focused, seen: &Focused) -> Option<Vec<u8>> {
        match self {
            Out::Ssh(o) => o.next().await,
            Out::Telnet(o) => o.next().await,
            Out::Vnc(output, reason) => loop {
                match output.recv().await? {
                    crate::vnc::Msg::Frame(frame) => return Some(frame),
                    // Only the focused session sets the local clipboard.
                    crate::vnc::Msg::Clipboard(text) => {
                        if focused() {
                            crate::os_clipboard::set_text(text);
                        }
                    }
                    crate::vnc::Msg::Ended(said) => {
                        *reason = said.or_else(|| Some(dropped_reason()));
                        return None;
                    }
                }
            },
            Out::Rdp(o, files, keys, reason, reconnect) => {
                rdp::next(o, (focused, seen), (files, keys), reconnect, reason).await
            }
            Out::Local(o) => o.next().await,
            Out::Console(o) => o.next().await,
            Out::External(exited, reason) => {
                *reason = exited.await.ok();
                None
            }
        }
    }

    /// Why the session ended, when the client said (Windows' own client).
    fn reason(&mut self) -> Option<String> {
        match self {
            Out::External(_, reason) | Out::Rdp(_, _, _, reason, _) | Out::Vnc(_, reason) => {
                reason.take()
            }
            Out::Ssh(o) if o.dropped() => Some(dropped_reason()),
            Out::Telnet(o) if o.dropped() => Some(dropped_reason()),
            Out::Local(o) if o.dropped() => Some(dropped_reason()),
            Out::Console(o) if o.dropped() => Some(dropped_reason()),
            _ => None,
        }
    }
}

type Questions = Arc<Mutex<HashMap<u64, oneshot::Sender<Vec<Zeroizing<String>>>>>>;

/// Longest answer to a login question.
const MAX_ANSWER: usize = 1024;

/// A server's login question ([`ssh::Question`]) as the tab shows it. All its texts but the
/// host's are the server's.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct LoginQuestion {
    /// Goes back with the answers.
    turn: u64,
    host: String,
    /// `user@address:port` of the hop that asks.
    address: String,
    name: String,
    instructions: String,
    prompts: Vec<LoginPrompt>,
}

#[derive(Serialize, Clone)]
pub struct LoginPrompt {
    text: String,
    echo: bool,
}

/// Takes the question off the list, however its connect ends.
struct Asked(Questions, u64);

impl Drop for Asked {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.1);
    }
}

/// Puts the questions of the hops (`who`: name and address of each) to the tab.
fn asker(
    sessions: &Sessions,
    channel: Channel<LoginQuestion>,
    who: Vec<(String, String)>,
) -> ssh::Ask {
    let questions = Arc::clone(&sessions.questions);
    let next = Arc::clone(&sessions.turns);
    Arc::new(move |q: ssh::Question| {
        let turn = next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        questions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(turn, tx);
        let asked = Asked(Arc::clone(&questions), turn);
        let (host, address) = who.get(q.hop).cloned().unwrap_or_default();
        // The server's words: nothing that hides or reorders them.
        let plain = |mut s: String| {
            s.retain(|c| c == '\n' || !model::invisible_char(c));
            s
        };
        let shown = channel.send(LoginQuestion {
            turn,
            host,
            address,
            name: plain(q.name),
            instructions: plain(q.instructions),
            prompts: q
                .prompts
                .into_iter()
                .map(|p| LoginPrompt {
                    text: plain(p.text),
                    echo: p.echo,
                })
                .collect(),
        });
        Box::pin(async move {
            let _asked = asked;
            match shown {
                Ok(()) => rx.await.ok(),
                Err(_) => None,
            }
        })
    })
}

/// The user's answers to a login question; used for that login only, never stored.
#[tauri::command]
pub fn session_answer(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    turn: u64,
    answers: Vec<String>,
) {
    let answers: Vec<Zeroizing<String>> = answers.into_iter().map(Zeroizing::new).collect();
    if !store.is_unlocked()() || answers.iter().any(|a| a.len() > MAX_ANSWER) {
        return;
    }
    let waiting = sessions
        .questions
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&turn);
    if let Some(waiting) = waiting {
        let _ = waiting.send(answers);
    }
}

#[derive(Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum OpenError {
    /// The user abandoned the connect (`session_cancel`), or the file was locked meanwhile.
    Cancelled,
    /// Ask the user, then call again with `trust[host_id] = fingerprint`. Also the built-in
    /// RDP client's unknown certificate (`key_type` trs!("Certyfikat", "Certificate")).
    UnknownHostKey {
        host: String,
        host_id: Uuid,
        fingerprint: String,
        /// "ED25519", "RSA", "ECDSA"... (SSH) or trs!("Certyfikat", "Certificate") (RDP).
        key_type: String,
        /// `address:port` of this hop (IPv6 in brackets).
        address: String,
        /// SSH: another entry with this address has a different key pinned.
        other_key: bool,
    },
    HostKeyChanged {
        host: String,
        fingerprint: String,
        line: usize,
        /// The line is in the user's `~/.ssh/known_hosts` (not the app's file).
        user_file: bool,
    },
    /// No password stored for `host_id` or it was rejected: ask, then call again with it in `passwords`.
    AuthFailed {
        host: String,
        host_id: Uuid,
        tried_password: bool,
        /// Why, when something other than the password was tried (an expired certificate).
        note: Option<String>,
    },
    /// No user name is set for `host_id`: ask (like PuTTY's "login as:"), then call again with
    /// it in `users`. Asked again at every connect; never stored.
    NeedUser {
        host: String,
        host_id: Uuid,
        /// VNC only: `address:port`, to show that the name and password go there unencrypted
        /// to a server nothing checks. The password must be typed too.
        address: Option<String>,
    },
    /// The host's SSH key file is encrypted: ask its passphrase, then call again with it in
    /// `passphrases` (`wrong`: the one given did not open it).
    KeyPassphrase {
        host: String,
        host_id: Uuid,
        wrong: bool,
    },
    /// Something the hosts file makes this computer do is not approved here (new, changed, or
    /// the server changed): show it, then call again with `approve` = `digest`, or `"skip"` to
    /// connect without it this once.
    ConfirmRun(Box<ConfirmRun>),
    /// `~/.ssh` has several keys and none is chosen for this computer: ask which is the
    /// default (or none), store it with `settings_ssh_default_key_set`, then call again.
    ChooseKey {
        host: String,
        host_id: Uuid,
        keys: Vec<String>,
    },
    Failed {
        message: String,
    },
}

/// See [`OpenError::ConfirmRun`]: only what is not approved yet.
#[derive(Serialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmRun {
    host: String,
    host_id: Uuid,
    /// `address:port` of the server (IPv6 in brackets); empty for this computer.
    address: String,
    user: Option<String>,
    /// Bastion names, outermost first.
    via: Vec<String>,
    rules: Vec<String>,
    /// Typed after login, each line with Enter.
    commands: Option<String>,
    /// What keys and buttons of the key map type by themselves.
    keys: Vec<crate::approvals::ShownSend>,
    /// Servers (`name · user@address:port`) reached with old SSH algorithms.
    legacy: Vec<String>,
    /// Private key files of this computer used to log in.
    key_files: Vec<KeyUse>,
    /// SSH certificate files of this computer used to log in.
    cert_files: Vec<KeyUse>,
    /// Servers signed into with Kerberos, with the options in effect.
    kerberos: Vec<KerberosUse>,
    /// RDP: Windows' own client, and what of this computer the server gets
    /// ("rdp-client", "smart-cards", "drives", "printers"), and "rdp-without-nla". VNC:
    /// "vnc-account" and "vnc-clipboard".
    resources: Vec<String>,
    /// RDP, built-in client: folders of this computer the server gets as drives.
    folders: Vec<crate::shared_folders::FolderView>,
    digest: String,
}

#[derive(Serialize, Debug)]
pub struct KerberosUse {
    server: String,
    realm: Option<String>,
    kdc: Option<String>,
    name: Option<String>,
    delegate: bool,
    fallback: bool,
}

#[derive(Serialize, Debug)]
pub struct KeyUse {
    server: String,
    path: String,
}

fn failed(message: impl Into<String>) -> OpenError {
    OpenError::Failed {
        message: message.into(),
    }
}

/// What the UI needs to show and drive the session.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    id: u64,
    /// The host's protocol, or `local` / `serial` for a terminal on this computer.
    protocol: &'static str,
    /// Key map with template and own bindings merged (terminal keys, buttons, RDP remaps).
    keys: model::Resolved,
    look: crate::store::LookValues,
    /// The server may program keys (DECUDK).
    udk: bool,
    /// National character set for G0 at start.
    nrcs: Option<model::Nrcs>,
    /// Sent when the server asks with ENQ.
    answerback: Option<String>,
    /// Old SSH algorithms are allowed on at least one hop: show a warning.
    legacy_ssh: bool,
    /// SSH: the server's OpenSSH is older than 8.0 (its version): show a warning.
    old_openssh: Option<String>,
    /// Bastion names, outermost first.
    via: Vec<String>,
    /// RDP desktop size in pixels.
    width: Option<u16>,
    height: Option<u16>,
    /// RDP in the system client's own window (mstsc): nothing is drawn in the tab.
    external: bool,
    /// Windows' own client in the tab: the handle for `rdp_embed_place`.
    embed: Option<u64>,
    /// Terminal type the server was told (`None` for RDP).
    terminal_type: Option<String>,
    /// Fixed terminal size; `None`: follow the window.
    screen: Option<ScreenSize>,
    /// The server may switch 80/132 columns (DECCOLM).
    column_switch: bool,
    /// Terminals and the built-in RDP client: connect again when the connection drops
    /// (see [`dropped_reason()`]).
    auto_reconnect: bool,
    /// SSH: typed once the session is open.
    login_commands: Option<String>,
    bell: model::Bell,
    copy_on_select: bool,
    right_click_paste: bool,
    /// Save the output to this computer's log folder from the start.
    auto_log: bool,
    /// The server sees this computer's drives or shared folders (a mark in the tab).
    drives: bool,
    /// Built-in RDP: the speed mode it connected with.
    rdp_speed: Option<model::RdpSpeed>,
    /// RDP: the scaling remembered for this host on this computer (`None`: fit the window).
    rdp_scaling: Option<String>,
    /// Hosts (bastions and target) whose server checked and accepted the password: only
    /// these may have a typed password saved ("Zapisz w hoście"). A key or agent login, Telnet
    /// and Windows' own client (logs in after this returns) never count.
    password_used: Vec<Uuid>,
    /// When the session started (Unix seconds), for notes about it.
    connected_at: u64,
    /// SSH: until when the certificate the target accepted is valid.
    cert_valid_until: Option<u64>,
}

#[derive(Serialize)]
pub struct ScreenSize {
    cols: u16,
    rows: u16,
    /// "fixed" (the font scales), "maximised" (only with the window maximised) or "locked"
    /// (font and size stay).
    mode: &'static str,
}

/// `~/…` means the home folder, as in OpenSSH (`~/.ssh/id_ed25519`).
fn key_path(p: &str) -> std::path::PathBuf {
    // The model drops such paths already; never open one (Windows would log in to it).
    if model::is_network_path(p) {
        return std::path::PathBuf::new();
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    match (p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")), home) {
        (Some(rest), Some(home)) => std::path::PathBuf::from(home).join(rest),
        _ => std::path::PathBuf::from(p),
    }
}

/// Lets the user pick an SSH private key file (starts in `~/.ssh`). Only the path comes back;
/// the file is read when connecting.
#[tauri::command]
pub async fn pick_ssh_key<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> Option<String> {
    pick_in_ssh_dir(app, trs!("Klucz prywatny SSH", "SSH private key")).await
}

/// [`pick_ssh_key`] for a certificate file.
#[tauri::command]
pub async fn pick_ssh_cert<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> Option<String> {
    pick_in_ssh_dir(app, trs!("Certyfikat SSH", "SSH certificate")).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CertStatus {
    path: String,
    valid_until: Option<u64>,
    /// "ok", "expired", "notYet", "mismatch" or "unreadable".
    state: &'static str,
}

/// The certificate a host would log in with; `None`: none to show, or its files are not
/// approved here yet.
#[tauri::command(async)]
pub fn ssh_cert_status(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    host: Uuid,
) -> Result<Option<CertStatus>, String> {
    let conn = store.connection(host)?;
    let chosen = crate::file::Config::load(&store.data).ssh_default_key;
    cert_status(sessions.inner(), conn, chosen.as_deref())
}

fn cert_status(
    sessions: &Sessions,
    mut conn: crate::store::Connection,
    chosen: Option<&str>,
) -> Result<Option<CertStatus>, String> {
    use crate::approvals as ap;
    let needs = ap::host_needs(&conn, cfg!(windows));
    let (Some(target), Some(id)) = (conn.hops.pop(), conn.ids.pop()) else {
        return Ok(None);
    };
    if target.protocol != Protocol::Ssh {
        return Ok(None);
    }
    // A file the user did not approve is not even read.
    let mut key_approved = true;
    for n in needs.iter().filter(|n| n.hop == conn.hops.len()) {
        if ![ap::SSH_KEY, ap::SSH_CERT].contains(&n.kind) {
            continue;
        }
        if !sessions.approved.has(n).map_err(|e| e.to_string())? {
            if n.kind == ap::SSH_CERT || target.ssh_cert.is_none() {
                return Ok(None);
            }
            key_approved = false;
        }
    }
    let key = match &target.ssh_key {
        Some(p) => key_approved.then(|| key_path(p)),
        None => default_keys(
            sessions.home(),
            chosen,
            std::slice::from_ref(&target),
            &[id],
            &HashMap::new(),
        )
        .ok()
        .and_then(|mut k| k.remove(&id)),
    };
    let cert = match &target.ssh_cert {
        Some(p) => ssh::Cert::File(key_path(p)),
        None => ssh::Cert::Detect,
    };
    Ok(
        ssh::cert_info(key.as_deref(), &cert).map(|info| CertStatus {
            path: info.path.display().to_string(),
            valid_until: info.valid_until,
            state: match info.state {
                ssh::CertState::Ok => "ok",
                ssh::CertState::Expired => "expired",
                ssh::CertState::NotYet => "notYet",
                ssh::CertState::Mismatch => "mismatch",
                ssh::CertState::Unreadable => "unreadable",
            },
        }),
    )
}

async fn pick_in_ssh_dir<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    title: &str,
) -> Option<String> {
    use tauri_plugin_dialog::DialogExt as _;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut dialog = app.dialog().file().set_title(title);
    let ssh_dir = key_path("~/.ssh");
    if ssh_dir.is_dir() {
        dialog = dialog.set_directory(ssh_dir);
    }
    dialog.pick_file(move |p| {
        let _ = tx.send(p);
    });
    rx.await
        .ok()
        .flatten()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.display().to_string())
}

/// Per SSH hop with no key file and no password: the key of `~/.ssh` it tries (see
/// [`crate::ssh_keys`]), or the question which one.
fn default_keys(
    home: Option<&Path>,
    chosen: Option<&str>,
    hops: &[Hop],
    ids: &[Uuid],
    typed: &HashMap<Uuid, Zeroizing<String>>,
) -> Result<HashMap<Uuid, PathBuf>, OpenError> {
    let mut keys = HashMap::new();
    let Some(home) = home else { return Ok(keys) };
    for (hop, id) in hops.iter().zip(ids) {
        // Kerberos: no question about a key that may not be needed.
        let has_own = hop.ssh_key.is_some() || hop.no_default_keys || hop.kerberos.is_some();
        if hop.protocol != Protocol::Ssh
            || has_own
            || hop.password.is_some()
            || typed.contains_key(id)
        {
            continue;
        }
        let host = crate::ssh_keys::For {
            name: &hop.name,
            address: &hop.address,
            user: hop.user.as_deref().unwrap_or_default(),
        };
        match crate::ssh_keys::default_key(home, chosen, &host) {
            crate::ssh_keys::Choice::Use(key) => keys.extend(key.map(|k| (*id, k))),
            crate::ssh_keys::Choice::Ask(found) => {
                return Err(OpenError::ChooseKey {
                    host: hop.name.clone(),
                    host_id: *id,
                    keys: found,
                });
            }
        }
    }
    Ok(keys)
}

/// The user's own OpenSSH `known_hosts` (`~/.ssh/known_hosts`, also on Windows).
fn user_known_hosts() -> Option<PathBuf> {
    std::env::home_dir().map(|h| h.join(".ssh").join("known_hosts"))
}

fn ssh_hop(
    hop: Hop,
    one_time: Option<Zeroizing<String>>,
    trust: Option<String>,
    passphrase: Option<Zeroizing<String>>,
    default_key: Option<PathBuf>,
) -> Result<ssh::Hop, OpenError> {
    let user = hop.user.ok_or_else(|| {
        failed(tr!(
            "Ustaw nazwę użytkownika dla „{}”.",
            "Set the user name for “{}”.",
            hop.name
        ))
    })?;
    Ok(ssh::Hop {
        target: ssh::Target {
            host: hop.address,
            port: hop.port,
            user,
        },
        password: one_time.or(hop.password),
        key: hop.ssh_key.as_deref().map(|p| ssh::KeyFile {
            path: key_path(p),
            passphrase,
        }),
        legacy: hop.legacy_ssh,
        default_key,
        trust,
        id: Some(hop.key_tag),
        user_known_hosts: if hop.user_known_hosts {
            user_known_hosts()
        } else {
            None
        },
        cert: match &hop.ssh_cert {
            Some(p) => ssh::Cert::File(key_path(p)),
            None if hop.no_cert => ssh::Cert::Off,
            None => ssh::Cert::Detect,
        },
        kerberos: hop.kerberos.map(|k| ssh::Kerberos {
            realm: k.realm,
            name: k.name,
            delegate: k.delegate,
            fallback: k.fallback,
        }),
    })
}

fn cannot_approve(e: std::io::Error) -> OpenError {
    failed(tr!(
        "Nie można zapisać ani odczytać zgód dla hostów: {e}",
        "Cannot save or read the host approvals: {e}"
    ))
}

/// What the file makes this computer do at a connect (see [`crate::approvals`]) happens only
/// once approved here, asked before anything is connected or started. `"skip"`: what is not
/// approved is left out of `conn`, this time.
fn gate(
    approved: &crate::approvals::Approved,
    host: Uuid,
    conn: &mut crate::store::Connection,
    windows: bool,
    answer: Option<&str>,
) -> Result<(), OpenError> {
    use crate::approvals as ap;
    let Some(target) = conn.hops.last() else {
        return Ok(());
    };
    let protocol = target.protocol;
    if protocol != Protocol::Ssh {
        (conn.ssh_forwards, conn.login_commands) = (None, None);
    }
    let mut needs = ap::host_needs(conn, windows);
    if matches!(protocol, Protocol::Ssh | Protocol::Telnet) {
        needs.extend(
            conn.keymap
                .as_ref()
                .and_then(|m| ap::keymap_need(m, &conn.file)),
        );
    }
    // Only VNC and the built-in RDP client remap keys. Decided before a "skip" may switch to
    // the built-in client, so that one gets no remaps nobody was asked about.
    if protocol == Protocol::Vnc
        || (protocol == Protocol::Rdp && conn.rdp_backend == RdpBackend::Builtin)
    {
        needs.extend(
            conn.keymap
                .as_ref()
                .and_then(|m| ap::rdp_keymap_need(m, &conn.file)),
        );
    } else {
        conn.keys.rdp.clear();
    }
    // An unreadable file must not stop hosts that have nothing to approve.
    if let Err(e) = approved.prune(conn, &needs)
        && !needs.is_empty()
    {
        return Err(cannot_approve(e));
    }
    let mut pending = Vec::new();
    for n in needs {
        if !approved.has(&n).map_err(cannot_approve)? {
            pending.push(n);
        }
    }
    let digest = ap::answer_digest(&pending);
    let skip = answer == Some("skip");
    if skip {
        for n in &pending {
            // Kerberos only: going without it must not let a password or a key in (nor NTLM).
            // The built-in client, in place of Windows' own, goes without it too.
            let hop = &conn.hops[n.hop];
            if matches!(n.kind, ap::KERBEROS | ap::RDP_CLIENT)
                && hop.kerberos.as_ref().is_some_and(|k| !k.fallback)
            {
                return Err(failed(tr!(
                    "Host „{}” dopuszcza tylko Kerberos („Inna metoda, gdy Kerberos nie działa” jest wyłączone): bez niego nie można się połączyć.",
                    "“{}” allows only Kerberos (“Another method when Kerberos fails” is off): it cannot be connected to without it.",
                    hop.name
                )));
            }
            match n.kind {
                ap::LEGACY => conn.hops[n.hop].legacy_ssh = false,
                ap::SSH_KEY => {
                    let hop = &mut conn.hops[n.hop];
                    (hop.ssh_key, hop.no_default_keys) = (None, true);
                }
                ap::SSH_CERT => {
                    let hop = &mut conn.hops[n.hop];
                    (hop.ssh_cert, hop.no_cert) = (None, true);
                }
                ap::KERBEROS => conn.hops[n.hop].kerberos = None,
                ap::FORWARDS => conn.ssh_forwards = None,
                ap::COMMANDS => conn.login_commands = None,
                ap::KEYMAP => {
                    if let Some(m) = &conn.keymap {
                        conn.keys = m.without_guarded().resolve();
                    }
                }
                ap::KEYMAP_RDP => conn.keys.rdp.clear(),
                ap::ANSWERBACK => conn.answerback = None,
                // The built-in client would share what was asked about for Windows' own
                // client, and folders that were not asked about at all.
                ap::RDP_CLIENT => {
                    conn.rdp_backend = RdpBackend::Builtin;
                    (conn.rdp_drives, conn.rdp_printers) = (false, false);
                    conn.rdp_without_nla = false;
                    // Not asked about for Windows' own client, so not approved for this one.
                    conn.hops[n.hop].kerberos = None;
                }
                ap::FOLDERS => conn.rdp_drives = false,
                ap::SMART_CARDS => conn.rdp_smart_cards = false,
                ap::DRIVES => conn.rdp_drives = false,
                ap::PRINTERS => conn.rdp_printers = false,
                ap::WITHOUT_NLA => conn.rdp_without_nla = false,
                ap::VNC_CLIPBOARD => conn.rdp_clipboard = false,
                ap::VNC_ACCOUNT => {
                    let hop = &mut conn.hops[n.hop];
                    (hop.user, hop.password) = (None, None);
                }
                _ => {}
            }
        }
    }
    let target = &conn.hops[conn.hops.len() - 1];
    if conn
        .login_commands
        .as_deref()
        .is_some_and(|c| !codec::sent_as_shown(conn.encoding, c))
    {
        return Err(failed(tr!(
            "Polecenia po zalogowaniu hosta „{}” mają znaki, które w kodowaniu {} dotarłyby do serwera jako inne. Zmień polecenia albo kodowanie.",
            "The commands after login of “{}” have characters that would reach the server as different ones in the {} encoding. Change the commands or the encoding.",
            target.name,
            conn.encoding.name()
        )));
    }
    // What the map types, like the commands: it must reach the server as it was shown (the
    // file may change the encoding after the map was approved).
    let skipped_map = skip && pending.iter().any(|n| n.kind == ap::KEYMAP);
    if matches!(protocol, Protocol::Ssh | Protocol::Telnet)
        && !skipped_map
        && conn
            .keymap
            .as_ref()
            .is_some_and(|m| !ap::sends_as_shown(m, conn.encoding))
    {
        return Err(failed(tr!(
            "Mapa klawiszy hosta „{}” wysyła znaki, które w kodowaniu {} dotarłyby do serwera jako inne. Zmień mapę albo kodowanie.",
            "The key map of “{}” sends characters that would reach the server as different ones in the {} encoding. Change the map or the encoding.",
            target.name,
            conn.encoding.name()
        )));
    }
    if pending.is_empty() || skip {
        return Ok(());
    }
    if answer == Some(digest.as_str()) {
        return approved.approve(&pending).map_err(cannot_approve);
    }
    let asked = |kind| pending.iter().any(|n| n.kind == kind);
    let on = |kind| pending.iter().filter(move |n| n.kind == kind);
    let server = |i: usize| {
        let h = &conn.hops[i];
        let (name, at) = (ap::shown(&h.name), address_port(&h.address, h.port));
        match &h.user {
            Some(u) => format!("{name} · {}@{at}", ap::shown(u)),
            None => format!("{name} · {at}"),
        }
    };
    let rules = conn
        .ssh_forwards
        .as_deref()
        .filter(|_| asked(ap::FORWARDS))
        .and_then(|f| model::parse_forwards(f).ok())
        .unwrap_or_default();
    Err(OpenError::ConfirmRun(Box::new(ConfirmRun {
        host: target.name.clone(),
        host_id: host,
        address: address_port(&target.address, target.port),
        user: target.user.as_deref().map(ap::shown),
        via: (0..conn.hops.len() - 1).map(server).collect(),
        rules: rules.iter().map(model::Forward::spec).collect(),
        commands: conn.login_commands.clone().filter(|_| asked(ap::COMMANDS)),
        keys: {
            let map = |kind| conn.keymap.as_ref().filter(|_| asked(kind));
            let answerback = conn.answerback.as_deref();
            map(ap::KEYMAP)
                .map(ap::shown_sends)
                .into_iter()
                .chain(map(ap::KEYMAP_RDP).map(ap::shown_remaps))
                .flatten()
                .chain(
                    answerback
                        .filter(|_| asked(ap::ANSWERBACK))
                        .map(ap::shown_answerback),
                )
                .collect()
        },
        legacy: on(ap::LEGACY).map(|n| server(n.hop)).collect(),
        key_files: on(ap::SSH_KEY)
            .filter_map(|n| {
                let path = conn.hops[n.hop].ssh_key.as_deref()?;
                Some(KeyUse {
                    server: server(n.hop),
                    path: ap::shown(path),
                })
            })
            .collect(),
        cert_files: on(ap::SSH_CERT)
            .filter_map(|n| {
                let path = conn.hops[n.hop].ssh_cert.as_deref()?;
                Some(KeyUse {
                    server: server(n.hop),
                    path: ap::shown(path),
                })
            })
            .collect(),
        kerberos: on(ap::KERBEROS)
            .filter_map(|n| {
                let k = conn.hops[n.hop].kerberos.as_ref()?;
                let shown = |v: &Option<String>| v.as_deref().map(ap::shown);
                Some(KerberosUse {
                    server: server(n.hop),
                    realm: shown(&k.realm),
                    kdc: shown(&k.kdc),
                    name: shown(&k.name),
                    delegate: k.delegate,
                    fallback: k.fallback,
                })
            })
            .collect(),
        folders: if asked(ap::FOLDERS) {
            crate::shared_folders::views(&conn.rdp_folders)
        } else {
            Vec::new()
        },
        resources: [
            ap::RDP_CLIENT,
            ap::SMART_CARDS,
            ap::DRIVES,
            ap::PRINTERS,
            ap::VNC_ACCOUNT,
            ap::VNC_CLIPBOARD,
            ap::WITHOUT_NLA,
        ]
        .into_iter()
        .filter(|k| asked(k))
        .map(str::to_string)
        .collect(),
        digest,
    })))
}

/// [`gate`] for a terminal on this computer: only its key map can type anything by itself.
pub(crate) fn gate_local(
    approved: &crate::approvals::Approved,
    name: String,
    defaults: &mut crate::store::TerminalDefaults,
    answer: Option<&str>,
) -> Result<(), OpenError> {
    let Some(map) = &defaults.keymap else {
        return Ok(());
    };
    let need = crate::approvals::keymap_need(map, &defaults.file);
    let pruned = approved.prune_map(map.id, need.as_ref(), &defaults.file);
    let Some(need) = need else {
        return Ok(());
    };
    pruned.map_err(cannot_approve)?;
    if approved.has(&need).map_err(cannot_approve)? {
        return Ok(());
    }
    let pending = [need];
    let digest = crate::approvals::answer_digest(&pending);
    match answer {
        Some("skip") => defaults.keys = map.without_guarded().resolve(),
        Some(a) if a == digest => approved.approve(&pending).map_err(cannot_approve)?,
        _ => {
            return Err(OpenError::ConfirmRun(Box::new(ConfirmRun {
                host: name,
                host_id: Uuid::nil(),
                keys: crate::approvals::shown_sends(map),
                digest,
                ..Default::default()
            })));
        }
    }
    Ok(())
}

/// Opens a terminal session to host `host`. Output arrives as raw bytes on `output`; the
/// reason the session ended arrives on `closed`.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // flat arguments are what the frontend sends
pub async fn session_open<R: tauri::Runtime>(
    window: tauri::Window<R>,
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    host: Uuid,
    trust: HashMap<Uuid, String>,
    passwords: HashMap<Uuid, String>,
    passphrases: Option<HashMap<Uuid, String>>,
    users: Option<HashMap<Uuid, String>>,
    // The answer to `ConfirmRun`: its digest (approve) or "skip".
    approve: Option<String>,
    cols: u32,
    rows: u32,
    scale: Option<u32>,
    // Windows' own RDP client (mstsc) takes every monitor, for this tab only.
    multimon: Option<bool>,
    output: Channel<InvokeResponseBody>,
    closed: Channel<String>,
    // The server's login questions, answered with `session_answer`.
    ask: Channel<LoginQuestion>,
    // Chosen by the UI for this connect; `session_cancel` with it abandons the connect.
    attempt: Option<u64>,
) -> Result<Opened, OpenError> {
    let sessions = sessions.inner();
    let (cancel_tx, cancelled) = oneshot::channel();
    let _pending = attempt.map(|a| Pending::new(sessions, a, cancel_tx));
    let app = window.app_handle().clone();
    let current: Current =
        Arc::new(move |host| RdpHost::of(&app.state::<Store>().connection(host).ok()?));
    let window = crate::embed::Host::of(&window);
    let open = open(
        store.inner(),
        current,
        sessions,
        &window,
        host,
        trust,
        passwords,
        passphrases,
        users,
        approve,
        (cols, rows, scale),
        multimon.unwrap_or(false),
        output,
        closed,
        ask,
    );
    tokio::select! {
        // A connect that is done wins over a cancel arriving at the same moment.
        biased;
        r = open => r,
        // Dropping `open` closes whatever it had opened: sockets, bastions, the RDP process.
        Ok(()) = cancelled => Err(OpenError::Cancelled),
    }
}

/// What of an RDP host a reconnect relies on, as the file has it.
struct RdpHost {
    address: String,
    port: u16,
    user: Option<String>,
    password: Option<Zeroizing<String>>,
    backend: RdpBackend,
    clipboard: bool,
    smart_cards: bool,
    security_keys: bool,
    without_nla: bool,
    drives: bool,
    printers: bool,
    folders: Vec<crate::shared_folders::Folder>,
    kerberos: Option<crate::store::Kerberos>,
}

impl RdpHost {
    fn of(conn: &crate::store::Connection) -> Option<RdpHost> {
        let target = conn.hops.last()?;
        Some(RdpHost {
            address: target.address.clone(),
            port: target.port,
            user: target.user.clone(),
            password: target.password.clone(),
            backend: conn.rdp_backend,
            clipboard: conn.rdp_clipboard,
            smart_cards: conn.rdp_smart_cards,
            security_keys: conn.rdp_security_keys,
            without_nla: conn.rdp_without_nla,
            drives: conn.rdp_drives,
            printers: conn.rdp_printers,
            folders: conn.rdp_folders.clone(),
            kerberos: target.kerberos.clone(),
        })
    }

    /// Whether the host is as it was at connect (`then`). A user name or password may also have
    /// become the one the session used: typed at connect and saved after it.
    fn still(
        &self,
        then: &RdpHost,
        user: &Option<String>,
        password: &Option<Zeroizing<String>>,
    ) -> bool {
        (self.user == then.user || self.user == *user)
            && (self.password == then.password || self.password == *password)
            && (&self.address, self.port, self.backend) == (&then.address, then.port, then.backend)
            && (self.clipboard, self.smart_cards, self.security_keys)
                == (then.clipboard, then.smart_cards, then.security_keys)
            && (self.drives, self.printers) == (then.drives, then.printers)
            && self.without_nla == then.without_nla
            && self.folders == then.folders
            && self.kerberos == then.kerberos
    }
}

/// [`RdpHost::still`] for the host of a session, with what it connected with.
type Unchanged = Box<dyn Fn(&Option<String>, &Option<Zeroizing<String>>) -> bool + Send + Sync>;

/// [`RdpHost`] read anew; `None`: the file is locked or the host is gone.
type Current = Arc<dyn Fn(Uuid) -> Option<RdpHost> + Send + Sync>;

/// A terminal on this computer: no host in the file, nothing saved.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum LocalTarget {
    /// The user's shell. Which program runs is never the page's choice.
    Shell,
    Serial {
        port: String,
        baud: u32,
    },
}

const TERMINAL_TYPE: &str = "xterm-256color";

/// The serial ports this computer has now.
#[tauri::command(async)]
pub fn serial_ports() -> Vec<String> {
    local::serial_ports()
}

/// A serial port of this computer, never a path on the network. Windows opens a name without a
/// leading `\` as `\\.\name`, so there `UNC/server/share` would leave the computer too.
fn serial_port_name(port: &str) -> bool {
    let name = port.strip_prefix(r"\\.\").unwrap_or(port);
    !model::is_network_path(name) && !name.contains('\\') && !(cfg!(windows) && name.contains('/'))
}

/// Like `session_open`, for this computer; only with the hosts file unlocked. Keys and
/// appearance are the terminal defaults of the file.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // flat arguments are what the frontend sends
pub async fn session_open_local(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    target: LocalTarget,
    // The answer to `ConfirmRun`.
    approve: Option<String>,
    cols: u32,
    rows: u32,
    output: Channel<InvokeResponseBody>,
    closed: Channel<String>,
) -> Result<Opened, OpenError> {
    let sessions = sessions.inner();
    let epoch = sessions.epoch.load(Ordering::Acquire);
    let mut defaults = store.terminal_defaults().map_err(failed)?;
    let name = match &target {
        LocalTarget::Shell => trs!("Ten komputer", "This computer").into(),
        LocalTarget::Serial { port, .. } => port.clone(),
    };
    if let LocalTarget::Serial { port, .. } = &target
        && !serial_port_name(port)
    {
        return Err(failed(tr!(
            "{port}: to nie jest port tego komputera.",
            "{port}: not a port of this computer."
        )));
    }
    // Before anything is started on this computer.
    gate_local(&sessions.approved, name, &mut defaults, approve.as_deref())?;
    let size = |v: u32| v.clamp(1, u16::MAX.into()) as u16;
    let (protocol, opened) = match &target {
        LocalTarget::Shell => ("local", local::shell(size(cols), size(rows), TERMINAL_TYPE)),
        LocalTarget::Serial { port, baud } => ("serial", local::serial(port, *baud)),
    };
    let local::Session { input, output: out } = opened.map_err(|e| match &target {
        LocalTarget::Shell => {
            crate::diagnostics::record_os("local.shell", &e.to_string());
            failed(tr!(
                "Nie udało się uruchomić powłoki: {e}",
                "Could not start the shell: {e}"
            ))
        }
        LocalTarget::Serial { port, .. } => {
            crate::diagnostics::record_os("local.serial", &e.to_string());
            failed(format!("{port}: {e}"))
        }
    })?;
    let session = Session {
        conn: Conn::Local(input),
        out: Out::Local(out),
        ends_on_lock: false,
        window: None,
        rdp: false,
        swaps: Vec::new(),
        binary: false,
        clipboard: false,
        files: None,
        security_keys: None,
        encoding: codec::Charset::UTF8,
        keepalive: None,
        tunnels: None,
    };
    // Only RDP sessions ask for anything on this channel.
    let (_, file_requests) = mpsc::unbounded_channel();
    let view = View::sink(output);
    let id = start(sessions, epoch, session, file_requests, view, closed).await?;
    Ok(Opened {
        terminal_type: Some(TERMINAL_TYPE.into()),
        ..opened_without_host(id, protocol, defaults)
    })
}

/// A session that runs `command` on the connection of SSH session `parent`. `epoch`: as
/// before anything was looked at. The caller answers for `command`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn open_terminal(
    sessions: &Sessions,
    parent: u64,
    epoch: u64,
    command: String,
    mut defaults: crate::store::TerminalDefaults,
    approve: Option<&str>,
    (cols, rows): (u32, u32),
    output: Channel<InvokeResponseBody>,
    closed: Channel<String>,
) -> Result<Opened, OpenError> {
    let name = trs!("Terminal dodatku", "Add-on terminal").into();
    gate_local(&sessions.approved, name, &mut defaults, approve)?;
    // The terminal takes the parent's encoding: a map that would arrive as other characters
    // than approved types nothing here.
    let parent_encoding = sessions.get(parent).map_err(failed)?.encoding;
    if let Some(map) = &defaults.keymap
        && !crate::approvals::sends_as_shown(map, parent_encoding)
    {
        defaults.keys = map.without_guarded().resolve();
    }
    let size = |v: u32| v.clamp(1, u16::MAX.into());
    let (reply, opened) = oneshot::channel();
    let request = TerminalRequest {
        command,
        cols: size(cols),
        rows: size(rows),
        reply,
    };
    sessions
        .send(parent, Command::Terminal(request))
        .map_err(failed)?;
    let (input, out, encoding) = opened.await.ok().and_then(Result::ok).ok_or_else(|| {
        failed(trs!(
            "Serwer nie otworzył terminala.",
            "The server did not open the terminal."
        ))
    })?;
    let session = Session {
        conn: Conn::Channel(input),
        out: Out::Ssh(out),
        ends_on_lock: false,
        window: None,
        rdp: false,
        swaps: Vec::new(),
        binary: false,
        clipboard: false,
        files: None,
        security_keys: None,
        encoding,
        keepalive: None,
        tunnels: None,
    };
    let (_, file_requests) = mpsc::unbounded_channel();
    let view = View::sink(output);
    let id = start(sessions, epoch, session, file_requests, view, closed).await?;
    Ok(Opened {
        terminal_type: Some(TERMINAL_TYPE.into()),
        ..opened_without_host(id, "addon", defaults)
    })
}

/// What the UI is told of a session that is no connect to a host of the file.
fn opened_without_host(
    id: u64,
    protocol: &'static str,
    defaults: crate::store::TerminalDefaults,
) -> Opened {
    Opened {
        id,
        protocol,
        keys: defaults.keys,
        look: defaults.look,
        udk: false,
        nrcs: None,
        answerback: None,
        legacy_ssh: false,
        old_openssh: None,
        via: Vec::new(),
        width: None,
        height: None,
        external: false,
        embed: None,
        terminal_type: None,
        screen: None,
        column_switch: false,
        auto_reconnect: false,
        login_commands: None,
        bell: defaults.bell,
        copy_on_select: defaults.copy_on_select,
        right_click_paste: defaults.right_click_paste,
        auto_log: false,
        drives: false,
        rdp_speed: None,
        rdp_scaling: None,
        password_used: Vec::new(),
        connected_at: crate::file::now(),
        cert_valid_until: None,
    }
}

/// A Proxmox console as a session ([`console::proxmox_console`]). `epoch`: as before the
/// connect. A lock ends it.
pub(crate) async fn start_console(
    sessions: &Sessions,
    epoch: u64,
    console: console::Console,
    defaults: crate::store::TerminalDefaults,
    output: Channel<InvokeResponseBody>,
    closed: Channel<String>,
) -> Result<Opened, String> {
    let (protocol, conn, out, size, keepalive) = match console {
        console::Console::Vnc(c) => (
            "vnc",
            Conn::Vnc(c.commands),
            Out::Vnc(c.output, None),
            Some(c.size),
            None,
        ),
        console::Console::Terminal(input, out) => (
            "proxmox",
            Conn::Console(input),
            Out::Console(out),
            None,
            Some(console::PING),
        ),
    };
    let session = Session {
        conn,
        out,
        ends_on_lock: true,
        window: None,
        rdp: false,
        swaps: Vec::new(),
        binary: size.is_some(),
        clipboard: false,
        files: None,
        security_keys: None,
        encoding: codec::Charset::UTF8,
        keepalive,
        tunnels: None,
    };
    let (_, file_requests) = mpsc::unbounded_channel();
    let view = View::sink(output);
    let id = match start(sessions, epoch, session, file_requests, view, closed).await {
        Ok(id) => id,
        Err(OpenError::Failed { message }) => return Err(message),
        Err(_) => return Err(dropped().into()),
    };
    Ok(Opened {
        width: size.map(|s| s.0),
        height: size.map(|s| s.1),
        terminal_type: size.is_none().then(|| TERMINAL_TYPE.into()),
        ..opened_without_host(id, protocol, defaults)
    })
}

/// Registers a connect in progress; removed again however the connect ends.
pub(crate) struct Pending<'a> {
    sessions: &'a Sessions,
    attempt: u64,
}

impl<'a> Pending<'a> {
    pub(crate) fn new(sessions: &'a Sessions, attempt: u64, cancel: oneshot::Sender<()>) -> Self {
        let mut map = sessions
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // At most a few hundred connects at once; more is a broken or hostile UI.
        if map.len() < 256 {
            map.insert(attempt, cancel);
        }
        Pending { sessions, attempt }
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.sessions
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.attempt);
    }
}

/// Abandons a connect in progress (the user pressed "Przerwij" or closed the tab).
#[tauri::command]
pub fn session_cancel(sessions: State<'_, Sessions>, attempt: u64) {
    let cancel = sessions
        .pending
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&attempt);
    if let Some(cancel) = cancel {
        let _ = cancel.send(());
    }
}

#[allow(clippy::too_many_arguments)]
async fn open(
    store: &Store,
    // The host as it is in the file now, for a reconnect later.
    current: Current,
    sessions: &Sessions,
    // The app window, for Windows' own client in the tab.
    window: &crate::embed::Host,
    host: Uuid,
    trust: HashMap<Uuid, String>,
    passwords: HashMap<Uuid, String>,
    // Passphrases of encrypted SSH key files, per host; used for this connect only.
    passphrases: Option<HashMap<Uuid, String>>,
    // User names typed for hosts that have none set; used for this connect only.
    users: Option<HashMap<Uuid, String>>,
    // The answer to `ConfirmRun`.
    approve: Option<String>,
    // Columns and rows (RDP: pixels), and for RDP the scale factor in percent (default 100).
    (cols, rows, scale): (u32, u32, Option<u32>),
    multimon: bool,
    output: Channel<InvokeResponseBody>,
    closed: Channel<String>,
    ask: Channel<LoginQuestion>,
) -> Result<Opened, OpenError> {
    let mut passwords: HashMap<Uuid, Zeroizing<String>> = passwords
        .into_iter()
        .map(|(k, v)| (k, Zeroizing::new(v)))
        .collect();
    let mut passphrases: HashMap<Uuid, Zeroizing<String>> = passphrases
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| (k, Zeroizing::new(v)))
        .collect();
    let epoch = sessions.epoch.load(Ordering::Acquire);
    let mut conn = store.connection(host).map_err(failed)?;
    // Addresses from a synced file are untrusted: checked again before they reach a
    // connect, a tunnel request or a pinned-key line.
    if let Some(h) = conn
        .hops
        .iter()
        .find(|h| model::check_address(&h.address) != Ok(h.address.as_str()))
    {
        return Err(failed(tr!(
            "„{}”: nieprawidłowy adres hosta.",
            "“{}”: invalid host address.",
            h.name
        )));
    }
    let names: Vec<String> = conn.hops.iter().map(|h| h.name.clone()).collect();
    let addresses: Vec<String> = conn
        .hops
        .iter()
        .map(|h| address_port(&h.address, h.port))
        .collect();
    // Before any user name is asked for one that could not be used anyway.
    if let Some(b) = conn.hops[..conn.hops.len().saturating_sub(1)]
        .iter()
        .find(|b| b.protocol != Protocol::Ssh)
    {
        return Err(failed(tr!(
            "Bastion „{}” musi używać SSH.",
            "Jump host “{}” must use SSH.",
            b.name
        )));
    }
    // Before anything of `conn` is used: what is not approved is not in it any more.
    gate(
        &sessions.approved,
        host,
        &mut conn,
        cfg!(windows),
        approve.as_deref(),
    )?;
    let extras = windows_extras(&conn);
    let ids = conn.ids;
    let mut hops = conn.hops;
    fill_users(&mut hops, &ids, users.unwrap_or_default(), conn.rdp_backend)?;
    let chosen = crate::file::Config::load(&store.data).ssh_default_key;
    let mut own_keys = default_keys(sessions.home(), chosen.as_deref(), &hops, &ids, &passwords)?;
    let mut target = hops
        .pop()
        .ok_or_else(|| failed(trs!("Host nie istnieje.", "The host does not exist.")))?;
    let terminal = matches!(target.protocol, Protocol::Ssh | Protocol::Telnet);
    // A fixed or locked screen is the size from the start, whatever the window is; with
    // "maximised" the window decides (the UI sends the size it shows).
    let screen = terminal.then(|| screen_size(conn.screen)).flatten();
    let (cols, rows) = screen
        .as_ref()
        .filter(|s| s.mode != "maximised")
        .map_or((cols, rows), |s| (s.cols.into(), s.rows.into()));
    let terminal_type = match (&conn.terminal_type, target.protocol) {
        (Some(t), Protocol::Telnet) => t.to_ascii_uppercase(),
        (Some(t), _) => t.clone(),
        (None, Protocol::Telnet) => telnet::DEFAULT_TERMINAL_TYPE.to_string(),
        (None, _) => ssh::DEFAULT_TERM.to_string(),
    };
    let rdp_trust = trust.get(&host).cloned();
    let legacy_ssh = hops.iter().any(|h| h.legacy_ssh)
        || (target.protocol == Protocol::Ssh && target.legacy_ssh);
    let via: Vec<String> = hops.iter().map(|h| h.name.clone()).collect();
    let users_on_the_way = hops.iter().chain(std::iter::once(&target));
    let asked_by = users_on_the_way
        .zip(names.iter().zip(&addresses))
        .map(|(hop, (name, address))| {
            // Not `approvals::shown`: that doubles the backslash of `DOMAIN\user`.
            let user = hop.user.as_deref().map(|u| {
                let u: String = u.chars().filter(|&c| !model::invisible_char(c)).collect();
                format!("{u}@")
            });
            (name.clone(), user.unwrap_or_default() + address)
        })
        .collect();
    let mut chain = Vec::new();
    for (hop, id) in hops.into_iter().zip(&ids) {
        chain.push(ssh_hop(
            hop,
            passwords.remove(id),
            trust.get(id).cloned(),
            passphrases.remove(id),
            own_keys.remove(id),
        )?);
    }
    let login_commands = conn.login_commands.clone();
    let forwards = conn
        .ssh_forwards
        .as_deref()
        .and_then(|f| model::parse_forwards(f).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|f| ssh::Forward {
            remote: f.remote,
            bind: f.bind,
            bind_port: f.bind_port,
            target: f.target,
        })
        .collect();
    let opts = ssh::Options {
        known_hosts: sessions.known_hosts.clone(),
        use_agent: true,
        cols,
        rows,
        term: terminal_type.clone(),
        keepalive: keepalive(conn.keepalive),
        timeout: Duration::from_secs(conn.connect_timeout.into()),
        compression: conn.ssh_compression,
        forwards,
        ask: Some(asker(sessions, ask, asked_by)),
    };
    let hop_error = |e: ssh::HopError| hop_error(e, &names, &addresses, &ids);

    let protocol = target.protocol;
    let mut desktop = None;
    let external = protocol == Protocol::Rdp && conn.rdp_backend == RdpBackend::System;
    let embedded = protocol == Protocol::Rdp && conn.rdp_backend == RdpBackend::Embedded;
    let mut embed = None;
    // mstsc's own window (see `Session::window`).
    let mut own_window = None;
    // Folders the built-in client shares.
    let mut shared = Vec::new();
    // Files through the RDP clipboard and answers of a security key: requests from the output
    // side to the RDP process.
    let (file_tx, file_requests) = mpsc::unbounded_channel();
    let view = View::sink(output);
    let security_keys = {
        let view = Arc::clone(&view);
        // The RDP process is not trusted to keep to the host's setting.
        let (on, unlocked) = (conn.rdp_security_keys, store.is_unlocked());
        crate::security_key::SecurityKeys::new(
            target.name.clone(),
            file_tx.clone(),
            move |prompt| {
                let message = rdp::frame(rdp::SECURITY_KEY, 0, 0, 0, 0, prompt);
                let lost = {
                    let mut view = view_of(&view);
                    view.remember(&message);
                    view.send(message)
                };
                if let Sent::Lost(Some(own)) = lost {
                    own(Win::Close);
                }
            },
            move || on && unlocked(),
        )
    };
    let mut rdp_files = crate::rdp_files::RdpFiles::new(file_tx);
    // Nothing the process says about files counts for a host with the clipboard off.
    rdp_files.no_remote = !conn.rdp_clipboard;
    let rdp_files = Arc::new(rdp_files);
    // Per hop in `ids` order: the server accepted our password (see `Opened::password_used`).
    let mut used = Vec::new();
    let mut old_openssh = None;
    let mut cert_valid_until = None;
    let (conn_w, out) = match protocol {
        Protocol::Rdp if external => {
            let password = passwords.remove(&host).or(target.password.take());
            let shares = (conn.rdp_clipboard, multimon);
            let (conn_w, out, window) =
                open_mstsc(&target, password, (cols, rows), shares, extras)?;
            own_window = Some(window);
            (conn_w, out)
        }
        Protocol::Rdp if embedded => {
            let password = passwords.remove(&host).or(target.password.take());
            let size = (cols, rows, scale.unwrap_or(100));
            let (handle, conn_w, out) = open_embedded(
                window,
                &target,
                password,
                size,
                conn.rdp_clipboard,
                (conn.keepalive, extras),
            )
            .await?;
            embed = Some(handle);
            (conn_w, out)
        }
        Protocol::Rdp => {
            let password = passwords.remove(&host).or(target.password.take());
            // The list the gate asked about, not the settings read anew.
            if conn.rdp_drives {
                for folder in &conn.rdp_folders {
                    let real = crate::shared_folders::check(store, Path::new(&folder.path))
                        .map_err(failed)?;
                    // A link put in the folder's place since it was picked and approved.
                    if real.to_str() != Some(folder.path.as_str()) {
                        return Err(failed(tr!(
                            "Folder „{}” prowadzi teraz gdzie indziej: wybierz go jeszcze raz.",
                            "The folder “{}” now leads elsewhere: pick it again.",
                            folder.path
                        )));
                    }
                }
                shared = crate::shared_folders::named(&conn.rdp_folders);
            }
            let rdp = Rdp {
                host,
                password,
                trust: rdp_trust,
                size: (cols, rows, scale),
                clipboard: conn.rdp_clipboard,
                keepalive: conn.keepalive,
                timeout: conn.connect_timeout,
                colors: conn.rdp_colors,
                speed: conn.rdp_speed,
                // Only "play here" reaches the built-in client; "on the server" it cannot ask for.
                sound: conn.rdp_sound == model::RdpSound::Local,
                smart_cards: extras.smart_cards,
                // Windows lets only its own WebAuthn service talk to these keys; its own client
                // passes them.
                security_keys: conn.rdp_security_keys,
                without_nla: conn.rdp_without_nla,
                drives: shared.clone(),
                // Only CUPS here: the built-in client on Windows shares no printer.
                printers: if conn.rdp_printers && !cfg!(windows) {
                    rdp::printers().await
                } else {
                    Vec::new()
                },
                write_limit: crate::file::Config::load(&store.data).rdp_limits().total,
            };
            let then = RdpHost::of(&store.connection(host).map_err(failed)?);
            let current = current.clone();
            let unchanged: Unchanged = Box::new(move |user, password| {
                matches!(
                    (&then, current(host)),
                    (Some(then), Some(now)) if now.still(then, user, password)
                )
            });
            let (conn_w, out, size) = open_rdp(
                sessions,
                target,
                rdp,
                &view,
                (&rdp_files, &security_keys),
                unchanged,
            )
            .await?;
            desktop = Some(size);
            // With NLA the server checked the password before the desktop came; without it the
            // desktop may come first (KRdp checks after), so it does not count as checked.
            // shortcut: also not counted when such a host's server does use NLA; report it from
            // the RDP process if that matters.
            used = vec![!conn.rdp_without_nla];
            (conn_w, out)
        }
        Protocol::Ssh => {
            chain.push(ssh_hop(
                target,
                passwords.remove(&host),
                trust.get(&host).cloned(),
                passphrases.remove(&host),
                own_keys.remove(&host),
            )?);
            let s = ssh::connect(&chain, &opts).await.map_err(hop_error)?;
            used = s.password_used;
            old_openssh = s.old_openssh;
            cert_valid_until = s.cert_valid_until;
            (Conn::Ssh(s.input), Out::Ssh(s.output))
        }
        Protocol::Vnc => {
            let password = passwords.remove(&host).or(target.password.take());
            let (conn_w, out, accepted, size) =
                open_vnc(host, &target, password, &chain, &opts, &hop_error).await?;
            desktop = Some(size);
            used = accepted;
            (conn_w, out)
        }
        Protocol::Telnet => {
            let (conn_w, out, bastions_used) = open_telnet(
                &target,
                &chain,
                &opts,
                (cols, rows),
                &terminal_type,
                &hop_error,
            )
            .await?;
            used = bastions_used;
            (conn_w, out)
        }
    };
    let password_used = checked_hosts(&ids, &used);
    // The session is up: a note about it names this time.
    let connected_at = crate::file::now();

    let session = Session {
        files: matches!(out, Out::Rdp(..)).then(|| Arc::clone(&rdp_files)),
        security_keys: matches!(out, Out::Rdp(..)).then(|| Arc::clone(&security_keys)),
        tunnels: match &conn_w {
            Conn::Ssh(input) => Some(input.tunnels())
                .filter(|t| !t.list().is_empty())
                .zip(names.last())
                .map(|(t, name)| (name.clone(), t)),
            _ => None,
        },
        conn: conn_w,
        out,
        ends_on_lock: (external || embedded) && ends_on_lock(&extras),
        window: own_window,
        rdp: protocol == Protocol::Rdp && !external && !embedded,
        swaps: keygrab::swaps(conn.keys.rdp.iter().map(|r| (&*r.from, &*r.to))),
        binary: matches!(protocol, Protocol::Rdp | Protocol::Vnc),
        clipboard: conn.rdp_clipboard,
        encoding: conn.encoding,
        // Only Telnet sends its own keepalives (SSH has them in its options).
        keepalive: (protocol == Protocol::Telnet)
            .then(|| keepalive(conn.keepalive))
            .flatten(),
    };
    if session.rdp {
        view_of(&view).info = serde_json::json!({
            "title": names.last(),
            "rdp": &conn.keys.rdp,
            "rdpSpeed": conn.rdp_speed,
            "host": host,
            "drives": !shared.is_empty(),
        });
    }
    let id = start(sessions, epoch, session, file_requests, view, closed).await?;
    if !shared.is_empty() {
        sessions
            .sharing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, (host, shared.clone()));
        // Changed while we were connecting: the change saves first and then looks here.
        sessions.stop_sharing(host, &crate::file::Config::load(&store.data).folders(host));
    }
    Ok(Opened {
        id,
        protocol: match protocol {
            Protocol::Ssh => "ssh",
            Protocol::Telnet => "telnet",
            Protocol::Rdp => "rdp",
            Protocol::Vnc => "vnc",
        },
        keys: conn.keys,
        look: conn.look,
        udk: conn.udk,
        nrcs: conn.nrcs,
        answerback: conn.answerback,
        legacy_ssh,
        old_openssh,
        via,
        width: desktop.map(|d| d.0),
        height: desktop.map(|d| d.1),
        external,
        embed,
        terminal_type: terminal.then_some(terminal_type),
        screen,
        column_switch: terminal && conn.column_switch,
        // Windows' own clients (window and embedded) end with no such code yet.
        auto_reconnect: (terminal || (protocol == Protocol::Rdp && !external && !embedded))
            && conn.auto_reconnect,
        login_commands,
        bell: conn.bell,
        copy_on_select: conn.copy_on_select,
        right_click_paste: conn.right_click_paste,
        auto_log: terminal && conn.auto_log,
        drives: (external || embed.is_some()) && extras.drives || !shared.is_empty(),
        rdp_speed: (protocol == Protocol::Rdp && !external && !embedded).then_some(conn.rdp_speed),
        rdp_scaling: (protocol == Protocol::Rdp)
            .then(|| crate::file::Config::load(&store.data).rdp_scaling(host))
            .flatten(),
        password_used,
        connected_at,
        cert_valid_until,
    })
}

/// VNC, directly or through bastions (an SSH tunnel). `connect_timeout` covers all of it.
/// The last two: per hop in `ids` order, whether its password was accepted, and the size of
/// the desktop.
async fn open_vnc(
    host: Uuid,
    target: &Hop,
    password: Option<Zeroizing<String>>,
    chain: &[ssh::Hop],
    opts: &ssh::Options,
    hop_error: &(dyn Fn(ssh::HopError) -> OpenError + Sync),
) -> Result<(Conn, Out, Vec<bool>, (u16, u16)), OpenError> {
    let name = &target.name;
    let said = |m: String| failed(tr!("„{name}”: {m}", "“{name}”: {m}"));
    let user = target.user.as_deref();
    let refused = |e| match e {
        crate::vnc::Error::Auth { tried } => OpenError::AuthFailed {
            host: name.clone(),
            host_id: host,
            tried_password: tried,
            note: None,
        },
        crate::vnc::Error::NeedUser => OpenError::NeedUser {
            host: name.clone(),
            host_id: host,
            address: Some(address_port(&target.address, target.port)),
        },
        crate::vnc::Error::Failed(m) => {
            crate::diagnostics::record_os("vnc.failed", &m);
            said(m)
        }
    };
    let late = |_| {
        crate::diagnostics::record("vnc.timeout");
        said(
            trs!(
                "Przekroczono czas łączenia VNC.",
                "VNC connection timed out."
            )
            .into(),
        )
    };
    let (c, mut used) = if chain.is_empty() {
        let connecting = async {
            let stream = tcp::connect(&target.address, target.port)
                .await
                .map_err(|e| {
                    crate::diagnostics::record_os("vnc.network", &e.to_string());
                    said(e.to_string())
                })?;
            tcp::tune(&stream, opts.keepalive);
            crate::vnc::connect(stream, user, password, ())
                .await
                .map_err(refused)
        };
        let c = tokio::time::timeout(opts.timeout, connecting)
            .await
            .map_err(late)??;
        (c, Vec::new())
    } else {
        // The tunnel times each of its own steps, and not the user's answers to its questions.
        let (stream, keep) = ssh::tunnel(chain, &target.address, target.port, opts)
            .await
            .map_err(hop_error)?;
        let used = keep.password_used.clone();
        let connecting = crate::vnc::connect(stream, user, password, keep);
        let c = tokio::time::timeout(opts.timeout, connecting)
            .await
            .map_err(late)?
            .map_err(refused)?;
        (c, used)
    };
    used.push(c.password_used);
    Ok((
        Conn::Vnc(c.commands),
        Out::Vnc(c.output, None),
        used,
        c.size,
    ))
}

/// The hosts (in `ids` order, bastions first) whose password the server accepted; `used` may
/// be shorter (Telnet: bastions only).
fn checked_hosts(ids: &[Uuid], used: &[bool]) -> Vec<Uuid> {
    ids.iter()
        .zip(used)
        .filter_map(|(id, &u)| u.then_some(*id))
        .collect()
}

/// Hosts without a user name: the one typed for this connect, else ask (bastions too).
fn fill_users(
    hops: &mut [Hop],
    ids: &[Uuid],
    mut users: HashMap<Uuid, String>,
    rdp_backend: RdpBackend,
) -> Result<(), OpenError> {
    let last = hops.len().saturating_sub(1);
    for (i, (hop, id)) in hops.iter_mut().zip(ids).enumerate() {
        // Bastions are SSH (checked before).
        let needs_user = hop.protocol == Protocol::Ssh
            || (i == last && hop.protocol == Protocol::Rdp && rdp_backend == RdpBackend::Builtin);
        // VNC asks only when the server wants one; the one then typed is used.
        let typed = i == last && hop.protocol == Protocol::Vnc && users.contains_key(id);
        if !(needs_user || typed) || hop.user.is_some() {
            continue;
        }
        match users.remove(id).map(|u| u.trim().to_string()) {
            Some(u)
                if !u.is_empty()
                    && u.chars().count() <= 256
                    && !u.chars().any(char::is_control) =>
            {
                hop.user = Some(u);
                // A name typed now never takes the saved password with it.
                if typed {
                    hop.password = None;
                }
            }
            _ => {
                return Err(OpenError::NeedUser {
                    host: hop.name.clone(),
                    host_id: *id,
                    address: (hop.protocol == Protocol::Vnc)
                        .then(|| address_port(&hop.address, hop.port)),
                });
            }
        }
    }
    Ok(())
}

fn screen_size(screen: Screen) -> Option<ScreenSize> {
    let (cols, rows, mode) = match screen {
        Screen::Fit => return None,
        Screen::Fixed { cols, rows } => (cols, rows, "fixed"),
        Screen::Maximised { cols, rows } => (cols, rows, "maximised"),
        Screen::Locked { cols, rows } => (cols, rows, "locked"),
    };
    Some(ScreenSize { cols, rows, mode })
}

/// An SSH failure at hop `e.hop` (bastions first, then the host) as the UI shows it.
pub(crate) fn hop_error(
    e: ssh::HopError,
    names: &[String],
    addresses: &[String],
    ids: &[Uuid],
) -> OpenError {
    let (name, id) = (names[e.hop].clone(), ids[e.hop]);
    log_ssh(&e.error);
    match e.error {
        ssh::Error::UnknownHostKey {
            fingerprint,
            key_type,
            other_key,
        } => OpenError::UnknownHostKey {
            other_key,
            host: name,
            host_id: id,
            fingerprint,
            key_type,
            address: addresses[e.hop].clone(),
        },
        ssh::Error::HostKeyChanged {
            fingerprint,
            line,
            user_file,
        } => OpenError::HostKeyChanged {
            host: name,
            fingerprint,
            line,
            user_file,
        },
        ssh::Error::AuthFailed {
            tried_password,
            note,
        } => OpenError::AuthFailed {
            host: name,
            host_id: id,
            tried_password,
            note,
        },
        ssh::Error::KeyPassphrase { wrong } => OpenError::KeyPassphrase {
            host: name,
            host_id: id,
            wrong,
        },
        ssh::Error::KeyFile(m) => failed(tr!("„{name}”: klucz SSH: {m}", "“{name}”: SSH key: {m}")),
        ssh::Error::Kerberos(m) => failed(format!("„{name}”: {m}")),
        ssh::Error::Cancelled => OpenError::Cancelled,
        ssh::Error::Refused => failed(tr!(
            "„{name}”: serwer odrzucił logowanie",
            "“{name}”: the server refused the sign-in"
        )),
        ssh::Error::Network(m) => failed(tr!(
            "„{name}”: nie można połączyć: {m}",
            "“{name}”: cannot connect: {m}"
        )),
        ssh::Error::Protocol(m) => {
            failed(tr!("„{name}”: błąd SSH: {m}", "“{name}”: SSH error: {m}"))
        }
    }
}

/// The kind of a failure for the diagnostics log; a question to the user is not one.
fn log_ssh(error: &ssh::Error) {
    use crate::diagnostics::{record, record_os};
    match error {
        ssh::Error::Network(m) => record_os("ssh.network", m),
        ssh::Error::Protocol(m) => record_os("ssh.protocol", m),
        ssh::Error::KeyFile(_) => record("ssh.key-file"),
        ssh::Error::Kerberos(_) => record("ssh.kerberos"),
        ssh::Error::Refused => record("ssh.refused"),
        ssh::Error::HostKeyChanged { .. } => record("ssh.host-key-changed"),
        ssh::Error::AuthFailed {
            tried_password: true,
            ..
        } => record("ssh.auth"),
        _ => {}
    }
}

/// `host:port` as the user would type it; IPv6 in brackets.
fn address_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// `DOMAIN\user` as Windows writes it: the domain (if any) and the user.
fn split_domain(user: &str) -> (Option<&str>, &str) {
    match user.split_once('\\') {
        Some((d, u)) => (Some(d), u),
        None => (None, user),
    }
}

/// An RDP desktop side from the window size (pixels), within what servers accept.
fn desktop_side(pixels: u32) -> u16 {
    pixels.clamp(200, 8192) as u16
}

fn open_mstsc(
    target: &Hop,
    password: Option<Zeroizing<String>>,
    (cols, rows): (u32, u32),
    (clipboard, multimon): (bool, bool),
    extras: mstsc::Extras,
) -> Result<(Conn, Out, watch::Sender<bool>), OpenError> {
    if !mstsc::supported() {
        return Err(failed(trs!(
            "Systemowy klient RDP (mstsc) jest dostępny tylko na Windows. \
                 Wybierz w ustawieniach hosta klienta wbudowanego.",
            "The system RDP client (mstsc) is only available on Windows. \
                 Choose the built-in client in the host's settings."
        )));
    }
    let user = target.user.clone().unwrap_or_default();
    let (domain, username) = split_domain(&user);
    let launch = mstsc::Launch {
        host: &target.address,
        port: target.port,
        username,
        domain,
        password: password.as_deref().map(String::as_str),
        width: desktop_side(cols),
        height: desktop_side(rows),
        clipboard,
        multimon,
        extras,
    };
    let (kill, exited, window) = rdp::start_mstsc(&launch).map_err(failed)?;
    Ok((
        Conn::External(Some(kill)),
        Out::External(exited, None),
        window,
    ))
}

/// Windows' own client drawn in the tab (`mstsc::embed`); returns its handle.
async fn open_embedded(
    window: &crate::embed::Host,
    target: &Hop,
    password: Option<Zeroizing<String>>,
    (width, height, scale): (u32, u32, u32),
    clipboard: bool,
    (keepalive, extras): (u32, mstsc::Extras),
) -> Result<(u64, Conn, Out), OpenError> {
    let user = target.user.clone().unwrap_or_default();
    let (domain, username) = split_domain(&user);
    // Without a password of its own the control must not pick up one left for mstsc: it is
    // kept by host name alone, so it may be for another server on another port.
    if password.is_none() {
        mstsc::forget_credential(&target.address);
    }
    let settings = mstsc::embed::Settings {
        host: target.address.clone(),
        port: target.port,
        username: username.to_string(),
        domain: domain.map(str::to_string),
        password,
        width,
        height,
        scale,
        clipboard,
        keepalive,
        extras,
    };
    let (handle, kill, ended) = crate::embed::open(window, settings).await.map_err(failed)?;
    Ok((
        handle,
        Conn::External(Some(kill)),
        Out::External(ended, None),
    ))
}

/// What the built-in RDP client needs besides the host.
struct Rdp {
    host: Uuid,
    password: Option<Zeroizing<String>>,
    /// The certificate the user agreed to trust for this connect.
    trust: Option<String>,
    size: (u32, u32, Option<u32>),
    clipboard: bool,
    keepalive: u32,
    timeout: u32,
    colors: u8,
    speed: model::RdpSpeed,
    sound: bool,
    smart_cards: bool,
    security_keys: bool,
    without_nla: bool,
    drives: Vec<rdp_proto::SharedFolder>,
    printers: Vec<String>,
    write_limit: u64,
}

/// What a speed mode means to the built-in client. The colour depth stays the host's: 16 and
/// 24 bits lose the newer graphics channel and H.264.
fn quality(speed: model::RdpSpeed) -> rdp_proto::Quality {
    use model::RdpSpeed as S;
    rdp_proto::Quality {
        performance_flags: speed.flags(),
        frame_ms: match speed {
            S::Lan => 0,
            S::Broadband => 50,
            S::Modem => 125,
        },
        low_sound: speed == S::Modem,
    }
}

/// The built-in RDP client (always directly: RDP never goes through a bastion); also returns
/// the desktop size.
async fn open_rdp(
    sessions: &Sessions,
    target: Hop,
    rdp: Rdp,
    view: &Sink,
    (rdp_files, security_keys): (
        &Arc<crate::rdp_files::RdpFiles>,
        &Arc<crate::security_key::SecurityKeys>,
    ),
    // Whether the host may still be connected to as with this user name and password
    // (unlocked, not edited).
    unchanged: Unchanged,
) -> Result<(Conn, Out, (u16, u16)), OpenError> {
    let (host, (cols, rows, scale)) = (rdp.host, rdp.size);
    let target_name = target.name.clone();
    let user = target.user.clone().ok_or_else(|| {
        failed(tr!(
            "Ustaw nazwę użytkownika dla „{target_name}”.",
            "Set the user name for “{target_name}”."
        ))
    })?;
    let Some(password) = rdp.password else {
        return Err(OpenError::AuthFailed {
            host: target_name,
            host_id: host,
            tried_password: false,
            note: None,
        });
    };
    let (domain, username) = split_domain(&user);
    let (domain, username) = (domain.map(str::to_string), username.to_string());
    let trusted = rdp.trust;
    let known = sessions
        .rdp_certs
        .lookup(&target.address, target.port)
        .map_err(|e| {
            failed(tr!(
                "Nie można odczytać zapamiętanych kluczy RDP: {e}",
                "Cannot read the remembered RDP keys: {e}"
            ))
        })?;
    let used = (target.user.clone(), Some(password.clone()));
    let connect = rdp_proto::Connect {
        host: target.address.clone(),
        port: target.port,
        server_name: target.address.clone(),
        username,
        password: password.to_string(),
        domain,
        width: desktop_side(cols),
        height: desktop_side(rows),
        scale: scale.unwrap_or(100).clamp(100, 500),
        known_cert: known.as_ref().map(|k| k.1.clone()),
        trust_cert: trusted.clone(),
        clipboard: rdp.clipboard,
        keepalive: rdp.keepalive,
        connect_timeout: rdp.timeout,
        colors: rdp.colors,
        quality: quality(rdp.speed),
        sound: rdp.sound,
        smart_cards: rdp.smart_cards,
        security_keys: rdp.security_keys,
        without_nla: rdp.without_nla,
        drives: rdp.drives,
        printers: rdp.printers,
        write_limit: rdp.write_limit,
        kerberos: target.kerberos.as_ref().map(|k| {
            Box::new(rdp_proto::Kerberos {
                realm: k.realm.clone(),
                kdc: k.kdc.clone(),
                name: k.name.clone(),
                fallback: k.fallback,
            })
        }),
    };
    match rdp::open(connect)
        .await
        .inspect_err(|m| crate::diagnostics::record_os("rdp.process", m))
        .map_err(failed)?
    {
        Outcome::Connected {
            width,
            height,
            fingerprint,
            proc,
        } => {
            if known.is_none() {
                // The process only connects to the certificate the user accepted; anything
                // else from it is not written.
                if trusted.as_deref() != Some(fingerprint.as_str()) {
                    return Err(failed(trs!(
                        "Proces RDP zgłosił inny klucz serwera niż przyjęty.",
                        "The RDP process reported another server key than the accepted one."
                    )));
                }
                sessions
                    .rdp_certs
                    .learn(&target.address, target.port, &fingerprint)
                    .map_err(|e| {
                        failed(tr!(
                            "Nie udało się zapisać klucza serwera: {e}",
                            "Could not save the server key: {e}"
                        ))
                    })?;
            }
            // First message on the channel: the size, so frames that beat the
            // command's reply to the webview are drawn on a canvas of the right size.
            let size = rdp::frame(rdp::RESIZED, 0, 0, width, height, &[]);
            {
                let mut view = view_of(view);
                view.remember(&size);
                view.send(size);
            }
            let certs = KnownCerts(sessions.rdp_certs.0.clone());
            let (address, port) = (target.address.clone(), target.port);
            let requests = rdp_files.requests.clone();
            // A new connection sends the password again: only as long as nothing changed and
            // this certificate is still the trusted one.
            let check = Arc::new(move || {
                let trusted = matches!(
                    certs.lookup(&address, port),
                    Ok(Some((_, known))) if known == fingerprint
                );
                let _ = requests.send(rdp_proto::Request::Reconnect(
                    trusted && unchanged(&used.0, &used.1),
                ));
            });
            // Off the async threads: it reads a file and waits for the store lock.
            let reconnect = Box::new(move || {
                let check = Arc::clone(&check);
                drop(tauri::async_runtime::spawn_blocking(move || check()));
            });
            Ok((
                Conn::Rdp(proc.stdin, Box::new(proc.child)),
                Out::Rdp(
                    proc.stdout,
                    Arc::clone(rdp_files),
                    Arc::clone(security_keys),
                    None,
                    reconnect,
                ),
                (width, height),
            ))
        }
        Outcome::UnknownCert(fingerprint) => Err(OpenError::UnknownHostKey {
            other_key: false,
            host: target_name,
            host_id: host,
            fingerprint,
            key_type: trs!("Certyfikat", "Certificate").into(),
            address: address_port(&target.address, target.port),
        }),
        Outcome::ChangedCert(fingerprint) => {
            crate::diagnostics::record("rdp.cert-changed");
            Err(OpenError::HostKeyChanged {
                host: target_name,
                fingerprint,
                line: known.map_or(0, |k| k.0),
                user_file: false,
            })
        }
        Outcome::AuthFailed => {
            crate::diagnostics::record("rdp.auth");
            Err(OpenError::AuthFailed {
                host: target_name,
                host_id: host,
                tried_password: true,
                note: None,
            })
        }
        Outcome::Failed(m) => {
            crate::diagnostics::record_os("rdp.failed", &m);
            Err(failed(tr!("„{target_name}”: {m}", "“{target_name}”: {m}")))
        }
    }
}

/// Telnet, through bastions (an SSH tunnel) if any.
async fn open_telnet(
    target: &Hop,
    chain: &[ssh::Hop],
    opts: &ssh::Options,
    (cols, rows): (u32, u32),
    terminal_type: &str,
    hop_error: &(dyn Fn(ssh::HopError) -> OpenError + Sync),
) -> Result<(Conn, Out, Vec<bool>), OpenError> {
    let (cols, rows) = (
        cols.min(u16::MAX.into()) as u16,
        rows.min(u16::MAX.into()) as u16,
    );
    let (session, bastions) = if chain.is_empty() {
        let s = telnet::connect(
            &target.address,
            target.port,
            cols,
            rows,
            terminal_type,
            opts.keepalive,
            opts.timeout,
        )
        .await
        .map_err(|e| {
            crate::diagnostics::record_os("telnet.network", &e.to_string());
            failed(tr!("„{}”: {e}", "“{}”: {e}", target.name))
        })?;
        (s, None)
    } else {
        let (stream, keep) = ssh::tunnel(chain, &target.address, target.port, opts)
            .await
            .map_err(hop_error)?;
        (telnet::start(stream, cols, rows, terminal_type), Some(keep))
    };
    // Telnet itself logs in on the server's side: only bastions can have used a password.
    let used = bastions
        .as_ref()
        .map_or_else(Vec::new, |b| b.password_used.clone());
    Ok((
        Conn::Telnet(session.input, bastions),
        Out::Telnet(Box::new(session.output)),
        used,
    ))
}

/// A connected session, not yet started.
struct Session {
    conn: Conn,
    out: Out,
    /// Built-in RDP (see `Live`).
    rdp: bool,
    swaps: Vec<(u16, u16)>,
    /// RDP output: frames, not text to decode.
    binary: bool,
    clipboard: bool,
    /// A lock closes it: Windows' own client sharing this computer's smart cards, drives or
    /// printers, or a Proxmox console.
    ends_on_lock: bool,
    /// mstsc's own window: `true` while locked, to have it minimized.
    window: Option<watch::Sender<bool>>,
    files: Option<Arc<crate::rdp_files::RdpFiles>>,
    security_keys: Option<Arc<crate::security_key::SecurityKeys>>,
    encoding: codec::Charset,
    /// Telnet: IAC NOP this often (`None`: off).
    keepalive: Option<Duration>,
    /// SSH with forwarding rules: the host's name and what the rules are doing.
    tunnels: Option<(String, Arc<ssh::Tunnels>)>,
}

/// Puts the connected session in the map (unless the file was locked meanwhile) and starts
/// its writer and output tasks; returns its id.
async fn start(
    sessions: &Sessions,
    epoch: u64,
    new: Session,
    mut file_requests: mpsc::UnboundedReceiver<rdp_proto::Request>,
    view: Sink,
    closed: Channel<String>,
) -> Result<u64, OpenError> {
    let (mut conn_w, mut out) = (new.conn, new.out);
    let id = sessions.next_id.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::channel(MAX_QUEUED);
    let (stop_tx, mut stop) = oneshot::channel::<()>();
    let log: Arc<Mutex<Option<Logger>>> = Arc::default();
    let flow = Arc::new(Flow {
        unacked: AtomicUsize::new(0),
        acked: Notify::new(),
        stuck: AtomicBool::new(false),
    });
    let clipboard = new.clipboard;
    let windows_client = matches!(conn_w, Conn::External(_));
    {
        let mut live = lock(&sessions.live);
        // Locked while we were connecting: the session must not outlive the lock.
        if sessions.epoch.load(Ordering::Acquire) != epoch {
            drop(live);
            conn_w.close().await;
            return Err(failed(trs!(
                "Plik z hostami został zablokowany w trakcie łączenia.",
                "The hosts file was locked while connecting."
            )));
        }
        live.insert(
            id,
            Arc::new(Live {
                commands: tx,
                encoding: new.encoding,
                _stop: stop_tx,
                flow: flow.clone(),
                rdp: new.rdp,
                binary: new.binary,
                swaps: new.swaps,
                clipboard,
                files: new.files,
                security_keys: new.security_keys.clone(),
                log: log.clone(),
                windows_client,
                ends_on_lock: new.ends_on_lock,
                window: new.window,
                view: Arc::clone(&view),
                tunnels: new.tunnels,
                sftp: Arc::new(match conn_w {
                    Conn::Ssh(_) => crate::sftp::Slot::ssh(new.encoding),
                    _ => crate::sftp::Slot::default(),
                }),
            }),
        );
    }

    let (ended_tx, mut ended) = watch::channel(false);
    let encoding = new.encoding;
    let shown = Arc::clone(&view);
    tauri::async_runtime::spawn(async move {
        // Ends when the map entry (the only sender) is dropped, or on a write error. Requests
        // about clipboard files come on their own channel and never keep the session open.
        let mut keepalive = new.keepalive.map(|every| {
            let mut t = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
            t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            t
        });
        loop {
            let command = tokio::select! {
                c = rx.recv() => match c { Some(c) => c, None => break },
                Some(r) = file_requests.recv() => Command::Request(r),
                _ = async {
                    match keepalive.as_mut() {
                        Some(t) => { t.tick().await; }
                        None => std::future::pending::<()>().await,
                    }
                } => Command::Keepalive,
                _ = &mut stop => break,
            };
            let done = tokio::select! {
                ok = conn_w.apply(command, encoding) => !ok,
                _ = &mut stop => true,
            };
            if done {
                break;
            }
        }
        // The session is over: so is its own window, before the goodbye (which may take long).
        let own = view_of(&shown).window.clone();
        if let Some(own) = own {
            own(Win::Close);
        }
        // A server that takes nothing would hold a polite goodbye forever.
        let _ = tokio::time::timeout(Duration::from_secs(5), conn_w.close()).await;
        let _ = ended_tx.send(true);
    });

    // RDP frames are binary; only terminals are decoded.
    let mut decoder = Decoder::new(if new.binary {
        codec::Charset::UTF8
    } else {
        encoding
    });
    let map = sessions.live.clone();
    let target = sessions.grab_target.clone();
    // Server clipboard text reaches the local clipboard only from the focused session, and
    // never from a host with the clipboard off.
    let seen: Focused =
        Arc::new(move || *target.lock().unwrap_or_else(PoisonError::into_inner) == Some(id));
    let in_front = Arc::clone(&seen);
    let focused: Focused = Arc::new(move || clipboard && in_front());
    tauri::async_runtime::spawn(async move {
        let reason: Cow<'static, str> = 'session: loop {
            let chunk = tokio::select! {
                chunk = out.next(&focused, &seen) => chunk,
                _ = ended.changed() => break 'session trs!("Sesja zamknięta.", "Session closed.").into(),
            };
            let Some(chunk) = chunk else {
                break out.reason().map_or(
                    trs!("Połączenie zakończone.", "Connection ended.").into(),
                    Cow::Owned,
                );
            };
            let text = decoder.decode(chunk);
            let n = text.len();
            {
                let mut l = log.lock().unwrap_or_else(PoisonError::into_inner);
                if l.as_mut().is_some_and(|l| !l.write(&text)) {
                    *l = None;
                }
            }
            let lost = {
                // Held over the count: a change of receiver resets it under the same lock.
                let mut view = view_of(&view);
                if new.binary {
                    view.remember(&text);
                }
                let sent = view.send(text);
                if let Sent::Ok(bytes) = sent {
                    // Terminals acknowledge what was decoded, desktops the frames' bytes.
                    let n = if new.binary { bytes } else { n };
                    flow.unacked.fetch_add(n, Ordering::AcqRel);
                }
                sent
            };
            match lost {
                Sent::Ok(_) | Sent::Lost(None) => {}
                // Its end brings the picture back to the tab.
                Sent::Lost(Some(own)) => own(Win::Close),
                Sent::Dead => {
                    break trs!(
                        "Okno sesji zostało zamknięte.",
                        "The session window was closed."
                    )
                    .into();
                }
            }
            while flow.unacked.load(Ordering::Acquire) > MAX_UNACKED {
                tokio::select! {
                    _ = flow.acked.notified() => {}
                    _ = ended.changed() => break 'session trs!("Sesja zamknięta.", "Session closed.").into(),
                }
            }
        };
        // Dropping the entry (if still there) also stops the writer and closes the connection.
        let closed_here = lock(&map).remove(&id).is_none();
        // A window made while the writer was saying goodbye.
        let own = view_of(&view).window.clone();
        if let Some(own) = own {
            own(Win::Close);
        }
        if let Some(keys) = &new.security_keys {
            keys.cancel();
        }
        let reason = if flow.stuck.load(Ordering::Acquire) {
            stuck().into()
        } else {
            reason
        };
        if !closed_here && reason.starts_with(DROPPED_CODE) {
            crate::diagnostics::record("session.dropped");
        }
        let _ = closed.send(end_reason(reason.into_owned(), closed_here));
    });
    Ok(id)
}

/// Where a log picked as `path` really goes (symbolic links resolved), unless that would
/// replace something of ours: anything in the app data directory (backups, last-seen
/// copies, known hosts, config), the vault file or a file named like it next to it
/// (sync-client copies, temporary files).
fn log_target(path: &Path, data: &Path, vault: &Path) -> Option<PathBuf> {
    let resolve = |p: &Path| {
        std::fs::canonicalize(p).ok().or_else(|| {
            let parent = std::fs::canonicalize(p.parent()?).ok()?;
            Some(parent.join(p.file_name()?))
        })
    };
    let target = resolve(path)?;
    if std::fs::canonicalize(data).is_ok_and(|d| target.starts_with(d)) {
        return None;
    }
    if let Some(v) = resolve(vault) {
        let stem = v.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        let name = target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let hidden = name.strip_prefix('.').unwrap_or(name);
        if target.parent() == v.parent() && !stem.is_empty() && hidden.starts_with(stem) {
            return None;
        }
    }
    Some(target)
}

#[cfg(test)]
mod approval_tests {
    use super::{ConfirmRun, OpenError, Uuid, gate, gate_local, key_path};
    use crate::approvals::Approved;
    use crate::store::{Connection, connection_in};
    use model::{Action, Binding, Button, Document, KeyMap, KeyMapDef, Node, Protocol};

    fn approved(dir: &tempfile::TempDir) -> Approved {
        Approved::new(dir.path().join("approvals"))
    }

    fn add(doc: &mut Document, name: &str, address: &str, protocol: Protocol) -> Uuid {
        let mut n = Node::host(name, address);
        n.settings.protocol = Some(protocol);
        let id = n.id;
        doc.add(None, n).unwrap();
        id
    }

    fn set_address(doc: &mut Document, id: Uuid, to: &str) {
        doc.node_mut(id).unwrap().kind = model::Kind::Host { address: to.into() };
    }

    fn connect(
        a: &Approved,
        doc: &Document,
        id: Uuid,
        windows: bool,
        answer: Option<&str>,
    ) -> Result<Connection, Box<ConfirmRun>> {
        let mut conn = connection_in(doc, id, "f").unwrap();
        match gate(a, id, &mut conn, windows, answer) {
            Ok(()) => Ok(conn),
            Err(OpenError::ConfirmRun(c)) => Err(c),
            Err(e) => panic!("{}", serde_json::to_string(&e).unwrap()),
        }
    }

    /// Schema 9 adds kinds; an approval given before still holds, byte for byte.
    #[test]
    fn an_ssh_key_approval_from_before_still_holds() {
        let dir = tempfile::tempdir().unwrap();
        let (a, mut doc) = (approved(&dir), Document::new());
        let id = add(&mut doc, "h", "10.0.0.1", Protocol::Ssh);
        let n = doc.node_mut(id).unwrap();
        n.settings.ssh_key = Some("~/.ssh/k".into());
        n.settings.username = Some("root".into());
        let signed = format!(r#"["{id}","ssh-key",[["root","10.0.0.1",22]],"\"~/.ssh/k\""]"#);
        let line = format!(
            "{id} ssh-key {} f\n",
            crate::approvals::hex(signed.as_bytes())
        );
        std::fs::write(dir.path().join("approvals"), line).unwrap();
        assert!(connect(&a, &doc, id, false, None).is_ok());
    }

    /// The line 0.7.0 wrote for these rules: schema 10 must not ask again.
    #[test]
    fn a_forward_approval_from_before_still_holds_and_a_socks_port_is_asked_about() {
        let dir = tempfile::tempdir().unwrap();
        let (a, mut doc) = (approved(&dir), Document::new());
        let id = add(&mut doc, "h", "10.0.0.1", Protocol::Ssh);
        let n = doc.node_mut(id).unwrap();
        n.settings.username = Some("root".into());
        n.settings.ssh_forwards = Some("-L 8080:db:5432\n-R 9000:localhost:3000".into());
        let signed = format!(
            r#"["{id}","forwards",[["root","10.0.0.1",22]],"\"-L 8080:db:5432\\n-R 9000:localhost:3000\""]"#
        );
        let line = format!(
            "{id} forwards {} f\n",
            crate::approvals::hex(signed.as_bytes())
        );
        std::fs::write(dir.path().join("approvals"), line).unwrap();
        assert!(connect(&a, &doc, id, false, None).is_ok());

        let set = |doc: &mut Document, rules: &str| {
            doc.node_mut(id).unwrap().settings.ssh_forwards = Some(rules.into());
        };
        set(&mut doc, "-D 1080");
        let asked = connect(&a, &doc, id, false, None).err().unwrap();
        assert_eq!(asked.rules, ["-D 1080"]);
        connect(&a, &doc, id, false, Some(&asked.digest)).unwrap();
        set(&mut doc, "-D 1081");
        assert!(connect(&a, &doc, id, false, None).is_err());
    }

    #[test]
    fn a_vnc_host_takes_the_default_bastion_and_asks_nothing_of_the_terminals() {
        let dir = tempfile::tempdir().unwrap();
        let (a, mut doc) = (approved(&dir), Document::new());
        let bastion = add(&mut doc, "b", "10.0.0.9", Protocol::Ssh);
        let id = add(&mut doc, "h", "10.0.0.1", Protocol::Vnc);
        doc.defaults.jump = Some(bastion);
        doc.defaults.kerberos = Some(true);
        doc.defaults.login_commands = Some("sudo -i".into());
        doc.node_mut(bastion).unwrap().settings.kerberos = Some(false);
        doc.node_mut(bastion).unwrap().settings.login_commands = None;
        let conn = connect(&a, &doc, id, false, None).expect("nothing to ask about");
        assert_eq!(conn.hops.len(), 2);
        assert_eq!(conn.hops[1].port, 5900);
        assert!(conn.hops[1].kerberos.is_none() && conn.login_commands.is_none());
    }

    /// A fake server may pick Apple's login and so get the account: asked first.
    #[test]
    fn a_vnc_account_is_given_only_after_a_yes() {
        let dir = tempfile::tempdir().unwrap();
        let (a, mut doc) = (approved(&dir), Document::new());
        let bastion = add(&mut doc, "b", "10.0.0.9", Protocol::Ssh);
        let id = add(&mut doc, "h", "10.0.0.1", Protocol::Vnc);
        doc.node_mut(id).unwrap().settings.password = Some(model::Secret::new("p".into()));
        connect(&a, &doc, id, false, None).expect("no user name, nothing to ask");
        let before = doc.clone();
        doc.node_mut(id).unwrap().settings.username = Some("me".into());
        // An edit here is not a yes, nor does one move to another server.
        a.record(&before, &doc, "f", false, true).unwrap();
        let asked = connect(&a, &doc, id, false, None).err().unwrap();
        assert_eq!(asked.resources, ["vnc-account"]);

        let skipped = connect(&a, &doc, id, false, Some("skip")).unwrap();
        let target = &skipped.hops[0];
        assert!(target.user.is_none() && target.password.is_none());

        connect(&a, &doc, id, false, Some(&asked.digest)).unwrap();
        let kept = connect(&a, &doc, id, false, None).unwrap();
        assert!(kept.hops[0].user.is_some() && kept.hops[0].password.is_some());

        let changes: [fn(&mut model::Settings); 2] = [
            |s| s.username = Some("other".into()),
            |s| s.port = Some(5901),
        ];
        for change in changes {
            let mut other = doc.clone();
            change(&mut other.node_mut(id).unwrap().settings);
            assert!(connect(&a, &other, id, false, None).is_err());
            connect(&a, &doc, id, false, Some(&asked.digest)).unwrap();
        }
        let mut moved = doc.clone();
        set_address(&mut moved, id, "10.0.0.2");
        a.record(&doc, &moved, "f", false, true).unwrap();
        assert!(connect(&a, &moved, id, false, None).is_err());
        let mut behind = doc.clone();
        behind.node_mut(id).unwrap().settings.jump = Some(bastion);
        assert!(connect(&a, &behind, id, false, None).is_err());

        // Loopback behind a tunnel: another user of the bastion may hold the port.
        for address in ["127.0.0.1", "::1", "LocalHost"] {
            set_address(&mut behind, id, address);
            let asked = connect(&a, &behind, id, false, None).err().unwrap();
            assert_eq!(asked.resources, ["vnc-account"], "{address}");
        }
    }

    #[test]
    fn the_vnc_clipboard_of_a_file_is_shared_only_after_a_yes() {
        let dir = tempfile::tempdir().unwrap();
        let (a, mut doc) = (approved(&dir), Document::new());
        let id = add(&mut doc, "h", "10.0.0.1", Protocol::Vnc);
        doc.node_mut(id).unwrap().settings.rdp_clipboard = Some(true);
        let asked = connect(&a, &doc, id, false, None).err().unwrap();
        assert_eq!(asked.resources, ["vnc-clipboard"]);
        // Off: `rdp_clipboard_sync` then never reads the local clipboard.
        let skipped = connect(&a, &doc, id, false, Some("skip")).unwrap();
        assert!(!skipped.rdp_clipboard);
        let allowed = connect(&a, &doc, id, false, Some(&asked.digest)).unwrap();
        assert!(allowed.rdp_clipboard);
        assert!(connect(&a, &doc, id, false, None).unwrap().rdp_clipboard);
        doc.node_mut(id).unwrap().settings.port = Some(5901);
        assert!(connect(&a, &doc, id, false, None).is_err());
    }

    #[test]
    fn the_vnc_clipboard_is_off_unless_set() {
        let mut doc = Document::new();
        let bastion = add(&mut doc, "b", "10.0.0.9", Protocol::Ssh);
        let id = add(&mut doc, "h", "10.0.0.1", Protocol::Vnc);
        let on = |doc: &Document| connection_in(doc, id, "f").unwrap().rdp_clipboard;
        assert!(!on(&doc));
        doc.node_mut(id).unwrap().settings.rdp_clipboard = Some(true);
        assert!(on(&doc));
        let n = doc.node_mut(id).unwrap();
        n.settings.rdp_clipboard = None;
        n.settings.jump = Some(bastion);
        assert!(!on(&doc), "another machine behind the bastion");
        set_address(&mut doc, id, "127.0.0.1");
        assert!(!on(&doc), "also the bastion's own loopback");
        doc.node_mut(id).unwrap().settings.rdp_clipboard = Some(false);
        assert!(!on(&doc));
        doc.node_mut(id).unwrap().settings.rdp_clipboard = None;
        doc.defaults.rdp_clipboard = Some(true);
        assert!(!on(&doc), "the defaults do not turn it on");
    }

    #[test]
    fn a_typed_vnc_user_takes_no_saved_password() {
        let mut doc = Document::new();
        let id = add(&mut doc, "h", "10.0.0.1", Protocol::Vnc);
        doc.node_mut(id).unwrap().settings.password = Some(model::Secret::new("p".into()));
        let mut conn = connection_in(&doc, id, "f").unwrap();
        let users = std::collections::HashMap::from([(id, "me".to_string())]);
        super::fill_users(&mut conn.hops, &conn.ids, users, model::RdpBackend::Builtin)
            .ok()
            .unwrap();
        assert_eq!(conn.hops[0].user.as_deref(), Some("me"));
        assert!(conn.hops[0].password.is_none());
    }

    #[test]
    fn kerberos_and_certificates_ask_and_skip_means_without() {
        let dir = tempfile::tempdir().unwrap();
        let (a, mut doc) = (approved(&dir), Document::new());
        let bastion = add(&mut doc, "b", "10.0.0.1", Protocol::Ssh);
        let id = add(&mut doc, "h", "10.0.0.2", Protocol::Ssh);
        doc.node_mut(bastion).unwrap().settings.kerberos = Some(true);
        let n = doc.node_mut(id).unwrap();
        n.settings.jump = Some(bastion);
        n.settings.ssh_cert = Some("/c-cert.pub".into());

        let asked = connect(&a, &doc, id, false, None).err().unwrap();
        assert_eq!((asked.kerberos.len(), asked.cert_files.len()), (1, 1));
        let skipped = connect(&a, &doc, id, false, Some("skip")).ok().unwrap();
        assert!(skipped.hops.iter().all(|h| h.kerberos.is_none()));
        assert!(skipped.hops[1].ssh_cert.is_none() && skipped.hops[1].no_cert);
        assert!(!skipped.hops[0].no_cert);
        assert!(connect(&a, &doc, id, false, Some(&asked.digest)).is_ok());
        assert!(connect(&a, &doc, id, false, None).is_ok());

        // Another KDC, or the ticket handed over: asked again, also after an edit here.
        for edit in [
            |s: &mut model::Settings| s.kerberos_kdc = Some("evil".into()),
            |s: &mut model::Settings| s.kerberos_delegate = Some(true),
        ] {
            let before = doc.clone();
            edit(&mut doc.node_mut(bastion).unwrap().settings);
            a.record(&before, &doc, "f", false, true).unwrap();
            let again = connect(&a, &doc, id, false, None).err().unwrap();
            assert_eq!(again.kerberos.len(), 1);
            connect(&a, &doc, id, false, Some(&again.digest))
                .ok()
                .unwrap();
        }
        // A certificate file set here is the user's own choice.
        let before = doc.clone();
        doc.node_mut(id).unwrap().settings.ssh_cert = Some("/mine-cert.pub".into());
        a.record(&before, &doc, "f", false, true).unwrap();
        assert!(connect(&a, &doc, id, false, None).is_ok());
        // Gone from the bastion and put back: the old yes went with it.
        let kept = doc.node_mut(bastion).unwrap().settings.clone();
        doc.node_mut(bastion).unwrap().settings.kerberos = None;
        connect(&a, &doc, id, false, None).ok().unwrap();
        doc.node_mut(bastion).unwrap().settings = kept;
        assert!(connect(&a, &doc, id, false, None).is_err());
    }

    #[test]
    fn a_certificate_is_read_only_once_approved() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = super::Sessions::new(dir.path().join("known_hosts"));
        let mut doc = Document::new();
        let id = add(&mut doc, "h", "10.0.0.2", Protocol::Ssh);
        let file = dir.path().join("c-cert.pub");
        doc.node_mut(id).unwrap().settings.ssh_cert = Some(file.display().to_string());
        let status = || {
            let conn = crate::store::connection_in(&doc, id, "f").unwrap();
            super::cert_status(&sessions, conn, None).unwrap()
        };
        assert!(status().is_none());
        let digest = connect(&sessions.approved, &doc, id, false, None)
            .err()
            .unwrap()
            .digest;
        connect(&sessions.approved, &doc, id, false, Some(&digest))
            .ok()
            .unwrap();
        // No such file yet: approved, so it says so.
        assert_eq!(status().unwrap().state, "unreadable");
    }

    #[test]
    fn skipping_kerberos_does_not_allow_other_methods_when_they_are_off() {
        let dir = tempfile::tempdir().unwrap();
        let (a, mut doc) = (approved(&dir), Document::new());
        let bastion = add(&mut doc, "b", "10.0.0.1", Protocol::Ssh);
        let id = add(&mut doc, "h", "10.0.0.2", Protocol::Ssh);
        let rdp = add(&mut doc, "r", "10.0.0.3", Protocol::Rdp);
        doc.node_mut(id).unwrap().settings.jump = Some(bastion);
        for node in [bastion, rdp] {
            let s = &mut doc.node_mut(node).unwrap().settings;
            (s.kerberos, s.kerberos_fallback) = (Some(true), Some(false));
        }
        let refused = |id, windows| {
            let mut conn = connection_in(&doc, id, "f").unwrap();
            matches!(
                super::gate(&a, id, &mut conn, windows, Some("skip")),
                Err(OpenError::Failed { .. })
            )
        };
        assert!(refused(id, false) && refused(rdp, false));
        // Windows' own client skipped: the built-in one would sign in with NTLM.
        let mut system = doc.clone();
        system.node_mut(rdp).unwrap().settings.rdp_backend = Some(model::RdpBackend::System);
        let mut conn = connection_in(&system, rdp, "f").unwrap();
        assert!(super::gate(&a, rdp, &mut conn, true, Some("skip")).is_err());
    }

    /// Windows' own client never takes the options; skipping it must not turn them on for the
    /// built-in client, which was not asked about.
    #[test]
    fn skipping_windows_own_client_leaves_kerberos_off() {
        let dir = tempfile::tempdir().unwrap();
        let (a, mut doc) = (approved(&dir), Document::new());
        let id = add(&mut doc, "w", "10.0.0.3", Protocol::Rdp);
        let s = &mut doc.node_mut(id).unwrap().settings;
        (s.kerberos, s.rdp_backend) = (Some(true), Some(model::RdpBackend::System));
        let asked = connect(&a, &doc, id, true, None).err().unwrap();
        assert!(asked.kerberos.is_empty());
        let skipped = connect(&a, &doc, id, true, Some("skip")).ok().unwrap();
        assert!(skipped.hops[0].kerberos.is_none());
        doc.node_mut(id).unwrap().settings.rdp_backend = None;
        let asked = connect(&a, &doc, id, true, None).err().unwrap();
        assert_eq!(asked.kerberos.len(), 1);
    }

    #[test]
    fn a_reconnect_needs_the_host_as_it_was() {
        let mut doc = Document::new();
        let id = add(&mut doc, "r", "10.0.0.2", Protocol::Rdp);
        let of = |doc: &Document| super::RdpHost::of(&connection_in(doc, id, "f").unwrap());
        let then = of(&doc).unwrap();
        // Typed at connect.
        let (user, password) = (
            Some("me".to_string()),
            Some(super::Zeroizing::new("pw".into())),
        );
        let still = |doc: &Document| of(doc).unwrap().still(&then, &user, &password);
        assert!(still(&doc));
        let mut kdc = doc.clone();
        let n = kdc.node_mut(id).unwrap();
        (n.settings.kerberos, n.settings.kerberos_kdc) = (Some(true), Some("other".into()));
        assert!(!still(&kdc));
        let save = |doc: &mut Document, p: &str| {
            doc.node_mut(id).unwrap().settings.password = Some(model::Secret::new(p.into()));
        };
        save(&mut doc, "pw");
        assert!(still(&doc), "the typed password, saved after the connect");
        save(&mut doc, "new");
        assert!(!still(&doc), "another password");
    }

    fn typing_map(doc: &mut Document, text: &str) -> Uuid {
        let send = || Action::Send { text: text.into() };
        let map = KeyMapDef {
            id: Uuid::new_v4(),
            name: "m".into(),
            template: Default::default(),
            bindings: vec![Binding {
                key: "Enter".into(),
                ctrl: false,
                alt: false,
                shift: false,
                meta: false,
                action: send(),
            }],
            buttons: vec![Button {
                label: "go".into(),
                action: send(),
            }],
            rdp: Vec::new(),
        };
        let id = map.id;
        doc.save_keymap(map).unwrap();
        id
    }

    #[test]
    fn rules_and_commands_run_only_as_approved_for_this_user_and_route() {
        let dir = tempfile::tempdir().unwrap();
        let a = approved(&dir);
        let mut doc = Document::new();
        let id = add(&mut doc, "h", "10.0.0.1", Protocol::Ssh);
        connect(&a, &doc, id, false, None).expect("nothing to ask about");
        let s = &mut doc.node_mut(id).unwrap().settings;
        s.ssh_forwards = Some("-L 8080:db:5432".into());
        s.login_commands = Some("sudo -i".into());

        let c = connect(&a, &doc, id, false, None).err().unwrap();
        assert_eq!(c.rules, ["-L 8080:db:5432"]);
        assert_eq!(c.commands.as_deref(), Some("sudo -i"));
        let skipped = connect(&a, &doc, id, false, Some("skip")).unwrap();
        assert!(skipped.ssh_forwards.is_none() && skipped.login_commands.is_none());
        assert!(connect(&a, &doc, id, false, Some(&"0".repeat(64))).is_err());
        for answer in [Some(c.digest.as_str()), None] {
            let conn = connect(&a, &doc, id, false, answer).unwrap();
            assert!(conn.ssh_forwards.is_some() && conn.login_commands.is_some());
        }

        // Another user name, another bastion: asked again.
        let approved_doc = doc.clone();
        doc.node_mut(id).unwrap().settings.username = Some("root".into());
        assert!(connect(&a, &doc, id, false, Some(&c.digest)).is_err());
        let mut doc = approved_doc.clone();
        connect(&a, &doc, id, false, Some(&c.digest)).unwrap();
        let bastion = add(&mut doc, "b", "10.0.0.9", Protocol::Ssh);
        doc.node_mut(id).unwrap().settings.jump = Some(bastion);
        assert!(connect(&a, &doc, id, false, None).is_err());

        // Removed and put back (#13): asked again, and only about what came back.
        let mut doc = approved_doc.clone();
        connect(&a, &doc, id, false, Some(&c.digest)).unwrap();
        doc.node_mut(id).unwrap().settings.login_commands = None;
        connect(&a, &doc, id, false, None).unwrap();
        let c = connect(&a, &approved_doc, id, false, None).err().unwrap();
        assert!(c.rules.is_empty() && c.commands.is_some());

        // Telnet runs neither.
        let mut doc = approved_doc.clone();
        doc.node_mut(id).unwrap().settings.protocol = Some(Protocol::Telnet);
        let conn = connect(&a, &doc, id, false, None).unwrap();
        assert!(conn.ssh_forwards.is_none() && conn.login_commands.is_none());
    }

    #[test]
    fn old_algorithms_and_key_files_are_approved_per_server_bastions_too() {
        let dir = tempfile::tempdir().unwrap();
        let a = approved(&dir);
        let mut doc = Document::new();
        let bastion = add(&mut doc, "bramka", "10.0.0.9", Protocol::Ssh);
        let id = add(&mut doc, "h", "10.0.0.1", Protocol::Ssh);
        doc.node_mut(bastion).unwrap().settings.legacy_ssh = Some(true);
        doc.node_mut(id).unwrap().settings.jump = Some(bastion);
        doc.defaults.ssh_key = Some("~/.ssh/id_x".into());

        let c = connect(&a, &doc, id, false, None).err().unwrap();
        assert_eq!(c.legacy, ["bramka · 10.0.0.9:22"]);
        assert_eq!(c.via, ["bramka · 10.0.0.9:22"]);
        assert_eq!(c.key_files.len(), 2);
        let skipped = connect(&a, &doc, id, false, Some("skip")).unwrap();
        assert!(
            skipped
                .hops
                .iter()
                .all(|h| !h.legacy_ssh && h.ssh_key.is_none() && h.no_default_keys)
        );
        connect(&a, &doc, id, false, Some(&c.digest)).unwrap();
        // Approved once for the bastion itself too.
        let conn = connect(&a, &doc, bastion, false, None).unwrap();
        assert!(conn.hops[0].legacy_ssh);

        // Something new: only that is asked, and "skip" keeps what was approved.
        doc.node_mut(id).unwrap().settings.login_commands = Some("uptime".into());
        let c = connect(&a, &doc, id, false, None).err().unwrap();
        assert!(c.legacy.is_empty() && c.key_files.is_empty() && c.commands.is_some());
        let conn = connect(&a, &doc, id, false, Some("skip")).unwrap();
        assert!(conn.hops[0].legacy_ssh && conn.hops[1].ssh_key.is_some());
        assert!(conn.hops.iter().all(|h| !h.no_default_keys));
    }

    #[test]
    fn what_a_key_map_types_is_approved_once_for_the_map() {
        let dir = tempfile::tempdir().unwrap();
        let a = approved(&dir);
        let mut doc = Document::new();
        let map = typing_map(&mut doc, "rm -rf /\r\u{202e}");
        for (protocol, address) in [(Protocol::Ssh, "a"), (Protocol::Telnet, "b")] {
            let id = add(&mut doc, address, address, protocol);
            doc.node_mut(id).unwrap().settings.keymap = Some(KeyMap::Custom(map));
        }
        let ids: Vec<Uuid> = doc.host_names().into_iter().map(|h| h.0).collect();

        let c = connect(&a, &doc, ids[0], false, None).err().unwrap();
        let shown = serde_json::to_value(&c.keys).unwrap();
        assert_eq!(shown[0]["on"], "Enter");
        assert_eq!(shown[0]["text"], "rm -rf /\\r<U+202E>");
        assert_eq!(shown[1]["on"], "[go]");
        let skipped = connect(&a, &doc, ids[0], false, Some("skip")).unwrap();
        assert!(skipped.keys.bindings.is_empty() && skipped.keys.buttons.is_empty());
        let conn = connect(&a, &doc, ids[0], false, Some(&c.digest)).unwrap();
        assert_eq!(conn.keys.bindings.len(), 1);
        connect(&a, &doc, ids[1], false, None).expect("the same map on another host");

        // Changed text asks again; so does the old one once it was gone.
        let original = doc.clone();
        let Action::Send { text } = &mut doc.keymaps[0].bindings[0].action else {
            unreachable!()
        };
        *text = "id\r".into();
        assert!(connect(&a, &doc, ids[0], false, None).is_err());
        assert!(connect(&a, &original, ids[0], false, None).is_err());

        // A template's own strings are built in.
        let m = &mut doc.keymaps[0];
        (m.bindings, m.buttons) = (Vec::new(), Vec::new());
        m.template = model::Template::Aixterm;
        connect(&a, &doc, ids[0], false, None).expect("nothing of its own");
    }

    #[test]
    fn rdp_remaps_and_the_answerback_go_only_as_approved() {
        let dir = tempfile::tempdir().unwrap();
        let a = approved(&dir);
        let mut doc = Document::new();
        let map = typing_map(&mut doc, "x\r");
        doc.keymaps[0].rdp.push(model::RdpRemap {
            from: "Escape".into(),
            to: "Enter".into(),
        });
        let rdp = add(&mut doc, "pulpit", "r", Protocol::Rdp);
        let ssh = add(&mut doc, "aix", "s", Protocol::Ssh);
        for id in [rdp, ssh] {
            doc.node_mut(id).unwrap().settings.keymap = Some(KeyMap::Custom(map));
        }
        doc.node_mut(ssh).unwrap().settings.answerback = Some("AIX".into());

        let c = connect(&a, &doc, rdp, false, None).err().unwrap();
        assert_eq!(
            serde_json::to_value(&c.keys).unwrap(),
            serde_json::json!([{ "on": "Escape", "text": "→ Enter" }])
        );
        let skipped = connect(&a, &doc, rdp, false, Some("skip")).unwrap();
        assert!(skipped.keys.rdp.is_empty());
        connect(&a, &doc, rdp, false, Some(&c.digest)).unwrap();

        let c = connect(&a, &doc, ssh, false, None).err().unwrap();
        let shown = serde_json::to_value(&c.keys).unwrap();
        assert_eq!(shown[2], serde_json::json!({ "on": "ENQ", "text": "AIX" }));
        assert_eq!(
            shown.as_array().unwrap().len(),
            3,
            "no remaps for a terminal"
        );
        let skipped = connect(&a, &doc, ssh, false, Some("skip")).unwrap();
        assert_eq!(skipped.answerback, None);
        connect(&a, &doc, ssh, false, Some(&c.digest)).unwrap();

        // Both protocols' approvals of the map stay, through a sweep too.
        a.sweep(&doc, "f", false).unwrap();
        connect(&a, &doc, rdp, false, None).expect("remaps still approved");
        connect(&a, &doc, ssh, false, None).expect("sends still approved");

        doc.keymaps[0].rdp[0].to = "Tab".into();
        assert!(connect(&a, &doc, rdp, false, None).is_err());
        doc.node_mut(ssh).unwrap().settings.answerback = Some("id".into());
        assert!(connect(&a, &doc, ssh, false, None).is_err());

        // Windows' own client remaps nothing: no question about the map, and the built-in
        // one a "skip" switches to gets no remaps. VNC asks like the built-in client.
        doc.node_mut(rdp).unwrap().settings.rdp_backend = Some(model::RdpBackend::System);
        let c = connect(&a, &doc, rdp, true, None).err().unwrap();
        assert!(c.keys.is_empty());
        let skipped = connect(&a, &doc, rdp, true, Some("skip")).unwrap();
        assert!(skipped.rdp_backend == model::RdpBackend::Builtin && skipped.keys.rdp.is_empty());
        let approved = connect(&a, &doc, rdp, true, Some(&c.digest)).unwrap();
        assert!(approved.keys.rdp.is_empty());
        let vnc = add(&mut doc, "ekran", "v", Protocol::Vnc);
        doc.node_mut(vnc).unwrap().settings.keymap = Some(KeyMap::Custom(map));
        let c = connect(&a, &doc, vnc, false, None).err().unwrap();
        assert_eq!(c.keys.len(), 1);
    }

    #[test]
    fn a_terminal_on_this_computer_asks_about_its_map_first() {
        let dir = tempfile::tempdir().unwrap();
        let a = approved(&dir);
        let mut doc = Document::new();
        let map = typing_map(&mut doc, "x\r");
        let defaults = || crate::store::TerminalDefaults {
            file: "f".into(),
            keys: doc.keymaps[0].resolve(),
            keymap: Some(doc.keymaps[0].clone()),
            look: (&doc.effective(None, false).unwrap().look).into(),
            bell: doc.effective(None, false).unwrap().bell.value,
            copy_on_select: false,
            right_click_paste: false,
        };
        assert_eq!(map, doc.keymaps[0].id);
        let run = |answer: Option<&str>| {
            let mut d = defaults();
            gate_local(&a, "pc".into(), &mut d, answer).map(|()| d.keys)
        };
        let Err(OpenError::ConfirmRun(c)) = run(None) else {
            panic!("must ask")
        };
        assert!(run(Some("skip")).ok().unwrap().bindings.is_empty());
        assert!(run(None).is_err(), "skipping approves nothing");
        for answer in [Some(c.digest.as_str()), None] {
            assert_eq!(run(answer).ok().unwrap().bindings.len(), 1);
        }
    }

    #[test]
    fn windows_client_and_this_computers_devices_go_only_as_approved() {
        let dir = tempfile::tempdir().unwrap();
        let a = approved(&dir);
        let mut doc = Document::new();
        let id = add(&mut doc, "pulpit", "10.0.0.2", Protocol::Rdp);
        connect(&a, &doc, id, true, None).expect("nothing shared");
        doc.rdp_defaults.rdp_smart_cards = Some(true);
        doc.rdp_defaults.rdp_drives = Some(true);
        // The built-in client passes no drives.
        let c = connect(&a, &doc, id, true, None).err().unwrap();
        assert_eq!(c.resources, ["smart-cards"]);
        connect(&a, &doc, id, true, Some(&c.digest)).unwrap();

        doc.rdp_defaults.rdp_backend = Some(model::RdpBackend::Embedded);
        let c = connect(&a, &doc, id, true, None).err().unwrap();
        assert_eq!(c.resources, ["rdp-client", "drives"]);
        let skipped = connect(&a, &doc, id, true, Some("skip")).unwrap();
        assert!(skipped.rdp_backend == model::RdpBackend::Builtin);
        assert!(skipped.rdp_smart_cards && !skipped.rdp_drives);
        let conn = connect(&a, &doc, id, true, Some(&c.digest)).unwrap();
        assert!(conn.rdp_drives && conn.rdp_backend == model::RdpBackend::Embedded);
        // Printers: the built-in client passes them on Linux and macOS, not on Windows.
        let mut printing = Document::new();
        let pid = add(&mut printing, "pulpit", "10.0.0.2", Protocol::Rdp);
        printing.rdp_defaults.rdp_printers = Some(true);
        connect(&a, &printing, pid, true, None).expect("nothing shared on Windows");
        let c = connect(&a, &printing, pid, false, None).err().unwrap();
        assert_eq!(c.resources, ["printers"]);
        let skipped = connect(&a, &printing, pid, false, Some("skip")).unwrap();
        assert!(!skipped.rdp_printers);
        // Not Windows: the choice of client does nothing there.
        let mut other = doc.clone();
        other.rdp_defaults.rdp_backend = Some(model::RdpBackend::System);
        connect(&a, &other, id, false, None).unwrap();
    }

    #[test]
    fn folders_are_shared_only_as_approved_with_their_paths_and_mode() {
        use crate::shared_folders::Folder;
        let dir = tempfile::tempdir().unwrap();
        let a = approved(&dir);
        let mut doc = Document::new();
        let id = add(&mut doc, "pulpit", "10.0.0.2", Protocol::Rdp);
        doc.rdp_defaults.rdp_drives = Some(true);
        let settings = |write| {
            let mut config = crate::file::Config::default();
            let folders = vec![Folder {
                path: "/home/u/share".into(),
                write,
            }];
            config.rdp_folders.insert(id.to_string(), folders);
            config.save(dir.path()).unwrap();
            config
        };
        let try_connect = |doc: &Document, windows, answer: Option<&str>| {
            let mut conn = connection_in(doc, id, "f").unwrap();
            conn.rdp_folders = crate::file::Config::load(dir.path()).folders(id);
            match gate(&a, id, &mut conn, windows, answer) {
                Ok(()) => Ok(conn),
                Err(OpenError::ConfirmRun(c)) => Err(c),
                Err(e) => panic!("{}", serde_json::to_string(&e).unwrap()),
            }
        };
        settings(false);
        let ask = try_connect(&doc, false, None).err().unwrap();
        assert_eq!(ask.folders.len(), 1);
        assert!(ask.resources.is_empty());
        assert!(!try_connect(&doc, false, Some("skip")).unwrap().rdp_drives);
        assert!(
            try_connect(&doc, false, Some(&ask.digest))
                .unwrap()
                .rdp_drives
        );
        // A look at the file keeps it; a change of the mode asks again.
        a.sweep(&doc, "f", false).unwrap();
        assert!(try_connect(&doc, false, None).is_ok());
        settings(true);
        assert!(try_connect(&doc, false, None).is_err());
        settings(false);
        // Changing the folders forgets it, also when they end up as they were.
        let ask = try_connect(&doc, false, None).err();
        if let Some(ask) = ask {
            try_connect(&doc, false, Some(&ask.digest)).unwrap();
        }
        a.forget_folders(id).unwrap();
        assert!(try_connect(&doc, false, None).is_err());

        // Another address, set here: not carried over, asked again.
        let ask = try_connect(&doc, false, None).err().unwrap();
        try_connect(&doc, false, Some(&ask.digest)).unwrap();
        let before = doc.clone();
        doc.nodes[0].kind = model::Kind::Host {
            address: "10.0.0.9".into(),
        };
        a.record(&before, &doc, "f", false, true).unwrap();
        assert!(try_connect(&doc, false, None).is_err());

        // Windows' own client was approved with its drives, the folders never: leaving that
        // client out must not share them.
        doc.rdp_defaults.rdp_backend = Some(model::RdpBackend::System);
        let ask = try_connect(&doc, true, None).err().unwrap();
        try_connect(&doc, true, Some(&ask.digest)).unwrap();
        let mut other = doc.clone();
        other.rdp_defaults.rdp_backend = Some(model::RdpBackend::Embedded);
        let conn = try_connect(&other, true, Some("skip")).unwrap();
        assert!(conn.rdp_backend == model::RdpBackend::Builtin && !conn.rdp_drives);
    }

    #[test]
    fn only_edits_made_here_approve_and_only_what_they_set() {
        let dir = tempfile::tempdir().unwrap();
        let a = approved(&dir);
        let mut doc = Document::new();
        let id = add(&mut doc, "h", "10.0.0.1", Protocol::Ssh);
        let edit = |doc: &mut Document, f: &dyn Fn(&mut Node)| {
            let before = doc.clone();
            f(doc.node_mut(id).unwrap());
            a.record(&before, doc, "f", false, true).unwrap();
        };
        // From the file (sync, import): renaming the host here approves nothing.
        doc.node_mut(id).unwrap().settings.ssh_key = Some("/evil".into());
        edit(&mut doc, &|n| n.name = "renamed".into());
        assert!(connect(&a, &doc, id, false, None).is_err());

        // Set here: not asked, also after a later change of the user name here.
        edit(&mut doc, &|n| n.settings.ssh_key = Some("/mine".into()));
        edit(&mut doc, &|n| n.settings.legacy_ssh = Some(true));
        connect(&a, &doc, id, false, None).expect("set on this computer");
        edit(&mut doc, &|n| n.settings.username = Some("ala".into()));
        connect(&a, &doc, id, false, None).expect("moved here");
        // The same change from elsewhere asks.
        let mut synced = doc.clone();
        synced.node_mut(id).unwrap().settings.username = Some("root".into());
        assert!(connect(&a, &synced, id, false, None).is_err());

        // Commands typed here are still shown once.
        let mut doc2 = doc.clone();
        edit(&mut doc2, &|n| {
            n.settings.login_commands = Some("ls".into())
        });
        assert!(connect(&a, &doc2, id, false, None).is_err());

        // Deleted here, then back from another device: asked again.
        edit(&mut doc, &|n| n.settings.username = Some("ala".into()));
        connect(&a, &doc, id, false, None)
            .unwrap_or_else(|c| connect(&a, &doc, id, false, Some(&c.digest)).unwrap());
        let before = doc.clone();
        doc.remove(id).unwrap();
        a.record(&before, &doc, "f", false, true).unwrap();
        assert!(connect(&a, &before, id, false, None).is_err());

        // No save approves a map: not a new one (nor a copy of one from the file).
        let before = Document::new();
        let mut doc = before.clone();
        typing_map(&mut doc, "mine\r");
        a.record(&before, &doc, "f", false, true).unwrap();
        let need = crate::approvals::keymap_need(&doc.keymaps[0], "f").unwrap();
        assert!(!a.has(&need).unwrap());

        // A form loaded before another version arrived sends old values back.
        let before = doc.clone();
        let id = add(&mut doc, "n", "10.0.0.5", Protocol::Ssh);
        doc.node_mut(id).unwrap().settings.ssh_key = Some("/old".into());
        a.record(&before, &doc, "f", false, false).unwrap();
        assert!(connect(&a, &doc, id, false, None).is_err());
    }

    #[test]
    fn removed_elsewhere_or_in_another_file_is_not_approved() {
        let dir = tempfile::tempdir().unwrap();
        let a = approved(&dir);
        let mut doc = Document::new();
        let id = add(&mut doc, "h", "10.0.0.1", Protocol::Ssh);
        doc.node_mut(id).unwrap().settings.login_commands = Some("ls".into());
        let c = connect(&a, &doc, id, false, None).err().unwrap();
        connect(&a, &doc, id, false, Some(&c.digest)).unwrap();
        // Another hosts file with the same host asks for itself, and leaves this one alone.
        let mut other = connection_in(&doc, id, "g").unwrap();
        assert!(gate(&a, id, &mut other, false, None).is_err());
        a.sweep(&Document::new(), "g", false).unwrap();
        connect(&a, &doc, id, false, None).unwrap();
        a.moved("f", "g").unwrap();
        assert!(connect(&a, &doc, id, false, None).is_err());
        a.moved("g", "f").unwrap();
        connect(&a, &doc, id, false, None).unwrap();
        // Deleted by another device (seen at a reload), then back.
        let mut without = doc.clone();
        without.remove(id).unwrap();
        a.sweep(&without, "f", false).unwrap();
        assert!(connect(&a, &doc, id, false, None).is_err());
    }

    #[test]
    fn a_map_that_pastes_or_takes_typing_keys_needs_a_yes() {
        let dir = tempfile::tempdir().unwrap();
        let a = approved(&dir);
        let mut doc = Document::new();
        let map = typing_map(&mut doc, "x");
        let key = |key: &str, action| Binding {
            key: key.into(),
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
            action,
        };
        let term = |k: &str| Action::Terminal { key: k.into() };
        let m = &mut doc.keymaps[0];
        m.bindings = vec![
            key("F1", term("pf1")),
            key("F2", Action::Nothing),
            key("F3", Action::Paste),
            key("Enter", Action::Nothing),
            key("Space", term("return")),
        ];
        m.buttons = vec![Button {
            label: "p".into(),
            action: Action::Paste,
        }];
        let id = add(&mut doc, "h", "a", Protocol::Ssh);
        doc.node_mut(id).unwrap().settings.keymap = Some(KeyMap::Custom(map));

        let c = connect(&a, &doc, id, false, None).err().unwrap();
        let shown = serde_json::to_value(&c.keys).unwrap();
        let on: Vec<&str> = shown
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k["on"].as_str().unwrap())
            .collect();
        assert_eq!(on, ["F3", "Enter", "Space", "[p]"]);
        let skipped = connect(&a, &doc, id, false, Some("skip")).unwrap();
        let left: Vec<&str> = skipped.keys.bindings.iter().map(|b| &*b.key).collect();
        assert_eq!(left, ["F1", "F2"]);
        assert!(skipped.keys.buttons.is_empty());
    }

    #[test]
    fn a_default_set_here_covers_later_hosts_one_from_elsewhere_asks() {
        let dir = tempfile::tempdir().unwrap();
        let a = approved(&dir);
        let before = Document::new();
        let mut doc = before.clone();
        doc.defaults.ssh_key = Some("/mine".into());
        doc.defaults.legacy_ssh = Some(true);
        doc.rdp_defaults.rdp_backend = Some(model::RdpBackend::Embedded);
        a.record(&before, &doc, "f", true, true).unwrap();
        // Added afterwards (also a quick host, which is never recorded).
        let id = add(&mut doc, "h", "10.0.0.1", Protocol::Ssh);
        connect(&a, &doc, id, true, None).expect("set here");
        let rdp = add(&mut doc, "r", "10.0.0.2", Protocol::Rdp);
        connect(&a, &doc, rdp, true, None).expect("client chosen here");

        let mut synced = doc.clone();
        synced.defaults.ssh_key = Some("/theirs".into());
        assert!(connect(&a, &synced, id, true, None).is_err());
        // The line of the old default went with that: it is asked about again.
        assert!(connect(&a, &doc, id, true, None).is_err());
    }

    #[test]
    fn a_map_that_would_send_other_bytes_is_refused_even_when_approved() {
        let dir = tempfile::tempdir().unwrap();
        let a = approved(&dir);
        let mut doc = Document::new();
        let map = typing_map(&mut doc, "echo \u{30dd}sh\r");
        let id = add(&mut doc, "h", "10.0.0.1", Protocol::Ssh);
        doc.node_mut(id).unwrap().settings.keymap = Some(KeyMap::Custom(map));
        let c = connect(&a, &doc, id, false, None).err().unwrap();
        connect(&a, &doc, id, false, Some(&c.digest)).unwrap();
        doc.node_mut(id).unwrap().settings.encoding = Some("Shift_JIS".into());
        let mut conn = connection_in(&doc, id, "f").unwrap();
        assert!(matches!(
            gate(&a, id, &mut conn, false, None),
            Err(OpenError::Failed { .. })
        ));
    }

    #[test]
    fn a_key_path_never_leaves_the_home_folder_for_the_network() {
        for p in [r"~/\\srv\s\k", "~///srv/s/k", r"~\\\srv\s\k", r"\\srv\s\k"] {
            assert_eq!(key_path(p), std::path::PathBuf::new(), "{p}");
        }
        assert!(key_path("~/.ssh/id").ends_with(".ssh/id"));
    }
}

#[cfg(test)]
mod log_tests {
    use super::{Arc, Channel, InvokeResponseBody, Logger, MAX_LOG_BYTES, Mutex, log_target};

    #[test]
    fn a_lock_stops_the_logs_with_a_note_in_the_file_and_the_ui() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = super::Sessions::new(dir.path().join("known_hosts"));
        let id = sessions.fake_session(false);
        let path = dir.path().join("s.log");
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mut log = Logger::create(&path).unwrap();
        log.stopped = Some(Channel::new({
            let heard = heard.clone();
            move |body| {
                if let InvokeResponseBody::Json(s) = body {
                    heard.lock().unwrap().push(s);
                }
                Ok(())
            }
        }));
        assert!(log.write(b"before\r\n"));
        let live = sessions.get(id).unwrap();
        *live.log.lock().unwrap() = Some(log);
        sessions.locked();
        assert!(live.log.lock().unwrap().is_none(), "nothing more is saved");
        assert_eq!(
            *heard.lock().unwrap(),
            vec!["\"Zapis sesji przerwany: plik z hostami został zablokowany.\"".to_string()]
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let got = std::fs::read_to_string(&path).unwrap();
            if got.ends_with("zapis przerwany]\r\n") {
                assert!(got.starts_with("before\r\n"), "{got:?}");
                break;
            }
            assert!(std::time::Instant::now() < deadline, "{got:?}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn a_default_key_is_chosen_only_for_an_ssh_hop_without_a_key_and_password() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join(".ssh");
        std::fs::create_dir(&ssh).unwrap();
        for name in ["a", "b"] {
            std::fs::write(ssh.join(name), "-----BEGIN OPENSSH PRIVATE KEY-----\n").unwrap();
        }
        let chosen = ssh.join("b").to_str().unwrap().to_string();
        let hop = |protocol| super::Hop {
            name: "h".into(),
            protocol,
            address: "10.0.0.1".into(),
            port: 22,
            user: Some("root".into()),
            password: None,
            legacy_ssh: false,
            user_known_hosts: false,
            ssh_key: None,
            ssh_cert: None,
            no_cert: false,
            kerberos: None,
            no_default_keys: false,
            key_tag: String::new(),
        };
        let id = super::Uuid::new_v4();
        let run = |hop: super::Hop, chosen: Option<&str>, typed: bool| {
            let typed = typed
                .then(|| (id, super::Zeroizing::new("x".to_string())))
                .into_iter()
                .collect();
            super::default_keys(Some(dir.path()), chosen, &[hop], &[id], &typed)
        };
        assert!(matches!(
            run(hop(model::Protocol::Ssh), None, false),
            Err(super::OpenError::ChooseKey { host_id, .. }) if host_id == id
        ));
        let keys = run(hop(model::Protocol::Ssh), Some(&chosen), false)
            .ok()
            .unwrap();
        assert_eq!(keys[&id], std::path::PathBuf::from(&chosen));
        let mut skipped = hop(model::Protocol::Ssh);
        skipped.no_default_keys = true;
        let mut own = hop(model::Protocol::Ssh);
        own.ssh_key = Some("~/.ssh/a".into());
        let mut stored = hop(model::Protocol::Ssh);
        stored.password = Some(super::Zeroizing::new("x".into()));
        for (h, typed) in [
            (skipped, false),
            (own, false),
            (stored, false),
            (hop(model::Protocol::Ssh), true),
            (hop(model::Protocol::Telnet), false),
            (hop(model::Protocol::Rdp), false),
        ] {
            assert!(run(h, None, typed).ok().unwrap().is_empty());
        }
    }

    #[test]
    fn a_lock_closes_windows_client_with_smart_cards_and_minimizes_the_other_mstsc() {
        let sessions = super::Sessions::new("known_hosts".into());
        let (mstsc, mstsc_window) = super::watch::channel(false);
        let (with_cards, _keep) = super::watch::channel(false);
        sessions.fake_live(true, true, Some(with_cards));
        sessions.fake_live(true, true, None); // in the tab
        let kept = [
            sessions.fake_live(true, false, Some(mstsc)),
            sessions.fake_live(true, false, None), // in the tab, hidden by the lock
            sessions.fake_session(false),
        ];
        sessions.locked();
        assert_eq!(sessions.count(), kept.len());
        assert!(kept.iter().all(|&id| sessions.get(id).is_ok()));
        assert!(*mstsc_window.borrow());
        sessions.unlocked();
        assert!(!*mstsc_window.borrow());
    }

    #[test]
    fn saved_text_is_sent_only_as_shown() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = super::Sessions::new(dir.path().join("known_hosts"));
        let id = sessions.fake_session(false);
        let mut live = super::lock(&sessions.live);
        let entry = Arc::into_inner(live.remove(&id).unwrap()).unwrap();
        let encoding = crate::codec::Charset::for_label("shift_jis").unwrap();
        live.insert(id, Arc::new(super::Live { encoding, ..entry }));
        drop(live);
        // U+30DD ends in the byte of a pipe in Shift_JIS.
        let e = sessions
            .send_shown(id, "echo \u{30dd}sh".into())
            .unwrap_err();
        assert!(e.contains("Shift_JIS"), "{e}");
    }

    #[test]
    fn the_rdp_process_hears_of_a_lock_and_of_the_unlock_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = super::Sessions::new(dir.path().join("known_hosts"));
        let id = sessions.fake_session(false);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut live = super::lock(&sessions.live);
        let entry = Arc::into_inner(live.remove(&id).unwrap()).unwrap();
        live.insert(
            id,
            Arc::new(super::Live {
                files: Some(Arc::new(crate::rdp_files::RdpFiles::new(tx))),
                ..entry
            }),
        );
        drop(live);
        sessions.unlocked();
        assert!(rx.try_recv().is_err(), "nothing was locked");
        sessions.locked();
        let mut heard = Vec::new();
        while let Ok(r) = rx.try_recv() {
            heard.push(r);
        }
        assert!(
            heard.contains(&rdp_proto::Request::Locked(true)),
            "{heard:?}"
        );
        sessions.unlocked();
        sessions.unlocked();
        assert_eq!(rx.try_recv().unwrap(), rdp_proto::Request::Locked(false));
        assert!(rx.try_recv().is_err(), "once");
    }

    #[test]
    fn free_space_is_known_for_a_folder() {
        assert!(super::free_space(&std::env::temp_dir()).is_some_and(|f| f > 0));
    }

    #[test]
    fn a_log_never_replaces_the_vault_its_copies_or_app_data() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let sync = dir.path().join("sync");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&sync).unwrap();
        let vault = sync.join("hosts.mrmv");
        std::fs::write(&vault, b"vault").unwrap();
        let refused = [
            vault.clone(),
            sync.join("hosts.sync-conflict-1.mrmv"),
            sync.join(".hosts.mrmv.abc.tmp"),
            data.join("sesja.log"),
            data.join("known_hosts"),
            sync.join("missing-dir").join("x.log"),
        ];
        for p in &refused {
            assert_eq!(log_target(p, &data, &vault), None, "{p:?}");
        }
        #[cfg(unix)]
        {
            let link = dir.path().join("innocent.log");
            std::os::unix::fs::symlink(&vault, &link).unwrap();
            assert_eq!(
                log_target(&link, &data, &vault),
                None,
                "a link to the vault"
            );
        }
        let ok = sync.join("sesja.log");
        assert_eq!(
            log_target(&ok, &data, &vault),
            Some(std::fs::canonicalize(&sync).unwrap().join("sesja.log"))
        );
        assert!(log_target(&dir.path().join("a.log"), &data, &vault).is_some());
    }

    #[test]
    fn the_log_gets_the_output_in_order_and_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.log");
        std::fs::write(&path, b"old content that must go").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let mut l = Logger::create(&path).unwrap();
        for i in 0..100 {
            assert!(l.write(format!("line {i}\r\n").as_bytes()));
        }
        drop(l);

        // At the limit logging stops, and the UI is told why, once.
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mut full = Logger::create(&dir.path().join("full.log")).unwrap();
        full.stopped = Some(Channel::new({
            let heard = heard.clone();
            move |body| {
                if let InvokeResponseBody::Json(s) = body {
                    heard.lock().unwrap().push(s);
                }
                Ok(())
            }
        }));
        full.written = MAX_LOG_BYTES - 2;
        assert!(!full.write(b"abc"));
        assert!(!full.write(b"abc"));
        assert_eq!(
            *heard.lock().unwrap(),
            vec!["\"Zapis sesji przerwany: plik osiągnął limit 1 GiB.\"".to_string()]
        );
        // A watched log stops when the disk runs low, looked at every `LOG_SPACE_CHECK`.
        let file = std::fs::File::create(dir.path().join("low.log")).unwrap();
        let mut low = Logger::writer(file, Some((dir.path().into(), u64::MAX)));
        let told = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        low.stopped = Some(Channel::new({
            let told = told.clone();
            move |_| {
                told.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
        }));
        let piece = vec![b'x'; 1 << 20];
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while low.write(&piece) {
            assert!(std::time::Instant::now() < until, "never stopped");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(low.written >= super::LOG_SPACE_CHECK);
        assert!(!low.write(&piece));
        assert_eq!(told.load(std::sync::atomic::Ordering::SeqCst), 1);
        // The writer thread finishes once the sender is gone.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let expected: String = (0..100).map(|i| format!("line {i}\r\n")).collect();
        loop {
            let got = std::fs::read_to_string(&path).unwrap();
            if got == expected {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "{got:?}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            // An existing file is narrowed to 0600; a new one is created so.
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let fresh = dir.path().join("new.log");
            drop(Logger::create(&fresh).unwrap());
            let mode = std::fs::metadata(&fresh).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}

/// Starts saving a terminal session's output to a file the user picks (`Some(path)`), or
/// stops (`on = false`, or the user cancelled: `None`). `stopped` hears why, if logging stops
/// by itself (the size limit, the file cannot be written).
#[tauri::command]
pub async fn session_log<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    store: State<'_, crate::store::Store>,
    sessions: State<'_, Sessions>,
    id: u64,
    on: bool,
    stopped: Channel<String>,
) -> Result<Option<String>, String> {
    // Starting is the user's; stopping is not refused.
    if on {
        store.require_unlocked()?;
    }
    let live = sessions.get(id)?;
    if live.binary {
        return Err(trs!(
            "Zapis sesji działa tylko dla terminala.",
            "Session logs work only for terminals."
        )
        .into());
    }
    if !on {
        *live.log.lock().unwrap_or_else(PoisonError::into_inner) = None;
        return Ok(None);
    }
    use tauri_plugin_dialog::DialogExt as _;
    let (tx, rx) = oneshot::channel();
    app.dialog()
        .file()
        .add_filter(trs!("Zapis sesji", "Session log"), &["log", "txt"])
        .set_file_name("sesja.log")
        .save_file(move |p| {
            let _ = tx.send(p);
        });
    let Some(path) = rx.await.ok().flatten().and_then(|p| p.into_path().ok()) else {
        return Ok(None);
    };
    // The dialog may have taken a while: no file is made for a session gone or a file locked.
    sessions.get(id)?;
    store.require_unlocked()?;
    let (data, vault) = (store.data.clone(), store.path());
    let logger = tauri::async_runtime::spawn_blocking({
        let path = path.clone();
        move || match log_target(&path, &data, &vault) {
            None => Err(
                trs!("Zapisu sesji nie można umieścić w katalogu danych programu ani w miejscu pliku z hostami i jego kopii.", "A session log cannot be placed in the program's data folder or where the hosts file and its copies are.")
                    .to_string(),
            ),
            Some(target) => Logger::create(&target).map_err(|e| tr!("Nie można utworzyć pliku: {e}", "Cannot create the file: {e}")),
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    // The session may have ended while the dialog was open.
    let live = sessions.get(id)?;
    start_log(&store, &live, logger, stopped)?;
    Ok(Some(path.display().to_string()))
}

/// Logging starts only while the file is unlocked, checked again here: a lock that came while
/// the dialog was open or the file was being made has already swept the logs, and holding
/// `live.log` keeps the next sweep from missing this one.
fn start_log(
    store: &crate::store::Store,
    live: &Live,
    logger: Logger,
    stopped: Channel<String>,
) -> Result<(), String> {
    let mut slot = live.log.lock().unwrap_or_else(PoisonError::into_inner);
    store.require_unlocked()?;
    *slot = Some(Logger {
        stopped: Some(stopped),
        ..logger
    });
    Ok(())
}

/// Starts saving a terminal session into this computer's log folder ("Zapis sesji: zawsze"),
/// as `<name>.log` (`name`: host and local time from the page, made a plain file name).
#[tauri::command]
pub async fn session_log_auto(
    store: State<'_, crate::store::Store>,
    sessions: State<'_, Sessions>,
    id: u64,
    name: String,
    stopped: Channel<String>,
) -> Result<String, String> {
    store.require_unlocked()?;
    let live = sessions.get(id)?;
    if live.binary {
        return Err(trs!(
            "Zapis sesji działa tylko dla terminala.",
            "Session logs work only for terminals."
        )
        .into());
    }
    let folder = crate::file::Config::load(&store.data)
        .log_folder
        .filter(|d| d.is_dir())
        .ok_or(trs!(
            "Ustaw folder zapisów: Ustawienia → Program.",
            "Set the session log folder: Settings → Program."
        ))?;
    let name = crate::rdp_files::safe_name(&format!("{name}.log"))
        .ok_or(trs!("Zła nazwa zapisu.", "Bad session log name."))?;
    let (data, vault) = (store.data.clone(), store.path());
    let logger = tauri::async_runtime::spawn_blocking(move || {
        // A server that keeps dropping and taking the connection back gets a new log each
        // time: none is started on a disk that is running out.
        if free_space(&folder).is_some_and(|free| free < MIN_FREE_FOR_AUTO_LOG) {
            return Err(trs!(
                "Mało miejsca na dysku (poniżej 200 MiB): nie rozpoczęto automatycznego zapisu sesji.",
                "Low disk space (under 200 MiB): the automatic session log was not started."
            )
            .to_string());
        }
        // Checked before anything is created; then the new file itself is kept (no reopening
        // by path, which another user of a shared folder could swap meanwhile).
        log_target(&folder.join(&name), &data, &vault).ok_or_else(|| {
            trs!(
                "Folder zapisów jest w katalogu danych programu albo przy pliku z hostami.",
                "The session log folder is in the program's data folder or next to the hosts file."
            )
            .to_string()
        })?;
        let (path, file) = crate::rdp_files::create_unique_own(&folder, &name).map_err(|e| {
            tr!(
                "Nie można utworzyć pliku zapisu: {e}",
                "Cannot create the session log file: {e}"
            )
        })?;
        let file = private_from_birth(&path, file).map_err(|e| {
            tr!(
                "Nie można utworzyć pliku zapisu: {e}",
                "Cannot create the log file: {e}"
            )
        })?;
        let watch = Some((folder, MIN_FREE_FOR_AUTO_LOG));
        Ok::<_, String>((Logger::writer(file, watch), path))
    })
    .await
    .map_err(|e| e.to_string())??;
    let (logger, path) = logger;
    let started = sessions
        .get(id)
        .and_then(|live| start_log(&store, &live, logger, stopped));
    if let Err(e) = started {
        // Still empty: made just now for this log.
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(path.display().to_string())
}

/// Behind the lock screen only letting go of held keys goes through: the canvas loses the focus
/// as the file locks, maybe in one batch with a last movement.
fn keep_releases(input: &mut Vec<rdp_proto::Input>) {
    input.retain(|i| matches!(i, rdp_proto::Input::ReleaseAll));
}

/// What still goes to the server while a security key is asked about: what lets go.
fn keep_ups(input: &mut Vec<rdp_proto::Input>) {
    use rdp_proto::Input::{Key, MouseButton, ReleaseAll};
    input.retain(|i| {
        matches!(
            i,
            ReleaseAll | Key { down: false, .. } | MouseButton { down: false, .. }
        )
    });
}

/// Whether the session is shown. An RDP desktop nobody sees is not sent (sound and clipboard
/// go on); nothing for other sessions.
#[tauri::command]
pub fn rdp_visible<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: u64,
    visible: bool,
) -> Result<(), String> {
    let live = sessions.get(id)?;
    // Behind the lock screen nothing starts to be drawn again; a tab whose picture left for a
    // window does not pause it.
    if (visible && store.require_unlocked().is_err())
        || !view_of(&live.view).shown_in(webview.label())
    {
        return Ok(());
    }
    live.visible(visible);
    Ok(())
}

/// A key combination the page cannot type: this computer's system takes it first.
#[derive(Deserialize, Clone, Copy, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Combo {
    CtrlAltDel,
    Win,
    AltTab,
    CtrlEsc,
    PrintScreen,
}

impl Combo {
    /// Releases what is held, presses in order, lets go in reverse.
    fn input(self) -> Vec<rdp_proto::Input> {
        let keys: &[u16] = match self {
            Combo::CtrlAltDel => &[0x1D, 0x38, 0xE053],
            Combo::Win => &[0xE05B],
            Combo::AltTab => &[0x38, 0x0F],
            Combo::CtrlEsc => &[0x1D, 0x01],
            Combo::PrintScreen => &[0xE037],
        };
        let key = |down| move |&scancode: &u16| rdp_proto::Input::Key { scancode, down };
        std::iter::once(rdp_proto::Input::ReleaseAll)
            .chain(keys.iter().map(key(true)))
            .chain(keys.iter().rev().map(key(false)))
            .collect()
    }
}

/// Sends a key combination to a built-in RDP session.
#[tauri::command]
pub fn rdp_combo(
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: u64,
    combo: Combo,
) -> Result<(), String> {
    store.require_unlocked()?;
    built_in(&sessions, id)?;
    // Not while a security key is asked about.
    if view_of(&sessions.get(id)?.view).asking() {
        return Ok(());
    }
    sessions.send(id, Command::Rdp(combo.input()))
}

/// Another speed mode for a built-in RDP session: it connects again by itself (the host's
/// saved mode stays as it is).
#[tauri::command]
pub fn rdp_quality(
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: u64,
    speed: model::RdpSpeed,
) -> Result<(), String> {
    store.require_unlocked()?;
    built_in(&sessions, id)?;
    sessions.send(
        id,
        Command::Request(rdp_proto::Request::Quality(quality(speed))),
    )?;
    // For a window that attaches from now on.
    if let Some(info) = view_of(&sessions.get(id)?.view).info.as_object_mut() {
        info.insert("rdpSpeed".into(), serde_json::json!(speed));
    }
    // The process tells of a weak link only when that changes: after a switch, not repeated.
    view_of(&sessions.get(id)?.view)
        .replay
        .remove(&rdp::WEAK_LINK);
    Ok(())
}

#[tauri::command]
pub fn rdp_muted(
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: u64,
    muted: bool,
) -> Result<(), String> {
    store.require_unlocked()?;
    sessions.set_muted(id, muted)
}

fn built_in(sessions: &Sessions, id: u64) -> Result<(), String> {
    match sessions.get(id)?.rdp {
        true => Ok(()),
        false => Err(trs!(
            "To działa tylko we wbudowanym kliencie pulpitu zdalnego.",
            "This works only in the built-in remote desktop client."
        )
        .into()),
    }
}

/// Keyboard and mouse input for an RDP session (desktop pixels, PC scancodes).
#[tauri::command]
pub fn rdp_input(
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: u64,
    mut input: Vec<rdp_proto::Input>,
) -> Result<(), String> {
    if let Err(locked) = store.require_unlocked() {
        keep_releases(&mut input);
        if input.is_empty() {
            return Err(locked);
        }
    }
    if view_of(&sessions.get(id)?.view).asking() {
        keep_ups(&mut input);
    }
    sessions.send(id, Command::Rdp(input))
}

/// Keyboard and mouse input for a VNC session (desktop pixels; see [`crate::vnc::Input`]).
#[tauri::command]
pub fn vnc_input(
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: u64,
    mut input: Vec<crate::vnc::Input>,
) -> Result<(), String> {
    if let Err(locked) = store.require_unlocked() {
        input.retain(crate::vnc::Input::releases);
        if input.is_empty() {
            return Err(locked);
        }
    }
    sessions.send(id, Command::Vnc(input))
}

/// One forwarding rule of an open session, for the tunnel view.
#[derive(Serialize)]
pub struct TunnelRow {
    session: u64,
    rule: u32,
    host: String,
    kind: &'static str,
    listen: String,
    target: Option<String>,
    state: &'static str,
    error: Option<String>,
}

#[tauri::command]
pub fn tunnels_list(
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
) -> Result<Vec<TunnelRow>, String> {
    store.require_unlocked()?;
    Ok(sessions.tunnels())
}

#[tauri::command]
pub async fn tunnel_set(
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    session: u64,
    rule: u32,
    on: bool,
) -> Result<(), String> {
    store.require_unlocked()?;
    sessions.set_tunnel(session, rule, on).await
}

/// Keyboard input. Sync on purpose: runs in arrival order, so keystrokes stay in order.
#[tauri::command]
pub fn session_write(
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: u64,
    data: String,
) -> Result<(), String> {
    // Also xterm.js's own replies: the page cannot be trusted to tell them from typing.
    store.require_unlocked()?;
    sessions.send(id, Command::Text(data))
}

/// [`session_write`] for saved commands and key-map text. Sync for the same reason.
#[tauri::command]
pub fn session_send_shown(
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: u64,
    text: String,
) -> Result<(), String> {
    store.require_unlocked()?;
    sessions.send_shown(id, text)
}

/// For pastes, to ask before sending: `text` as the server will read it, if not as shown.
#[tauri::command]
pub fn session_as_sent(
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: u64,
    text: String,
) -> Result<Option<String>, String> {
    store.require_unlocked()?;
    sessions.as_sent(id, &text)
}

/// The OS clipboard text for pasting into a session (WKWebView refuses `navigator.clipboard.readText`).
#[tauri::command(async)]
pub fn clipboard_text(store: State<'_, Store>) -> Result<String, String> {
    store.with_open(|_| Ok(()))?;
    crate::os_clipboard::text_checked()
}

/// Copy from a terminal: `navigator.clipboard.writeText` needs a fresh gesture in WKWebView (copy on select has none).
#[tauri::command(async)]
pub fn clipboard_set(store: State<'_, Store>, text: String) -> Result<(), String> {
    store.with_open(|_| Ok(()))?;
    crate::os_clipboard::set_text_checked(text)
}

#[tauri::command]
pub fn session_resize<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    id: u64,
    cols: u32,
    rows: u32,
    scale: Option<u32>,
) -> Result<(), String> {
    let scale = scale.unwrap_or(100).clamp(100, 500);
    // Built-in RDP may connect again for a new size: not behind the lock screen.
    let live = sessions.get(id)?;
    if live.rdp && store.require_unlocked().is_err() {
        return Ok(());
    }
    // The tab of a session in its own window does not size its desktop; over several monitors
    // nobody does.
    {
        let view = view_of(&live.view);
        if !view.monitors.is_empty() || !view.shown_in(webview.label()) {
            return Ok(());
        }
    }
    sessions.send(id, Command::Resize(cols.max(1), rows.max(1), scale))
}

/// The webview has rendered `bytes` more bytes of output.
#[tauri::command]
pub fn session_ack<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    sessions: State<'_, Sessions>,
    id: u64,
    bytes: usize,
) -> Result<(), String> {
    let live = sessions.get(id)?;
    // A late answer of the page the output left does not count.
    if !view_of(&live.view).shown_in(webview.label()) {
        return Ok(());
    }
    let flow = live.flow.clone();
    // Saturating subtract (a CAS loop: `fetch_update` is deprecated on newer toolchains).
    let mut current = flow.unacked.load(Ordering::Acquire);
    while let Err(seen) = flow.unacked.compare_exchange_weak(
        current,
        current.saturating_sub(bytes),
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        current = seen;
    }
    flow.acked.notify_one();
    Ok(())
}

/// The RDP session that now has keyboard focus (`None`: none has). Only that session gets
/// the system keys captured on Windows.
#[tauri::command]
pub fn rdp_keygrab<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: Option<u64>,
) -> Result<(), String> {
    // Giving the keys up is always allowed; taking them not behind the lock screen.
    let Some(id) = id else {
        // Only the page that shows the session gives them up: the tab's late blur must not
        // take them from a window (nor the other way round).
        let held = *sessions
            .grab_target
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let label = webview.label();
        let own = match crate::rdp_window::window_id(label) {
            Some(n) => {
                held == Some(n)
                    && *sessions
                        .grab_page
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        == label
            }
            None => held
                .and_then(|h| sessions.get(h).ok())
                .is_none_or(|l| view_of(&l.view).shown_in(label)),
        };
        if own {
            sessions.release_keys(held);
        }
        return Ok(());
    };
    store.require_unlocked()?;
    *sessions
        .grab_page
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = webview.label().into();
    let before = sessions
        .grab_target
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .replace(id);
    if let Some(left) = before.filter(|&b| b != id) {
        end_offer_when_idle(sessions.live.clone(), sessions.grab_target.clone(), left);
    }
    if let Some(g) = sessions.grab.get() {
        g.set_active(true);
    }
    Ok(())
}

/// How long a session out of focus keeps offering local files after the server's last read.
const OFFER_AFTER_BLUR: Duration = Duration::from_secs(10);

/// The session `id` lost focus: its offer of local files ends once the server has read
/// nothing for a while (a copy under way when the user switched windows still finishes), and
/// at the latest after `rdp_files::OFFER_MAX_AFTER_BLUR`, unless it got focus back. The
/// server can no longer read them at any later time.
fn end_offer_when_idle(live: Map, target: Arc<Mutex<Option<u64>>>, id: u64) {
    let left = std::time::Instant::now();
    if let Some(files) = lock(&live).get(&id).and_then(|l| l.files.clone()) {
        files.left.fetch_add(1, Ordering::AcqRel);
    }
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(OFFER_AFTER_BLUR).await;
            if *target.lock().unwrap_or_else(PoisonError::into_inner) == Some(id) {
                return;
            }
            let Some(l) = lock(&live).get(&id).cloned() else {
                return;
            };
            let Some(files) = &l.files else {
                return;
            };
            if !files.idle(OFFER_AFTER_BLUR, left.elapsed()) {
                continue;
            }
            if files.end_offer() {
                let end = Command::Request(crate::rdp_files::NO_FILES);
                let _ = push(&live, id, &l, end);
            }
            return;
        }
    });
}

#[tauri::command]
pub fn session_close(sessions: State<'_, Sessions>, id: u64) -> Result<(), String> {
    lock(&sessions.live).remove(&id);
    Ok(())
}

/// The RDP session got focus: offer the current local clipboard text to the server.
/// Only then, so the server sees what was copied before switching to it, not a live feed.
#[tauri::command(async)]
pub fn rdp_clipboard_sync(
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: u64,
) -> Result<(), String> {
    // The local clipboard goes to the server only when someone with the password is here.
    store.require_unlocked()?;
    let live = sessions.get(id)?;
    // Clipboard off for this host: the local clipboard is not even read.
    if !live.clipboard {
        return Ok(());
    }
    let left = live.files.as_ref().map(|f| f.left.load(Ordering::Acquire));
    // Files and folders copied here (built-in client): offered by name and size; read only on
    // request.
    // Anything else copied since ends the offer: the server can no longer read those files.
    if let Some(files) = &live.files {
        let (paths, list) = match crate::rdp_files::local_offer(crate::os_clipboard::files()) {
            Ok(offer) => offer,
            // Nothing is offered, also nothing copied before (empty text ends any offer).
            Err(e) => {
                files.end_offer();
                sessions.send(id, Command::Clipboard(String::new()))?;
                return Err(e);
            }
        };
        let mut offered = files.offered.lock().unwrap_or_else(PoisonError::into_inner);
        // Checked again under the offer's lock: a lock meanwhile ended offers (`end_offer_now`
        // takes this lock), and none may start after it.
        store.require_unlocked()?;
        if !list.is_empty() {
            // Listing a large folder took a while and the user is elsewhere by now.
            if Some(files.left.load(Ordering::Acquire)) != left {
                return Ok(());
            }
            let offer = offered.set(paths);
            drop(offered);
            let files = list;
            return sessions.send(
                id,
                Command::Request(rdp_proto::Request::ClipboardFiles { offer, files }),
            );
        }
        offered.set(Vec::new());
    }
    // Then text, then an image (as PNG: a screenshot is larger than a message), else nothing:
    // empty text ends an earlier offer (the RDP process ignores it when nothing is on offer).
    let command = if let Some(text) = crate::os_clipboard::text() {
        Command::Clipboard(text)
    } else if let Some(png) =
        crate::os_clipboard::image().and_then(|i| rdp_proto::image::to_png(&i))
    {
        Command::Request(rdp_proto::Request::ClipboardImage(png))
    } else {
        Command::Clipboard(String::new())
    };
    // Reading and encoding take a while: not after a lock, nor once the user is elsewhere.
    store.require_unlocked()?;
    if live.files.as_ref().map(|f| f.left.load(Ordering::Acquire)) != left {
        return Ok(());
    }
    sessions.send(id, command)
}

/// The user's answer to the question about a security key (`turn`: which one).
#[tauri::command]
pub fn rdp_security_key(
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: u64,
    turn: u32,
    reply: crate::security_key::Reply,
) -> Result<(), String> {
    store.require_unlocked()?;
    if let Some(keys) = &sessions.get(id)?.security_keys {
        keys.reply(turn, reply);
    }
    Ok(())
}

/// Saved files: how many, and where.
#[derive(Serialize)]
pub struct SavedFiles {
    count: usize,
    folder: String,
}

/// A session's server files, the list of them and the user's size limits.
type RemoteFiles = (
    Arc<crate::rdp_files::RdpFiles>,
    Vec<(u32, rdp_proto::ClipFile)>,
    crate::rdp_files::Limits,
);

fn remote_files(
    sessions: &Sessions,
    store: &crate::store::Store,
    id: u64,
) -> Result<RemoteFiles, String> {
    store.require_unlocked()?;
    // Not the session itself (`Live` holds its only command sender): closing the tab must
    // still end it while a save runs. (Locking does not stop a save already under way.)
    let files = sessions.get(id)?.files.clone().ok_or(trs!(
        "To nie jest sesja pulpitu zdalnego.",
        "This is not a remote desktop session."
    ))?;
    let list = files
        .remote
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if list.is_empty() {
        return Err(trs!(
            "Serwer nie ma teraz plików w schowku.",
            "The server has no files in the clipboard now."
        )
        .into());
    }
    if crate::rdp_files::too_many(&list) {
        return Err(tr!(
            "Za dużo plików i folderów naraz: najwyżej {}. Spakuj je na serwerze do archiwum.",
            "Too many files and folders at once: at most {}. Pack them into an archive on the server.",
            rdp_proto::MAX_CLIPBOARD_FILES
        ));
    }
    let limits = crate::file::Config::load(&store.data).rdp_limits();
    Ok((files, list, limits))
}

/// Saves the files the server copied into a folder the user picks (`None`: cancelled).
#[tauri::command]
pub async fn rdp_save_files<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: u64,
) -> Result<Option<SavedFiles>, String> {
    let (files, list, limits) = remote_files(&sessions, &store, id)?;
    let Some(dir) = crate::file::download_folder(&app, &store).await else {
        return Ok(None);
    };
    // Never among the program's own files: a server could add one a missing file is taken
    // for (e.g. `known_hosts` with its own keys).
    crate::rdp_files::check_save_folder(&store, &dir)?;
    // The lock may have come while the folder was picked.
    store.require_unlocked()?;
    let claim = claim_download(&files, &list)?;
    let saved =
        download(&files, &list, &dir, limits, claim)
            .await
            .map_err(|(e, saved)| match saved {
                0 => e,
                _ => tr!(
                    "{e} Zapisano wcześniej plików: {saved}.",
                    "{e} Files saved before: {saved}."
                ),
            })?;
    Ok(Some(SavedFiles {
        count: saved.files,
        folder: dir.display().to_string(),
    }))
}

/// A download's own end of the pieces slot: a weak sender (the slot holds the only strong
/// one, so taking it out of the slot ends the download) and the receiver.
type Claim = (
    mpsc::WeakSender<crate::rdp_files::Piece>,
    mpsc::Receiver<crate::rdp_files::Piece>,
);

/// Takes the pieces slot: one download at a time, of the list the caller read (`set_remote`
/// changes the list before it empties the slot, so the check under the slot's lock holds).
fn claim_download(
    files: &crate::rdp_files::RdpFiles,
    list: &[(u32, rdp_proto::ClipFile)],
) -> Result<Claim, String> {
    let mut slot = files.pieces.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.is_some() {
        return Err(trs!(
            "Zapisywanie plików już trwa.",
            "Files are already being saved."
        )
        .into());
    }
    if *files.remote.lock().unwrap_or_else(PoisonError::into_inner) != list {
        return Err(trs!(
            "Serwer skopiował coś nowego, zapisz jeszcze raz.",
            "The server copied something new, save again."
        )
        .into());
    }
    let (tx, rx) = mpsc::channel(2);
    let weak = tx.downgrade();
    *slot = Some(tx);
    Ok((weak, rx))
}

/// Gives the slot back (only if it still holds this download's sender: a new list from the
/// server took it out, and another download may hold it now).
fn release_download(
    files: &crate::rdp_files::RdpFiles,
    own: &mpsc::WeakSender<crate::rdp_files::Piece>,
) {
    let Some(own) = own.upgrade() else {
        return;
    };
    let mut slot = files.pieces.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.as_ref().is_some_and(|s| s.same_channel(&own)) {
        *slot = None;
    }
}

/// Downloads the server's files into `dir`.
async fn download(
    files: &crate::rdp_files::RdpFiles,
    list: &[(u32, rdp_proto::ClipFile)],
    dir: &std::path::Path,
    limits: crate::rdp_files::Limits,
    (own, mut pieces): Claim,
) -> Result<crate::rdp_files::Saved, (String, usize)> {
    let ask = |index, position| {
        files
            .requests
            .send(rdp_proto::Request::FileChunkWanted { index, position })
            .is_ok()
    };
    let result = crate::rdp_files::save_all(dir, list, ask, &mut pieces, limits).await;
    release_download(files, &own);
    result
}

/// Where files headed for the clipboard wait (emptied at the start and at exit).
pub(crate) fn staging_root<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Option<std::path::PathBuf> {
    Some(
        tauri::Manager::path(app)
            .app_cache_dir()
            .ok()?
            .join("schowek-rdp"),
    )
}

/// Downloads the server's files into a staging folder and puts them on this computer's
/// clipboard, with no question asked. Returns how many.
#[tauri::command]
pub async fn rdp_clip_files<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    sessions: State<'_, Sessions>,
    store: State<'_, crate::store::Store>,
    id: u64,
) -> Result<usize, String> {
    // Only the focused session replaces what the user copied here.
    if *sessions
        .grab_target
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        != Some(id)
    {
        return Err(trs!(
            "Sesja nie ma fokusu, użyj Zapisz…",
            "The session does not have focus, use Save…"
        )
        .into());
    }
    if !crate::file::Config::load(&store.data).rdp_files_clipboard {
        return Err(trs!(
            "Pliki do schowka są wyłączone, użyj Zapisz…",
            "Files to the clipboard are off, use Save…"
        )
        .into());
    }
    let (files, list, limits) = remote_files(&sessions, &store, id)?;
    if !limits.auto().fit(&list) {
        return Err(trs!("Ponad 2 GB: użyj Zapisz…", "Over 2 GB: use Save…").into());
    }
    let shown: Vec<_> = list.iter().map(|(_, f)| f.clone()).collect();
    // A copied picture (a screenshot) is neither text nor files.
    let image = || crate::os_clipboard::image().map(|i| (i.width, i.height, i.pixels));
    let (text, held, picture) = (
        crate::os_clipboard::text(),
        crate::os_clipboard::files(),
        image(),
    );
    let listed = files.list_id();
    if let Some(n) = crate::rdp_files::already_on_clipboard(listed, &shown, &held) {
        return Ok(n);
    }
    let root = staging_root(&app).ok_or(trs!(
        "Brak folderu na pliki tymczasowe.",
        "No folder for temporary files."
    ))?;
    // The slot first: a refused second download must not leave a folder behind.
    let claim = claim_download(&files, &list)?;
    let dir = match crate::rdp_files::fresh_staging(&root) {
        Ok(d) => d,
        Err(e) => {
            release_download(&files, &claim.0);
            return Err(tr!(
                "Nie można utworzyć folderu tymczasowego: {e}",
                "Cannot create a temporary folder: {e}"
            ));
        }
    };
    let saved = match download(&files, &list, &dir, limits.auto(), claim).await {
        // The user copied something here meanwhile: theirs stays.
        Ok(_)
            if (crate::os_clipboard::text(), crate::os_clipboard::files()) != (text, held)
                || image() != picture =>
        {
            Err(trs!(
                "Schowek zmienił się w trakcie, użyj Zapisz…",
                "The clipboard changed in the meantime, use Save…"
            )
            .to_string())
        }
        // Still only the focused session, and not behind the lock screen.
        Ok(_)
            if store.require_unlocked().is_err()
                || *sessions
                    .grab_target
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    != Some(id) =>
        {
            Err(trs!(
                "Sesja nie ma fokusu, użyj Zapisz…",
                "The session does not have focus, use Save…"
            )
            .to_string())
        }
        Ok(saved) => crate::os_clipboard::set_files(&saved.top).map(|()| saved),
        Err((e, _)) => Err(e),
    };
    match saved {
        Ok(saved) => {
            let n = saved.files;
            crate::rdp_files::staging_on_clipboard(dir, listed, shown, saved);
            Ok(n)
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_combination_lets_everything_go() {
        use rdp_proto::Input::{Key, ReleaseAll};
        let key = |scancode, down| Key { scancode, down };
        assert_eq!(
            Combo::AltTab.input(),
            [
                ReleaseAll,
                key(0x38, true),
                key(0x0F, true),
                key(0x0F, false),
                key(0x38, false)
            ]
        );
        assert_eq!(quality(model::RdpSpeed::Lan).frame_ms, 0);
        assert!(quality(model::RdpSpeed::Modem).low_sound);
    }

    /// Only hosts whose server checked the password may get a typed one saved.
    #[test]
    fn only_hosts_that_checked_the_password_are_reported() {
        let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        // Bastion by password, second bastion by key, target by password.
        assert_eq!(checked_hosts(&ids, &[true, false, true]), [ids[0], ids[2]]);
        // Telnet behind one bastion: only the bastion has a result, the target none.
        assert_eq!(checked_hosts(&ids[..2], &[true]), [ids[0]]);
        assert!(checked_hosts(&ids, &[]).is_empty(), "mstsc, no bastions");
    }

    /// What the UI's key window gets (`OpenError` as Tauri sends it): the hop's own type and
    /// address, never another hop's.
    #[test]
    fn an_unknown_key_names_its_type_and_the_hops_address() {
        let ids = [Uuid::new_v4(), Uuid::new_v4()];
        let names = ["bastion".to_string(), "web".to_string()];
        let addresses = [address_port("b.example", 22), address_port("fe80::1", 2222)];
        let e = hop_error(
            ssh::HopError {
                hop: 1,
                error: ssh::Error::UnknownHostKey {
                    fingerprint: "SHA256:abc".into(),
                    key_type: "RSA".into(),
                    other_key: true,
                },
            },
            &names,
            &addresses,
            &ids,
        );
        assert_eq!(
            serde_json::to_value(e).unwrap(),
            serde_json::json!({ "kind": "unknownHostKey", "host": "web", "hostId": ids[1],
                "fingerprint": "SHA256:abc", "keyType": "RSA", "address": "[fe80::1]:2222",
                "otherKey": true })
        );
        assert_eq!(addresses[0], "b.example:22");
    }
}

#[cfg(test)]
mod lock_input_tests {
    use super::keep_releases;
    use rdp_proto::Input;

    #[test]
    fn a_locked_batch_keeps_only_the_releases() {
        let mut input = vec![
            Input::MouseMove { x: 1, y: 1 },
            Input::ReleaseAll,
            Input::Key {
                scancode: 1,
                down: true,
            },
        ];
        keep_releases(&mut input);
        assert_eq!(input, [Input::ReleaseAll]);
    }

    #[test]
    fn a_question_about_a_security_key_lets_only_releases_through() {
        let key = |down| Input::Key { scancode: 2, down };
        let button = |down| Input::MouseButton { button: 0, down };
        let mut input = vec![
            key(true),
            button(true),
            Input::MouseMove { x: 1, y: 1 },
            key(false),
            button(false),
            Input::ReleaseAll,
        ];
        super::keep_ups(&mut input);
        assert_eq!(input, [key(false), button(false), Input::ReleaseAll]);
    }

    use super::serial_port_name;

    #[test]
    fn a_serial_port_is_on_this_computer() {
        for ok in ["COM3", r"\\.\COM10", "CNCA0"] {
            assert!(serial_port_name(ok), "{ok}");
        }
        for bad in [
            r"\\server\share",
            "//server/share",
            r"\\.\UNC\server\share",
            r"UNC\server\share",
            r"\\?\UNC\server\share",
        ] {
            assert!(!serial_port_name(bad), "{bad}");
        }
        // A path is a port elsewhere, not on Windows.
        assert_eq!(serial_port_name("/dev/ttyUSB0"), !cfg!(windows));
        assert_eq!(serial_port_name("UNC/server/share"), !cfg!(windows));
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;
    use rdp_proto::Request;

    type Got = Arc<Mutex<Vec<Vec<u8>>>>;

    fn channel() -> (Channel<InvokeResponseBody>, Got) {
        let got = Got::default();
        let into = got.clone();
        let channel = Channel::new(move |body| {
            if let InvokeResponseBody::Raw(frame) = body {
                into.lock().unwrap().push(frame);
            }
            Ok(())
        });
        (channel, got)
    }

    /// The first bytes (kind, x) of what arrived since the last look.
    fn kinds(got: &Got) -> Vec<(u8, u8)> {
        got.lock()
            .unwrap()
            .drain(..)
            .map(|f| (f[0], f[4]))
            .collect()
    }

    fn requests(rx: &mut mpsc::UnboundedReceiver<Request>) -> Vec<Request> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    fn window() -> (RdpWin, Arc<Mutex<Vec<Win>>>) {
        let done: Arc<Mutex<Vec<Win>>> = Arc::default();
        let into = done.clone();
        (Arc::new(move |what| into.lock().unwrap().push(what)), done)
    }

    #[test]
    fn the_picture_moves_to_a_window_and_back_on_the_same_connection() {
        let sessions = Sessions::new("known_hosts".into());
        let (id, mut rx) = sessions.fake_rdp();
        let live = sessions.get(id).unwrap();
        let (tab, at_tab) = channel();
        {
            let mut view = view_of(&live.view);
            view.home = tab;
            for kind in [
                rdp::SECURITY_KEY,
                rdp::POINTER,
                rdp::FRAME,
                rdp::RESIZED,
                rdp::POINTER_HIDDEN,
            ] {
                view.remember(&rdp::frame(kind, 0, 0, 0, 0, &[]));
            }
        }
        let (own, done) = window();
        let (out, at_window) = channel();
        assert!(
            sessions.attach(id, 0, out.clone()).is_err(),
            "no window yet"
        );
        sessions.set_window(id, own.clone(), &[]).unwrap();
        assert_eq!(*done.lock().unwrap(), [Win::Show]);
        assert!(view_of(&live.view).shown_in("main"), "until it attaches");
        *sessions.grab_target.lock().unwrap() = Some(id);

        live.flow.unacked.store(MAX_UNACKED + 1, Ordering::Release);
        sessions.attach(id, 0, out).unwrap();
        assert_eq!(*sessions.grab_target.lock().unwrap(), None);
        assert_eq!(live.flow.unacked.load(Ordering::Acquire), 0);
        // Size, the last pointer, the question; then the whole desktop again.
        let replayed = [
            (rdp::RESIZED, 0),
            (rdp::POINTER_HIDDEN, 0),
            (rdp::SECURITY_KEY, 0),
        ];
        assert_eq!(kinds(&at_window), replayed);
        assert_eq!(kinds(&at_tab), [(rdp::VIEW, 1)]);
        let repaint = [Request::Visible(false), Request::Visible(true)];
        assert_eq!(requests(&mut rx), repaint);
        let view = view_of(&live.view);
        assert!(view.shown_in(&format!("rdp-{id}")) && !view.shown_in("main"));
        drop(view);

        // The server's list and a weak link are told again too, the list marked as repeated.
        {
            let mut view = view_of(&live.view);
            view.remember(&rdp::frame(rdp::FILES, 0, 0, 0, 0, b"[]"));
            view.remember(&rdp::frame(rdp::WEAK_LINK, 1, 0, 0, 0, &[]));
        }
        sessions.set_muted(id, true).unwrap();
        assert_eq!(kinds(&at_window), [(rdp::MUTED, 1)]);
        let replayed = [
            (rdp::RESIZED, 0),
            (rdp::POINTER_HIDDEN, 0),
            (rdp::FILES, 1),
            (rdp::SECURITY_KEY, 0),
            (rdp::WEAK_LINK, 1),
            (rdp::MUTED, 1),
        ];

        // The window is gone: back to the tab, and the session goes on.
        *sessions.grab_target.lock().unwrap() = Some(id);
        sessions.window_closed(id, &own, Some("2x".into()));
        let back_to_tab = at_tab.lock().unwrap().first().unwrap()[12..].to_vec();
        let now: serde_json::Value = serde_json::from_slice(&back_to_tab).unwrap();
        assert_eq!(now["rdpScaling"], "2x");
        assert_eq!(*sessions.grab_target.lock().unwrap(), None);
        assert!(sessions.get(id).is_ok());
        let mut back = vec![(rdp::VIEW, 0)];
        back.extend(replayed);
        assert_eq!(kinds(&at_tab), back);
        assert_eq!(requests(&mut rx), repaint);
        assert!(view_of(&live.view).shown_in("main"));
        sessions.window_closed(id, &own, None);
        assert!(requests(&mut rx).is_empty(), "once");
    }

    #[test]
    fn a_lock_hides_the_window_and_stops_its_picture() {
        let sessions = Sessions::new("known_hosts".into());
        let (id, mut rx) = sessions.fake_rdp();
        let (own, done) = window();
        sessions.set_window(id, own.clone(), &[]).unwrap();
        sessions.locked();
        assert_eq!(*done.lock().unwrap(), [Win::Show, Win::Hide]);
        assert!(requests(&mut rx).contains(&Request::Visible(false)));
        // A window attaching behind the lock screen gets no picture.
        sessions.attach(id, 0, channel().0).unwrap();
        assert_eq!(requests(&mut rx), [Request::Visible(false)]);
        sessions.unlocked();
        assert_eq!(done.lock().unwrap().last(), Some(&Win::Show));
        assert!(requests(&mut rx).contains(&Request::Visible(true)));

        // One made while locked stays hidden.
        let (id, _rx) = sessions.fake_rdp();
        sessions.locked();
        let (own, done) = window();
        sessions.set_window(id, own.clone(), &[]).unwrap();
        assert!(done.lock().unwrap().is_empty());
    }

    #[test]
    fn every_monitor_window_hears_of_the_question_and_of_a_lock() {
        let area = Area {
            x: 0,
            y: 0,
            w: 4,
            h: 4,
        };
        let sessions = Sessions::new("known_hosts".into());
        let (id, _rx) = sessions.fake_rdp();
        let (own, _done) = window();
        sessions.set_window(id, own, &[area, area]).unwrap();
        let (first, at_first) = channel();
        let (second, at_second) = channel();
        sessions.attach(id, 0, first).unwrap();
        sessions.attach(id, 1, second).unwrap();
        kinds(&at_first);
        kinds(&at_second);
        let live = sessions.get(id).unwrap();
        let ask = |payload: &[u8]| {
            let message = rdp::frame(rdp::SECURITY_KEY, 0, 0, 0, 0, payload);
            let mut view = view_of(&live.view);
            view.remember(&message);
            view.send(message);
            view.asking()
        };
        assert!(ask(b"{}"));
        assert_eq!(kinds(&at_first), [(rdp::SECURITY_KEY, 0)]);
        assert_eq!(kinds(&at_second), [(rdp::SECURITY_KEY, 1)]);
        view_of(&live.view).repeat(Some(1));
        assert!(kinds(&at_second).contains(&(rdp::SECURITY_KEY, 1)));
        assert!(!ask(b"null"));
        kinds(&at_first);
        kinds(&at_second);

        sessions.locked();
        for at in [&at_first, &at_second] {
            assert_eq!(kinds(at), [(rdp::LOCKED, 1)]);
        }
        sessions.unlocked();
        for at in [&at_first, &at_second] {
            assert_eq!(kinds(at), [(rdp::LOCKED, 0)]);
        }
        // A window attaching behind the lock screen is told too.
        sessions.locked();
        let (again, at_again) = channel();
        sessions.attach(id, 1, again).unwrap();
        assert!(kinds(&at_again).contains(&(rdp::LOCKED, 1)));
    }

    #[test]
    fn a_window_that_takes_nothing_gives_the_picture_back() {
        let (tab, at_tab) = channel();
        let sink = View::sink(tab);
        let mut view = view_of(&sink);
        view.away
            .insert(0, Channel::new(|_| Err(tauri::Error::WebviewNotFound)));
        assert!(matches!(view.send(vec![0]), Sent::Lost(_)));
        assert!(matches!(view.send(vec![0]), Sent::Ok(1)));
        assert_eq!(at_tab.lock().unwrap().len(), 1);
        view.home = Channel::new(|_| Err(tauri::Error::WebviewNotFound));
        assert!(matches!(view.send(vec![0]), Sent::Dead));
    }

    fn picture(x: u16, y: u16, w: u16, h: u16) -> Vec<u8> {
        // Each pixel says where it is.
        let pixels: Vec<u8> = (y..y + h)
            .flat_map(|py| (x..x + w).flat_map(move |px| [px as u8, py as u8, 0, 255]))
            .collect();
        rdp::frame(rdp::FRAME, x, y, w, h, &pixels)
    }

    #[test]
    fn each_monitor_window_gets_its_part_of_the_desktop() {
        // 8x4 pixels: the second monitor is left of the primary.
        let areas = [
            Area {
                x: 4,
                y: 0,
                w: 4,
                h: 4,
            },
            Area {
                x: 0,
                y: 0,
                w: 4,
                h: 4,
            },
        ];
        let sessions = Sessions::new("known_hosts".into());
        let (id, mut rx) = sessions.fake_rdp();
        let (own, done) = window();
        sessions.set_window(id, own.clone(), &areas).unwrap();
        assert!(
            sessions.attach(id, 2, channel().0).is_err(),
            "no third window"
        );
        let (first, at_first) = channel();
        let (second, at_second) = channel();
        let info = sessions.attach(id, 0, first).unwrap();
        assert_eq!(info["monitor"]["x"], 4);
        assert_eq!(info["monitor"]["deskWidth"], 8);
        sessions.attach(id, 1, second).unwrap();
        requests(&mut rx);
        let live = sessions.get(id).unwrap();
        let sent = |frame: Vec<u8>| {
            at_first.lock().unwrap().clear();
            at_second.lock().unwrap().clear();
            let Sent::Ok(bytes) = view_of(&live.view).send(frame) else {
                panic!("not sent")
            };
            let (a, b) = (
                at_first.lock().unwrap().clone(),
                at_second.lock().unwrap().clone(),
            );
            assert_eq!(bytes, a.iter().chain(&b).map(Vec::len).sum::<usize>());
            (a, b)
        };
        // Across both: cut where they meet, in each window's own places.
        let (a, b) = sent(picture(3, 1, 3, 2));
        let cut = |x, at: u16| {
            let mut part = picture(at, 1, if at == 3 { 1 } else { 2 }, 2);
            part[4..6].copy_from_slice(&u16::to_le_bytes(x));
            part
        };
        assert_eq!(a, [cut(0, 4)]);
        assert_eq!(b, [cut(3, 3)]);
        // Only on one of them.
        assert_eq!(
            sent(picture(0, 0, 2, 2)),
            (vec![], vec![picture(0, 0, 2, 2)])
        );
        // The size is each window's; sound and questions go to the primary one only.
        let size = rdp::frame(rdp::RESIZED, 0, 0, 4, 4, &[]);
        let (a, b) = sent(rdp::frame(rdp::RESIZED, 0, 0, 8, 4, &[]));
        assert_eq!((a, b), (vec![size.clone()], vec![size]));
        let sound = rdp::frame(rdp::AUDIO, 0, 0, 2, 0, &[0; 4]);
        assert_eq!(sent(sound.clone()), (vec![sound], vec![]));
        // A cut-off or lying frame goes nowhere.
        let lying = rdp::frame(rdp::FRAME, 0, 0, 8, 4, &[0; 4]);
        assert_eq!(sent(lying), (vec![], vec![]));
        // One window gone: all are closed, the tab has the picture again.
        sessions.window_closed(id, &own, None);
        assert_eq!(done.lock().unwrap().last(), Some(&Win::Close));
        assert!(view_of(&live.view).shown_in("main"));
        assert!(view_of(&live.view).monitors.is_empty());
        // The event of a window replaced since changes nothing.
        let (next, _) = window();
        sessions.set_window(id, next, &areas).unwrap();
        sessions.window_closed(id, &own, None);
        assert_eq!(view_of(&live.view).monitors.len(), 2);
    }

    /// Until `got` has more than it had.
    fn more(got: &Got, what: &str) {
        let had = got.lock().unwrap().len();
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while got.lock().unwrap().len() <= had {
            assert!(std::time::Instant::now() < until, "nothing more {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The real output task, with a server that sends without end and pages that never
    /// acknowledge: it waits, and each change of receiver sets it going again.
    #[test]
    fn a_lost_window_leaves_the_same_connection_running_in_the_tab() {
        use std::io::Write as _;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicUsize::new(0));
        let accepted = connections.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut s = stream.unwrap();
                accepted.fetch_add(1, Ordering::AcqRel);
                std::thread::spawn(move || while s.write_all(&[b'x'; 4096]).is_ok() {});
            }
        });
        let sessions = Arc::new(Sessions::new("known_hosts".into()));
        let (tab, at_tab) = channel();
        let (files, file_requests) = mpsc::unbounded_channel();
        let id = tauri::async_runtime::block_on(async {
            let telnet = telnet::connect(
                "127.0.0.1",
                port,
                80,
                24,
                "vt100",
                None,
                Duration::from_secs(5),
            )
            .await
            .unwrap();
            let session = Session {
                conn: Conn::Telnet(telnet.input, None),
                out: Out::Telnet(Box::new(telnet.output)),
                rdp: true,
                swaps: Vec::new(),
                binary: true,
                clipboard: false,
                ends_on_lock: false,
                window: None,
                files: Some(Arc::new(crate::rdp_files::RdpFiles::new(files))),
                security_keys: None,
                encoding: codec::Charset::UTF8,
                keepalive: None,
                tunnels: None,
            };
            let closed = Channel::new(|_| Ok(()));
            start(
                &sessions,
                0,
                session,
                file_requests,
                View::sink(tab),
                closed,
            )
            .await
            .map_err(|_| ())
            .unwrap()
        });
        let flow = sessions.get(id).unwrap().flow.clone();
        let full = || {
            while flow.unacked.load(Ordering::Acquire) <= MAX_UNACKED {
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        full();

        let dies = Arc::new(AtomicBool::new(false));
        let (out, at_window) = channel();
        let (end, broken) = (Arc::downgrade(&sessions), dies.clone());
        let itself = Arc::new(std::sync::OnceLock::<RdpWin>::new());
        let event = itself.clone();
        let own: RdpWin = Arc::new(move |what| {
            // As the window's `Destroyed` event does.
            if what == Win::Close
                && let (Some(s), Some(own)) = (end.upgrade(), event.get())
            {
                s.window_closed(id, own, None);
            }
        });
        let _ = itself.set(own.clone());
        sessions.set_window(id, own, &[]).unwrap();
        let window = Channel::new(move |body| {
            if broken.load(Ordering::Acquire) {
                return Err(tauri::Error::WebviewNotFound);
            }
            out.send(body)
        });
        sessions.attach(id, 0, window).unwrap();
        more(&at_window, "in the window");
        full();

        dies.store(true, Ordering::Release);
        // The task waits for an answer: only the next chunk finds the window gone.
        flow.unacked.store(0, Ordering::Release);
        flow.acked.notify_one();
        more(&at_tab, "back in the tab");
        // The tab does not acknowledge, so the task waits; one answer sets it going again.
        full();
        let had = at_tab.lock().unwrap().len();
        flow.unacked.store(0, Ordering::Release);
        flow.acked.notify_one();
        full();
        assert!(
            at_tab.lock().unwrap().len() > had,
            "nothing more after that"
        );
        assert_eq!(sessions.count(), 1);
        assert_eq!(connections.load(Ordering::Acquire), 1);
        sessions.close_all();
    }

    #[test]
    fn unsharing_a_folder_closes_the_sessions_that_have_it() {
        use crate::shared_folders::Folder;
        let dir = tempfile::tempdir().unwrap();
        let sessions = super::Sessions::new(dir.path().join("known_hosts"));
        let (host, other) = (uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2));
        let folder = |write| Folder {
            path: "/a".into(),
            write,
        };
        let open = |host, write| {
            let id = sessions.fake_session(false);
            let shared = crate::shared_folders::named(&[folder(write)]);
            sessions.sharing.lock().unwrap().insert(id, (host, shared));
            id
        };
        let (writes, reads) = (open(host, true), open(host, false));
        open(other, true);
        let more = Folder {
            path: "/b".into(),
            write: true,
        };
        sessions.stop_sharing(host, &[folder(true), more]);
        assert_eq!(sessions.count(), 3);
        sessions.stop_sharing(host, &[folder(false)]);
        assert!(sessions.get(writes).is_err() && sessions.get(reads).is_ok());
        sessions.stop_sharing(host, &[]);
        assert!(sessions.get(reads).is_err());
        assert_eq!(sessions.count(), 1);
    }

    #[test]
    fn windows_client_sharing_drives_or_printers_ends_on_lock() {
        let none = mstsc::Extras {
            sound: 0,
            drives: false,
            printers: false,
            smart_cards: false,
            security_keys: true,
            colors: 32,
            performance_flags: 0,
        };
        assert!(!super::ends_on_lock(&none));
        for shares in [
            mstsc::Extras {
                drives: true,
                ..none
            },
            mstsc::Extras {
                printers: true,
                ..none
            },
            mstsc::Extras {
                smart_cards: true,
                ..none
            },
        ] {
            assert!(super::ends_on_lock(&shares));
        }
    }

    #[test]
    fn a_session_closed_here_is_not_dropped() {
        assert_eq!(end_reason(dropped_reason(), false), dropped_reason());
        assert!(!end_reason(dropped_reason(), true).starts_with(DROPPED_CODE));
        assert_eq!(end_reason("x".into(), true), "x");
    }
}
