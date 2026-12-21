//! Files of an SSH session (SFTP): a second channel on the session's own connection (through
//! the same bastions), opened when the file panel first asks. Names stay bytes as the server
//! sent them; the UI sees them decoded with the host's character set and hands back the raw
//! bytes (base64). Everything from the server is untrusted: listings have a cap, saved files
//! follow the rules of RDP clipboard files (plain name, no leading dot, new file only,
//! readable by this user, never into the program's or a hidden folder) and a file that did
//! not finish is removed. Uploads never replace a server file unless the user said so.

use std::collections::VecDeque;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;
use std::time::{Duration, Instant};

use base64::Engine as _;
use russh_sftp::client::RawSftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{Data, FileAttributes, OpenFlags, SftpString, StatusCode};
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Runtime, State};

use crate::codec::{self, Charset};
use crate::sessions::Sessions;
use crate::store::Store;

type Res<T> = Result<T, String>;

/// Entries of one folder shown.
pub const MAX_ENTRIES: usize = 10_000;
/// Bytes of names in one listing, and of one name (file systems allow 255).
const MAX_LIST_BYTES: usize = 4 << 20;
const MAX_NAME: usize = 4096;
/// Replies read for one folder: a server that keeps answering with nothing new must not hold
/// the listing forever.
const MAX_ROUNDS: usize = 1000;
/// Files in one download or upload.
const MAX_FILES: usize = 1000;
/// Bytes in one download or upload.
const MAX_TRANSFER: u64 = 64 << 30;
/// Read size: a server that allows less just sends less.
const CHUNK: u32 = 128 * 1024;
/// Write size every server must take (the SFTP draft guarantees about 32 KB packets); more only
/// when the server says so (`limits@openssh.com`).
const SAFE_WRITE: u32 = 32 * 1024;
/// Requests in flight in one transfer, at most: one at a time waits a round trip per piece,
/// which on a link with a few ms of delay is most of the time. 16 × 128 KB = 2 MB, the SSH
/// channel window (russh's default), so more would only wait there. In memory: at most 16
/// replies of up to 256 KB (russh-sftp's packet limit), or 16 writes.
const IN_FLIGHT: usize = 16;
/// Per request: a server that stops answering ends the transfer (tests: short, so a slow link
/// is quick to try).
const REQUEST_SECS: u64 = if cfg!(test) { 2 } else { 30 };
const PROGRESS_EVERY: Duration = Duration::from_millis(200);

/// The SFTP side of one session.
#[derive(Default)]
pub struct Slot {
    /// The host's character set (for names); `None`: not an SSH session.
    charset: Option<Charset>,
    sftp: tokio::sync::Mutex<Option<Arc<RawSftpSession>>>,
    /// Local files picked for uploads (picked in Rust, never named by the page), one entry
    /// per pick, so that a later one cannot change what a waiting upload sends.
    picked: Mutex<Vec<(u64, Vec<PathBuf>)>>,
    batch: AtomicU64,
    /// Raised to stop the transfer in progress.
    cancel: AtomicU64,
    busy: AtomicBool,
    /// Is data really flowing (see [`Slot::busy`]).
    flow: Mutex<Flow>,
    /// The file a download is writing now: removed at exit, so that a download cut short by
    /// quitting leaves no partial file under the final name.
    partial: Mutex<Option<PathBuf>>,
}

/// Bytes moved since `start`, and until when the transfer counts as active.
#[derive(Default)]
struct Flow {
    start: Option<Instant>,
    bytes: u64,
    active_until: Option<Instant>,
    /// How long this transfer has held off the auto-lock so far (at most [`MAX_AWAKE`]).
    awake: Duration,
}

/// A transfer keeps the file unlocked only while at least this much moves per window: a
/// server that sends a byte now and then must not hold off the auto-lock forever.
const FLOW_BYTES: u64 = 64 * 1024;
const FLOW_WINDOW: Duration = Duration::from_secs(10);
/// A transfer holds off the auto-lock for at most this long in all: a server feeding just
/// enough bytes cannot keep the file open for days. The transfer itself goes on after a lock.
const MAX_AWAKE: Duration = Duration::from_secs(60 * 60);

impl Slot {
    /// At exit: removes the file of a download still running.
    pub fn remove_partial(&self) {
        if let Some(p) = self
            .partial
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = std::fs::remove_file(p);
        }
    }

    pub fn ssh(charset: Charset) -> Self {
        Slot {
            charset: Some(charset),
            ..Slot::default()
        }
    }

    /// A transfer is running and data really flows (it counts as activity for the auto-lock).
    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
            && self
                .flow
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .active_until
                .is_some_and(|u| u > Instant::now())
    }

    /// `n` more bytes went one way or the other.
    fn moved(&self, n: u64) {
        let now = Instant::now();
        let mut f = self.flow.lock().unwrap_or_else(PoisonError::into_inner);
        if f.start.is_none_or(|s| now.duration_since(s) > FLOW_WINDOW) {
            f.start = Some(now);
            f.bytes = 0;
        }
        f.bytes += n;
        if f.bytes >= FLOW_BYTES {
            let until = now + FLOW_WINDOW;
            let from = f.active_until.map_or(now, |u| u.max(now));
            f.awake += until.saturating_duration_since(from);
            if f.awake <= MAX_AWAKE {
                f.active_until = Some(until);
            }
            f.start = Some(now);
            f.bytes = 0;
        }
    }

    #[cfg(test)]
    pub(crate) fn fake_transfer(&self, on: bool) {
        self.busy.store(on, Ordering::Release);
        if on {
            self.moved(FLOW_BYTES);
        }
    }
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn unb64(s: &str) -> Res<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .map_err(|_| trs!("Zła ścieżka.", "Bad path.").to_string())
}

/// A server name for the eyes: decoded with the host's character set, hidden characters
/// shown as `?`.
fn shown(charset: Charset, raw: &[u8]) -> String {
    codec::decode_whole(charset, raw)
        .chars()
        .map(|c| if model::hidden_char(c) { '?' } else { c })
        .collect()
}

fn error(e: SftpError) -> String {
    match e {
        SftpError::Status(s) => match s.status_code {
            StatusCode::NoSuchFile => trs!(
                "Nie ma takiego pliku albo folderu.",
                "No such file or folder."
            )
            .into(),
            StatusCode::PermissionDenied => trs!("Brak uprawnień.", "Permission denied.").into(),
            _ => tr!(
                "Serwer odmówił: {}",
                "The server refused: {}",
                shown(codec::Charset::UTF8, s.error_message.as_bytes())
            ),
        },
        SftpError::Timeout => trs!(
            "Serwer nie odpowiedział na czas.",
            "The server did not answer in time."
        )
        .into(),
        e => format!("SFTP: {e}"),
    }
}

/// The session's SFTP, opened on first use.
async fn session(sessions: &Sessions, id: u64) -> Res<(Arc<Slot>, Arc<RawSftpSession>)> {
    let slot = sessions.sftp_slot(id)?;
    if slot.charset.is_none() {
        return Err(trs!(
            "Pliki (SFTP) są tylko w sesjach SSH.",
            "Files (SFTP) are only in SSH sessions."
        )
        .into());
    }
    let mut cached = slot.sftp.lock().await;
    if let Some(s) = cached.as_ref() {
        return Ok((slot.clone(), s.clone()));
    }
    let stream = sessions.open_sftp(id)?.await.map_err(|_| {
        trs!(
            "Sesja jest już zamknięta.",
            "The session is already closed."
        )
        .to_string()
    })??;
    let raw = RawSftpSession::new(stream);
    raw.set_timeout(REQUEST_SECS);
    raw.init().await.map_err(|e| {
        tr!(
            "Serwer nie uruchomił SFTP ({e}). Czy ma włączony podsystem sftp?",
            "The server did not start SFTP ({e}). Does it have the sftp subsystem turned on?"
        )
    })?;
    let raw = Arc::new(raw);
    *cached = Some(raw.clone());
    Ok((slot.clone(), raw))
}

