//! VNC (RFB) through `vnc-rs`, in this process. One task owns the client, keeps the picture and
//! hands it to the session as the same frames the built-in RDP client uses. Nothing is
//! encrypted and the server's identity is not checked (the protocol has neither). The library
//! is a changed copy: `vendor/vnc-rs/MUGS.md`.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;
use tokio::time::Instant;
use vnc_rs::{
    PixelFormat, Rect, VncClient, VncConnector, VncEncoding, VncError, VncEvent, X11Event,
};
use zeroize::Zeroizing;

use crate::rdp;

mod clipboard;
use clipboard::Clipboard;

/// Largest piece the library takes from the network at once: it queues up to 4096 of them, so
/// this bounds what a server can make us hold (32 MiB instead of 256).
const PIECE: usize = 8 * 1024;
/// Changed areas kept apart before they are merged into one.
const MAX_DIRTY: usize = 16;
/// Ask for changes this often while they come (about 60 pictures a second), and this often
/// when nothing does.
const BUSY: Duration = Duration::from_millis(16);
const IDLE: Duration = Duration::from_secs(1);
/// A first change waits this long at least, so that the tiles of one picture go together.
const GATHER: Duration = Duration::from_millis(5);

fn due_after(ticked: Instant, now: Instant) -> Instant {
    (ticked + BUSY).max(now + GATHER)
}
/// A server that takes no input for this long is gone.
const STUCK: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });
/// Keyboard and mouse from the page, in desktop pixels.
#[derive(serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum Input {
    MouseMove {
        x: u16,
        y: u16,
    },
    /// DOM `MouseEvent.button`: 0 left, 1 middle, 2 right, 3 back (4 has no place in RFB).
    MouseButton {
        button: u8,
        down: bool,
    },
    /// 120 per notch; positive = away from the user / to the right.
    Wheel {
        units: i16,
        horizontal: bool,
    },
    /// DOM `KeyboardEvent.code` (which key) and `.key` (what it types).
    Key {
        code: String,
        key: String,
        down: bool,
    },
    ReleaseAll,
}

impl Input {
    /// Lets something go (allowed behind the lock screen).
    pub(crate) fn releases(&self) -> bool {
        matches!(
            self,
            Input::MouseButton { down: false, .. }
                | Input::Key { down: false, .. }
                | Input::ReleaseAll
        )
    }
}

pub(crate) enum Cmd {
    Input(Vec<Input>),
    /// The local clipboard for the server.
    Clipboard(String),
    Visible(bool),
}

pub(crate) enum Msg {
    /// A frame for the webview (see `rdp::frame`).
    Frame(Vec<u8>),
    Clipboard(String),
    /// Why the session ended, when there is something to say.
    Ended(Option<String>),
}

pub(crate) enum Error {
    /// No password, or not the right one.
    Auth {
        tried: bool,
    },
    /// The server offers only Apple's login, and the host has no user name.
    NeedUser,
    Failed(String),
}

pub(crate) struct Connected {
    pub commands: mpsc::Sender<Cmd>,
    pub output: mpsc::Receiver<Msg>,
    pub size: (u16, u16),
    /// The server accepted the password.
    pub password_used: bool,
}

struct Capped<S>(S);

impl<S: AsyncRead + Unpin> AsyncRead for Capped<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let mut piece = [0; PIECE];
        let mut part = ReadBuf::new(&mut piece[..buf.remaining().min(PIECE)]);
        let done = Pin::new(&mut self.0).poll_read(cx, &mut part);
        buf.put_slice(part.filled());
        done
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Capped<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

