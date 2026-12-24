//! Framed protocol between the app and the separate RDP process (over its stdin/stdout).
//!
//! Each message is a little-endian `u32` length followed by a postcard-encoded body.
//! Lengths above [`MAX_MESSAGE`] are refused before allocating. Buffers of messages that may
//! carry a secret (a password, typed keys, clipboard, file bytes) are wiped after use; screen
//! updates and pointer shapes are not, so the large ones skip it ([`Wipe`]). Byte fields are
//! `serde_bytes`: one copy instead of a byte at a time, the same bytes on the wire.

use std::io;

pub mod image;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::Zeroize as _;

/// Largest accepted message. The RDP process splits screen updates into bands well below this.
pub const MAX_MESSAGE: usize = 8 * 1024 * 1024;
/// Largest screen update band the RDP process sends (RGBA bytes).
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
/// Largest clipboard text accepted in either direction (UTF-8 bytes). Server data is untrusted.
pub const MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;

/// Largest piece of a file moved through the clipboard in one message.
pub const FILE_CHUNK: u32 = 1024 * 1024;
/// Most files and folders in one clipboard copy, either way (a longer list is refused whole,
/// never cut). A list this long stays well below [`MAX_MESSAGE`]: a path has at most
/// [`MAX_FILE_NAME`] characters.
pub const MAX_CLIPBOARD_FILES: usize = 5000;
/// Longest file name, its folders included, accepted from either side (characters, as the
/// protocol allows).
pub const MAX_FILE_NAME: usize = 259;

/// A file or folder on a clipboard. A copied folder comes as itself and then everything in it.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipFile {
    /// Its own name, no directories.
    pub name: String,
    /// Bytes (0 for a folder).
    pub size: u64,
    /// The folders it is in, from the copied one down; empty: it was copied itself.
    pub folder: Vec<String>,
    pub is_dir: bool,
}

impl ClipFile {
    /// Length of its path as the protocol sends it, in UTF-16 units.
    pub fn path_len(&self) -> usize {
        self.folder.len()
            + self
                .folder
                .iter()
                .chain([&self.name])
                .map(|n| n.encode_utf16().count())
                .sum::<usize>()
    }
}

/// What a server wants a FIDO2 security key to do (WebAuthn in a program on the server). The
/// key, its PIN and the question to the user are the app's: this process only passes it on.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct KeyRequest {
    pub id: u32,
    /// Register the key; `false`: sign in with it.
    pub register: bool,
    pub verify: KeyVerify,
    /// Keep the account on the key.
    pub resident: bool,
    /// How long the server waits; 0: not given.
    pub timeout_ms: u32,
    /// The CTAP parameters (a CBOR map), as the server sent them: untrusted.
    #[serde(with = "serde_bytes")]
    pub ctap: Vec<u8>,
}

/// Whether the user is to be checked (PIN, fingerprint).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyVerify {
    Required,
    Preferred,
    Discouraged,
}

/// Largest [`KeyRequest::ctap`] and [`KeyAnswer::ctap`] (a key's own messages end at 7609 bytes;
/// a server's list of accounts may be longer than one).
pub const MAX_KEY_BYTES: usize = 64 * 1024;

/// The answer to a [`KeyRequest`].
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyAnswer {
    /// 0, or a Windows error: then the rest is not sent.
    pub hresult: u32,
    /// The key's CTAP answer: a status byte, then CBOR.
    #[serde(with = "serde_bytes")]
    pub ctap: Vec<u8>,
    pub product: String,
    pub aaguid: [u8; 16],
    pub max_message: u32,
    pub max_large_blob: u32,
    /// Windows' bits: 1 USB, 2 NFC, 4 Bluetooth.
    pub transports: u32,
    /// The key checks the user by itself (a fingerprint reader).
    pub built_in_verification: bool,
}