/// After a failed transfer: the next one opens a new channel (one that broke would otherwise
/// fail every later transfer; another call still holds its own `Arc`). Skipped while another
/// call is opening one right now.
fn forget_channel(slot: &Slot) {
    if let Ok(mut sftp) = slot.sftp.try_lock() {
        *sftp = None;
    }
}

/// After a failure that was not the server's answer the connection may be gone: open anew next time.
async fn forget_if_broken(slot: &Slot, e: &SftpError) {
    if !matches!(e, SftpError::Status(_)) {
        *slot.sftp.lock().await = None;
    }
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    raw: String,
    name: String,
    dir: bool,
    link: bool,
    size: Option<u64>,
    modified: Option<u32>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    path: String,
    shown: String,
    parent: Option<String>,
    entries: Vec<Entry>,
    /// The folder has more entries than shown.
    more: bool,
}

async fn list(raw: &RawSftpSession, charset: Charset, path: &[u8]) -> Result<Listing, SftpError> {
    let path = if path.is_empty() { b"." as &[u8] } else { path };
    let abs = raw
        .realpath(path)
        .await?
        .files
        .into_iter()
        .next()
        .map(|f| f.filename)
        .unwrap_or_else(|| SftpString::from(path));
    let handle = raw.opendir(abs.clone()).await?.handle;
    let (mut entries, mut more, mut listed) = (Vec::new(), false, 0usize);
    for round in 0.. {
        if round >= MAX_ROUNDS {
            more = true;
            break;
        }
        match raw.readdir(handle.clone()).await {
            Ok(name) => {
                for f in name.files {
                    let bytes = f.filename.as_bytes();
                    // A name longer than any file system allows is no file (and could fill memory).
                    if bytes == b"." || bytes == b".." || bytes.len() > MAX_NAME {
                        continue;
                    }
                    listed += bytes.len();
                    if entries.len() >= MAX_ENTRIES || listed > MAX_LIST_BYTES {
                        more = true;
                        break;
                    }
                    let kind = f.attrs.file_type();
                    entries.push((f.filename, kind.is_dir(), kind.is_symlink(), f.attrs));
                }
                if more {
                    break;
                }
            }
            Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => break,
            Err(e) => {
                let _ = raw.close(handle).await;
                return Err(e);
            }
        }
    }
    let _ = raw.close(handle).await;
    // A link to a folder opens like a folder (a few hundred links at most are asked about,
    // within one request's time in all: past it the rest show as files). A link to a file
    // shows that file's size.
    let mut out = Vec::with_capacity(entries.len());
    let mut asked = 0;
    let until = tokio::time::Instant::now() + Duration::from_secs(REQUEST_SECS);
    for (name, mut dir, link, mut attrs) in entries {
        if link && asked < 300 {
            asked += 1;
            let target = tokio::time::timeout_at(until, raw.stat(abs.join(&name))).await;
            if let Ok(Ok(a)) = target {
                dir = a.attrs.file_type().is_dir();
                attrs.size = a.attrs.size;
            }
        }
        out.push(Entry {
            name: shown(charset, name.as_bytes()),
            raw: b64(name.as_bytes()),
            dir,
            link,
            size: (!dir).then_some(attrs.size).flatten(),
            modified: attrs.mtime,
        });
    }
    out.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    let parent = match trim_end(abs.as_bytes()) {
        b"/" | b"" => None,
        p => {
            let cut = p.iter().rposition(|&b| b == b'/').unwrap_or(0);
            Some(if cut == 0 {
                b"/".to_vec()
            } else {
                p[..cut].to_vec()
            })
        }
    };
    Ok(Listing {
        shown: shown(charset, abs.as_bytes()),
        path: b64(abs.as_bytes()),
        parent: parent.map(|p| b64(&p)),
        entries: out,
        more,
    })
}

fn trim_end(p: &[u8]) -> &[u8] {
    let mut end = p.len();
    while end > 1 && p[end - 1] == b'/' {
        end -= 1;
    }
    &p[..end]
}

/// A folder of the session's server (`path`: base64 bytes; `None`: the login folder), or its
/// entry `child` (base64 bytes of a name from its listing).
#[tauri::command]
pub async fn sftp_list(
    sessions: State<'_, Sessions>,
    id: u64,
    path: Option<String>,
    child: Option<String>,
) -> Res<Listing> {
    let mut path = path.as_deref().map(unb64).transpose()?.unwrap_or_default();
    if let Some(child) = child.as_deref().map(unb64).transpose()? {
        path = SftpString::from(path).join(child).into_bytes();
    }
    let (slot, raw) = session(&sessions, id).await?;
    let charset = slot.charset.expect("checked in session");
    match list(&raw, charset, &path).await {
        Ok(l) => Ok(l),
        Err(e) => {
            forget_if_broken(&slot, &e).await;
            Err(error(e))
        }
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    file: String,
    index: usize,
    count: usize,
    done: u64,
    total: Option<u64>,
}

/// Goes on while the session is open and the user did not stop it.
struct Go<'a> {
    sessions: &'a Sessions,
    id: u64,
    slot: &'a Slot,
    generation: u64,
}

impl Go<'_> {
    fn on(&self) -> Res<()> {
        if self.sessions.sftp_slot(self.id).is_err() {
            return Err(trs!("Sesja została zamknięta.", "The session was closed.").into());
        }
        if self.slot.cancel.load(Ordering::Acquire) != self.generation {
            return Err(trs!("Przerwano.", "Stopped.").into());
        }
        Ok(())
    }
}

/// One transfer per session at a time; ends with the guard.
struct Busy<'a>(&'a Slot);

impl<'a> Busy<'a> {
    fn take(slot: &'a Slot) -> Res<Self> {
        slot.busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                trs!(
                    "Przesyłanie plików już trwa w tej sesji.",
                    "A file transfer is already running in this session."
                )
            })?;
        // Each transfer starts with its own flow and auto-lock allowance.
        *slot.flow.lock().unwrap_or_else(PoisonError::into_inner) = Flow::default();
        Ok(Busy(slot))
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

/// Requests to keep in flight: what the link carried so far (`done` bytes since `since`) in a
/// third of the reply time limit, in pieces of `piece` bytes, 1 to `IN_FLIGHT`. Every request
/// in flight must be answered in time, and on a slow link the last of many waits behind the
/// others; nothing carried yet: one.
fn depth(done: u64, since: Instant, piece: usize) -> usize {
    let ms = since.elapsed().as_millis().max(1);
    let carried = u128::from(done) * u128::from(REQUEST_SECS) * 1000 / 3 / ms;
    usize::try_from(carried / piece.max(1) as u128)
        .unwrap_or(IN_FLIGHT)
        .clamp(1, IN_FLIGHT)
}

type Read<'a> = Pin<Box<dyn Future<Output = Result<Data, SftpError>> + Send + 'a>>;

enum Reply<'a> {
    Waiting(Read<'a>),
    Done(Result<Data, SftpError>),
}

/// Reads in flight, oldest first (offset, length asked, reply). A read is sent when first
/// polled; dropping the queue forgets the answers still to come.
#[derive(Default)]
struct Reads<'a>(VecDeque<(u64, u32, Reply<'a>)>);

impl<'a> Reads<'a> {
    fn push(
        &mut self,
        at: u64,
        len: u32,
        read: impl Future<Output = Result<Data, SftpError>> + Send + 'a,
    ) {
        self.0.push_back((at, len, Reply::Waiting(Box::pin(read))));
    }