/// Signs in over `stream` and starts the session's task, which keeps `keep` (the bastions
/// that carry the tunnel). A user name means macOS login where the server offers it: pass one
/// only when it was approved ([`crate::approvals::VNC_ACCOUNT`]) or typed now. The caller limits
/// the time.
pub(crate) async fn connect<S, K>(
    stream: S,
    user: Option<&str>,
    password: Option<Zeroizing<String>>,
    keep: K,
) -> Result<Connected, Error>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + Sync + 'static,
    K: Send + 'static,
{
    let asked = Arc::new(AtomicBool::new(false));
    let mut connector = VncConnector::new(Capped(stream))
        .allow_shared(true)
        .set_pixel_format(PixelFormat::rgba());
    // Not Tight (it may send JPEG) nor TRLE (the library reads it wrong).
    for e in [
        VncEncoding::Zrle,
        VncEncoding::CopyRect,
        VncEncoding::Raw,
        VncEncoding::CursorPseudo,
        VncEncoding::DesktopSizePseudo,
        VncEncoding::ExtendedDesktopSizePseudo,
        VncEncoding::ExtendedClipboardPseudo,
    ] {
        connector = connector.add_encoding(e);
    }
    let mut ard = false;
    if let (Some(user), Some(password)) = (user, &password) {
        connector = connector.set_ard_credentials(user, password.as_str());
        ard = true;
    }
    let tried = password.is_some();
    if let Some(password) = password {
        let asked = Arc::clone(&asked);
        connector = connector.set_auth_method(async move {
            asked.store(true, Ordering::Release);
            Ok::<_, VncError>(password.to_string())
        });
    }
    let fail = |e: VncError| {
        let asked = asked.load(Ordering::Acquire);
        match e {
            VncError::NoPassword => Error::Auth { tried: false },
            VncError::WrongPassword | VncError::ArdAuthFailed(_) => Error::Auth { tried: true },
            // RFB 3.8 says why in the server's own words.
            VncError::General(_) if asked => Error::Auth { tried },
            // Apple's login needs both.
            VncError::NoSecurityType { apple: true } if user.is_none() => Error::NeedUser,
            VncError::NoSecurityType { apple: true } if !tried => Error::Auth { tried: false },
            e => Error::Failed(reason(&e)),
        }
    };
    let client = connector
        .build()
        .map_err(fail)?
        .try_start()
        .await
        .map_err(fail)?
        .finish()
        .map_err(fail)?;
    // The first event is the size of the screen.
    let size = match client.recv_event().await.map_err(fail)? {
        VncEvent::SetResolution(s) => (s.width, s.height),
        _ => return Err(Error::Failed(reason(&VncError::ConnectError))),
    };
    // `ard` alone: macOS login asks no callback. Where the server wanted no password after
    // all, this says it was used, which only matters for one typed after a refusal.
    let password_used = asked.load(Ordering::Acquire) || ard;
    let (commands, rx) = mpsc::channel(64);
    let (tx, output) = mpsc::channel(1);
    tokio::spawn(async move {
        run(client, Screen::new(size), rx, tx).await;
        drop(keep);
    });
    Ok(Connected {
        commands,
        output,
        size,
        password_used,
    })
}

fn reason(e: &VncError) -> String {
    match e {
        VncError::General(said) => rdp::shown_reason(said),
        VncError::InvalidImageData | VncError::WrongPixelFormat | VncError::WrongServerMessage => {
            trs!(
                "Serwer VNC przysłał błędne albo za duże dane (najwięcej 8,3 mln pikseli).",
                "The VNC server sent invalid or too large data (at most 8.3 million pixels)."
            )
            .into()
        }
        VncError::ArdTooLong => trs!(
            "Nazwa użytkownika i hasło macOS mogą mieć najwyżej po 63 bajty.",
            "The macOS user name and password can be at most 63 bytes each."
        )
        .into(),
        VncError::InvalidSecurityTyep(_)
        | VncError::ArdNotOffered
        | VncError::NoSecurityType { .. } => trs!(
            "Serwer VNC wymaga logowania, którego program nie obsługuje.",
            "The VNC server asks for a sign-in the program does not support."
        )
        .into(),
        VncError::IoError(e) => rdp::shown_reason(&e.to_string()),
        _ => trs!(
            "Nie udało się połączyć z serwerem VNC.",
            "Could not connect to the VNC server."
        )
        .into(),
    }
}