/// App -> RDP process.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub enum Request {
    Connect(Connect),
    Input(Vec<Input>),
    /// New desktop size in physical pixels; `scale` is the desktop scale factor in percent.
    Resize {
        width: u16,
        height: u16,
        scale: u32,
    },
    /// The local clipboard text, offered to the server (sent when the session gets focus).
    ClipboardText(String),
    /// Local files offered to the server instead (names and sizes; contents only on request).
    /// `offer` numbers the lists: the same one again changes nothing, and [`Event::FileRead`]
    /// says which list its index is on. An empty list ends the offer.
    ClipboardFiles {
        offer: u32,
        files: Vec<ClipFile>,
    },
    /// Get one piece (at most [`FILE_CHUNK`] bytes) of the server's file `index`, from `position`.
    FileChunkWanted {
        index: u32,
        position: u64,
    },
    /// The answer to [`Event::FileRead`]: bytes of a local file, or `None` if it could not be read.
    FileData {
        stream_id: u32,
        #[serde(with = "serde_bytes")]
        data: Option<Vec<u8>>,
    },
    Close,
    /// The local clipboard image, offered to the server (PNG, at most
    /// [`image::MAX_CLIPBOARD_IMAGE_BYTES`]). Last, so earlier messages keep their numbers.
    ClipboardImage(#[serde(with = "serde_bytes")] Vec<u8>),
    /// The answer to [`Event::SecurityKey`] with this number.
    SecurityKey {
        id: u32,
        answer: KeyAnswer,
    },
    /// Windows: [`Event::SecurityKey`] with this number may go to the system, which asks the
    /// user and the key itself (it lets no other program talk to a key).
    SecurityKeyBySystem(u32),
    /// The hosts file was locked (`true`) or unlocked: no smart card calls while locked.
    Locked(bool),
    /// The answer to [`Event::MayReconnect`].
    Reconnect(bool),
    /// The session is shown (`true`, so at the start) or not: not shown, no [`Event::Frame`] is
    /// sent and the server is asked to stop sending the picture; shown again, the whole desktop.
    /// Last, so earlier messages keep their numbers.
    Visible(bool),
    /// Another speed mode: the server takes it only at a connect, so the process connects again
    /// (with the password it has) after the usual [`Event::MayReconnect`]. Last, as above.
    Quality(Quality),
    /// One desktop over several monitors (at least two, exactly one primary, at 0,0; the others
    /// may be left of or above it). A [`Request::Resize`] goes back to one. Last, as above.
    Monitors(Vec<Monitor>),
}

/// Most monitors of one desktop (the protocol's limit).
pub const MAX_MONITORS: usize = 16;

/// One monitor of [`Request::Monitors`], in pixels.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Monitor {
    pub left: i32,
    pub top: i32,
    pub width: u16,
    pub height: u16,
    /// Desktop scale factor in percent.
    pub scale: u32,
    pub primary: bool,
}

