//! CLIPRDR backend for text, files and images. The app owns the OS clipboard and the disk; this
//! side only moves data. Server data is untrusted: text is size-limited; of a server's file copy
//! only the list is fetched by itself (folders included, names cut, its length limited), the
//! contents only when the app asks, one limited piece at a time; an image comes as a
//! bitmap (CF_DIB, size-limited, parsed in `dib`), never in a format the app would decode.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use ironrdp_cliprdr::backend::{ClipboardMessage, CliprdrBackend};
use ironrdp_cliprdr::pdu::{
    ClipboardFileAttributes, ClipboardFormatName, FileContentsFlags, FileDescriptor,
};
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
    OwnedFormatDataResponse,
};
use ironrdp_core::impl_as_any;
use rdp_proto::{ClipFile, FILE_CHUNK, MAX_CLIPBOARD_BYTES, MAX_CLIPBOARD_FILES, MAX_FILE_NAME};
use tokio::sync::mpsc::UnboundedSender;

const TEXT: ClipboardFormatId = ClipboardFormatId::CF_UNICODETEXT;
const DIB: ClipboardFormatId = ClipboardFormatId::CF_DIB;
/// Largest server bitmap taken: the largest allowed image, its header and a colour table.
pub const MAX_DIB_BYTES: usize = (rdp_proto::image::MAX_IMAGE_PIXELS as usize) * 4 + 4096;

/// What the backend asks the session loop to do.
pub enum Note {
    /// Drive the CLIPRDR channel (copy/paste/data).
    Cliprdr(ClipboardMessage),
    /// The server's clipboard text, to hand to the app.
    RemoteText(String),
    /// The server's clipboard bitmap (DIB, size-limited, not yet parsed).
    RemoteImage(Vec<u8>),
    /// The local image converted for the server (DIB; `None`: unusable), for offer number `.0`.
    LocalImage(u64, Option<Vec<u8>>),
    /// The server asked for our text or image: the session loop copies it, only then, once.
    Serve(ClipboardFormatId),
    /// The server asked what we have to paste (the list is copied only when sent).
    Advertise,
    /// The server copied files: their list, and the lock id to fetch them with.
    /// Each with its size, if the server gave one.
    RemoteFiles(Vec<(ClipFile, Option<u64>)>, Option<u32>),
    /// A piece of a server file (`None`: refused, or longer than `FILE_CHUNK`; the app cuts it
    /// to what it asked for).
    FileChunk {
        stream_id: u32,
        data: Option<Vec<u8>>,
    },
    /// The server wants bytes of a local file.
    FileRead {
        stream_id: u32,
        offer: u32,
        index: u32,
        position: u64,
        size: u32,
    },
}

/// What is offered to the server: text, files or an image (set when the session gets focus);
/// one at a time. `offer` counts the changes, so a late image conversion cannot replace what
/// was copied after it.
#[derive(Debug, Default)]
pub struct LocalClip {
    pub text: Option<String>,
    pub files: Vec<ClipFile>,
    /// The app's number of the list in `files`.
    pub files_offer: u32,
    /// As the server gets it (DIB).
    pub image: Option<Vec<u8>>,
    pub offer: u64,
    /// An answer with the text or the image is on its way: further requests are refused until
    /// it is sent (each would be a copy of up to 64 MiB).
    pub serving: bool,
}

impl LocalClip {
    /// A new offer: whatever was on offer before ends.
    pub fn renew(&mut self) -> u64 {
        self.text = None;
        self.files.clear();
        self.image = None;
        self.offer += 1;
        self.offer
    }

    /// The answer to the server's [`Note::Serve`]; an error when that is no longer on offer.
    pub fn serve(&mut self, format: ClipboardFormatId) -> OwnedFormatDataResponse {
        self.serving = false;
        match (&self.text, &self.image) {
            (Some(text), _) if format == TEXT => OwnedFormatDataResponse::new_unicode_string(text),
            (_, Some(bits)) if format == DIB => OwnedFormatDataResponse::new_data(bits.clone()),
            _ => OwnedFormatDataResponse::new_error(),
        }
    }

    /// Ends what is on offer, and an image being converted. True if the server was told of
    /// something (it must now be told of nothing).
    pub fn withdraw(&mut self) -> bool {
        let offered = self.text.is_some() || !self.files.is_empty() || self.image.is_some();
        self.renew();
        offered
    }
}