async fn run(
    client: VncClient,
    mut screen: Screen,
    mut commands: mpsc::Receiver<Cmd>,
    output: mpsc::Sender<Msg>,
) {
    let mut keys = Keys {
        mac: cfg!(target_os = "macos"),
        ..Keys::default()
    };
    let mut clipboard = Clipboard::default();
    // Changes wait for the tick, so that the tiles of one picture go to the page together.
    let mut flush = false;
    let mut asked = Instant::now();
    // The next tick, and the last one.
    let (mut next, mut ticked) = (asked + IDLE, asked);
    let (mut changed, mut visible) = (false, true);
    // Set when the server takes no more input: nothing is sent, what it said is read to the
    // end, this long at most.
    let mut deaf: Option<Instant> = None;
    let reason = loop {
        flush &= screen.waiting();
        // Hidden (a minimized window), only the server's clipboard goes to the page.
        let waiting = visible && flush || !visible && screen.clipboard.is_some();
        // Something to do: a tick soon, else the slow pace (nothing wakes an idle session).
        if visible && (changed || screen.waiting() && !flush) {
            next = next.min(due_after(ticked, Instant::now()));
        }
        let input = tokio::select! {
            command = commands.recv() => match command {
                Some(Cmd::Input(list)) => {
                    let mut events = Vec::new();
                    for i in list {
                        keys.apply(i, screen.size, &mut events);
                    }
                    events
                }
                Some(Cmd::Clipboard(text)) => {
                    let mut events = Vec::new();
                    clipboard.offer(&text, &mut events);
                    events
                }
                Some(Cmd::Visible(shown)) => {
                    visible = shown;
                    changed |= shown;
                    Vec::new()
                }
                None => break None,
            },
            event = client.recv_event() => match event {
                Ok(VncEvent::Error(said)) => break Some(rdp::shown_reason(&said)),
                Ok(VncEvent::CutText(extended, bytes)) => {
                    let mut events = Vec::new();
                    let text = clipboard.receive(extended, &bytes, &mut events);
                    if let Some(text) = text {
                        screen.clipboard = Some(text);
                    }
                    events
                }
                Ok(event) => {
                    changed = true;
                    match screen.apply(event) {
                        Ok(true) => vec![X11Event::FullRefresh],
                        Ok(false) => Vec::new(),
                        Err(e) => break Some(reason(&e)),
                    }
                }
                Err(_) => break None,
            },
            permit = output.reserve(), if waiting => {
                let Ok(permit) = permit else { break None };
                let message = if visible {
                    screen.next()
                } else {
                    screen.clipboard.take().map(Msg::Clipboard)
                };
                if let Some(message) = message {
                    permit.send(message);
                }
                Vec::new()
            }
            () = tokio::time::sleep_until(next) => {
                flush = true;
                let now = Instant::now();
                ticked = now;
                // Not while the page is behind: the server then waits.
                let due = changed && output.capacity() > 0 || now - asked >= IDLE;
                let asks = visible && due;
                // A hidden session, or one just asked, waits its turn; a late page is looked
                // for again soon (the top of the loop).
                next = if asks || !visible { now + IDLE } else { (asked + IDLE).max(now + BUSY) };
                if asks {
                    (changed, asked) = (false, now);
                    vec![X11Event::Refresh]
                } else {
                    Vec::new()
                }
            }
            () = tokio::time::sleep_until(deaf.unwrap_or(next)), if deaf.is_some() => break None,
            () = output.closed() => break None,
        };
        let mut stuck = false;
        for event in input {
            if deaf.is_some() {
                break;
            }
            match tokio::time::timeout(STUCK, client.input(event)).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => deaf = Some(Instant::now() + STUCK),
                Err(_) => {
                    stuck = true;
                    break;
                }
            }
        }
        if stuck {
            break None;
        }
    };
    let _ = client.close().await;
    // What the server drew last, then why it ended.
    let _ = tokio::time::timeout(STUCK, async {
        while let Some(message) = visible.then(|| screen.next()).flatten() {
            output.send(message).await?;
        }
        output.send(Msg::Ended(reason)).await
    })
    .await;
}