    /// Sends what is new, collects what came, and hands back the oldest once it is answered.
    async fn next(&mut self) -> (u64, u32, Result<Data, SftpError>) {
        std::future::poll_fn(|cx| {
            for (_, _, reply) in &mut self.0 {
                if let Reply::Waiting(read) = reply
                    && let Poll::Ready(r) = read.as_mut().poll(cx)
                {
                    *reply = Reply::Done(r);
                }
            }
            match self.0.front() {
                Some((_, _, Reply::Waiting(_))) => Poll::Pending,
                _ => Poll::Ready(()),
            }
        })
        .await;
        match self.0.pop_front() {
            Some((at, len, Reply::Done(r))) => (at, len, r),
            _ => unreachable!("called with reads queued"),
        }
    }
}

/// Saves the server file `remote` into `dir` as `name` (made safe; a new file only). The file
/// is removed when it does not finish.
#[cfg(test)]
async fn download_one(
    raw: &RawSftpSession,
    remote: SftpString,
    dir: &Path,
    name: &str,
    total: &mut u64,
    on: &(dyn Fn() -> Res<()> + Sync),
    progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
) -> Res<PathBuf> {
    let partial = Mutex::default();
    download_into(raw, remote, dir, name, total, on, progress, &partial).await
}

/// `partial`: holds the file while it is written.
#[allow(clippy::too_many_arguments)]
async fn download_into(
    raw: &RawSftpSession,
    remote: SftpString,
    dir: &Path,
    name: &str,
    total: &mut u64,
    on: &(dyn Fn() -> Res<()> + Sync),
    progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
    partial: &Mutex<Option<PathBuf>>,
) -> Res<PathBuf> {
    // A name Windows does not take (`aux.c`) gets `_` before it: one such file does not stop
    // the others.
    let local = crate::rdp_files::incoming_usable_name(name);
    let size = raw
        .stat(remote.clone())
        .await
        .ok()
        .and_then(|a| a.attrs.size);
    // The file as it was at `stat` (as the RDP sibling: never past the size given); a growing
    // file is cut there. shortcut: no size (or 0, e.g. /proc files) reads to the end, bounded
    // only by MAX_TRANSFER; refuse or cap harder if a server is seen abusing that.
    let limit = size.filter(|&n| n > 0).unwrap_or(u64::MAX);
    let handle = raw
        .open(remote, OpenFlags::READ, FileAttributes::empty())
        .await
        .map_err(error)?
        .handle;
    let (path, mut out) = match crate::rdp_files::create_unique(dir, &local) {
        Ok(made) => made,
        Err(e) => {
            // The server's handle is not left open.
            let _ = raw.close(handle).await;
            return Err(tr!(
                "Nie można utworzyć pliku „{local}”: {e}",
                "Cannot create the file “{local}”: {e}"
            ));
        }
    };
    *partial.lock().unwrap_or_else(PoisonError::into_inner) = Some(path.clone());
    let result = async {
        use std::io::Write as _;
        // Written so far; asked for so far; the piece size (what the server gives).
        let (mut offset, mut ahead, mut len) = (0u64, 0u64, CHUNK);
        let mut reads = Reads::default();
        let started = Instant::now();
        loop {
            on()?;
            if offset >= limit {
                break;
            }
            // The first piece alone (a server that gives less than asked sets the size), then
            // as many as the link carries.
            let depth = depth(offset, started, len as usize);
            while reads.0.len() < depth && ahead < limit {
                reads.push(ahead, len, raw.read(handle.clone(), ahead, len));
                ahead += u64::from(len);
            }
            let (at, asked, reply) = reads.next().await;
            debug_assert_eq!(at, offset, "pieces are written in order");
            let data = match reply {
                Ok(d) => d.data,
                Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => break,
                Err(e) => return Err(error(e)),
            };
            if data.is_empty() {
                break;
            }
            // Never more than asked for, nor past the size.
            let room = usize::try_from(limit - offset).unwrap_or(usize::MAX);
            let data = &data[..data.len().min(asked as usize).min(room)];
            offset += data.len() as u64;
            *total += data.len() as u64;
            if *total > MAX_TRANSFER {
                return Err(trs!(
                    "Za dużo danych naraz (najwyżej 64 GB).",
                    "Too much data at once (at most 64 GB)."
                )
                .into());
            }
            out.write_all(data)
                .map_err(|e| tr!("Zapis „{local}”: {e}", "Saving “{local}”: {e}"))?;
            progress(offset, size);
            if data.len() < asked as usize {
                // Less than asked: what is in flight after it would leave a gap. Ask again
                // from here (at the end of the file the next answer is the end).
                if at == 0 {
                    len = data.len() as u32;
                }
                reads.0.clear();
                ahead = offset;
            }
        }
        out.sync_all()
            .map_err(|e| tr!("Zapis „{local}”: {e}", "Saving “{local}”: {e}"))
    }
    .await;
    let _ = raw.close(handle).await;
    let failed = result.is_err();
    if failed {
        drop(out);
        let _ = std::fs::remove_file(&path);
    }
    *partial.lock().unwrap_or_else(PoisonError::into_inner) = None;
    result.map(|()| path)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Downloaded {
    saved: usize,
    folder: String,
    /// Folders are not downloaded (one level, files only).
    skipped: Vec<String>,
}

/// Downloads files of folder `dir` (`names`: base64 bytes) into a folder the user picks.
#[tauri::command]
pub async fn sftp_download(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    id: u64,
    batch: u64,
    dir: String,
    names: Vec<String>,
    progress: Channel<Progress>,
) -> Res<Downloaded> {
    store.require_unlocked()?;
    if names.is_empty() || names.len() > MAX_FILES {
        return Err(tr!(
            "Wybierz od 1 do {MAX_FILES} plików.",
            "Choose 1 to {MAX_FILES} files."
        ));
    }
    let dir = SftpString::from(unb64(&dir)?);
    let names = names.iter().map(|n| unb64(n)).collect::<Res<Vec<_>>>()?;
    let (slot, raw) = session(&sessions, id).await?;
    let charset = slot.charset.expect("checked in session");
    let local = {
        let mut all = slot.picked.lock().unwrap_or_else(PoisonError::into_inner);
        all.iter()
            .position(|(b, _)| *b == batch)
            .and_then(|i| all.remove(i).1.pop())
    };
    let Some(local) = local else {
        return Err(trs!("Najpierw wybierz folder.", "Choose the folder first.").into());
    };
    // Again: the folder may have changed while the download waited.
    crate::rdp_files::check_save_folder(&store, &local)?;
    let _busy = Busy::take(&slot)?;
    let go = Go {
        sessions: &sessions,
        id,
        slot: &slot,
        generation: slot.cancel.load(Ordering::Acquire),
    };
    let (mut saved, mut skipped, mut total) = (0, Vec::new(), 0u64);
    let mut last = Instant::now() - PROGRESS_EVERY;
    for (index, raw_name) in names.iter().enumerate() {
        let name = shown(charset, raw_name);
        let remote = dir.join(raw_name);
        if raw
            .stat(remote.clone())
            .await
            .is_ok_and(|a| a.attrs.file_type().is_dir())
        {
            skipped.push(name);
            continue;
        }
        let mut seen = 0u64;
        let mut report = |done: u64, size| {
            slot.moved(done.saturating_sub(seen));
            seen = done;
            if last.elapsed() >= PROGRESS_EVERY {
                last = Instant::now();
                let _ = progress.send(Progress {
                    file: name.clone(),
                    index,
                    count: names.len(),
                    done,
                    total: size,
                });
            }
        };
        let on = || go.on();
        download_into(
            &raw,
            remote,
            &local,
            &name,
            &mut total,
            &on,
            &mut report,
            &slot.partial,
        )
        .await
        // The channel may be what broke: the next transfer opens a new one.
        .inspect_err(|_| forget_channel(&slot))
        .map_err(|e| {
            if saved > 0 {
                tr!(
                    "{e} Zapisano wcześniej plików: {saved}.",
                    "{e} Files saved before: {saved}."
                )
            } else {
                e
            }
        })?;
        saved += 1;
    }
    Ok(Downloaded {
        saved,
        folder: local.display().to_string(),
        skipped,
    })
}

/// Picks kept at most; the oldest is forgotten first.
const MAX_PICKS: usize = 32;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pick {
    /// What [`sftp_upload`] is told to send.
    batch: u64,
    files: Vec<Picked>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Picked {
    name: String,
    size: u64,
}

fn keep_pick(slot: &Slot, batch: u64, paths: Vec<PathBuf>) {
    let mut all = slot.picked.lock().unwrap_or_else(PoisonError::into_inner);
    all.push((batch, paths));
    let extra = all.len().saturating_sub(MAX_PICKS);
    all.drain(..extra);
}

/// The folder a download goes to, settled when it is queued (the set one, else asked), so
/// that no window pops up later. `None`: the user cancelled.
#[tauri::command]
pub async fn sftp_pick_download<R: Runtime>(
    app: AppHandle<R>,
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    id: u64,
) -> Res<Option<u64>> {
    store.require_unlocked()?;
    let slot = sessions.sftp_slot(id)?;
    let Some(local) = crate::file::download_folder(&app, &store).await else {
        return Ok(None);
    };
    crate::rdp_files::check_save_folder(&store, &local)?;
    let batch = slot.batch.fetch_add(1, Ordering::AcqRel);
    keep_pick(&slot, batch, vec![local]);
    Ok(Some(batch))
}

/// Local files for the next upload, picked in the system's window (only plain files).
#[tauri::command]
pub async fn sftp_pick_upload<R: Runtime>(
    app: AppHandle<R>,
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    id: u64,
) -> Res<Pick> {
    use tauri_plugin_dialog::DialogExt as _;
    store.require_unlocked()?;
    let slot = sessions.sftp_slot(id)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title(trs!(
            "Pliki do wysłania na serwer",
            "Files to send to the server"
        ))
        .pick_files(move |p| {
            let _ = tx.send(p);
        });
    let paths: Vec<PathBuf> = rx
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|p| p.into_path().ok())
        .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file()))
        .take(MAX_FILES)
        .collect();
    let picked = paths
        .iter()
        .map(|p| Picked {
            name: p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            size: std::fs::metadata(p).map(|m| m.len()).unwrap_or(0),
        })
        .collect();
    let batch = slot.batch.fetch_add(1, Ordering::AcqRel);
    if !paths.is_empty() {
        keep_pick(&slot, batch, paths);
    }
    Ok(Pick {
        batch,
        files: picked,
    })
}