/// What a speed mode changes.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Quality {
    /// What the server leaves out (RDP performance flags).
    pub performance_flags: u32,
    /// Changes of the picture go to the app at most this often (ms); 0: as they come. The
    /// protocol has no frame rate of its own: the server sends what it sends.
    pub frame_ms: u16,
    /// Sound at 22.05 kHz preferred over 44.1 kHz.
    pub low_sound: bool,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub struct Connect {
    /// Where to connect (the target, or a local port forwarded through an SSH bastion).
    pub host: String,
    pub port: u16,
    /// The server's real name, for TLS and CredSSP (equals `host` without a bastion).
    pub server_name: String,
    pub username: String,
    pub password: String,
    pub domain: Option<String>,
    /// Desktop size in physical pixels.
    pub width: u16,
    pub height: u16,
    /// Desktop scale factor in percent (100 = no scaling; 200 on a 2x HiDPI screen).
    pub scale: u32,
    /// Certificate fingerprint recorded for this host earlier, if any.
    pub known_cert: Option<String>,
    /// Fingerprint the user accepted for an unknown certificate.
    pub trust_cert: Option<String>,
    /// Share the clipboard (text); `false`: the clipboard channel is not even offered.
    pub clipboard: bool,
    /// TCP keepalive on the connection, in seconds; 0: off.
    pub keepalive: u32,
    /// Seconds to wait for the connection.
    pub connect_timeout: u32,
    /// Colour depth (16, 24 or 32 bits).
    pub colors: u8,
    pub quality: Quality,
    /// The host allows a server without NLA (TLS only): the password then goes to it in the
    /// Client Info PDU, after the certificate check.
    pub without_nla: bool,
    /// Play the server's sound here (the RDPSND channel); `false`: the channel is not offered
    /// and the server plays nothing for this session.
    pub sound: bool,
    /// Let the server use this computer's smart cards (the RDPDR channel); `false`: the channel
    /// is not offered.
    pub smart_cards: bool,
    /// Let programs on the server ask for a FIDO2 security key here (the WebAuthn dynamic
    /// channel); `false`: the channel is refused.
    pub security_keys: bool,
    /// Folders of this computer the server sees as drives (the RDPDR channel); empty: none.
    pub drives: Vec<SharedFolder>,
    /// Most bytes the server may write into them in this session.
    pub write_limit: u64,
    /// Print queues of this computer (CUPS) the server gets as printers (the RDPDR channel),
    /// the first one as the default; empty: none.
    pub printers: Vec<String>,
    /// Sign in with Kerberos; `None`: as without it. Boxed: it would swell every request.
    pub kerberos: Option<Box<Kerberos>>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
pub struct Kerberos {
    /// The user's domain; `None`: from the user name.
    pub realm: Option<String>,
    /// `host[:port]`; `None`: the system's.
    pub kdc: Option<String>,
    /// The server's name in Kerberos; `None`: `server_name`.
    pub name: Option<String>,
    /// NTLM when the KDC cannot be reached or does not know the server (the server may also pick
    /// NTLM itself, and an IP address as the name means NTLM).
    pub fallback: bool,
}

/// One folder shared with the server.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct SharedFolder {
    /// As the server names the drive.
    pub name: String,
    pub path: String,
    /// The server may change what is in it, not only read.
    pub write: bool,
}

impl Drop for Connect {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.password);
    }
}

impl std::fmt::Debug for Connect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connect")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &"***")
            .finish_non_exhaustive()
    }
}

/// Keyboard and mouse input, in desktop pixel coordinates.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    MouseMove {
        x: u16,
        y: u16,
    },
    /// 0 = left, 1 = middle, 2 = right, 3/4 = back/forward (DOM `MouseEvent.button`).
    MouseButton {
        button: u8,
        down: bool,
    },
    /// Positive = away from the user / to the right.
    Wheel {
        units: i16,
        horizontal: bool,
    },
    /// PC set-1 scancode; extended keys have 0xE0 in the high byte (e.g. 0xE048 = Up).
    Key {
        scancode: u16,
        down: bool,
    },
    /// Release every pressed key and button (window lost focus).
    ReleaseAll,
    /// This computer's lock keys, once the desktop has the keyboard. The server takes every key
    /// as up with it, so the RDP process drops it while one is held.
    Locks {
        caps: bool,
        num: bool,
        scroll: bool,
    },
}

