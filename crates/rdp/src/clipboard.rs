//! CLIPRDR backend for text, files and images. The app owns the OS clipboard and the disk; this
//! side only moves data. Server data is untrusted: text is size-limited; of a server's file copy
//! only the list is fetched by itself (names cut, at most `MAX_CLIPBOARD_FILES`, no folders),
//! the contents only when the app asks, one limited piece at a time; an image comes as a
//! bitmap (CF_DIB, size-limited, parsed in `dib`), never in a format the app would decode.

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
    /// The server asked for our image: the session loop sends it (copied only then, once).
    ServeImage,
    /// The server copied files: their list, and the lock id to fetch them with.
    /// The server's files: index on its own list (folders included) and the file.
    RemoteFiles(Vec<(u32, ClipFile)>, Option<u32>),
    /// A piece of a server file (`None`: refused, or more than was asked for).
    FileChunk {
        stream_id: u32,
        data: Option<Vec<u8>>,
    },
    /// The server wants bytes of a local file.
    FileRead {
        stream_id: u32,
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
    /// As the server gets it (DIB).
    pub image: Option<Vec<u8>>,
    pub offer: u64,
    /// An answer with the image is on its way: further requests are refused until it is sent
    /// (each would be a copy of up to 64 MiB).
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
}

pub type Local = Arc<Mutex<LocalClip>>;

#[derive(Debug)]
pub struct TextClipboard {
    pub notes: UnboundedSender<Note>,
    pub local: Local,
    /// The format asked for last: a data response does not say which format it holds.
    pub pending: Option<ClipboardFormatId>,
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
                        FileDescriptor::new(f.name.clone())
                            .with_file_size(f.size)
                            .with_attributes(ClipboardFileAttributes::NORMAL)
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

    fn on_ready(&mut self) {}

    fn on_request_format_list(&mut self) {
        self.send(Self::advertise(&self.local));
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
        if let Some(format) = wanted {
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
        let response = match (&l.text, &l.image) {
            (Some(text), _) if request.format == TEXT => {
                OwnedFormatDataResponse::new_unicode_string(text)
            }
            (_, Some(_)) if request.format == DIB && !l.serving => {
                l.serving = true;
                drop(l);
                let _ = self.notes.send(Note::ServeImage);
                return;
            }
            _ => OwnedFormatDataResponse::new_error(),
        };
        drop(l);
        self.send(ClipboardMessage::SendFormatData(response));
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
        // The library already checked the index against the list we offered.
        let index = u32::try_from(r.index).unwrap_or(u32::MAX);
        if r.flags.contains(FileContentsFlags::SIZE) {
            let size = self
                .local
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .files
                .get(index as usize)
                .map(|f| f.size);
            self.send(ClipboardMessage::SendFileContentsResponse(match size {
                Some(size) => FileContentsResponse::new_size_response(r.stream_id, size),
                None => FileContentsResponse::new_error(r.stream_id),
            }));
        } else if (index as usize)
            >= self
                .local
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .files
                .len()
        {
            // Not a file on offer now (e.g. text was copied since): refused here already.
            self.send(ClipboardMessage::SendFileContentsResponse(
                FileContentsResponse::new_error(r.stream_id),
            ));
        } else {
            let _ = self.notes.send(Note::FileRead {
                stream_id: r.stream_id,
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

    fn on_lock(&mut self, _: LockDataId) {}

    fn on_unlock(&mut self, _: LockDataId) {}
}

/// The server's file list as passed to the app: files only (no folders or paths), at most
/// `MAX_CLIPBOARD_FILES`, names cut to `MAX_FILE_NAME` characters, each with its index on the
/// server's own list (what a request for its contents names). The app checks names again
/// before writing anything.
pub fn remote_files(files: &[FileDescriptor]) -> Vec<(u32, ClipFile)> {
    files
        .iter()
        .enumerate()
        .filter_map(|(i, f)| Some((u32::try_from(i).ok()?, f)))
        .filter(|(_, f)| {
            f.relative_path.as_deref().is_none_or(str::is_empty)
                && !f
                    .attributes
                    .is_some_and(|a| a.contains(ClipboardFileAttributes::DIRECTORY))
        })
        .take(MAX_CLIPBOARD_FILES)
        .map(|(i, f)| {
            (
                i,
                ClipFile {
                    name: f.name.chars().take(MAX_FILE_NAME).collect(),
                    size: f.file_size.unwrap_or(0),
                },
            )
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
        assert!(matches!(rx.try_recv(), Ok(Note::ServeImage)));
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
        b.on_format_data_request(FormatDataRequest { format: TEXT });
        let Ok(Note::Cliprdr(ClipboardMessage::SendFormatData(r))) = rx.try_recv() else {
            panic!()
        };
        assert_eq!(remote_text(&r).as_deref(), Some("hello"));
    }
}
