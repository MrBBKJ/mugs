//! The clipboard over RFB: the Extended Clipboard (UTF-8, zlib) where the server has it, else
//! plain cut text, which is Latin-1.

use std::io::{Read as _, Write as _};

use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use vnc_rs::X11Event;

/// Longest text either way, in bytes of its message.
const MAX_TEXT: usize = 1024 * 1024;

const TEXT: u32 = 1;
const CAPS: u32 = 1 << 24;
const REQUEST: u32 = 1 << 25;
const PEEK: u32 = 1 << 26;
const NOTIFY: u32 = 1 << 27;
const PROVIDE: u32 = 1 << 28;

#[derive(Default)]
pub(super) struct Clipboard {
    /// The actions the server takes; `None`: no Extended Clipboard.
    server: Option<u32>,
    /// What the server may still ask for, packed once: it may ask many times.
    offered: Option<Vec<u8>>,
}

fn extended(flags: u32, data: &[u8]) -> X11Event {
    let mut bytes = flags.to_be_bytes().to_vec();
    bytes.extend_from_slice(data);
    X11Event::CutText(true, bytes)
}

impl Clipboard {
    /// The local clipboard for the server; empty: nothing is on offer any more.
    pub(super) fn offer(&mut self, text: &str, out: &mut Vec<X11Event>) {
        let text: String = text
            .replace("\r\n", "\n")
            .chars()
            .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
            .collect();
        let had = self.offered.take().is_some();
        let text = (!text.is_empty() && text.len() <= MAX_TEXT / 2).then_some(text);
        match self.server {
            Some(actions) if actions & NOTIFY != 0 => {
                self.offered = text.as_deref().and_then(pack);
                if self.offered.is_some() || had {
                    let formats = if self.offered.is_some() { TEXT } else { 0 };
                    out.push(extended(NOTIFY | formats, &[]));
                }
            }
            Some(_) => {
                self.offered = text.as_deref().and_then(pack);
                self.provide(out);
            }
            None => {
                if let Some(text) = text {
                    let latin1 = |c: char| u8::try_from(u32::from(c)).unwrap_or(b'?');
                    out.push(X11Event::CutText(false, text.chars().map(latin1).collect()));
                }
            }
        }
    }

    fn provide(&self, out: &mut Vec<X11Event>) {
        if let Some(data) = &self.offered {
            out.push(extended(PROVIDE | TEXT, data));
        }
    }

    /// A cut text message from the server: answers into `out`; the text, when there is one.
    pub(super) fn receive(
        &mut self,
        is_extended: bool,
        bytes: &[u8],
        out: &mut Vec<X11Event>,
    ) -> Option<String> {
        if !is_extended {
            let text: String = bytes.iter().map(|&b| char::from(b)).collect();
            return (!text.is_empty()).then_some(text);
        }
        let (flags, data) = bytes.split_first_chunk::<4>()?;
        let flags = u32::from_be_bytes(*flags);
        if flags & CAPS != 0 {
            self.server = Some(flags);
            // Size 0: text is only sent when asked for.
            out.push(extended(
                CAPS | REQUEST | PEEK | NOTIFY | PROVIDE | TEXT,
                &0_u32.to_be_bytes(),
            ));
        } else if flags & PROVIDE != 0 {
            return (flags & TEXT != 0).then(|| unpack(data)).flatten();
        } else if flags & NOTIFY != 0 {
            if flags & TEXT != 0 {
                out.push(extended(REQUEST | TEXT, &[]));
            }
        } else if flags & REQUEST != 0 {
            if flags & TEXT != 0 {
                self.provide(out);
            }
        } else if flags & PEEK != 0 {
            let formats = if self.offered.is_some() { TEXT } else { 0 };
            out.push(extended(NOTIFY | formats, &[]));
        }
        None
    }
}

/// A `provide` of `text`; `None`: it does not compress under the message limit, so is not sent.
fn pack(text: &str) -> Option<Vec<u8>> {
    // CRLF and a closing NUL, as the extension has it.
    let mut wire = text.replace('\n', "\r\n").into_bytes();
    wire.push(0);
    let mut packed = ZlibEncoder::new(Vec::new(), Compression::default());
    let size = (wire.len() as u32).to_be_bytes();
    packed.write_all(&size).ok()?;
    packed.write_all(&wire).ok()?;
    packed.finish().ok().filter(|d| d.len() + 4 <= MAX_TEXT)
}

/// The text of a `provide`: it comes first (the lowest format bit). Nothing is unpacked past
/// the limit, whatever size the server claims.
fn unpack(data: &[u8]) -> Option<String> {
    let mut stream = ZlibDecoder::new(data);
    let mut size = [0; 4];
    stream.read_exact(&mut size).ok()?;
    let size = u32::from_be_bytes(size) as usize;
    if size > MAX_TEXT {
        return None;
    }
    let mut text = vec![0; size];
    stream.read_exact(&mut text).ok()?;
    if text.last() == Some(&0) {
        text.pop();
    }
    let text = String::from_utf8_lossy(&text).replace("\r\n", "\n");
    (!text.is_empty()).then_some(text)
}