/// Sends `local` to the server as `remote`. Without `replace` an existing server file is never
/// touched (exclusive create); a file we created and did not finish is removed.
async fn upload_one(
    raw: &RawSftpSession,
    local: &Path,
    remote: SftpString,
    replace: bool,
    total: &mut u64,
    on: &(dyn Fn() -> Res<()> + Sync),
    progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
) -> Res<()> {
    use tokio::io::AsyncReadExt as _;
    // A regular file only (one replaced by a FIFO since it was picked would hang the upload).
    let file = vault::open_file(local).map_err(|e| format!("{}: {e}", local.display()))?;
    let mut file = tokio::fs::File::from_std(file);
    let size = file.metadata().await.ok().map(|m| m.len());
    let flags = OpenFlags::WRITE
        | OpenFlags::CREATE
        | if replace {
            OpenFlags::TRUNCATE
        } else {
            OpenFlags::EXCLUDE
        };
    let handle = raw
        .open(remote.clone(), flags, FileAttributes::empty())
        .await
        .map_err(error)?
        .handle;
    let result = async {
        let mut offset = 0u64;
        // Measured on OpenSSH over a LAN: 32 KB writes ~8 MB/s, 128 KB ~13 MB/s.
        let chunk = match raw.limits().await {
            Ok(l) if l.max_write_len >= u64::from(SAFE_WRITE) => {
                l.max_write_len.min(CHUNK.into()) as usize
            }
            _ => SAFE_WRITE as usize,
        };
        let mut buf = vec![0u8; chunk];
        // Writes sent and not yet confirmed (each holds its copy of the data), and bytes confirmed.
        let mut acks: VecDeque<(u64, russh_sftp::client::rawsession::PendingWrite)> =
            VecDeque::with_capacity(IN_FLIGHT);
        let (mut acked, started) = (0u64, Instant::now());
        loop {
            on()?;
            let n = file
                .read(&mut buf)
                .await
                .map_err(|e| format!("{}: {e}", local.display()))?;
            if n == 0 {
                break;
            }
            *total += n as u64;
            if *total > MAX_TRANSFER {
                return Err(trs!(
                    "Za dużo danych naraz (najwyżej 64 GB).",
                    "Too much data at once (at most 64 GB)."
                )
                .to_string());
            }
            while acks.len() >= depth(acked, started, chunk)
                && let Some((sent, ack)) = acks.pop_front()
            {
                ack.await.map_err(error)?;
                acked += sent;
            }
            acks.push_back((
                n as u64,
                raw.write_nowait(&handle, offset, &buf[..n])
                    .map_err(error)?,
            ));
            offset += n as u64;
            progress(offset, size);
        }
        for (_, ack) in acks {
            ack.await.map_err(error)?;
        }
        Ok(())
    }
    .await;
    let closed = raw.close(handle).await;
    match (result, closed) {
        (Err(e), _) => {
            if !replace {
                let _ = raw.remove(remote).await;
            }
            Err(e)
        }
        (Ok(()), Err(e)) => Err(error(e)),
        (Ok(()), Ok(_)) => Ok(()),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Uploaded {
    sent: usize,
    /// Already on the server (nothing was sent): ask, then call again with `replace`.
    exists: Vec<String>,
}

/// Sends the picked files into server folder `dir` (base64 bytes).
#[tauri::command]
pub async fn sftp_upload(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    id: u64,
    dir: String,
    batch: u64,
    replace: bool,
    progress: Channel<Progress>,
) -> Res<Uploaded> {
    store.require_unlocked()?;
    let dir = SftpString::from(unb64(&dir)?);
    let (slot, raw) = session(&sessions, id).await?;
    let charset = slot.charset.expect("checked in session");
    let picked = slot
        .picked
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(b, _)| *b == batch)
        .map(|(_, paths)| paths.clone())
        .unwrap_or_default();
    if picked.is_empty() {
        return Err(trs!(
            "Najpierw wybierz pliki do wysłania.",
            "Choose the files to send first."
        )
        .into());
    }
    // Each name exactly as it is here, and no two alike on the server: a name the host's
    // character set cannot hold would land (or replace a file) under another one.
    let mut names: Vec<(String, Vec<u8>)> = Vec::with_capacity(picked.len());
    for p in &picked {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let bytes = codec::encode(charset, name);
        let back = codec::decode_whole(charset, &bytes);
        if name.is_empty() || back != name || names.iter().any(|(_, b)| *b == bytes) {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            return Err(tr!(
                "Nazwy „{name}” nie da się zapisać w kodowaniu serwera.",
                "The name “{name}” cannot be written in the server's character set."
            ));
        }
        names.push((name.to_string(), bytes));
    }
    if !replace {
        let mut exists = Vec::new();
        for (_, bytes) in &names {
            if raw.lstat(dir.join(bytes)).await.is_ok() {
                // As the server names it.
                exists.push(shown(charset, bytes));
            }
        }
        if !exists.is_empty() {
            return Ok(Uploaded { sent: 0, exists });
        }
    }
    let _busy = Busy::take(&slot)?;
    let go = Go {
        sessions: &sessions,
        id,
        slot: &slot,
        generation: slot.cancel.load(Ordering::Acquire),
    };
    let (mut sent, mut total) = (0, 0u64);
    let mut last = Instant::now() - PROGRESS_EVERY;
    for (index, (path, (name, bytes))) in picked.iter().zip(&names).enumerate() {
        let mut seen = 0u64;
        let mut report = |done: u64, size| {
            slot.moved(done.saturating_sub(seen));
            seen = done;
            if last.elapsed() >= PROGRESS_EVERY {
                last = Instant::now();
                let _ = progress.send(Progress {
                    file: name.clone(),
                    index,
                    count: names.len(),
                    done,
                    total: size,
                });
            }
        };
        let on = || go.on();
        upload_one(
            &raw,
            path,
            dir.join(bytes),
            replace,
            &mut total,
            &on,
            &mut report,
        )
        .await
        .inspect_err(|_| forget_channel(&slot))
        .map_err(|e| {
            if sent > 0 {
                tr!(
                    "„{name}”: {e} Wysłano wcześniej plików: {sent}.",
                    "“{name}”: {e} Files sent before: {sent}."
                )
            } else {
                tr!("„{name}”: {e}", "“{name}”: {e}")
            }
        })?;
        sent += 1;
    }
    slot.picked
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|(b, _)| *b != batch);
    Ok(Uploaded {
        sent,
        exists: Vec::new(),
    })
}