/// A request that would put something on offer: none is taken while the hosts file is locked.
pub fn offers(request: &rdp_proto::Request) -> bool {
    use rdp_proto::Request as R;
    match request {
        R::ClipboardText(text) => !text.is_empty(),
        R::ClipboardFiles { files, .. } => !files.is_empty(),
        R::ClipboardImage(_) => true,
        _ => false,
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    #[test]
    fn nothing_stays_on_offer_behind_the_lock() {
        let mut l = LocalClip::default();
        assert!(!l.withdraw(), "the server's own clipboard is left alone");
        l.text = Some("secret".into());
        let before = l.offer;
        assert!(l.withdraw());
        assert!(l.text.is_none());
        assert_ne!(l.offer, before, "a late image is dropped");

        assert!(offers(&rdp_proto::Request::ClipboardText("x".into())));
        assert!(offers(&rdp_proto::Request::ClipboardImage(Vec::new())));
        assert!(!offers(&rdp_proto::Request::ClipboardText(String::new())));
        assert!(!offers(&rdp_proto::Request::Close));
    }
}

pub type Local = Arc<Mutex<LocalClip>>;

#[derive(Debug)]
pub struct TextClipboard {
    pub notes: UnboundedSender<Note>,
    pub local: Local,
    /// The format asked for last: a data response does not say which format it holds.
    pub pending: Option<ClipboardFormatId>,
    /// The channel finished its initialization.
    pub ready: bool,
    /// Which of our lists each lock of the server's holds: during a paste it goes on asking by
    /// the index on that list, also after something else was copied here.
    pub locks: HashMap<u32, u32>,
}

impl_as_any!(TextClipboard);

impl TextClipboard {
    fn send(&self, m: ClipboardMessage) {
        let _ = self.notes.send(Note::Cliprdr(m));
    }

    /// Tells the server what we have to paste: files, text, or nothing (an empty list).
    pub fn advertise(local: &Local) -> ClipboardMessage {
        let l = local.lock().unwrap_or_else(PoisonError::into_inner);
        if !l.files.is_empty() {
            return ClipboardMessage::SendInitiateFileCopy(
                l.files
                    .iter()
                    .map(|f| {
                        let d = FileDescriptor::new(f.name.clone())
                            .with_relative_path(f.folder.join("\\"));
                        if f.is_dir {
                            d.with_attributes(ClipboardFileAttributes::DIRECTORY)
                        } else {
                            d.with_file_size(f.size)
                                .with_attributes(ClipboardFileAttributes::NORMAL)
                        }
                    })
                    .collect(),
            );
        }
        ClipboardMessage::SendInitiateCopy(if l.text.is_some() {
            vec![ClipboardFormat::new(TEXT)]
        } else if l.image.is_some() {
            vec![ClipboardFormat::new(DIB)]
        } else {
            vec![]
        })
    }
}

/// Text from the server, if it is acceptable (Unicode text within the size limit).
pub fn remote_text(response: &FormatDataResponse<'_>) -> Option<String> {
    // UTF-16 is at most twice the UTF-8 limit for the text we accept.
    if response.is_error() || response.data().len() > 2 * MAX_CLIPBOARD_BYTES {
        return None;
    }
    let text = response.to_unicode_string().ok()?;
    let text = text.trim_end_matches('\0');
    (text.len() <= MAX_CLIPBOARD_BYTES).then(|| text.to_owned())
}

impl CliprdrBackend for TextClipboard {
    fn temporary_directory(&self) -> &str {
        ""
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        // Files by streams, names without paths, a locked snapshot while a download runs.
        ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES
            | ClipboardGeneralCapabilityFlags::STREAM_FILECLIP_ENABLED
            | ClipboardGeneralCapabilityFlags::FILECLIP_NO_FILE_PATHS
            | ClipboardGeneralCapabilityFlags::CAN_LOCK_CLIPDATA
    }

    fn on_ready(&mut self) {
        self.ready = true;
        // Copied on the server before our own list was accepted: fetched now.
        if let Some(format) = self.pending {
            self.send(ClipboardMessage::SendInitiatePaste(format));
        }
    }

    fn on_request_format_list(&mut self) {
        let _ = self.notes.send(Note::Advertise);
    }

    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        // The server's clipboard now: our offer is no longer on it, so nothing of it can be
        // read (and an image still being converted is not offered after all).
        self.local
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .renew();
        // Files: only their list is fetched now (`on_remote_file_list`), the contents later.
        let wanted = if let Some(files) = formats
            .iter()
            .find(|f| f.name.as_ref() == Some(&ClipboardFormatName::FILE_LIST))
        {
            Some(files.id)
        } else if formats.iter().any(|f| f.id == TEXT) {
            Some(TEXT)
        } else if formats.iter().any(|f| f.id == DIB) {
            Some(DIB)
        } else {
            None
        };
        self.pending = wanted;
        // The library refuses a paste before the channel is ready (`on_ready` asks then).
        if let Some(format) = wanted.filter(|_| self.ready) {
            self.send(ClipboardMessage::SendInitiatePaste(format));
        }
    }

    fn on_remote_file_list(&mut self, files: &[FileDescriptor], clip_data_id: Option<u32>) {
        let _ = self
            .notes
            .send(Note::RemoteFiles(remote_files(files), clip_data_id));
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        let mut l = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        let offered = match request.format {
            TEXT => l.text.is_some(),
            DIB => l.image.is_some(),
            _ => false,
        };
        if offered && !l.serving {
            l.serving = true;
            drop(l);
            let _ = self.notes.send(Note::Serve(request.format));
        } else {
            drop(l);
            self.send(ClipboardMessage::SendFormatData(
                OwnedFormatDataResponse::new_error(),
            ));
        }
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        // Read as what was asked for, never as anything else (a bitmap is not text).
        match self.pending.take() {
            Some(TEXT) => {
                if let Some(text) = remote_text(&response) {
                    let _ = self.notes.send(Note::RemoteText(text));
                }
            }
            Some(DIB) if !response.is_error() && response.data().len() <= MAX_DIB_BYTES => {
                let _ = self.notes.send(Note::RemoteImage(response.data().to_vec()));
            }
            _ => {}
        }
    }

    fn on_file_contents_request(&mut self, r: FileContentsRequest) {
        // The library already checked the index against the list the server means.
        let index = u32::try_from(r.index).unwrap_or(u32::MAX);
        let (offer, size) = {
            let l = self.local.lock().unwrap_or_else(PoisonError::into_inner);
            let locked = r.data_id.and_then(|id| self.locks.get(&id));
            // Another list, or no files on offer now: an error, never another file's bytes.
            let file = locked
                .is_none_or(|&o| o == l.files_offer)
                .then(|| l.files.get(index as usize))
                .flatten();
            (l.files_offer, file.map(|f| f.size))
        };
        if r.flags.contains(FileContentsFlags::SIZE) {
            self.send(ClipboardMessage::SendFileContentsResponse(match size {
                Some(size) => FileContentsResponse::new_size_response(r.stream_id, size),
                None => FileContentsResponse::new_error(r.stream_id),
            }));
        } else if size.is_none() {
            self.send(ClipboardMessage::SendFileContentsResponse(
                FileContentsResponse::new_error(r.stream_id),
            ));
        } else {
            let _ = self.notes.send(Note::FileRead {
                stream_id: r.stream_id,
                offer,
                index,
                position: r.position,
                size: r.requested_size.min(FILE_CHUNK),
            });
        }
    }

    fn on_file_contents_response(&mut self, r: FileContentsResponse<'_>) {
        let ok = !r.is_error() && r.data().len() <= FILE_CHUNK as usize;
        let _ = self.notes.send(Note::FileChunk {
            stream_id: r.stream_id(),
            data: ok.then(|| r.data().to_vec()),
        });
    }

    fn on_lock(&mut self, id: LockDataId) {
        let l = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        // The library limits the locks it holds (and unlocks the oldest one here).
        if l.files.is_empty() {
            self.locks.remove(&id.0);
        } else {
            self.locks.insert(id.0, l.files_offer);
        }
    }

    fn on_unlock(&mut self, id: LockDataId) {
        self.locks.remove(&id.0);
    }
}