/// RDP process -> app.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub enum Event {
    /// Not seen before: ask the user, then reconnect with `trust_cert`.
    UnknownCertificate {
        fingerprint: String,
    },
    /// Differs from `known_cert`: possible interception. The process refuses to continue.
    CertificateChanged {
        fingerprint: String,
    },
    Connected {
        width: u16,
        height: u16,
        fingerprint: String,
    },
    /// RGBA pixels of a rectangle, row by row.
    Frame {
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        #[serde(with = "serde_bytes")]
        rgba: Vec<u8>,
    },
    /// The desktop size changed (after a resize or reactivation); the screen must be redrawn.
    Resized {
        width: u16,
        height: u16,
    },
    /// The server's mouse pointer shape.
    Pointer(Pointer),
    /// Text the server put on its clipboard (already limited to `MAX_CLIPBOARD_BYTES`).
    ClipboardText(String),
    /// The server copied files: only their list, nothing is downloaded until the app asks.
    RemoteFiles(Vec<ClipFile>),
    /// A piece of a server file asked for with [`Request::FileChunkWanted`]; `None`: refused.
    /// Shorter than asked: the end of the file.
    FileChunk {
        index: u32,
        #[serde(with = "serde_bytes")]
        data: Option<Vec<u8>>,
    },
    /// The server wants bytes of a local file the app offered; answer with [`Request::FileData`].
    FileRead {
        stream_id: u32,
        offer: u32,
        index: u32,
        position: u64,
        size: u32,
    },
    /// Connecting failed (bad password, unreachable host, ...).
    Error {
        message: String,
    },
    Closed {
        reason: String,
    },
    /// An image the server put on its clipboard (PNG made by the RDP process from the server's
    /// bitmap, at most [`image::MAX_CLIPBOARD_IMAGE_BYTES`]). Last, so earlier ones keep their numbers.
    ClipboardImage(#[serde(with = "serde_bytes")] Vec<u8>),
    /// Sound from the server: 16-bit little-endian PCM, `channels` interleaved, at `rate` Hz
    /// (at most [`MAX_AUDIO_BYTES`]). Last, so earlier ones keep their numbers.
    Audio {
        rate: u32,
        channels: u16,
        #[serde(with = "serde_bytes")]
        pcm: Vec<u8>,
    },
    /// Linux: the server would send video (H.264), but GStreamer has no plugin for the graphics
    /// card here: the one for NVIDIA, or the one for Intel and AMD. Last, as above.
    MissingPlugin {
        nvidia: bool,
    },
    /// The server asks for a security key; one at a time. Answer with [`Request::SecurityKey`]
    /// or, on Windows, [`Request::SecurityKeyBySystem`].
    SecurityKey(KeyRequest),
    /// The server no longer waits for this one: stop asking the user.
    SecurityKeyStopped(u32),
    /// The system is done with the request of [`Request::SecurityKeyBySystem`]; the server has
    /// its answer.
    SecurityKeyDone(u32),
    /// A new connection to the server is needed (a resize): it waits for [`Request::Reconnect`],
    /// as only the app knows whether the file is unlocked and the certificate still trusted.
    MayReconnect,
    /// The server measured the link and it became weak, or good again. Last, as above.
    WeakLink(bool),
    /// A document the server printed here did not reach the queue of this name. Last, as above.
    PrintFailed(String),
    /// The connection went away by itself; `Closed` with the words follows. Last, as above.
    Dropped,
}

/// Largest sound block passed on (about a second of 48 kHz stereo); larger ones are dropped.
pub const MAX_AUDIO_BYTES: usize = 256 * 1024;

/// Whether an `Event::Error` message means the credentials were rejected (so the app
/// can ask for a password instead of just showing the error).
pub fn is_auth_failure(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    [
        "credssp",
        "logon",
        "authentication",
        "access denied",
        "logon_failure",
    ]
    .iter()
    .any(|k| m.contains(k))
}

/// Largest pointer image passed on (pixels per side); bigger ones fall back to the default.
pub const MAX_POINTER_SIDE: u16 = 256;

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub enum Pointer {
    Default,
    Hidden,
    /// RGBA (not premultiplied), `hot_x`/`hot_y` is the click point.
    Bitmap {
        width: u16,
        height: u16,
        hot_x: u16,
        hot_y: u16,
        #[serde(with = "serde_bytes")]
        rgba: Vec<u8>,
    },
}

/// Whether a message's buffers are wiped after use. Exhaustive on purpose: a new message
/// must decide. Only screen pixels and pointer shapes are left as they are.
pub trait Wipe {
    fn wipe(&self) -> bool;
}