/// The picture as the server has drawn it (RGBA), and what the page has not been told yet.
struct Screen {
    size: (u16, u16),
    pixels: Vec<u8>,
    resized: bool,
    pointer: Option<Vec<u8>>,
    clipboard: Option<String>,
    /// Changed areas: left, top, right, bottom.
    dirty: Vec<[u16; 4]>,
}

impl Screen {
    fn new(size: (u16, u16)) -> Screen {
        let mut screen = Screen {
            size: (0, 0),
            pixels: Vec::new(),
            resized: false,
            pointer: None,
            clipboard: None,
            dirty: Vec::new(),
        };
        screen.resize(size.0, size.1);
        screen
    }

    fn resize(&mut self, width: u16, height: u16) -> bool {
        // The library checked the size (8.3 million pixels at most).
        if (width, height) == self.size {
            return false;
        }
        self.size = (width, height);
        self.pixels = [0, 0, 0, 255].repeat(usize::from(width) * usize::from(height));
        self.resized = true;
        self.dirty.clear();
        true
    }

    /// The bytes of each row of the area, if it is on the screen.
    fn rows(&self, r: &Rect) -> Result<impl DoubleEndedIterator<Item = usize> + use<>, VncError> {
        if u32::from(r.x) + u32::from(r.width) > u32::from(self.size.0)
            || u32::from(r.y) + u32::from(r.height) > u32::from(self.size.1)
        {
            return Err(VncError::InvalidImageData);
        }
        let (stride, left) = (usize::from(self.size.0) * 4, usize::from(r.x) * 4);
        let rows = usize::from(r.y)..usize::from(r.y) + usize::from(r.height);
        Ok(rows.map(move |y| y * stride + left))
    }

    /// `true`: the screen has another size now.
    fn apply(&mut self, event: VncEvent) -> Result<bool, VncError> {
        match event {
            VncEvent::SetResolution(s) => return Ok(self.resize(s.width, s.height)),
            VncEvent::DesktopUpdate(u) => {
                if let Some(l) = u.layout {
                    return Ok(self.resize(l.width, l.height));
                }
            }
            VncEvent::RawImage(r, data) => {
                let row = usize::from(r.width) * 4;
                if data.len() != row * usize::from(r.height) || row == 0 {
                    return Err(VncError::InvalidImageData);
                }
                for (at, line) in self.rows(&r)?.zip(data.chunks_exact(row)) {
                    let to = &mut self.pixels[at..at + row];
                    to.copy_from_slice(line);
                    // The fourth byte is padding the server fills as it likes.
                    for pixel in to.as_chunks_mut::<4>().0 {
                        pixel[3] = 255;
                    }
                }
                self.mark(&r);
            }
            VncEvent::Copy(to, from) => {
                let row = usize::from(to.width) * 4;
                if (to.width, to.height) != (from.width, from.height) {
                    return Err(VncError::InvalidImageData);
                }
                let pairs = self.rows(&from)?.zip(self.rows(&to)?);
                // Bottom up when moving down: rows not yet copied must not be overwritten.
                if to.y > from.y {
                    for (from, to) in pairs.collect::<Vec<_>>().into_iter().rev() {
                        self.pixels.copy_within(from..from + row, to);
                    }
                } else {
                    for (from, to) in pairs {
                        self.pixels.copy_within(from..from + row, to);
                    }
                }
                self.mark(&to);
            }
            VncEvent::SetCursor(r, rgba) => {
                let side = rdp_proto::MAX_POINTER_SIDE;
                self.pointer = Some(if r.width == 0 || r.height == 0 {
                    rdp::frame(rdp::POINTER_HIDDEN, 0, 0, 0, 0, &[])
                } else if r.width > side
                    || r.height > side
                    || rgba.len() != usize::from(r.width) * usize::from(r.height) * 4
                {
                    rdp::frame(rdp::POINTER_DEFAULT, 0, 0, 0, 0, &[])
                } else {
                    let hot = (r.x.min(r.width - 1), r.y.min(r.height - 1));
                    rdp::frame(rdp::POINTER, hot.0, hot.1, r.width, r.height, &rgba)
                });
            }
            VncEvent::Bell | VncEvent::SetPixelFormat(_) => {}
            // JPEG only comes with Tight, which was not asked for.
            _ => return Err(VncError::InvalidImageData),
        }
        Ok(false)
    }