/// The server's list as passed to the app: files and folders with the folders they are in
/// (the library already took `..`, drives and leading slashes out of the paths), names cut to
/// `MAX_FILE_NAME` characters. One more than `MAX_CLIPBOARD_FILES` at most: the app then sees
/// the list is too long and refuses it whole. The app checks names again before writing.
pub fn remote_files(files: &[FileDescriptor]) -> Vec<(ClipFile, Option<u64>)> {
    let cut = |name: &str| name.chars().take(MAX_FILE_NAME).collect::<String>();
    files
        .iter()
        .take(MAX_CLIPBOARD_FILES + 1)
        .map(|f| {
            let is_dir = f
                .attributes
                .is_some_and(|a| a.contains(ClipboardFileAttributes::DIRECTORY));
            let size = f.file_size.filter(|_| !is_dir);
            let file = ClipFile {
                name: cut(&f.name),
                size: size.unwrap_or(0),
                folder: cut(f.relative_path.as_deref().unwrap_or_default())
                    .split('\\')
                    .filter(|c| !c.is_empty())
                    .map(str::to_owned)
                    .collect(),
                is_dir,
            };
            (file, size)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::unbounded_channel;

    fn backend() -> (TextClipboard, tokio::sync::mpsc::UnboundedReceiver<Note>) {
        let (notes, rx) = unbounded_channel();
        (
            TextClipboard {
                notes,
                local: Local::default(),
                pending: None,
                ready: true,
                locks: HashMap::new(),
            },
            rx,
        )
    }

    #[test]
    fn server_text_is_requested_and_handed_over() {
        let (mut b, mut rx) = backend();
        b.on_remote_copy(&[
            ClipboardFormat::new(ClipboardFormatId::new(1)),
            ClipboardFormat::new(TEXT),
        ]);
        assert!(
            matches!(rx.try_recv(), Ok(Note::Cliprdr(ClipboardMessage::SendInitiatePaste(f))) if f == TEXT)
        );
        b.on_format_data_response(FormatDataResponse::new_unicode_string("zażółć"));
        assert!(matches!(rx.try_recv(), Ok(Note::RemoteText(t)) if t == "zażółć"));
    }

    #[test]
    fn a_paste_under_way_never_gets_bytes_of_files_copied_later() {
        let (mut b, mut rx) = backend();
        let offer = |b: &TextClipboard, offer, names: &[&str]| {
            let mut l = b.local.lock().unwrap();
            l.renew();
            l.files_offer = offer;
            l.files = names
                .iter()
                .map(|n| ClipFile {
                    name: (*n).into(),
                    size: 5,
                    ..Default::default()
                })
                .collect();
        };
        let ask = |b: &mut TextClipboard, data_id, flags| {
            b.on_file_contents_request(FileContentsRequest {
                stream_id: 1,
                index: 1,
                flags,
                position: 0,
                requested_size: 5,
                data_id,
            });
        };
        let (range, size) = (FileContentsFlags::RANGE, FileContentsFlags::SIZE);
        let refused = |n| matches!(n, Ok(Note::Cliprdr(ClipboardMessage::SendFileContentsResponse(r))) if r.is_error());
        offer(&b, 1, &["a", "b"]);
        b.on_lock(LockDataId(7));
        ask(&mut b, Some(7), range);
        assert!(matches!(
            rx.try_recv(),
            Ok(Note::FileRead {
                offer: 1,
                index: 1,
                ..
            })
        ));
        offer(&b, 2, &["c", "d"]);
        for flags in [range, size] {
            ask(&mut b, Some(7), flags);
            assert!(refused(rx.try_recv()), "the old list");
        }
        for lock in [None, Some(8)] {
            if let Some(id) = lock {
                b.on_lock(LockDataId(id));
            }
            ask(&mut b, lock, range);
            assert!(matches!(rx.try_recv(), Ok(Note::FileRead { offer: 2, .. })));
        }
        b.on_unlock(LockDataId(7));
        assert_eq!(b.locks.len(), 1);
        // Text was copied since: no files at all.
        b.local.lock().unwrap().renew();
        ask(&mut b, Some(8), range);
        assert!(refused(rx.try_recv()));
    }

    #[test]
    fn non_text_formats_are_not_requested() {
        let (mut b, mut rx) = backend();
        b.on_remote_copy(&[ClipboardFormat::new(ClipboardFormatId::new(2))]);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn oversized_or_failed_server_data_is_dropped() {
        let (mut b, mut rx) = backend();
        b.pending = Some(TEXT);
        b.on_format_data_response(FormatDataResponse::new_unicode_string(
            &"x".repeat(MAX_CLIPBOARD_BYTES + 1),
        ));
        b.pending = Some(TEXT);
        b.on_format_data_response(FormatDataResponse::new_error());
        b.pending = Some(DIB);
        b.on_format_data_response(FormatDataResponse::new_data(vec![0; MAX_DIB_BYTES + 1]));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_server_bitmap_is_asked_for_and_never_taken_as_text() {
        let (mut b, mut rx) = backend();
        b.on_remote_copy(&[ClipboardFormat::new(DIB)]);
        assert!(
            matches!(rx.try_recv(), Ok(Note::Cliprdr(ClipboardMessage::SendInitiatePaste(f))) if f == DIB)
        );
        // UTF-16 text where a bitmap was asked for: handed on as a bitmap (the parser then
        // refuses it), never as text.
        b.on_format_data_response(FormatDataResponse::new_unicode_string("abc"));
        assert!(matches!(rx.try_recv(), Ok(Note::RemoteImage(_))));
        // A reply nobody asked for: dropped.
        b.on_format_data_response(FormatDataResponse::new_unicode_string("abc"));
        assert!(rx.try_recv().is_err());
        // Text is preferred over a bitmap.
        b.on_remote_copy(&[ClipboardFormat::new(DIB), ClipboardFormat::new(TEXT)]);
        assert!(
            matches!(rx.try_recv(), Ok(Note::Cliprdr(ClipboardMessage::SendInitiatePaste(f))) if f == TEXT)
        );
    }

    #[test]
    fn a_local_image_is_offered_as_a_bitmap_and_any_copy_ends_it() {
        let (mut b, mut rx) = backend();
        b.local.lock().unwrap().image = Some(vec![1, 2, 3]);
        assert!(matches!(
            TextClipboard::advertise(&b.local),
            ClipboardMessage::SendInitiateCopy(f) if f == vec![ClipboardFormat::new(DIB)]
        ));
        // Asked for twice before the first answer went out: one copy, the second refused.
        b.on_format_data_request(FormatDataRequest { format: DIB });
        b.on_format_data_request(FormatDataRequest { format: DIB });
        assert!(matches!(rx.try_recv(), Ok(Note::Serve(f)) if f == DIB));
        assert!(
            matches!(rx.try_recv(), Ok(Note::Cliprdr(ClipboardMessage::SendFormatData(r))) if r.is_error())
        );
        let before = b.local.lock().unwrap().offer;
        b.on_remote_copy(&[]);
        let l = b.local.lock().unwrap();
        assert!(
            l.image.is_none() && l.offer > before,
            "the server copied: our image is gone"
        );
    }

    #[test]
    fn local_text_is_served_only_when_set_and_only_as_text() {
        let (mut b, mut rx) = backend();
        b.on_format_data_request(FormatDataRequest { format: TEXT });
        assert!(
            matches!(rx.try_recv(), Ok(Note::Cliprdr(ClipboardMessage::SendFormatData(r))) if r.is_error())
        );
        b.local.lock().unwrap().text = Some("hello".into());
        b.on_format_data_request(FormatDataRequest {
            format: ClipboardFormatId::new(2),
        });
        assert!(
            matches!(rx.try_recv(), Ok(Note::Cliprdr(ClipboardMessage::SendFormatData(r))) if r.is_error())
        );
        // No copy waits in the queue, and only one request at a time.
        b.on_format_data_request(FormatDataRequest { format: TEXT });
        b.on_format_data_request(FormatDataRequest { format: TEXT });
        assert!(matches!(rx.try_recv(), Ok(Note::Serve(f)) if f == TEXT));
        assert!(
            matches!(rx.try_recv(), Ok(Note::Cliprdr(ClipboardMessage::SendFormatData(r))) if r.is_error())
        );
        let r = b.local.lock().unwrap().serve(TEXT);
        assert_eq!(remote_text(&r).as_deref(), Some("hello"));
        // Withdrawn meanwhile (the hosts file was locked).
        b.on_format_data_request(FormatDataRequest { format: TEXT });
        b.local.lock().unwrap().withdraw();
        assert!(b.local.lock().unwrap().serve(TEXT).is_error());
    }

    #[test]
    fn a_copy_before_the_channel_is_ready_is_fetched_once_it_is() {
        let (mut clip, mut notes) = backend();
        clip.ready = false;
        clip.on_remote_copy(&[ClipboardFormat::new(TEXT)]);
        assert!(notes.try_recv().is_err());
        clip.on_ready();
        assert!(matches!(
            notes.try_recv(),
            Ok(Note::Cliprdr(ClipboardMessage::SendInitiatePaste(TEXT)))
        ));
    }
}