impl Wipe for Request {
    fn wipe(&self) -> bool {
        match self {
            // Passwords, typed keys (also on a remote login screen), clipboard, file bytes.
            Request::Connect(_)
            | Request::Input(_)
            | Request::ClipboardText(_)
            | Request::ClipboardFiles { .. }
            | Request::FileData { .. }
            | Request::Resize { .. }
            | Request::FileChunkWanted { .. }
            | Request::Close
            | Request::ClipboardImage(_)
            | Request::SecurityKey { .. }
            | Request::SecurityKeyBySystem(_)
            | Request::Locked(_)
            | Request::Reconnect(_)
            | Request::Visible(_)
            | Request::Quality(_)
            | Request::Monitors(_) => true,
        }
    }
}

impl Wipe for Event {
    fn wipe(&self) -> bool {
        match self {
            Event::Frame { .. }
            | Event::Pointer(_)
            | Event::Audio { .. }
            | Event::MissingPlugin { .. } => false,
            Event::UnknownCertificate { .. }
            | Event::CertificateChanged { .. }
            | Event::Connected { .. }
            | Event::Resized { .. }
            | Event::ClipboardText(_)
            | Event::RemoteFiles(_)
            | Event::FileChunk { .. }
            | Event::FileRead { .. }
            | Event::Error { .. }
            | Event::Closed { .. }
            | Event::ClipboardImage(_)
            | Event::SecurityKey(_)
            | Event::SecurityKeyStopped(_)
            | Event::SecurityKeyDone(_)
            | Event::MayReconnect
            | Event::Dropped
            | Event::WeakLink(_)
            | Event::PrintFailed(_) => true,
        }
    }
}

/// A message's bytes; wiped when dropped (also when a write is abandoned) if `wipe`.
struct Body {
    bytes: Vec<u8>,
    wipe: bool,
}

impl Drop for Body {
    fn drop(&mut self) {
        if self.wipe {
            self.bytes.zeroize();
        }
    }
}

/// The message's body, refused above [`MAX_MESSAGE`].
fn encode<T: Serialize + Wipe>(message: &T) -> io::Result<Body> {
    let wipe = message.wipe();
    let bytes = if wipe {
        // Sized first and written in place: a growing buffer would leave copies of the secret
        // behind in memory it gave back.
        let len = postcard::serialize_with_flavor(message, postcard::ser_flavors::Size::default())
            .map_err(io::Error::other)?;
        if len > MAX_MESSAGE {
            return Err(io::Error::other("message too large"));
        }
        let mut body = Body {
            bytes: vec![0u8; len],
            wipe,
        };
        postcard::to_slice(message, &mut body.bytes).map_err(io::Error::other)?;
        return Ok(body);
    } else {
        postcard::to_stdvec(message).map_err(io::Error::other)?
    };
    if bytes.len() > MAX_MESSAGE {
        return Err(io::Error::other("message too large"));
    }
    Ok(Body { bytes, wipe })
}

/// A buffer for the body announced by `len` (after `prefix`, the read of it); `None` when the
/// stream ended cleanly instead.
fn body_for(prefix: io::Result<()>, len: [u8; 4]) -> io::Result<Option<Body>> {
    match prefix {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too large",
        ));
    }
    // Wiped unless it turns out to be a message that needs no wiping.
    Ok(Some(Body {
        bytes: vec![0u8; len],
        wipe: true,
    }))
}