    fn mark(&mut self, r: &Rect) {
        let new = [r.x, r.y, r.x + r.width, r.y + r.height];
        let union = |a: [u16; 4], b: [u16; 4]| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        };
        // Touching or overlapping areas become one (tiles of one rectangle come in turn).
        let touches =
            |a: &[u16; 4]| a[0] <= new[2] && new[0] <= a[2] && a[1] <= new[3] && new[1] <= a[3];
        match self.dirty.iter().position(touches) {
            Some(i) => self.dirty[i] = union(self.dirty[i], new),
            None if self.dirty.len() < MAX_DIRTY => self.dirty.push(new),
            None => {
                let all = self.dirty.drain(..).fold(new, union);
                self.dirty.push(all);
            }
        }
    }

    fn waiting(&self) -> bool {
        self.resized || self.pointer.is_some() || self.clipboard.is_some() || !self.dirty.is_empty()
    }

    fn next(&mut self) -> Option<Msg> {
        let (width, height) = self.size;
        if std::mem::take(&mut self.resized) {
            return Some(Msg::Frame(rdp::frame(
                rdp::RESIZED,
                0,
                0,
                width,
                height,
                &[],
            )));
        }
        if let Some(text) = self.clipboard.take() {
            return Some(Msg::Clipboard(text));
        }
        if let Some(pointer) = self.pointer.take() {
            return Some(Msg::Frame(pointer));
        }
        let [left, top, right, bottom] = self.dirty.pop()?;
        let r = Rect {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        };
        let row = usize::from(r.width) * 4;
        let mut frame = rdp::frame(rdp::FRAME, r.x, r.y, r.width, r.height, &[]);
        frame.reserve_exact(row * usize::from(r.height));
        for at in self.rows(&r).ok()? {
            frame.extend_from_slice(&self.pixels[at..at + row]);
        }
        Some(Msg::Frame(frame))
    }
}

/// What is held down on the server.
#[derive(Default)]
struct Keys {
    /// By physical key: the release names what the press did, whatever Shift does meanwhile.
    held: HashMap<String, u32>,
    buttons: u8,
    at: (u16, u16),
    /// Wheel units not yet a whole notch, vertical and horizontal.
    wheel: [i32; 2],
    /// This computer is a Mac.
    mac: bool,
}

const CONTROL_L: u32 = 0xffe3;