/// Stops the transfer in progress (the unfinished file is removed).
#[tauri::command]
pub fn sftp_cancel(sessions: State<'_, Sessions>, id: u64) -> Res<()> {
    sessions
        .sftp_slot(id)?
        .cancel
        .fetch_add(1, Ordering::AcqRel);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh_sftp::protocol::{
        Attrs, Data, File, FileMode, Handle, Name, SftpHandle, Status, Version,
    };
    use std::collections::HashMap;

    /// A server folder `/home` in memory, with a subfolder `sub`.
    #[derive(Default)]
    struct Fs {
        files: HashMap<Vec<u8>, Vec<u8>>,
        listed: bool,
        /// A hostile server: listings never end (only "." over and over).
        endless: bool,
        /// Reads give at most this much (servers with a smaller limit than ours).
        read_cap: Option<usize>,
        /// The read at this offset gives half of what was asked, once.
        short_at: Option<u64>,
        /// Full reads give this many bytes more than asked.
        read_extra: usize,
        /// Writes at or past this offset fail.
        fail_write_at: Option<u64>,
        /// Answers `limits@openssh.com` (as OpenSSH does); without it writes stay at 32 KB.
        limits: bool,
        /// `stat` gives this size whatever the file holds (a server that sends more).
        stat_size: Option<u64>,
    }

    struct Server(Arc<Mutex<Fs>>);

    fn ok(id: u32) -> Status {
        Status {
            id,
            status_code: StatusCode::Ok,
            error_message: "Ok".into(),
            language_tag: "en-US".into(),
        }
    }

    fn file_attrs(len: usize) -> FileAttributes {
        let mut a = FileAttributes::empty();
        a.size = Some(len as u64);
        a.permissions = Some(FileMode::REG.bits() | 0o644);
        a
    }

    impl russh_sftp::server::Handler for Server {
        type Error = StatusCode;
        fn unimplemented(&self) -> StatusCode {
            StatusCode::OpUnsupported
        }
        async fn init(
            &mut self,
            _: u32,
            _: HashMap<String, String>,
        ) -> Result<Version, StatusCode> {
            Ok(Version::new())
        }
        async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, StatusCode> {
            let p = if path.as_bytes() == b"." {
                b"/home".to_vec()
            } else {
                path.into_bytes()
            };
            Ok(Name {
                id,
                files: vec![File::dummy(p)],
            })
        }
        async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, StatusCode> {
            self.0.lock().unwrap().listed = false;
            Ok(Handle {
                id,
                handle: SftpHandle::from(path.as_bytes()),
            })
        }
        async fn readdir(&mut self, id: u32, _: SftpHandle) -> Result<Name, StatusCode> {
            let mut fs = self.0.lock().unwrap();
            if fs.endless {
                return Ok(Name {
                    id,
                    files: vec![File::dummy(".")],
                });
            }
            if fs.listed {
                return Err(StatusCode::Eof);
            }
            fs.listed = true;
            let mut files = vec![File::dummy("."), File::dummy(".."), File::dummy("sub")];
            for (path, data) in &fs.files {
                let name = &path[b"/home/".len()..];
                files.push(File::new(name, file_attrs(data.len())));
            }
            Ok(Name { id, files })
        }
        async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
            let fs = self.0.lock().unwrap();
            match fs.files.get(path.as_bytes()) {
                Some(d) => Ok(Attrs {
                    id,
                    attrs: file_attrs(fs.stat_size.map_or(d.len(), |n| n as usize)),
                }),
                None if path.as_bytes() == b"/home/sub" => Ok(Attrs {
                    id,
                    attrs: FileAttributes::dummy(),
                }),
                None => Err(StatusCode::NoSuchFile),
            }
        }
        async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
            self.stat(id, path).await
        }
        async fn open(
            &mut self,
            id: u32,
            name: SftpString,
            flags: OpenFlags,
            _: FileAttributes,
        ) -> Result<Handle, StatusCode> {
            let mut fs = self.0.lock().unwrap();
            let exists = fs.files.contains_key(name.as_bytes());
            if exists && flags.contains(OpenFlags::EXCLUDE) {
                return Err(StatusCode::Failure);
            }
            if !exists && !flags.contains(OpenFlags::CREATE) {
                return Err(StatusCode::NoSuchFile);
            }
            let f = fs.files.entry(name.as_bytes().to_vec()).or_default();
            if flags.contains(OpenFlags::TRUNCATE) {
                f.clear();
            }
            Ok(Handle {
                id,
                handle: SftpHandle::from(name.as_bytes()),
            })
        }
        async fn read(
            &mut self,
            id: u32,
            h: SftpHandle,
            offset: u64,
            len: u32,
        ) -> Result<Data, StatusCode> {
            let mut fs = self.0.lock().unwrap();
            let mut len = fs.read_cap.map_or(len as usize, |c| c.min(len as usize));
            if fs.short_at == Some(offset) {
                fs.short_at = None;
                len /= 2;
            }
            let d = fs.files.get(h.as_bytes()).ok_or(StatusCode::NoSuchFile)?;
            let at = offset as usize;
            if at >= d.len() {
                return Err(StatusCode::Eof);
            }
            let mut data = d[at..(at + len).min(d.len())].to_vec();
            if data.len() == len {
                data.resize(len + fs.read_extra, 0xee);
            }
            Ok(Data { id, data })
        }
        async fn write(
            &mut self,
            id: u32,
            h: SftpHandle,
            offset: u64,
            data: Vec<u8>,
        ) -> Result<Status, StatusCode> {
            let mut fs = self.0.lock().unwrap();
            if fs.fail_write_at.is_some_and(|at| offset >= at) {
                return Err(StatusCode::Failure);
            }
            let f = fs
                .files
                .get_mut(h.as_bytes())
                .ok_or(StatusCode::NoSuchFile)?;
            let at = offset as usize;
            if f.len() < at + data.len() {
                f.resize(at + data.len(), 0);
            }
            f[at..at + data.len()].copy_from_slice(&data);
            Ok(ok(id))
        }
        async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, StatusCode> {
            Ok(ok(id))
        }
        async fn remove(&mut self, id: u32, name: SftpString) -> Result<Status, StatusCode> {
            self.0.lock().unwrap().files.remove(name.as_bytes());
            Ok(ok(id))
        }
        /// `limits@openssh.com` as OpenSSH answers it (256 KB packets).
        async fn extended(
            &mut self,
            id: u32,
            request: String,
            _: Vec<u8>,
        ) -> Result<russh_sftp::protocol::Packet, StatusCode> {
            if request != "limits@openssh.com" || !self.0.lock().unwrap().limits {
                return Err(StatusCode::OpUnsupported);
            }
            let data = [256 * 1024u64, 255 * 1024, 255 * 1024, 0]
                .iter()
                .flat_map(|v| v.to_be_bytes())
                .collect();
            Ok(russh_sftp::protocol::ExtendedReply { id, data }.into())
        }
    }

    #[test]
    fn only_a_flowing_transfer_counts_as_activity() {
        let slot = Slot::default();
        slot.busy.store(true, Ordering::Release);
        assert!(!slot.busy(), "nothing moved yet");
        for _ in 0..100 {
            slot.moved(1);
        }
        assert!(!slot.busy(), "a trickle is not activity");
        slot.moved(FLOW_BYTES);
        assert!(slot.busy());
        slot.busy.store(false, Ordering::Release);
        assert!(!slot.busy(), "finished");

        // A transfer that has held off the auto-lock for the allowance no longer counts.
        let busy = Busy::take(&slot).unwrap();
        slot.moved(FLOW_BYTES);
        assert!(slot.busy());
        slot.flow.lock().unwrap().awake = MAX_AWAKE;
        slot.flow.lock().unwrap().active_until = None;
        slot.moved(FLOW_BYTES);
        assert!(!slot.busy(), "allowance used up");
        drop(busy);
        let _next = Busy::take(&slot).unwrap();
        slot.moved(FLOW_BYTES);
        assert!(slot.busy(), "the next transfer has its own");
    }

    async fn connect(files: &[(&[u8], &[u8])]) -> (Arc<Mutex<Fs>>, RawSftpSession) {
        connect_over(files, Duration::ZERO, None).await
    }

    /// Bytes from `from` reach `to` `delay` later, as over a network: packets in flight
    /// overlap, so many requests at once take one delay, not one each. With `rate` (bytes per
    /// second) they also queue for the line.
    fn delay_line(
        from: impl tokio::io::AsyncRead + Unpin + Send + 'static,
        mut to: impl tokio::io::AsyncWrite + Unpin + Send + 'static,
        delay: Duration,
        rate: Option<u64>,
    ) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let (tx, mut rx) =
            tokio::sync::mpsc::unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
        let mut from = from;
        tokio::spawn(async move {
            let mut buf = vec![0u8; 256 * 1024];
            while let Ok(n @ 1..) = from.read(&mut buf).await {
                if tx
                    .send((tokio::time::Instant::now() + delay, buf[..n].to_vec()))
                    .is_err()
                {
                    break;
                }
            }
        });
        tokio::spawn(async move {
            let mut free = tokio::time::Instant::now();
            while let Some((at, bytes)) = rx.recv().await {
                let at = match rate {
                    Some(r) => {
                        let start = at.max(free);
                        free = start + Duration::from_secs_f64(bytes.len() as f64 / r as f64);
                        free
                    }
                    None => at,
                };
                tokio::time::sleep_until(at).await;
                if to.write_all(&bytes).await.is_err() {
                    break;
                }
            }
            let _ = to.shutdown().await;
        });
    }

    /// The server in memory, reached through a link with `delay` each way (and `rate`).
    async fn connect_over(
        files: &[(&[u8], &[u8])],
        delay: Duration,
        rate: Option<u64>,
    ) -> (Arc<Mutex<Fs>>, RawSftpSession) {
        let fs = Arc::new(Mutex::new(Fs::default()));
        for (name, data) in files {
            fs.lock()
                .unwrap()
                .files
                .insert([b"/home/" as &[u8], name].concat(), data.to_vec());
        }
        let (client, server) = if delay.is_zero() && rate.is_none() {
            tokio::io::duplex(1 << 20)
        } else {
            let (client, near) = tokio::io::duplex(1 << 20);
            let (far, server) = tokio::io::duplex(1 << 20);
            let (near_r, near_w) = tokio::io::split(near);
            let (far_r, far_w) = tokio::io::split(far);
            delay_line(near_r, far_w, delay, rate);
            delay_line(far_r, near_w, delay, rate);
            (client, server)
        };
        russh_sftp::server::run(server, Server(fs.clone())).await;
        let raw = RawSftpSession::new(client);
        raw.init().await.unwrap();
        (fs, raw)
    }

    #[tokio::test]
    async fn listings_show_hostile_names_safely_and_decode_the_host_charset() {
        let (_, raw) = connect(&[
            (b".bashrc", b"x"),
            (b"../x", b"y"),
            ("a\u{202e}b".as_bytes(), b""),
            (b"\xb1.txt", b"zz"),
        ])
        .await;
        let latin2 = Charset::for_label("ISO-8859-2").unwrap();
        let l = list(&raw, latin2, b"").await.unwrap();
        assert_eq!(l.shown, "/home");
        assert_eq!(l.parent.as_deref(), Some(b64(b"/").as_str()));
        let names: Vec<_> = l.entries.iter().map(|e| (e.name.as_str(), e.dir)).collect();
        assert_eq!(names[0], ("sub", true), "folders first, . and .. left out");
        assert!(names.contains(&("ą.txt", false)), "{names:?}");
        let utf8 = list(&raw, Charset::UTF8, b"").await.unwrap();
        assert!(
            utf8.entries.iter().any(|e| e.name == "a?b"),
            "bidi shown as ?"
        );
        let raw_name = l
            .entries
            .iter()
            .find(|e| e.name == "ą.txt")
            .unwrap()
            .raw
            .clone();
        assert_eq!(
            unb64(&raw_name).unwrap(),
            b"\xb1.txt",
            "the bytes go back as they came"
        );

        // A name longer than any file system allows is left out.
        let long = vec![b'x'; MAX_NAME + 1];
        let (_, raw2) = connect(&[(&long, b"")]).await;
        assert_eq!(
            list(&raw2, Charset::UTF8, b"").await.unwrap().entries.len(),
            1,
            "only sub"
        );

        // A server that never ends a listing: cut after a bounded number of replies.
        let (fs, raw) = connect(&[]).await;
        fs.lock().unwrap().endless = true;
        let l = list(&raw, Charset::UTF8, b"").await.unwrap();
        assert!(l.more && l.entries.is_empty());
    }

    #[tokio::test]
    async fn downloads_get_safe_new_names_and_unfinished_files_go() {
        let big = vec![7u8; CHUNK as usize * 3];
        let (_, raw) = connect(&[(b".bashrc", b"echo hi"), (b"../x", b"y"), (b"big", &big)]).await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("x"), "mine").unwrap();
        let (mut total, on) = (0, || Ok(()));
        let mut quiet = |_, _| {};
        let p = download_one(
            &raw,
            "/home/.bashrc".into(),
            dir.path(),
            ".bashrc",
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        assert_eq!(
            p.file_name().unwrap(),
            "_bashrc",
            "no hidden file that runs at login"
        );
        assert_eq!(std::fs::read(&p).unwrap(), b"echo hi");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let p = download_one(
            &raw,
            "/home/../x".into(),
            dir.path(),
            "../x",
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        assert_eq!(p.file_name().unwrap(), "x (1)", "no path, no overwrite");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("x")).unwrap(),
            "mine"
        );

        let calls = AtomicU64::new(0);
        let stop = || {
            if calls.fetch_add(1, Ordering::Relaxed) >= 1 {
                Err("Przerwano.".to_string())
            } else {
                Ok(())
            }
        };
        let e = download_one(
            &raw,
            "/home/big".into(),
            dir.path(),
            "big",
            &mut total,
            &stop,
            &mut quiet,
        )
        .await;
        assert_eq!(e.unwrap_err(), "Przerwano.");
        assert!(
            !dir.path().join("big").exists(),
            "the unfinished file is removed"
        );
    }

    #[tokio::test]
    async fn a_download_stops_at_the_size_the_server_gave() {
        let data: Vec<u8> = (0..CHUNK as usize * 3).map(|i| i as u8).collect();
        let (fs, raw) = connect(&[(b"big", &data)]).await;
        let dir = tempfile::tempdir().unwrap();
        let (mut total, on) = (0, || Ok(()));
        let mut quiet = |_, _| {};
        for size in [CHUNK as u64 + 5, 3] {
            fs.lock().unwrap().stat_size = Some(size);
            let p = download_one(
                &raw,
                "/home/big".into(),
                dir.path(),
                "big",
                &mut total,
                &on,
                &mut quiet,
            )
            .await
            .unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), &data[..size as usize]);
        }
        // Reads that give more than asked are cut too.
        fs.lock().unwrap().read_extra = 100;
        fs.lock().unwrap().stat_size = Some(10);
        let p = download_one(
            &raw,
            "/home/big".into(),
            dir.path(),
            "big",
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), &data[..10]);
    }

    #[tokio::test]
    async fn uploads_never_replace_unless_asked() {
        let (fs, raw) = connect(&[(b"report.txt", b"theirs")]).await;
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("report.txt");
        std::fs::write(&local, "mine".repeat(20_000)).unwrap();
        let (mut total, on) = (0, || Ok(()));
        let mut quiet = |_, _| {};
        let e = upload_one(
            &raw,
            &local,
            "/home/report.txt".into(),
            false,
            &mut total,
            &on,
            &mut quiet,
        )
        .await;
        assert!(e.is_err());
        assert_eq!(
            fs.lock().unwrap().files[b"/home/report.txt".as_slice()],
            b"theirs"
        );
        upload_one(
            &raw,
            &local,
            "/home/report.txt".into(),
            true,
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        assert_eq!(
            fs.lock().unwrap().files[b"/home/report.txt".as_slice()],
            "mine".repeat(20_000).as_bytes()
        );
        upload_one(
            &raw,
            &local,
            "/home/new.txt".into(),
            false,
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        // Stopped halfway: the new file it created is removed.
        let calls = AtomicU64::new(0);
        let stop = || {
            if calls.fetch_add(1, Ordering::Relaxed) >= 1 {
                Err("Przerwano.".to_string())
            } else {
                Ok(())
            }
        };
        assert!(
            upload_one(
                &raw,
                &local,
                "/home/half.txt".into(),
                false,
                &mut total,
                &stop,
                &mut quiet
            )
            .await
            .is_err()
        );
        assert!(
            !fs.lock()
                .unwrap()
                .files
                .contains_key(b"/home/half.txt".as_slice())
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn many_requests_in_flight_keep_files_whole_and_in_order() {
        // Several windows and an odd end, over a link with a delay (the requests overlap).
        let data: Vec<u8> = (0..CHUNK as usize * IN_FLIGHT * 2 + 12_345)
            .map(|i| (i * 31 + i / 997) as u8)
            .collect();
        let (fs, raw) = connect_over(&[(b"big", &data)], Duration::from_millis(1), None).await;
        fs.lock().unwrap().limits = true;
        let dir = tempfile::tempdir().unwrap();
        let (mut total, on) = (0, || Ok(()));
        let mut quiet = |_, _| {};
        let mut down = async |name: &str| {
            let p = download_one(
                &raw,
                "/home/big".into(),
                dir.path(),
                name,
                &mut total,
                &on,
                &mut quiet,
            )
            .await
            .unwrap();
            std::fs::read(p).unwrap() == data
        };
        assert!(down("a").await, "plain");
        // A server that gives less than asked: its size is used from then on.
        fs.lock().unwrap().read_cap = Some(48 * 1024);
        assert!(down("b").await, "capped reads");
        fs.lock().unwrap().read_cap = None;
        // One short answer in the middle: asked again from there, no gap.
        fs.lock().unwrap().short_at = Some(u64::from(CHUNK) * 5);
        assert!(down("c").await, "a short read mid-way");
        // More than asked: cut to what was asked.
        fs.lock().unwrap().read_extra = 100;
        assert!(down("d").await, "longer answers cut");
        fs.lock().unwrap().read_extra = 0;

        let local = dir.path().join("a");
        let (mut total, on) = (0, || Ok(()));
        let mut quiet = |_, _| {};
        upload_one(
            &raw,
            &local,
            "/home/up".into(),
            false,
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        assert!(fs.lock().unwrap().files[b"/home/up".as_slice()] == data);
        // A write refused with others in flight: an error, and the new file is gone.
        fs.lock().unwrap().fail_write_at = Some(u64::from(CHUNK) * 3);
        let e = upload_one(
            &raw,
            &local,
            "/home/up2".into(),
            false,
            &mut total,
            &on,
            &mut quiet,
        )
        .await;
        assert!(e.is_err());
        assert!(
            !fs.lock()
                .unwrap()
                .files
                .contains_key(b"/home/up2".as_slice())
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_link_gets_fewer_requests_in_flight() {
        // 256 KB/s: 16 pieces of 128 KB at once would wait 8 s for the last answer, past the
        // time limit (2 s in tests); the link's own pace keeps one or two in flight.
        let data: Vec<u8> = (0..CHUNK as usize * 5).map(|i| (i % 251) as u8).collect();
        let (fs, raw) = connect_over(
            &[(b"big", &data)],
            Duration::from_millis(1),
            Some(256 * 1024),
        )
        .await;
        fs.lock().unwrap().limits = true;
        raw.set_timeout(REQUEST_SECS);
        let dir = tempfile::tempdir().unwrap();
        let (mut total, on) = (0, || Ok(()));
        let mut quiet = |_, _| {};
        let p = download_one(
            &raw,
            "/home/big".into(),
            dir.path(),
            "big",
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        assert!(std::fs::read(&p).unwrap() == data);
        upload_one(
            &raw,
            &p,
            "/home/up".into(),
            false,
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        assert!(fs.lock().unwrap().files[b"/home/up".as_slice()] == data);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stopping_with_requests_in_flight_leaves_nothing_and_the_session_works() {
        let data: Vec<u8> = (0..CHUNK as usize * 40).map(|i| (i % 253) as u8).collect();
        let (fs, raw) = connect_over(&[(b"big", &data)], Duration::from_millis(1), None).await;
        fs.lock().unwrap().limits = true;
        let dir = tempfile::tempdir().unwrap();
        let stop_at = |n: u64| {
            let calls = AtomicU64::new(0);
            move || {
                if calls.fetch_add(1, Ordering::Relaxed) >= n {
                    Err("Przerwano.".to_string())
                } else {
                    Ok(())
                }
            }
        };
        let mut total = 0;
        let mut quiet = |_, _| {};
        let e = download_one(
            &raw,
            "/home/big".into(),
            dir.path(),
            "big",
            &mut total,
            &stop_at(5),
            &mut quiet,
        )
        .await;
        assert_eq!(e.unwrap_err(), "Przerwano.");
        assert!(!dir.path().join("big").exists());
        let local = dir.path().join("mine");
        std::fs::write(&local, &data).unwrap();
        let e = upload_one(
            &raw,
            &local,
            "/home/half".into(),
            false,
            &mut total,
            &stop_at(5),
            &mut quiet,
        )
        .await;
        assert_eq!(e.unwrap_err(), "Przerwano.");
        assert!(
            !fs.lock()
                .unwrap()
                .files
                .contains_key(b"/home/half".as_slice())
        );
        // Late answers to what was stopped go nowhere: the next transfer is whole.
        let on = || Ok(());
        let p = download_one(
            &raw,
            "/home/big".into(),
            dir.path(),
            "big",
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        assert!(std::fs::read(p).unwrap() == data);
    }

    /// Against a real server, by hand:
    /// `MRM_SFTP_HOST=<user>@<serwer> MRM_SFTP_KEY=$HOME/.ssh/key MRM_SFTP_DIR=<folder printed by
    /// scripts/sftp-test-folder.sh> MRM_SFTP_SHA=<sha256 of duzy.bin> cargo test --release -p mugs real_server -- --ignored --nocapture`
    /// The folder holds `.bashrc`, `\xb1\xe6.txt` (ISO-8859-2), `a\u{202e}b.txt`, `duzy.bin`
    /// (5 MB), `istniejacy.txt`, `podfolder/` and the link `link-do-folderu`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn real_server() {
        use sha2::Digest as _;
        let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
        let (user, host) = env("MRM_SFTP_HOST")
            .split_once('@')
            .map(|(u, h)| (u.to_string(), h.to_string()))
            .unwrap();
        let (key, dir) = (env("MRM_SFTP_KEY"), env("MRM_SFTP_DIR"));
        let kh = tempfile::tempdir().unwrap();
        let hop = |trust: Option<String>| ssh::Hop {
            target: ssh::Target {
                host: host.clone(),
                port: 22,
                user: user.clone(),
            },
            password: None,
            key: Some(ssh::KeyFile {
                path: key.clone().into(),
                passphrase: None,
            }),
            legacy: false,
            trust,
            id: None,
            user_known_hosts: None,
        };
        let opts = ssh::Options {
            known_hosts: kh.path().join("known_hosts"),
            use_agent: false,
            default_keys: Vec::new(),
            cols: 80,
            rows: 24,
            term: ssh::DEFAULT_TERM.into(),
            keepalive: Some(Duration::from_secs(30)),
            timeout: Duration::from_secs(15),
            compression: false,
            forwards: Vec::new(),
        };
        let fp = match ssh::connect(&[hop(None)], &opts).await {
            Err(ssh::HopError {
                error: ssh::Error::UnknownHostKey { fingerprint, .. },
                ..
            }) => fingerprint,
            Err(e) => panic!("{e:?}"),
            Ok(_) => panic!("an unknown key must be asked about"),
        };
        println!("host key {fp}");
        let s = ssh::connect(&[hop(Some(fp))], &opts).await.unwrap();
        let raw = RawSftpSession::new(s.input.sftp().await.unwrap());
        raw.set_timeout(REQUEST_SECS);
        raw.init().await.unwrap();

        let home = list(&raw, Charset::UTF8, b"").await.unwrap();
        println!("home {} ({} entries)", home.shown, home.entries.len());
        let latin2 = Charset::for_label("ISO-8859-2").unwrap();
        let l = list(&raw, latin2, dir.as_bytes()).await.unwrap();
        for e in &l.entries {
            println!(
                "  {:<20} dir={} link={} size={:?}",
                e.name, e.dir, e.link, e.size
            );
        }
        let find = |n: &str| {
            l.entries
                .iter()
                .find(|e| e.name == n)
                .unwrap_or_else(|| panic!("{n} missing"))
        };
        assert!(
            find("podfolder").dir && find("link-do-folderu").dir && find("link-do-folderu").link
        );
        assert_eq!(find("ąć.txt").size, Some(7), "ISO-8859-2 name decoded");
        let utf8 = list(&raw, Charset::UTF8, dir.as_bytes()).await.unwrap();
        assert!(
            utf8.entries.iter().any(|e| e.name == "a?b.txt"),
            "bidi shown as ?"
        );
        assert_eq!(unb64(l.parent.as_ref().unwrap()).unwrap(), b"/tmp");

        let local = tempfile::tempdir().unwrap();
        let remote = |n: &[u8]| SftpString::from(dir.as_bytes()).join(n);
        let (mut total, on) = (0, || Ok(()));
        let mut quiet = |_, _| {};
        let p = download_one(
            &raw,
            remote(b".bashrc"),
            local.path(),
            ".bashrc",
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        assert_eq!(p.file_name().unwrap(), "_bashrc");
        let p = download_one(
            &raw,
            remote(b"\xb1\xe6.txt"),
            local.path(),
            "ąć.txt",
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"latin2\n");
        let t = std::time::Instant::now();
        let p = download_one(
            &raw,
            remote(b"duzy.bin"),
            local.path(),
            "duzy.bin",
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        let took = t.elapsed();
        let sha = sha2::Sha256::digest(std::fs::read(&p).unwrap())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        assert_eq!(sha, env("MRM_SFTP_SHA"));
        println!(
            "5 MB down in {took:?} ({:.1} MB/s)",
            5.0 / took.as_secs_f64()
        );

        // Stopped after a few pieces: nothing left behind.
        let calls = AtomicU64::new(0);
        let stop = || {
            if calls.fetch_add(1, Ordering::Relaxed) >= 3 {
                Err("Przerwano.".to_string())
            } else {
                Ok(())
            }
        };
        assert!(
            download_one(
                &raw,
                remote(b"duzy.bin"),
                local.path(),
                "duzy.bin",
                &mut total,
                &stop,
                &mut quiet
            )
            .await
            .is_err()
        );
        assert!(!local.path().join("duzy (1).bin").exists());

        // Uploads: new, refused over an existing file, replaced when asked.
        let up = local.path().join("wyslany.bin");
        std::fs::write(&up, vec![42u8; 3 * 1024 * 1024 + 17]).unwrap();
        let t = std::time::Instant::now();
        upload_one(
            &raw,
            &up,
            remote(b"wyslany.bin"),
            false,
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        println!("3 MB up in {:?}", t.elapsed());
        let size = raw.stat(remote(b"wyslany.bin")).await.unwrap().attrs.size;
        assert_eq!(size, Some(3 * 1024 * 1024 + 17));
        assert!(
            upload_one(
                &raw,
                &up,
                remote(b"istniejacy.txt"),
                false,
                &mut total,
                &on,
                &mut quiet
            )
            .await
            .is_err()
        );
        let back = download_one(
            &raw,
            remote(b"istniejacy.txt"),
            local.path(),
            "istniejacy.txt",
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read(back).unwrap(),
            b"istnieje\n",
            "the existing file was not touched"
        );
        upload_one(
            &raw,
            &up,
            remote(b"istniejacy.txt"),
            true,
            &mut total,
            &on,
            &mut quiet,
        )
        .await
        .unwrap();
        assert_eq!(
            raw.stat(remote(b"istniejacy.txt"))
                .await
                .unwrap()
                .attrs
                .size,
            Some(3 * 1024 * 1024 + 17)
        );
        // Stopped halfway: the new server file is removed.
        let calls = AtomicU64::new(0);
        let stop = || {
            if calls.fetch_add(1, Ordering::Relaxed) >= 3 {
                Err("Przerwano.".to_string())
            } else {
                Ok(())
            }
        };
        assert!(
            upload_one(
                &raw,
                &up,
                remote(b"polowa.bin"),
                false,
                &mut total,
                &stop,
                &mut quiet
            )
            .await
            .is_err()
        );
        assert!(
            raw.stat(remote(b"polowa.bin")).await.is_err(),
            "unfinished upload removed"
        );
        s.input.close().await;
    }

    #[test]
    fn a_name_ending_in_half_a_character_is_not_shown_as_another() {
        let sjis = Charset::for_label("shift_jis").unwrap();
        assert_ne!(shown(sjis, b"raport\x82"), shown(sjis, b"raport"));
        assert_eq!(shown(sjis, b"raport\x82"), "raport\u{fffd}");
    }
}