fn decode<T: DeserializeOwned + Wipe>(mut body: Body) -> io::Result<T> {
    let message: T = postcard::from_bytes(&body.bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    body.wipe = message.wipe();
    Ok(message)
}

pub async fn write<W: AsyncWrite + Unpin, T: Serialize + Wipe>(
    w: &mut W,
    message: &T,
) -> io::Result<()> {
    let body = encode(message)?;
    w.write_all(&(body.bytes.len() as u32).to_le_bytes())
        .await?;
    w.write_all(&body.bytes).await?;
    w.flush().await
}

/// Next message, or `None` at a clean end of stream.
pub async fn read<R: AsyncRead + Unpin, T: DeserializeOwned + Wipe>(
    r: &mut R,
) -> io::Result<Option<T>> {
    let mut len = [0u8; 4];
    let prefix = r.read_exact(&mut len).await.map(drop);
    let Some(mut body) = body_for(prefix, len)? else {
        return Ok(None);
    };
    r.read_exact(&mut body.bytes).await?;
    decode(body).map(Some)
}

/// [`write`] on a blocking writer. The RDP process writes its stdout like this, on a thread of
/// its own: tokio's stdout hands every write to its blocking pool and copies it into a buffer
/// of its own (not wiped).
pub fn write_blocking<W: io::Write, T: Serialize + Wipe>(w: &mut W, message: &T) -> io::Result<()> {
    let body = encode(message)?;
    w.write_all(&(body.bytes.len() as u32).to_le_bytes())?;
    w.write_all(&body.bytes)?;
    w.flush()
}

/// [`read`] on a blocking reader (the RDP process's stdin, on a thread of its own).
pub fn read_blocking<R: io::Read, T: DeserializeOwned + Wipe>(r: &mut R) -> io::Result<Option<T>> {
    let mut len = [0u8; 4];
    let prefix = r.read_exact(&mut len);
    let Some(mut body) = body_for(prefix, len)? else {
        return Ok(None);
    };
    r.read_exact(&mut body.bytes)?;
    decode(body).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn roundtrip<T: Serialize + DeserializeOwned + Wipe>(m: &T) -> T {
        let mut buf = Vec::new();
        write(&mut buf, m).await.unwrap();
        read(&mut buf.as_slice()).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn messages_roundtrip() {
        let c = Request::Connect(Connect {
            host: "win01".into(),
            port: 3389,
            server_name: "win01".into(),
            username: "admin".into(),
            password: "pw".into(),
            domain: Some("CORP".into()),
            width: 1280,
            height: 720,
            scale: 100,
            known_cert: None,
            trust_cert: Some("SHA256:x".into()),
            clipboard: false,
            keepalive: 0,
            connect_timeout: 20,
            colors: 16,
            quality: Quality {
                performance_flags: 1,
                ..Quality::default()
            },
            sound: true,
            smart_cards: false,
            security_keys: false,
            without_nla: false,
            drives: Vec::new(),
            write_limit: 0,
            printers: Vec::new(),
            kerberos: Some(Box::new(Kerberos {
                realm: Some("CORP".into()),
                kdc: None,
                name: None,
                fallback: true,
            })),
        });
        assert_eq!(roundtrip(&c).await, c);
        let i = Request::Input(vec![
            Input::Key {
                scancode: 0xE048,
                down: true,
            },
            Input::ReleaseAll,
        ]);
        assert_eq!(roundtrip(&i).await, i);
        let f = Event::Frame {
            x: 1,
            y: 2,
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 255],
        };
        assert_eq!(roundtrip(&f).await, f);
    }

    /// The blocking pair (the RDP process's side) puts the same bytes on the wire.
    #[tokio::test]
    async fn blocking_and_async_frames_are_the_same_bytes() {
        let m = Request::ClipboardText("zażółć".into());
        let mut a = Vec::new();
        write(&mut a, &m).await.unwrap();
        let mut b = Vec::new();
        write_blocking(&mut b, &m).unwrap();
        assert_eq!(a, b);
        let mut r = b.as_slice();
        assert_eq!(read_blocking::<_, Request>(&mut r).unwrap(), Some(m));
        // A clean end, then a message cut short.
        assert_eq!(read_blocking::<_, Request>(&mut r).unwrap(), None);
        assert!(read_blocking::<_, Request>(&mut &a[..a.len() - 1]).is_err());
        let too_big = ((MAX_MESSAGE + 1) as u32).to_le_bytes();
        assert!(read_blocking::<_, Request>(&mut &too_big[..]).is_err());
    }

    /// Bytes the app and the RDP process exchanged before byte fields were `serde_bytes`: an
    /// older RDP process (or app) must still be understood.
    #[test]
    fn byte_fields_keep_their_wire_format() {
        let cases: [(Event, &[u8]); 5] = [
            (
                Event::Frame {
                    x: 1,
                    y: 2,
                    width: 1,
                    height: 1,
                    rgba: vec![1, 2, 3, 255],
                },
                &[3, 1, 2, 1, 1, 4, 1, 2, 3, 255],
            ),
            (
                Event::Pointer(Pointer::Bitmap {
                    width: 1,
                    height: 1,
                    hot_x: 0,
                    hot_y: 0,
                    rgba: vec![9, 8, 7, 6],
                }),
                &[5, 2, 1, 1, 0, 0, 4, 9, 8, 7, 6],
            ),
            (
                Event::FileChunk {
                    index: 3,
                    data: Some(vec![200, 201]),
                },
                &[8, 3, 1, 2, 200, 201],
            ),
            (
                Event::FileChunk {
                    index: 3,
                    data: None,
                },
                &[8, 3, 0],
            ),
            (
                Event::Audio {
                    rate: 44100,
                    channels: 2,
                    pcm: vec![1, 2],
                },
                &[13, 196, 216, 2, 2, 2, 1, 2],
            ),
        ];
        for (event, bytes) in cases {
            assert_eq!(postcard::to_stdvec(&event).unwrap(), bytes, "{event:?}");
            assert_eq!(postcard::from_bytes::<Event>(bytes).unwrap(), event);
        }
        let data = Request::FileData {
            stream_id: 5,
            data: Some(vec![1; 130]),
        };
        let bytes = postcard::to_stdvec(&data).unwrap();
        assert_eq!(
            &bytes[..6],
            &[6, 5, 1, 130, 1, 1],
            "a varint length past 127"
        );
        assert_eq!(postcard::from_bytes::<Request>(&bytes).unwrap(), data);
    }

    #[test]
    fn only_screen_updates_skip_the_wipe() {
        assert!(Request::Close.wipe() && Request::Input(Vec::new()).wipe());
        assert!(!Event::Pointer(Pointer::Default).wipe());
        assert!(Event::ClipboardText(String::new()).wipe());
    }

    #[test]
    fn debug_hides_the_password() {
        let c = Connect {
            host: "h".into(),
            port: 1,
            server_name: "h".into(),
            username: "u".into(),
            password: "topsecret".into(),
            domain: None,
            width: 1,
            height: 1,
            scale: 100,
            known_cert: None,
            trust_cert: None,
            clipboard: true,
            keepalive: 30,
            connect_timeout: 20,
            colors: 32,
            quality: Quality::default(),
            sound: false,
            smart_cards: false,
            security_keys: false,
            without_nla: false,
            drives: Vec::new(),
            write_limit: 0,
            printers: Vec::new(),
            kerberos: None,
        };
        assert!(!format!("{c:?}").contains("topsecret"));
    }

    #[tokio::test]
    async fn oversized_length_is_refused_before_allocating() {
        let huge = (u32::MAX).to_le_bytes();
        let r: io::Result<Option<Request>> = read(&mut &huge[..]).await;
        assert_eq!(r.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn eof_truncation_and_garbage() {
        let r: Option<Request> = read(&mut &[][..]).await.unwrap();
        assert!(r.is_none(), "clean end of stream");
        let truncated = [10u8, 0, 0, 0, 1, 2];
        assert!(read::<_, Request>(&mut &truncated[..]).await.is_err());
        let garbage = [3u8, 0, 0, 0, 0xff, 0xff, 0xff];
        assert!(read::<_, Event>(&mut &garbage[..]).await.is_err());
    }
}