impl Keys {
    fn apply(&mut self, input: Input, size: (u16, u16), out: &mut Vec<X11Event>) {
        let key = |sym: u32, down: bool| X11Event::KeyEvent((sym, down).into());
        let pointer = |k: &Keys, mask: u8| X11Event::PointerEvent((k.at.0, k.at.1, mask).into());
        match input {
            Input::MouseMove { x, y } => {
                self.at = (
                    x.min(size.0.saturating_sub(1)),
                    y.min(size.1.saturating_sub(1)),
                );
                out.push(pointer(self, self.buttons));
            }
            Input::MouseButton { button, down } => {
                let bit = match button {
                    0..=2 => 1 << button,
                    3 => 0x80,
                    _ => return,
                };
                self.buttons = if down {
                    self.buttons | bit
                } else {
                    self.buttons & !bit
                };
                out.push(pointer(self, self.buttons));
            }
            Input::Wheel { units, horizontal } => {
                let sum = &mut self.wheel[usize::from(horizontal)];
                *sum += i32::from(units);
                let notches = *sum / 120;
                *sum %= 120;
                let bit = match (horizontal, notches > 0) {
                    (false, true) => 8,
                    (false, false) => 16,
                    (true, false) => 32,
                    (true, true) => 64,
                };
                for _ in 0..notches.unsigned_abs().min(10) {
                    out.push(pointer(self, self.buttons | bit));
                    out.push(pointer(self, self.buttons));
                }
            }
            Input::Key {
                code,
                key: typed,
                down,
            } => {
                // As noVNC does it: a Mac tells of Caps Lock once per change, not of a
                // press and a release.
                if self.mac && code == "CapsLock" {
                    out.extend([key(0xffe5, true), key(0xffe5, false)]);
                    return;
                }
                if !down {
                    if let Some(sym) = self.held.remove(&code) {
                        out.push(key(sym, false));
                    }
                    return;
                }
                // Windows sends AltGr as Control + AltRight; the character says it all, and a
                // Control held on the server would turn it into a shortcut.
                if typed == "AltGraph" {
                    if let Some(sym) = self.held.remove("ControlLeft") {
                        out.push(key(sym, false));
                    }
                    return;
                }
                if code.len() > 32 || self.held.len() >= 32 {
                    return;
                }
                if let Some(&sym) = self.held.get(&code) {
                    out.push(key(sym, true));
                    return;
                }
                let Some(sym) = keysym(&code, &typed) else {
                    return;
                };
                // A Mac's Option types characters and its Command is where Alt is elsewhere
                // (as noVNC maps them): the server must not see Alt with "ą".
                let sym = match sym {
                    0xffe9 if self.mac => 0xff7e,
                    0xffea if self.mac => 0xfe03,
                    0xffeb if self.mac => 0xffe9,
                    0xffec if self.mac => 0xffeb,
                    sym => sym,
                };
                // Nor of a release while Command is held: Cmd+C would leave "c" down.
                let command = |c: &str| matches!(c, "MetaLeft" | "MetaRight");
                // Shift, Control and Option are reported released, and Cmd+Shift+S needs Shift held.
                let modifier = ["Shift", "Control", "Alt", "Meta"]
                    .iter()
                    .any(|m| code.starts_with(m));
                if self.mac && !modifier && self.held.keys().any(|c| command(c)) {
                    out.extend([key(sym, true), key(sym, false)]);
                    return;
                }
                self.held.insert(code, sym);
                out.push(key(sym, true));
            }
            Input::ReleaseAll => {
                out.extend(self.held.drain().map(|(_, sym)| key(sym, false)));
                if self.buttons != 0 {
                    self.buttons = 0;
                    out.push(pointer(self, 0));
                }
            }
        }
    }
}

/// The X11 keysym for a DOM key.
fn keysym(code: &str, key: &str) -> Option<u32> {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return match u32::from(c) {
            c @ (0x20..=0x7e | 0xa0..=0xff) => Some(c),
            c if c >= 0x100 => Some(0x0100_0000 + c),
            _ => None,
        };
    }
    let right = u32::from(code.ends_with("Right"));
    Some(match key {
        "Backspace" => 0xff08,
        "Tab" => 0xff09,
        "Enter" if code == "NumpadEnter" => 0xff8d,
        "Enter" => 0xff0d,
        "Pause" => 0xff13,
        "ScrollLock" => 0xff14,
        "Escape" => 0xff1b,
        "Home" => 0xff50,
        "ArrowLeft" => 0xff51,
        "ArrowUp" => 0xff52,
        "ArrowRight" => 0xff53,
        "ArrowDown" => 0xff54,
        "PageUp" => 0xff55,
        "PageDown" => 0xff56,
        "End" => 0xff57,
        "PrintScreen" => 0xff61,
        "Insert" => 0xff63,
        "ContextMenu" => 0xff67,
        "NumLock" => 0xff7f,
        "Shift" => 0xffe1 + right,
        "Control" => CONTROL_L + right,
        "CapsLock" => 0xffe5,
        "Alt" => 0xffe9 + right,
        "Meta" => 0xffeb + right,
        "Delete" => 0xffff,
        f => {
            let n: u32 = f.strip_prefix('F')?.parse().ok()?;
            (1..=24).contains(&n).then(|| 0xffbd + n)?
        }
    })
}

#[cfg(test)]
mod tests;
