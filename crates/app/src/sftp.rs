//! Files of an SSH session (SFTP): a second channel on the session's own connection (through
//! the same bastions), opened when the file panel first asks. Names stay bytes as the server
//! sent them; the UI sees them decoded with the host's character set and hands back the raw
//! bytes (base64). Everything from the server is untrusted: listings have a cap, saved files
//! follow the rules of RDP clipboard files (plain name, no leading dot, new file only,
//! readable by this user, never into the program's or a hidden folder) and a file that did
//! not finish is removed. Uploads never replace a server file unless the user said so, and then
//! the new content is written beside it and renamed over it only when it is whole.
//!
//! Files dragged into the page (Windows, macOS) come with no path: the page offers their names
//! and sizes ([`sftp_offer`]) and sends a file's bytes when the upload asks ([`sftp_chunk`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::stream::{self, FuturesOrdered, StreamExt as _};
use russh_sftp::client::RawSftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{Data, FileAttributes, OpenFlags, SftpString, StatusCode};
use serde::Serialize;
use tauri::ipc::{Channel, InvokeBody, Request};
use tauri::{AppHandle, Runtime, State};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};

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
/// `readdir` requests on the way at once, while the pages come quickly.
const LIST_AHEAD: usize = 3;
/// Links asked about at once.
const STAT_AHEAD: usize = 16;
/// Files and folders waiting for upload in one session, all batches together: each holds its
/// paths in memory.
const MAX_QUEUED: usize = 100_000;
/// Bytes saved from a server file that does not say its size (it could go on forever).
const MAX_UNSIZED: u64 = 64 << 30;
/// Names of files to be replaced that the question gets.
const SHOWN_EXISTS: usize = 5;
/// One download of folders: files and folders, folders inside one another, bytes of their names.
const MAX_TREE: usize = MAX_QUEUED;
const MAX_DEPTH: usize = 64;
const MAX_TREE_NAMES: usize = 16 << 20;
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
/// Most bytes of one piece from the page, and most of them held for an upload.
const PAGE_CHUNK: usize = 1 << 20;

/// The SFTP side of one session.
#[derive(Default)]
pub struct Slot {
    /// The host's character set (for names); `None`: not an SSH session.
    charset: Option<Charset>,
    sftp: tokio::sync::Mutex<Option<Arc<RawSftpSession>>>,
    /// Local files picked or dropped for uploads (never named by the page), and download
    /// folders: one entry per pick, so that a later one cannot change what a waiting job does.
    picked: Mutex<Vec<(u64, Arc<Vec<Item>>)>>,
    batch: AtomicU64,
    /// Where the bytes of the page's file being sent now go.
    feed: Mutex<Option<Feed>>,
    /// Server files the user was asked about replacing, by batch: only they are cut.
    asked: Mutex<Vec<(u64, Approved)>>,
    /// Listed files over `MAX_UNSIZED` (full path, size): what the user saw, so only these
    /// raise the cap of a download.
    huge: Mutex<HashMap<Vec<u8>, u64>>,
    /// Raised to stop the transfer in progress.
    cancel: AtomicU64,
    busy: AtomicBool,
    /// Is data really flowing (see [`Slot::busy`]).
    flow: Mutex<Flow>,
    /// The file a download is writing now: removed at exit, so that a download cut short by
    /// quitting leaves no partial file under the final name.
    partial: Mutex<Option<PathBuf>>,
    /// The server did not tell the shell's folder by `exec`: not asked again.
    no_exec: AtomicBool,
    /// One add-on command at a time on this session ([`crate::addons`]).
    pub(crate) addon: tokio::sync::Mutex<()>,
}

/// The server paths the user was asked about, each with the file it led to then (itself if
/// it was not a link).
type Approved = HashMap<Vec<u8>, Vec<u8>>;

/// A local file or folder waiting to be sent.
struct Item {
    src: Source,
    /// Where it goes under the server folder.
    rel: PathBuf,
    dir: bool,
}

enum Source {
    /// Its path, and which file it was when picked (`vault::file_id`): one swapped in under
    /// the path while the upload waited is not sent.
    Disk(PathBuf, Option<(u64, u64)>),
    /// Held by the page, of this size.
    Page(u64),
}

/// The page's file the upload is reading: the next piece must start at `at`.
struct Feed {
    batch: u64,
    item: usize,
    at: u64,
    size: u64,
    to: DuplexStream,
}

/// Files dropped on the window, held until the page says which file panel was under them.
/// Only the last drop, taken once.
#[derive(Default)]
pub struct Dropped(Mutex<(u64, Vec<PathBuf>)>);

impl Dropped {
    /// The token [`sftp_take_drop`] takes them with.
    pub fn put(&self, mut paths: Vec<PathBuf>) -> u64 {
        // What is not a `file://` address arrives as a relative path that means nothing.
        paths.retain(|p| p.is_absolute());
        let mut d = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        d.0 += 1;
        d.1 = paths;
        d.0
    }

    fn take(&self, token: u64) -> Vec<PathBuf> {
        let mut d = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if d.0 == token {
            std::mem::take(&mut d.1)
        } else {
            Vec::new()
        }
    }

    pub fn clear(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).1 = Vec::new();
    }
}

/// `roots` and everything in their folders, a folder always before what is in it. Links and
/// special files are left out; a folder that cannot be read or too many entries fail it all.
fn walk(roots: Vec<PathBuf>, room: usize) -> Res<Vec<Item>> {
    /// `at`: where it is looked at; `local`: its path, kept for the upload.
    fn add(items: &mut Vec<Item>, at: &Path, local: PathBuf, rel: PathBuf, room: usize) -> Res<()> {
        let m = std::fs::symlink_metadata(at).map_err(|e| format!("{}: {e}", local.display()))?;
        if m.is_dir() || m.is_file() {
            if items.len() >= room {
                return Err(too_many());
            }
            items.push(Item {
                dir: m.is_dir(),
                src: Source::Disk(local, vault::path_id(at, &m, false)),
                rel,
            });
        }
        Ok(())
    }
    let mut items = Vec::new();
    for root in roots {
        let rel = root.file_name().map(PathBuf::from).unwrap_or_default();
        add(&mut items, &root, root.clone(), rel, room)?;
    }
    let mut at = 0;
    while at < items.len() {
        if items[at].dir
            && let Source::Disk(dir, id) = &items[at].src
        {
            let (dir, id, rel) = (dir.clone(), *id, items[at].rel.clone());
            let failed = |e| format!("{}: {e}", dir.display());
            // Read, and its entries looked at, through the folder held open (`from`).
            let (_held, from) = open_folder(&dir, id).map_err(failed)?;
            for entry in std::fs::read_dir(&from).map_err(failed)? {
                let name = entry.map_err(failed)?.file_name();
                let local = dir.join(&name);
                add(&mut items, &from.join(&name), local, rel.join(&name), room)?;
            }
        }
        at += 1;
    }
    Ok(items)
}

/// The folder that was found at `dir`, not a link or another one put in its place since: held
/// open, and the path that reads through that handle whatever happens to `dir` meanwhile.
#[cfg(target_os = "linux")]
fn open_folder(dir: &Path, id: Option<(u64, u64)>) -> std::io::Result<(std::fs::File, PathBuf)> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let held = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(dir)?;
    if vault::file_id(&held) != id {
        return Err(changed_folder());
    }
    let through = format!("/proc/self/fd/{}", held.as_raw_fd()).into();
    Ok((held, through))
}

/// shortcut: checked by path, then read by path (files are dropped on Linux only, see
/// `main`); hold the folder open here too before turning native drop on elsewhere.
#[cfg(not(target_os = "linux"))]
fn open_folder(dir: &Path, id: Option<(u64, u64)>) -> std::io::Result<((), PathBuf)> {
    let now = std::fs::symlink_metadata(dir)?;
    if !now.is_dir() || vault::path_id(dir, &now, false) != id {
        return Err(changed_folder());
    }
    Ok(((), dir.into()))
}

fn changed_folder() -> std::io::Error {
    std::io::Error::other(trs!(
        "Folder zmienił się podczas czytania.",
        "A folder changed while it was read."
    ))
}

fn too_many() -> String {
    tr!(
        "Za dużo plików w kolejce (najwyżej {MAX_QUEUED}).",
        "Too many files queued (at most {MAX_QUEUED})."
    )
}

/// Bytes moved since `start`, and until when the transfer counts as active.
#[derive(Default)]
struct Flow {
    start: Option<Instant>,
    bytes: u64,
    active_until: Option<Instant>,
    /// When the transfer started: past [`MAX_AWAKE`] from then it no longer counts.
    began: Option<Instant>,
}

/// A transfer keeps the file unlocked only while at least this much moves per window: a
/// server that sends a byte now and then must not hold off the auto-lock forever.
const FLOW_BYTES: u64 = 64 * 1024;
const FLOW_WINDOW: Duration = Duration::from_secs(10);
/// A transfer holds off the auto-lock for at most this long from its start: a server feeding just
/// enough bytes cannot keep the file open for days. The transfer itself goes on after a lock.
const MAX_AWAKE: Duration = Duration::from_secs(60 * 60);

impl Slot {
    /// An SSH session (it can run commands and open SFTP).
    pub(crate) fn is_ssh(&self) -> bool {
        self.charset.is_some()
    }

    /// Where the upload reads item `item` of `batch` from, as the page sends it.
    fn feed(&self, batch: u64, item: usize, size: u64) -> DuplexStream {
        let (to, from) = tokio::io::duplex(PAGE_CHUNK);
        *self.feed.lock().unwrap_or_else(PoisonError::into_inner) = Some(Feed {
            batch,
            item,
            at: 0,
            size,
            to,
        });
        from
    }

    /// A piece from the page. Returns once it is taken in, so the page sends no faster than
    /// the server takes. A wrong piece of the file being sent ends its upload; one for another
    /// file (a late one, after Stop) is refused and touches nothing.
    async fn fill(&self, batch: u64, item: usize, at: u64, data: &[u8]) -> Res<()> {
        let stopped = || {
            trs!(
                "Przesyłanie tego pliku już nie trwa.",
                "This file is no longer being sent."
            )
            .to_string()
        };
        let mut feed = self
            .feed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_if(|f| (f.batch, f.item) == (batch, item))
            .ok_or_else(stopped)?;
        let len = data.len() as u64;
        if feed.at != at || data.is_empty() || data.len() > PAGE_CHUNK || len > feed.size - feed.at
        {
            return Err(trs!("Zła porcja pliku.", "Bad piece of a file.").into());
        }
        feed.to.write_all(data).await.map_err(|_| stopped())?;
        feed.at += len;
        // All of it in: the writer is dropped, which ends the upload's reading.
        if feed.at < feed.size {
            self.feed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert(feed);
        }
        Ok(())
    }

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
        self.moved_at(Instant::now(), n);
    }

    fn moved_at(&self, now: Instant, n: u64) {
        let mut f = self.flow.lock().unwrap_or_else(PoisonError::into_inner);
        if f.start.is_none_or(|s| now.duration_since(s) > FLOW_WINDOW) {
            f.start = Some(now);
            f.bytes = 0;
        }
        f.bytes += n;
        if f.bytes >= FLOW_BYTES {
            // The end is fixed by the clock, not by the time counted as active: bursts far
            // apart, each restarting the idle time, would otherwise go on for days.
            let end = *f.began.get_or_insert(now) + MAX_AWAKE;
            f.active_until = Some(end.min(now + FLOW_WINDOW));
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
    let (files, more) = read_dir(raw, abs.clone()).await?;
    // A link to a folder opens like a folder (a few hundred links at most are asked about,
    // within one request's time in all: past it the rest show as files). A link to a file
    // shows that file's size.
    let until = tokio::time::Instant::now() + Duration::from_secs(REQUEST_SECS);
    let links: Vec<_> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.attrs.file_type().is_symlink())
        .take(300)
        .map(|(i, f)| {
            let path = abs.join(&f.filename);
            async move { (i, tokio::time::timeout_at(until, raw.stat(path)).await) }
        })
        .collect();
    // As they come: one slow link does not hold back the others.
    let mut targets: HashMap<_, _> = stream::iter(links)
        .buffer_unordered(STAT_AHEAD)
        .collect()
        .await;
    let mut out = Vec::with_capacity(files.len());
    for (i, f) in files.into_iter().enumerate() {
        let kind = f.attrs.file_type();
        let (name, mut dir, link, mut attrs) =
            (f.filename, kind.is_dir(), kind.is_symlink(), f.attrs);
        // A link's own length is not the file's.
        if link {
            attrs.size = None;
        }
        if let Some(Ok(Ok(a))) = targets.remove(&i) {
            dir = a.attrs.file_type().is_dir();
            attrs.size = a.attrs.size;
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

/// The entries of folder `path`, without `.` and `..`, and whether there were more than the
/// caps let through.
async fn read_dir(
    raw: &RawSftpSession,
    path: SftpString,
) -> Result<(Vec<russh_sftp::protocol::File>, bool), SftpError> {
    let handle = raw.opendir(path).await?.handle;
    let (mut entries, mut more, mut listed) = (Vec::new(), false, 0usize);
    // Pages asked ahead, taken in the order asked.
    let mut asked = FuturesOrdered::new();
    let (mut rounds, mut eof) = (0, false);
    // Each request has its own time limit from when it was sent, so on a slow server they go
    // one at a time: three would have to be answered within one limit.
    let (mut ahead, mut last) = (1, Instant::now());
    loop {
        while !eof && rounds < MAX_ROUNDS && asked.len() < ahead {
            asked.push_back(raw.readdir(handle.clone()));
            rounds += 1;
        }
        // After the end, what is still on the way is taken too: a server may answer out of
        // order.
        let Some(page) = asked.next().await else {
            more = !eof;
            break;
        };
        match page {
            Ok(name) => {
                let quick = last.elapsed() < Duration::from_secs(REQUEST_SECS) / 6;
                ahead = if quick { LIST_AHEAD } else { 1 };
                last = Instant::now();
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
                    entries.push(f);
                }
                if more {
                    break;
                }
            }
            Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => eof = true,
            // Asked past the end. A lost reply is still an error: it may have been a page.
            Err(SftpError::Status(_)) if eof => {}
            Err(e) => {
                let _ = raw.close(handle).await;
                return Err(e);
            }
        }
    }
    let _ = raw.close(handle).await;
    Ok((entries, more))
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
    store: State<'_, Store>,
    id: u64,
    path: Option<String>,
    child: Option<String>,
) -> Res<Listing> {
    store.require_unlocked()?;
    let mut path = path.as_deref().map(unb64).transpose()?.unwrap_or_default();
    if let Some(child) = child.as_deref().map(unb64).transpose()? {
        path = SftpString::from(path).join(child).into_bytes();
    }
    let (slot, raw) = session(&sessions, id).await?;
    let charset = slot.charset.expect("checked in session");
    match list(&raw, charset, &path).await {
        Ok(l) => {
            remember_huge(&slot, &l);
            Ok(l)
        }
        Err(e) => {
            forget_if_broken(&slot, &e).await;
            Err(error(e))
        }
    }
}

/// See [`Slot::huge`].
fn remember_huge(slot: &Slot, l: &Listing) {
    let mut huge = slot.huge.lock().unwrap_or_else(PoisonError::into_inner);
    for e in &l.entries {
        let (Ok(dir), Ok(name)) = (unb64(&l.path), unb64(&e.raw)) else {
            continue;
        };
        let path = SftpString::from(dir).join(name).into_bytes();
        // A link not asked about: the user saw no size, so the one at the download counts.
        let size = if e.link && !e.dir {
            e.size.or(Some(u64::MAX))
        } else {
            e.size
        };
        match size.filter(|&s| s > MAX_UNSIZED) {
            Some(size) if huge.len() < MAX_ENTRIES => {
                huge.insert(path, size);
            }
            // Listed again as smaller: the old allowance goes.
            _ => {
                huge.remove(&path);
            }
        }
    }
}

/// Linux: the folder of the program in front on this connection's terminal. The `exec` shell
/// and the terminal's are children of the same sshd; the terminal's has a pty as stdin (the
/// sftp server does not). `exec sh`: the login shell may be fish or csh, and `$PPID` must
/// stay sshd.
/// shortcut: a shell inside tmux, or another user's (`su`), is not seen; shells that report
/// OSC 7 do not need this.
const SHELL_CWD: &str = concat!(
    r#"exec sh -c 'for s in $(grep -lx "PPid:[[:space:]]*$PPID" /proc/[0-9]*/status 2>/dev/null); "#,
    r#"do p=${s%/status}; case $(readlink $p/fd/0 2>/dev/null) in /dev/pts/*) "#,
    r#"read -r l < $p/stat; set -- ${l##*") "}; "#,
    r#"readlink /proc/$6/cwd 2>/dev/null || readlink $p/cwd; exit;; esac; done'"#,
);

/// The server's answer as a folder for SFTP (and nothing else: it never reaches a shell).
fn server_folder(charset: Charset, out: &[u8]) -> Option<&[u8]> {
    let p = out.strip_suffix(b"\n").unwrap_or(out);
    (p.starts_with(b"/")
        && p.len() <= MAX_NAME
        && !codec::decode_whole(charset, p)
            .chars()
            .any(char::is_control))
    .then_some(p)
}

/// The folder the terminal's shell is in (base64 bytes), for shells that do not report it.
/// `None`: the server cannot say; asked once, then left alone.
#[tauri::command]
pub async fn sftp_cwd(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    id: u64,
) -> Res<Option<String>> {
    store.require_unlocked()?;
    let slot = sessions.sftp_slot(id)?;
    let Some(charset) = slot.charset else {
        return Ok(None);
    };
    if slot.no_exec.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let run = crate::sessions::Run {
        command: SHELL_CWD.into(),
        stdin: None,
        limit: 8 << 10,
        timeout: Duration::from_secs(10),
    };
    let ran = sessions.exec(id, run)?.await;
    let path = ran
        .ok()
        .and_then(Result::ok)
        .as_ref()
        .and_then(|r| server_folder(charset, &r.out))
        .map(b64);
    if path.is_none() {
        slot.no_exec.store(true, Ordering::Relaxed);
    }
    Ok(path)
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    file: String,
    index: usize,
    count: usize,
    done: u64,
    total: Option<u64>,
    /// Send now the bytes of this entry of [`sftp_offer`].
    #[serde(skip_serializing_if = "Option::is_none")]
    want: Option<usize>,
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
        *slot.flow.lock().unwrap_or_else(PoisonError::into_inner) = Flow {
            began: Some(Instant::now()),
            ..Flow::default()
        };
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

/// [`download_into`] with the name made safe, as the command does it.
#[cfg(test)]
async fn download_one(
    raw: &RawSftpSession,
    remote: SftpString,
    dir: &Path,
    name: &str,
    on: &(dyn Fn() -> Res<()> + Sync),
    progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
) -> Res<PathBuf> {
    let partial = Mutex::default();
    let local = crate::rdp_files::incoming_usable_name(name);
    let cap = u64::MAX;
    download_into(raw, remote, dir, &local, cap, on, progress, &partial).await
}

/// Saves the server file `remote` into `dir` as `local` (a name already made safe; a new file
/// only). The file is removed when it does not finish. `partial`: holds it while it is written.
/// `cap`: a file larger than that by the server's `stat` is not downloaded (never saved cut).
#[allow(clippy::too_many_arguments)]
async fn download_into(
    raw: &RawSftpSession,
    remote: SftpString,
    dir: &Path,
    local: &str,
    cap: u64,
    on: &(dyn Fn() -> Res<()> + Sync),
    progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
    partial: &Mutex<Option<PathBuf>>,
) -> Res<PathBuf> {
    let size = raw
        .stat(remote.clone())
        .await
        .ok()
        .and_then(|a| a.attrs.size);
    // A file listed above 64 GB that has grown since (a log, a disk image) is saved as far as the
    // list showed: refusing it would refuse it on every try.
    if cap <= MAX_UNSIZED && size.is_some_and(|n| n > cap) {
        return Err(tr!(
            "Plik „{local}” jest większy, niż pokazywała lista. Odśwież listę i pobierz ponownie.",
            "The file “{local}” is larger than the list showed. Refresh the list and download it again."
        ));
    }
    // The file as it was at `stat` (as the RDP sibling: never past the size given); a growing
    // file is cut there. shortcut: no size (or 0, e.g. /proc files) reads to the end, bounded
    // only by MAX_UNSIZED; refuse or cap harder if a server is seen abusing that.
    let limit = size.filter(|&n| n > 0).map_or(u64::MAX, |n| n.min(cap));
    let handle = raw
        .open(remote, OpenFlags::READ, FileAttributes::empty())
        .await
        .map_err(error)?
        .handle;
    let (path, mut out) = match crate::rdp_files::create_unique(dir, local) {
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
            if limit == u64::MAX && offset > MAX_UNSIZED {
                return Err(trs!(
                    "Plik bez podanego rozmiaru ma ponad 64 GB.",
                    "A file with no size given is over 64 GB."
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
    /// Links and special files inside folders: not followed, not downloaded. The first few.
    skipped: Vec<String>,
}

/// The safe name of what lies `depth` folders down in a downloaded folder, by the rules of
/// folders copied over RDP: inside one only `TOOL_FOLDERS` (a tool takes them as its settings)
/// lose their dot, and `HEAD` gets `_` (beside `objects` and `refs` it makes a repository).
fn tree_name(depth: usize, name: &str) -> String {
    use crate::rdp_files::incoming_usable_name as safe;
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    if let Some(rest) = last.strip_prefix('.').filter(|_| depth > 0) {
        // Made safe without the dot, so that putting it back cannot give `.` or `..`.
        let rest = safe(rest);
        let tools = crate::rdp_files::TOOL_FOLDERS;
        if !tools.iter().any(|t| rest.eq_ignore_ascii_case(&t[1..])) {
            return format!(".{rest}");
        }
    }
    let name = safe(name);
    if name.eq_ignore_ascii_case("HEAD") {
        format!("_{name}")
    } else {
        name
    }
}

/// A new folder in `dir` named `name` (or `name (1)`…), never one that was there, readable by
/// this user only.
fn new_folder(dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    #[allow(unused_mut)]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    for n in 0..1000 {
        let path = dir.join(match n {
            0 => name.to_string(),
            _ => format!("{name} ({n})"),
        });
        match builder.create(&path) {
            Ok(()) => {
                vault::narrow_dir(&path);
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// A server file or folder to download.
struct Node {
    remote: SftpString,
    /// The name it gets here, already safe.
    local: String,
    /// The folder of the list it is in (`None`: picked by the user).
    parent: Option<usize>,
    /// Its path from the picked one, for the eyes.
    rel: String,
    depth: usize,
    dir: bool,
}

/// What `names` of folder `dir` hold, a folder always before what is in it, and what inside
/// folders is left out. Looked through whole before anything is saved: too many, too deep or
/// too large fails it all.
async fn remote_tree(
    raw: &RawSftpSession,
    charset: Charset,
    dir: &SftpString,
    names: &[Vec<u8>],
    on: &(dyn Fn() -> Res<()> + Sync),
    progress: &mut (dyn FnMut(&str) + Send),
) -> Res<(Vec<Node>, Vec<String>)> {
    let big = || {
        tr!(
            "Folder jest za duży (najwyżej {MAX_TREE} pozycji, {MAX_DEPTH} poziomów, 64 GB).",
            "The folder is too large (at most {MAX_TREE} items, {MAX_DEPTH} levels, 64 GB)."
        )
    };
    let mut nodes = Vec::new();
    for raw_name in names {
        on()?;
        let name = shown(charset, raw_name);
        let remote = dir.join(raw_name);
        let is_dir = raw
            .stat(remote.clone())
            .await
            .is_ok_and(|a| a.attrs.file_type().is_dir());
        nodes.push(Node {
            local: tree_name(0, &name),
            remote,
            parent: None,
            rel: name,
            depth: 0,
            dir: is_dir,
        });
    }
    let (mut skipped, mut bytes, mut name_bytes) = (Vec::new(), 0u64, 0usize);
    let mut at = 0;
    while at < nodes.len() {
        if !nodes[at].dir {
            at += 1;
            continue;
        }
        on()?;
        let (folder, rel, depth) = (
            nodes[at].remote.clone(),
            nodes[at].rel.clone(),
            nodes[at].depth + 1,
        );
        progress(&rel);
        let failed = |e| format!("{rel}: {}", error(e));
        let (files, more) = read_dir(raw, folder.clone()).await.map_err(failed)?;
        if more {
            return Err(tr!(
                "Folder „{rel}” ma więcej niż {MAX_ENTRIES} pozycji.",
                "The folder “{rel}” holds more than {MAX_ENTRIES} items."
            ));
        }
        if depth > MAX_DEPTH && !files.is_empty() {
            return Err(big());
        }
        for f in files {
            let raw_name = f.filename.as_bytes();
            let name = shown(charset, raw_name);
            let rel = format!("{rel}/{name}");
            let remote = folder.join(raw_name);
            // No name of a file has `/`: such an entry would be another file.
            let mut attrs = f.attrs;
            if attrs.permissions.is_none() && !raw_name.contains(&b'/') {
                on()?;
                attrs = raw.lstat(remote.clone()).await.map_err(failed)?.attrs;
            }
            let kind = attrs.file_type();
            if raw_name.contains(&b'/') || !(kind.is_dir() || kind.is_file()) {
                if skipped.len() <= SHOWN_EXISTS {
                    skipped.push(rel);
                }
                continue;
            }
            if kind.is_file() {
                bytes = bytes.saturating_add(attrs.size.unwrap_or(0));
            }
            name_bytes += rel.len() + remote.as_bytes().len();
            if nodes.len() >= MAX_TREE || name_bytes > MAX_TREE_NAMES || bytes > MAX_UNSIZED {
                return Err(big());
            }
            nodes.push(Node {
                local: tree_name(depth, &name),
                remote,
                parent: Some(at),
                rel,
                depth,
                dir: kind.is_dir(),
            });
        }
        at += 1;
    }
    Ok((nodes, skipped))
}

/// Saves `nodes` under `local`, every folder new (`name (1)` if taken, never merged into one
/// that is there). Returns how many files; a failure says how many came before it.
async fn download_tree(
    raw: &RawSftpSession,
    nodes: &[Node],
    local: &Path,
    on: &(dyn Fn() -> Res<()> + Sync),
    progress: &mut FileProgress<'_>,
    partial: &Mutex<Option<PathBuf>>,
    // The most a picked file may write; more only as far as the list showed (`Slot::huge`).
    (most, huge): (u64, &HashMap<Vec<u8>, u64>),
) -> Res<usize> {
    let count = nodes.iter().filter(|n| !n.dir).count();
    // Bytes that really came from folders: the sizes in a listing are only the server's word.
    let in_folders = AtomicU64::new(0);
    let mut made: Vec<PathBuf> = vec![PathBuf::new(); nodes.len()];
    let mut saved = 0;
    for (i, node) in nodes.iter().enumerate() {
        let into = node.parent.map_or(local, |p| made[p].as_path());
        let done = async {
            on()?;
            if node.dir {
                return new_folder(into, &node.local).map(Some).map_err(|e| {
                    tr!(
                        "Nie można utworzyć folderu: {e}",
                        "Cannot create the folder: {e}"
                    )
                });
            }
            // A picked file: its own limit, whatever size the server gives now.
            let cap = match node.parent {
                Some(_) => u64::MAX,
                None => huge
                    .get(node.remote.as_bytes())
                    .map_or(most, |&size| size.max(most)),
            };
            let mut seen = 0u64;
            let mut report = |done: u64, size| {
                if node.parent.is_some() {
                    in_folders.fetch_add(done.saturating_sub(seen), Ordering::Relaxed);
                }
                seen = done;
                progress(Path::new(&node.rel), saved, count, done, size);
            };
            let on = || {
                if in_folders.load(Ordering::Relaxed) > MAX_UNSIZED {
                    return Err(
                        trs!("Foldery mają ponad 64 GB.", "The folders hold over 64 GB.").into(),
                    );
                }
                on()
            };
            download_into(
                raw,
                node.remote.clone(),
                into,
                &node.local,
                cap,
                &on,
                &mut report,
                partial,
            )
            .await
            .map(|_| None)
        }
        .await
        .map_err(|mut e| {
            if node.parent.is_some() {
                e = format!("{}: {e}", node.rel);
            }
            if saved > 0 {
                tr!(
                    "{e} Zapisano wcześniej plików: {saved}.",
                    "{e} Files saved before: {saved}."
                )
            } else {
                e
            }
        })?;
        match done {
            Some(path) => made[i] = path,
            None => saved += 1,
        }
    }
    Ok(saved)
}

/// Downloads files and folders of folder `dir` (`names`: base64 bytes) into a folder the user picks.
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
    // Taken first: whatever fails, the page drops the job and nothing else would free it.
    let taken = sessions.sftp_slot(id)?.take_pick(batch);
    store.require_unlocked()?;
    if names.is_empty() || names.len() > MAX_ENTRIES {
        return Err(tr!(
            "Wybierz od 1 do {MAX_ENTRIES} plików.",
            "Choose 1 to {MAX_ENTRIES} files."
        ));
    }
    let dir = SftpString::from(unb64(&dir)?);
    let names = names.iter().map(|n| unb64(n)).collect::<Res<Vec<_>>>()?;
    let (slot, raw) = session(&sessions, id).await?;
    let charset = slot.charset.expect("checked in session");
    let Some(Source::Disk(local, _)) = taken.as_deref().and_then(|t| t.first()).map(|i| &i.src)
    else {
        return Err(trs!("Najpierw wybierz folder.", "Choose the folder first.").into());
    };
    // Again: the folder may have changed while the download waited.
    crate::rdp_files::check_save_folder(&store, local)?;
    let _busy = Busy::take(&slot)?;
    let go = Go {
        sessions: &sessions,
        id,
        slot: &slot,
        generation: slot.cancel.load(Ordering::Acquire),
    };
    let mut last = Instant::now() - PROGRESS_EVERY;
    let (mut current, mut seen) = (usize::MAX, 0u64);
    let mut report = |file: &Path, index, count, done: u64, size| {
        if index != current {
            (current, seen) = (index, 0);
        }
        slot.moved(done.saturating_sub(seen));
        seen = done;
        if last.elapsed() >= PROGRESS_EVERY {
            last = Instant::now();
            let _ = progress.send(Progress {
                file: file.display().to_string(),
                index,
                count,
                done,
                total: size,
                want: None,
            });
        }
    };
    let on = || go.on();
    let result = async {
        let mut look = |folder: &str| report(Path::new(folder), 0, 0, 0, None);
        let (nodes, mut skipped) = remote_tree(&raw, charset, &dir, &names, &on, &mut look).await?;
        let huge = slot
            .huge
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let limit = (MAX_UNSIZED, &huge);
        let saved =
            download_tree(&raw, &nodes, local, &on, &mut report, &slot.partial, limit).await?;
        if skipped.len() > SHOWN_EXISTS {
            skipped[SHOWN_EXISTS] = "…".into();
        }
        Ok(Downloaded {
            saved,
            folder: local.display().to_string(),
            skipped,
        })
    }
    .await;
    // The channel may be what broke: the next transfer opens a new one.
    result.inspect_err(|_: &String| forget_channel(&slot))
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Pick {
    /// What [`sftp_upload`] is told to send.
    batch: u64,
    /// The first picked or dropped name, and how many there are (0: the user cancelled).
    name: String,
    count: usize,
}

impl Slot {
    /// Entries still free for new batches.
    fn room(&self) -> usize {
        let all = self.picked.lock().unwrap_or_else(PoisonError::into_inner);
        MAX_QUEUED.saturating_sub(all.iter().map(|(_, i)| i.len()).sum())
    }

    fn keep_pick(&self, items: Vec<Item>) -> Res<Pick> {
        let top = || items.iter().filter(|i| i.rel.components().count() == 1);
        let name = top()
            .next()
            .map(|i| i.rel.to_string_lossy().into_owned())
            .unwrap_or_default();
        let count = top().count();
        let batch = self.batch.fetch_add(1, Ordering::AcqRel);
        if count > 0 {
            let mut all = self.picked.lock().unwrap_or_else(PoisonError::into_inner);
            if all.iter().map(|(_, i)| i.len()).sum::<usize>() + items.len() > MAX_QUEUED {
                return Err(too_many());
            }
            all.push((batch, Arc::new(items)));
        }
        Ok(Pick { batch, name, count })
    }

    fn take_pick(&self, batch: u64) -> Option<Arc<Vec<Item>>> {
        let mut all = self.picked.lock().unwrap_or_else(PoisonError::into_inner);
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(b, _)| *b != batch);
        let at = all.iter().position(|(b, _)| *b == batch)?;
        Some(all.remove(at).1)
    }
}

/// A queued job the user removed, or did not let replace.
#[tauri::command]
pub fn sftp_forget(sessions: State<'_, Sessions>, id: u64, batch: u64) -> Res<()> {
    sessions.sftp_slot(id)?.take_pick(batch);
    Ok(())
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
    // Again: the file may have been locked while the system's window was open.
    store.require_unlocked()?;
    crate::rdp_files::check_save_folder(&store, &local)?;
    let item = Item {
        src: Source::Disk(local, None),
        rel: "folder".into(),
        dir: true,
    };
    Ok(Some(slot.keep_pick(vec![item])?.batch))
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
    let paths = rx.await.ok().flatten().unwrap_or_default();
    store.require_unlocked()?;
    let items = paths
        .into_iter()
        .filter_map(|p| p.into_path().ok())
        .filter_map(|local| {
            let m = std::fs::metadata(&local).ok().filter(|m| m.is_file())?;
            Some(Item {
                rel: local.file_name()?.into(),
                dir: false,
                src: {
                    let id = vault::path_id(&local, &m, true);
                    Source::Disk(local, id)
                },
            })
        })
        .collect();
    slot.keep_pick(items)
}

/// The files and folders dropped on the window (`token`: from the drop event), queued for
/// this session's upload.
#[tauri::command]
pub async fn sftp_take_drop(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    id: u64,
    token: u64,
) -> Res<Pick> {
    store.require_unlocked()?;
    let slot = sessions.sftp_slot(id)?;
    let roots = sessions.dropped.take(token);
    let room = slot.room();
    let items = tauri::async_runtime::spawn_blocking(move || walk(roots, room))
        .await
        .map_err(|e| e.to_string())??;
    store.require_unlocked()?;
    if items.is_empty() {
        return Err(trs!(
            "Nie ma czego wysłać (dowiązania są pomijane).",
            "Nothing to send (links are skipped)."
        )
        .into());
    }
    slot.keep_pick(items)
}

/// A file or folder dragged into the page: its path inside what was dropped (`/` between the
/// names) and, for a file, its size.
#[derive(serde::Deserialize)]
pub struct Offered {
    path: String,
    dir: bool,
    #[serde(default)]
    size: u64,
}

/// The page's entries as an upload batch. Each a plain path, a folder before what is in it.
fn offered(entries: Vec<Offered>, room: usize) -> Res<Vec<Item>> {
    if entries.len() > room {
        return Err(too_many());
    }
    let mut folders = HashSet::new();
    entries
        .into_iter()
        .map(|Offered { path, dir, size }| {
            let plain = |name: &str| {
                !matches!(name, "" | "." | "..")
                    // A separator on Windows, here or on the server.
                    && !name.contains('\\')
                    // A drive letter would replace the path built so far.
                    && !(cfg!(windows) && name.contains(':'))
                    && !name.chars().any(model::hidden_char)
            };
            let parent = path.rsplit_once('/').map(|(p, _)| p);
            if path.len() > MAX_NAME
                || !path.split('/').all(plain)
                || parent.is_some_and(|p| !folders.contains(p))
            {
                let name = shown(Charset::UTF8, path.as_bytes());
                return Err(tr!("Zła nazwa: „{name}”.", "Bad name: “{name}”."));
            }
            let rel = path.split('/').collect();
            if dir {
                folders.insert(path);
            }
            Ok(Item {
                src: Source::Page(size),
                rel,
                dir,
            })
        })
        .collect()
}

/// Files and folders dragged into the page, queued for this session's upload like picked ones.
#[tauri::command]
pub fn sftp_offer(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    id: u64,
    entries: Vec<Offered>,
) -> Res<Pick> {
    store.require_unlocked()?;
    let slot = sessions.sftp_slot(id)?;
    let items = offered(entries, slot.room())?;
    if items.is_empty() {
        return Err(trs!("Nie ma czego wysłać.", "Nothing to send.").into());
    }
    slot.keep_pick(items)
}

/// The next piece of the file the upload asked for (raw bytes; where they belong is in the
/// headers). Taken behind the lock screen too: a running transfer goes on, and nothing but
/// the upload that asked reads this.
#[tauri::command]
pub async fn sftp_chunk(sessions: State<'_, Sessions>, request: Request<'_>) -> Res<()> {
    let bad = || trs!("Zła porcja pliku.", "Bad piece of a file.").to_string();
    let number = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(bad)
    };
    let InvokeBody::Raw(data) = request.body() else {
        return Err(bad());
    };
    let slot = sessions.sftp_slot(number("mugs-id")?)?;
    let item = usize::try_from(number("mugs-item")?).map_err(|_| bad())?;
    slot.fill(number("mugs-batch")?, item, number("mugs-offset")?, data)
        .await
}

/// Sends `local` to the server as `remote`. Without `replace` an existing server file is never
/// touched (exclusive create); with it the old content stays until the new one is whole. A file
/// we created and did not finish is removed.
async fn upload_one(
    raw: &RawSftpSession,
    local: &Path,
    picked: Option<(u64, u64)>,
    remote: SftpString,
    approved: Option<&[u8]>,
    on: &(dyn Fn() -> Res<()> + Sync),
    progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
) -> Res<()> {
    // A regular file only (one replaced by a FIFO since it was picked would hang the upload).
    let file = vault::open_file(local).map_err(|e| format!("{}: {e}", local.display()))?;
    let id = vault::file_id(&file);
    let mut file = tokio::fs::File::from_std(file);
    let meta = file
        .metadata()
        .await
        .map_err(|e| format!("{}: {e}", local.display()))?;
    // The file picked, not one a link or a swapped folder leads to now.
    if id != picked {
        return Err(trs!(
            "Plik zmienił się od wybrania.",
            "The file changed after it was picked."
        )
        .into());
    }
    let size = meta.len();
    upload_from(raw, &mut file, size, false, remote, approved, on, progress).await
}

/// The next bytes of the file, stopping meanwhile when told to. `idle`: the longest wait.
async fn read_some(
    from: &mut (dyn AsyncRead + Unpin + Send),
    buf: &mut [u8],
    idle: Duration,
    on: &(dyn Fn() -> Res<()> + Sync),
) -> Res<usize> {
    let since = Instant::now();
    let mut read = std::pin::pin!(from.read(buf));
    loop {
        match tokio::time::timeout(Duration::from_millis(100), &mut read).await {
            Ok(n) => return n.map_err(|e| e.to_string()),
            Err(_) if since.elapsed() < idle => on()?,
            Err(_) => {
                return Err(trs!(
                    "Dane pliku nie dotarły na czas.",
                    "The file's data did not come in time."
                )
                .into());
            }
        }
    }
}

/// [`upload_one`] from any reader. `page`: the data is the page's, which may stall or stop
/// short of `size`.
#[allow(clippy::too_many_arguments)]
async fn upload_from(
    raw: &RawSftpSession,
    from: &mut (dyn AsyncRead + Unpin + Send),
    size: u64,
    page: bool,
    remote: SftpString,
    // `Some`: replacing was agreed to, of this file and no other (see `Approved`).
    approved: Option<&[u8]>,
    on: &(dyn Fn() -> Res<()> + Sync),
    progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
) -> Res<()> {
    let idle = if page {
        Duration::from_secs(REQUEST_SECS)
    } else {
        Duration::MAX
    };
    // Measured on OpenSSH over a LAN: 32 KB writes ~8 MB/s, 128 KB ~13 MB/s.
    let chunk = match raw.limits().await {
        Ok(l) if l.max_write_len >= u64::from(SAFE_WRITE) => {
            l.max_write_len.min(CHUNK.into()) as usize
        }
        _ => SAFE_WRITE as usize,
    };
    let mut buf = vec![0u8; chunk];
    // The first piece before anything is made on the server.
    let mut n = read_some(from, &mut buf, idle, on).await?;
    if page && n == 0 && size > 0 {
        return Err(cut_short());
    }
    let old = match approved {
        Some(agreed) => {
            let old = replaced(raw, &remote).await?;
            if old.as_ref().is_some_and(|(to, _)| to.as_bytes() != agreed) {
                return Err(trs!(
                    "Plik na serwerze prowadzi teraz gdzie indziej niż przy pytaniu.",
                    "The file on the server now leads elsewhere than when you were asked."
                )
                .into());
            }
            old
        }
        None => None,
    };
    // Over an existing file: written beside it first, readable by the owner only meanwhile.
    let mut attrs = FileAttributes::empty();
    let path = match &old {
        Some((target, _)) => {
            attrs.permissions = Some(0o600);
            sibling(target, "part")
        }
        None => remote,
    };
    let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
    let handle = raw
        .open(path.clone(), flags, attrs)
        .await
        .map_err(error)?
        .handle;
    let result = async {
        let mut offset = 0u64;
        // Writes sent and not yet confirmed (each holds its copy of the data), and bytes confirmed.
        let mut acks: VecDeque<(u64, russh_sftp::client::rawsession::PendingWrite)> =
            VecDeque::with_capacity(IN_FLIGHT);
        let (mut acked, started) = (0u64, Instant::now());
        loop {
            on()?;
            if n == 0 {
                break;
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
            progress(offset, Some(size));
            n = read_some(from, &mut buf, idle, on).await?;
        }
        for (_, ack) in acks {
            ack.await.map_err(error)?;
        }
        if page && offset != size {
            return Err(cut_short());
        }
        Ok(())
    }
    .await;
    let result = match (result, &old) {
        (Ok(()), Some((_, old))) => keep_attrs(raw, &handle, old).await.map_err(error),
        (result, _) => result,
    };
    let closed = raw.close(handle).await.map_err(error);
    // Asked once more: a Stop at the last moment still leaves the old file.
    let result = result
        .and(closed.map(|_| ()))
        .and_then(|()| if old.is_some() { on() } else { Ok(()) });
    if let Err(e) = result {
        let _ = raw.remove(path).await;
        return Err(e);
    }
    match old {
        Some((target, _)) => swap(raw, path, target).await,
        None => Ok(()),
    }
}

/// The server file an upload over `remote` really replaces (a link stays, what it leads to is
/// replaced) and its attributes; `None`: nothing is there.
async fn replaced(
    raw: &RawSftpSession,
    remote: &SftpString,
) -> Res<Option<(SftpString, FileAttributes)>> {
    let mut path = remote.clone();
    let mut attrs = match raw.lstat(path.clone()).await {
        Ok(a) => a.attrs,
        Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => return Ok(None),
        Err(e) => return Err(error(e)),
    };
    if attrs.file_type().is_symlink() {
        let real = raw.realpath(path).await.map_err(error)?;
        path = real
            .files
            .into_iter()
            .next()
            .ok_or_else(|| error(SftpError::UnexpectedPacket))?
            .filename;
        attrs = raw.lstat(path.clone()).await.map_err(error)?.attrs;
    }
    if attrs.permissions.is_some() && !attrs.file_type().is_file() {
        return Err(trs!(
            "Na serwerze to nie jest zwykły plik.",
            "On the server this is not a regular file."
        )
        .into());
    }
    Ok(Some((path, attrs)))
}

/// A new name in the folder of `path` (not made from its name: that could be too long).
fn sibling(path: &SftpString, ext: &str) -> SftpString {
    let bytes = path.as_bytes();
    let cut = bytes.iter().rposition(|&b| b == b'/').map_or(0, |i| i + 1);
    let name = format!(".mugs-{}.{ext}", uuid::Uuid::new_v4().simple());
    SftpString::from([&bytes[..cut], name.as_bytes()].concat())
}

/// Gives the new file the old one's owner (as far as the server lets this user) and mode.
async fn keep_attrs(
    raw: &RawSftpSession,
    handle: &russh_sftp::protocol::SftpHandle,
    old: &FileAttributes,
) -> Result<(), SftpError> {
    let new = raw.fstat(handle.clone()).await?.attrs;
    let owner = |uid, gid| {
        let mut a = FileAttributes::empty();
        (a.uid, a.gid) = (uid, gid);
        a
    };
    let (mut user, mut group) = (true, true);
    if (new.uid, new.gid) != (old.uid, old.gid)
        && old.uid.is_some()
        && raw
            .fsetstat(handle.clone(), owner(old.uid, old.gid))
            .await
            .is_err()
    {
        user = new.uid == old.uid;
        group = raw
            .fsetstat(handle.clone(), owner(new.uid, old.gid))
            .await
            .is_ok();
    }
    let Some(mode) = old.permissions else {
        return Ok(());
    };
    let mut mode = mode & 0o7777;
    // Not set-id under another owner; another group gets no more than everyone.
    if !user {
        mode &= !0o4000;
    }
    if !group {
        mode = mode & !0o2070 | ((mode & 0o007) << 3);
    }
    let mut a = FileAttributes::empty();
    a.permissions = Some(mode);
    match raw.fsetstat(handle.clone(), a).await {
        Err(e) if new.permissions.map(|p| p & 0o7777) != Some(mode) => Err(e),
        _ => Ok(()),
    }
}

/// Puts the whole new file `new` where `target` is: atomically where the server can
/// (`posix-rename@openssh.com`), else by moving the old one aside, never by removing it first.
async fn swap(raw: &RawSftpSession, new: SftpString, target: SftpString) -> Res<()> {
    let drop_new = async |e: SftpError| {
        let _ = raw.remove(new.clone()).await;
        Err(error(e))
    };
    // Only a refusal is followed by another try: after a timeout nobody knows what was done.
    match raw.posix_rename(new.clone(), target.clone()).await {
        Ok(_) => return Ok(()),
        Err(SftpError::Status(_)) => {}
        Err(e) => return drop_new(e).await,
    }
    match raw.rename(new.clone(), target.clone()).await {
        Ok(_) => return Ok(()),
        Err(SftpError::Status(_)) => {}
        Err(e) => return drop_new(e).await,
    }
    let aside = sibling(&target, "old");
    let left = |e: SftpError| {
        let (old, new) = (
            shown(Charset::UTF8, aside.as_bytes()),
            shown(Charset::UTF8, new.as_bytes()),
        );
        let e = error(e);
        tr!(
            "{e} Na serwerze zostały: stary plik {old}, nowy {new}.",
            "{e} Left on the server: the old file {old}, the new one {new}."
        )
    };
    match raw.rename(target.clone(), aside.clone()).await {
        Ok(_) => {}
        Err(e @ SftpError::Status(_)) => return drop_new(e).await,
        Err(e) => return Err(left(e)),
    }
    match raw.rename(new.clone(), target.clone()).await {
        Ok(_) => {
            let _ = raw.remove(aside).await;
            Ok(())
        }
        Err(e @ SftpError::Status(_)) => {
            if raw.rename(aside.clone(), target.clone()).await.is_ok() {
                drop_new(e).await
            } else {
                Err(left(e))
            }
        }
        Err(e) => Err(left(e)),
    }
}

fn cut_short() -> String {
    trs!("Plik dotarł niecały.", "The file did not arrive complete.").into()
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Uploaded {
    sent: usize,
    /// Already on the server (nothing was sent): ask, then call again with `replace`. The
    /// first few names, and how many there are.
    exists: Vec<String>,
    total: usize,
    /// Full server paths of all of them.
    #[serde(skip)]
    asked: Approved,
}

/// One part of a server path in the host's character set; `None` if it would not arrive as is.
fn name_part(charset: Charset, name: &str) -> Option<Vec<u8>> {
    let bytes = codec::encode(charset, name);
    // A Windows server takes `\\` as a separator: no way out of the folder.
    (!name.is_empty()
        && !name.split('\\').any(|p| p == "..")
        && codec::decode_whole(charset, &bytes) == name
        && !bytes.contains(&b'/'))
    .then_some(bytes)
}

/// The server paths (relative) of `items`. Each name exactly as it is here, and no two alike:
/// a name the host's character set cannot hold would land (or replace a file) under another.
fn remote_names(charset: Charset, items: &[Item]) -> Res<Vec<Vec<u8>>> {
    let mut seen = HashSet::new();
    items
        .iter()
        .map(|item| {
            let mut path = Vec::new();
            let mut good = true;
            for part in item.rel.iter() {
                let bytes = name_part(charset, part.to_str().unwrap_or_default());
                good &= bytes.is_some();
                if !path.is_empty() {
                    path.push(b'/');
                }
                path.extend(bytes.unwrap_or_default());
            }
            if !good || path.is_empty() || !seen.insert(path.clone()) {
                let name = item.rel.to_string_lossy();
                return Err(tr!(
                    "Nazwy „{name}” nie da się zapisać w kodowaniu serwera.",
                    "The name “{name}” cannot be written in the server's character set."
                ));
            }
            Ok(path)
        })
        .collect()
}

/// What is already on the server where `items` go. A folder there is joined, not replaced; a
/// file where a folder should be (or the other way) fails before anything is sent.
async fn taken_names(
    raw: &RawSftpSession,
    dir: &SftpString,
    items: &[Item],
    names: &[Vec<u8>],
    on: &(dyn Fn() -> Res<()> + Sync),
    progress: &mut FileProgress<'_>,
) -> Res<Vec<(usize, Option<Vec<u8>>)>> {
    // Folders not there yet: nothing under them can be, so it is not asked about.
    let mut missing: HashSet<&[u8]> = HashSet::new();
    let mut taken = Vec::new();
    for (i, (item, name)) in items.iter().zip(names).enumerate() {
        on()?;
        // Thousands of questions to the server take a while: shown, so it can be stopped.
        progress(&item.rel, i, items.len(), 0, None);
        let parent = name.iter().rposition(|&b| b == b'/').map(|at| &name[..at]);
        let found = if parent.is_some_and(|p| missing.contains(p)) {
            None
        } else {
            match raw.lstat(dir.join(name)).await {
                Ok(a) => Some(a.attrs),
                Err(SftpError::Status(_)) => None,
                Err(e) => return Err(error(e)),
            }
        };
        let Some(found) = found else {
            if item.dir {
                missing.insert(name);
            }
            continue;
        };
        // A link to a folder is a folder to put files in.
        let is_dir = found.file_type().is_dir()
            || (found.file_type().is_symlink()
                && raw
                    .stat(dir.join(name))
                    .await
                    .is_ok_and(|a| a.attrs.file_type().is_dir()));
        if item.dir != is_dir {
            let name = item.rel.display();
            return Err(tr!(
                "Na serwerze „{name}” jest czymś innym (plik albo folder).",
                "On the server “{name}” is something else (a file or a folder)."
            ));
        }
        // Where a link leads: asked about, and only that is written to. A file link that
        // cannot be followed is refused at the upload.
        let link = if found.file_type().is_symlink() {
            let to = leads_to(raw, dir.join(name)).await;
            if item.dir { Some(to?) } else { to.ok() }
        } else {
            None
        };
        // A folder that is there is only asked about when it is a link.
        if !item.dir || link.is_some() {
            taken.push((i, link));
        }
    }
    Ok(taken)
}

/// The server path a link leads to.
async fn leads_to(raw: &RawSftpSession, path: SftpString) -> Res<Vec<u8>> {
    let real = raw.realpath(path).await.map_err(error)?;
    let file = real.files.into_iter().next();
    let file = file.ok_or_else(|| error(SftpError::UnexpectedPacket))?;
    Ok(file.filename.as_bytes().to_vec())
}

/// Before writing: no folder `name` is in (nor itself) is a link leading elsewhere than the
/// user was asked about.
async fn check_folder_links(
    raw: &RawSftpSession,
    dir: &SftpString,
    name: &[u8],
    approved: Option<&Approved>,
) -> Res<()> {
    let ends = name.iter().enumerate().filter(|(_, b)| **b == b'/');
    for end in ends.map(|(at, _)| at).chain([name.len()]) {
        let path = dir.join(&name[..end]);
        let Some(agreed) = approved.and_then(|a| a.get(path.as_bytes())) else {
            continue;
        };
        // Also asked about, and no folder link: a file to replace (see `upload_from`).
        let is_dir = raw
            .stat(path.clone())
            .await
            .is_ok_and(|a| a.attrs.file_type().is_dir());
        if is_dir && leads_to(raw, path).await? != *agreed {
            return Err(trs!(
                "Folder na serwerze prowadzi teraz gdzie indziej niż przy pytaniu.",
                "The folder on the server now leads elsewhere than when you were asked."
            )
            .into());
        }
    }
    Ok(())
}

/// Asks the page for a file (entry, size, which of how many files) and gives its reader.
type PageFile<'a> = dyn Fn(usize, u64, usize, usize) -> DuplexStream + Sync + 'a;

/// The file, which of how many, bytes done, its size.
type FileProgress<'a> = dyn FnMut(&Path, usize, usize, u64, Option<u64>) + Send + 'a;

#[allow(clippy::too_many_arguments)]
async fn send_items(
    raw: &RawSftpSession,
    charset: Charset,
    dir: &SftpString,
    items: &[Item],
    // The server files the user agreed to replace (`None`: not asked yet).
    approved: Option<&Approved>,
    page: &PageFile<'_>,
    on: &(dyn Fn() -> Res<()> + Sync),
    progress: &mut FileProgress<'_>,
) -> Res<Uploaded> {
    let names = remote_names(charset, items)?;
    let mut taken = taken_names(raw, dir, items, &names, on, progress).await?;
    let full = |i: usize| dir.join(&names[i]).into_bytes();
    let leads = |i: usize, link: &Option<Vec<u8>>| link.clone().unwrap_or_else(|| full(i));
    // Also asked again when a file appeared, or a link turned elsewhere, since the question.
    if taken
        .iter()
        .any(|(i, link)| approved.and_then(|a| a.get(&full(*i))) != Some(&leads(*i, link)))
    {
        // Links first: one must not hide behind the names that are not shown.
        taken.sort_by_key(|(_, link)| link.is_none());
        let links = taken.iter().filter(|(_, link)| link.is_some()).count();
        return Ok(Uploaded {
            sent: 0,
            total: taken.len(),
            asked: taken
                .iter()
                .map(|(i, link)| (full(*i), leads(*i, link)))
                .collect(),
            // As the server names them; a link with where it leads.
            exists: taken
                .iter()
                .take(SHOWN_EXISTS.max(links))
                .map(|(i, link)| {
                    let name = shown(charset, &names[*i]);
                    match link {
                        Some(to) => format!("{name} → {}", shown(charset, to)),
                        None => name,
                    }
                })
                .collect(),
        });
    }
    let count = items.iter().filter(|i| !i.dir).count();
    let mut sent = 0;
    for (at, (item, name)) in items.iter().zip(&names).enumerate() {
        on()?;
        let remote = dir.join(name);
        let checked = check_folder_links(raw, dir, name, approved).await;
        let result = if let Err(e) = checked {
            Err(e)
        } else if item.dir {
            match raw.mkdir(remote.clone(), FileAttributes::empty()).await {
                Ok(_) => Ok(()),
                // Already there is fine.
                Err(e) => match raw.lstat(remote.clone()).await {
                    Ok(a) if a.attrs.file_type().is_dir() => Ok(()),
                    // A link only if asked about (checked above that it leads there still).
                    Ok(a)
                        if a.attrs.file_type().is_symlink()
                            && approved.is_some_and(|a| a.contains_key(remote.as_bytes())) =>
                    {
                        Ok(())
                    }
                    _ => Err(error(e)),
                },
            }
        } else {
            let mut report = |done, size| progress(&item.rel, sent, count, done, size);
            // Cut only what was asked about; anything else must be new.
            let replace = approved
                .and_then(|a| a.get(remote.as_bytes()))
                .map(Vec::as_slice);
            match &item.src {
                Source::Disk(local, id) => {
                    upload_one(raw, local, *id, remote, replace, on, &mut report).await
                }
                Source::Page(size) => {
                    let mut from: Box<dyn AsyncRead + Unpin + Send> = if *size == 0 {
                        Box::new(tokio::io::empty())
                    } else {
                        Box::new(page(at, *size, sent, count))
                    };
                    upload_from(
                        raw,
                        &mut from,
                        *size,
                        true,
                        remote,
                        replace,
                        on,
                        &mut report,
                    )
                    .await
                }
            }
        };
        result.map_err(|e| {
            let name = item.rel.display();
            if sent > 0 {
                tr!(
                    "„{name}”: {e} Wysłano wcześniej plików: {sent}.",
                    "“{name}”: {e} Files sent before: {sent}."
                )
            } else {
                tr!("„{name}”: {e}", "“{name}”: {e}")
            }
        })?;
        sent += usize::from(!item.dir);
    }
    Ok(Uploaded {
        sent,
        exists: Vec::new(),
        total: 0,
        asked: Approved::new(),
    })
}

/// Sends a picked or dropped batch into server folder `dir` (base64 bytes).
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
    let result = async {
        store.require_unlocked()?;
        let dir = SftpString::from(unb64(&dir)?);
        let (slot, raw) = session(&sessions, id).await?;
        let charset = slot.charset.expect("checked in session");
        let items = slot
            .picked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(b, _)| *b == batch)
            .map(|(_, items)| items.clone());
        let Some(items) = items else {
            return Err(trs!(
                "Najpierw wybierz pliki do wysłania.",
                "Choose the files to send first."
            )
            .into());
        };
        // Before the look at the server: it can take long, and Stop has to work.
        let _busy = Busy::take(&slot)?;
        let go = Go {
            sessions: &sessions,
            id,
            slot: &slot,
            generation: slot.cancel.load(Ordering::Acquire),
        };
        let mut last = Instant::now() - PROGRESS_EVERY;
        let (mut current, mut seen) = (usize::MAX, 0u64);
        let mut report = |file: &Path, index, count, done: u64, size| {
            if index != current {
                (current, seen) = (index, 0);
            }
            slot.moved(done.saturating_sub(seen));
            seen = done;
            if last.elapsed() >= PROGRESS_EVERY {
                last = Instant::now();
                let _ = progress.send(Progress {
                    file: file.display().to_string(),
                    index,
                    count,
                    done,
                    total: size,
                    want: None,
                });
            }
        };
        // Never held back as other progress is: the upload waits for the answer.
        let page = |item: usize, size, index, count| {
            let from = slot.feed(batch, item, size);
            let _ = progress.send(Progress {
                file: items[item].rel.display().to_string(),
                index,
                count,
                done: 0,
                total: Some(size),
                want: Some(item),
            });
            from
        };
        let on = || go.on();
        let approved = replace.then(|| {
            let asked = slot.asked.lock().unwrap_or_else(PoisonError::into_inner);
            asked
                .iter()
                .find(|(b, _)| *b == batch)
                .map(|(_, names)| names.clone())
                .unwrap_or_default()
        });
        let done = send_items(
            &raw,
            charset,
            &dir,
            &items,
            approved.as_ref(),
            &page,
            &on,
            &mut report,
        )
        .await
        .inspect_err(|_| forget_channel(&slot));
        // A file left unfinished takes no more of the page's bytes.
        *slot.feed.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let mut done = done?;
        if done.total > 0 {
            let mut asked = slot.asked.lock().unwrap_or_else(PoisonError::into_inner);
            asked.retain(|(b, _)| *b != batch);
            asked.push((batch, std::mem::take(&mut done.asked)));
        }
        Ok(done)
    }
    .await;
    // Kept only while the question about replacing waits.
    if !matches!(&result, Ok(u) if u.total > 0)
        && let Ok(slot) = sessions.sftp_slot(id)
    {
        slot.take_pick(batch);
    }
    result
}

fn bad_name() -> String {
    trs!("Tej nazwy nie można użyć.", "This name cannot be used.").into()
}

/// A name typed in the page, for a new entry.
fn new_name(charset: Charset, name: &str) -> Res<Vec<u8>> {
    name_part(charset, name)
        .filter(|b| b != b"." && b != b".." && !b.contains(&0) && b.len() <= MAX_NAME)
        .ok_or_else(bad_name)
}

/// The name (base64 bytes) of an entry from a listing: of this folder and no other.
fn old_name(name: &str) -> Res<Vec<u8>> {
    let b = unb64(name)?;
    if b.is_empty() || b == b"." || b == b".." || b.contains(&b'/') {
        return Err(bad_name());
    }
    Ok(b)
}

/// Never over what is there: not every server refuses that itself (and `posix-rename` replaces).
async fn rename_entry(
    raw: &RawSftpSession,
    dir: &SftpString,
    from: &[u8],
    to: &[u8],
) -> Result<Res<()>, SftpError> {
    let to = dir.join(to);
    match raw.lstat(to.clone()).await {
        Ok(_) => {
            return Ok(Err(trs!(
                "Plik albo folder o tej nazwie już istnieje.",
                "A file or folder with this name already exists."
            )
            .into()));
        }
        Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => {}
        Err(e) => return Err(e),
    }
    raw.rename(dir.join(from), to).await?;
    Ok(Ok(()))
}

/// A file or a link (never what it leads to), or an empty folder. What it is, the server says
/// now: the listing may be old.
async fn remove_entry(
    raw: &RawSftpSession,
    dir: &SftpString,
    name: &[u8],
) -> Result<Res<()>, SftpError> {
    let path = dir.join(name);
    if !raw.lstat(path.clone()).await?.attrs.file_type().is_dir() {
        raw.remove(path).await?;
        return Ok(Ok(()));
    }
    match raw.rmdir(path).await {
        // SFTP has no status of its own for "not empty".
        Err(SftpError::Status(s)) if s.status_code == StatusCode::Failure => Ok(Err(trs!(
            "Serwer nie usunął folderu. Usunąć można tylko pusty folder.",
            "The server did not delete the folder. Only an empty folder can be deleted."
        )
        .into())),
        r => r.map(|_| Ok(())),
    }
}

/// The result of a change of the server's files: a refusal of ours, or the server's failure.
async fn changed(slot: &Slot, result: Result<Res<()>, SftpError>) -> Res<()> {
    match result {
        Ok(r) => r,
        Err(e) => {
            forget_if_broken(slot, &e).await;
            Err(error(e))
        }
    }
}

/// Makes folder `name` in server folder `dir` (base64 bytes).
#[tauri::command]
pub async fn sftp_mkdir(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    id: u64,
    dir: String,
    name: String,
) -> Res<()> {
    store.require_unlocked()?;
    let dir = SftpString::from(unb64(&dir)?);
    let (slot, raw) = session(&sessions, id).await?;
    let name = new_name(slot.charset.expect("checked in session"), &name)?;
    let made = raw.mkdir(dir.join(&name), FileAttributes::empty()).await;
    changed(&slot, made.map(|_| Ok(()))).await
}

/// Renames entry `from` (base64 bytes) of server folder `dir` to `to`, within that folder.
#[tauri::command]
pub async fn sftp_rename(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    id: u64,
    dir: String,
    from: String,
    to: String,
) -> Res<()> {
    store.require_unlocked()?;
    let dir = SftpString::from(unb64(&dir)?);
    let from = old_name(&from)?;
    let (slot, raw) = session(&sessions, id).await?;
    let to = new_name(slot.charset.expect("checked in session"), &to)?;
    changed(&slot, rename_entry(&raw, &dir, &from, &to).await).await
}

/// Deletes entry `name` (base64 bytes) of server folder `dir`; a folder only when empty.
#[tauri::command]
pub async fn sftp_remove(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    id: u64,
    dir: String,
    name: String,
) -> Res<()> {
    store.require_unlocked()?;
    let dir = SftpString::from(unb64(&dir)?);
    let name = old_name(&name)?;
    let (slot, raw) = session(&sessions, id).await?;
    changed(&slot, remove_entry(&raw, &dir, &name).await).await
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

    #[test]
    fn only_a_plain_absolute_folder_is_followed() {
        let read = |o: &'static [u8]| server_folder(Charset::UTF8, o);
        assert_eq!(read(b"/srv/a b\n"), Some(&b"/srv/a b"[..]));
        for bad in [
            &b""[..],
            b"\n",
            b"srv\n",
            b"/a\n/b\n",
            b"/a\x1b[0m",
            b"/\0",
            "/a\u{9b}".as_bytes(),
        ] {
            assert_eq!(server_folder(Charset::UTF8, bad), None, "{bad:?}");
        }
        let long = [b"/".as_slice(), &[b'a'; MAX_NAME]].concat();
        assert_eq!(server_folder(Charset::UTF8, &long), None);
    }
    use russh_sftp::protocol::{
        Attrs, Data, File, FileMode, Handle, Name, SftpHandle, Status, Version,
    };
    use std::collections::{HashMap, VecDeque};

    /// A server folder `/home` in memory, with a subfolder `sub`.
    #[derive(Default)]
    struct Fs {
        files: HashMap<Vec<u8>, Vec<u8>>,
        listed: bool,
        /// Answers to `readdir`, one each (the names of a page, or a status); then Eof.
        pages: Option<VecDeque<Result<Vec<String>, StatusCode>>>,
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
        /// Folders made with `mkdir` (or put there by a test).
        dirs: std::collections::HashSet<Vec<u8>>,
        /// Links (path to the full path it leads to) and special files (a FIFO).
        links: HashMap<Vec<u8>, Vec<u8>>,
        special: std::collections::HashSet<Vec<u8>>,
        /// Mode, user and group of files; others are 0644 of 1000:1000.
        meta: HashMap<Vec<u8>, (u32, u32, u32)>,
        /// No `posix-rename@openssh.com`.
        no_posix: bool,
        /// Plain renames of the new file (`.part`) are refused.
        fail_rename: bool,
        /// Only the superuser gives files away.
        no_chown: bool,
    }

    impl Fs {
        fn meta(&self, path: &[u8]) -> (u32, u32, u32) {
            *self.meta.get(path).unwrap_or(&(0o644, 1000, 1000))
        }

        fn attrs_of(&self, path: &[u8]) -> Option<FileAttributes> {
            if let Some(d) = self.files.get(path) {
                let mut a = file_attrs(self.stat_size.map_or(d.len(), |n| n as usize));
                let (mode, uid, gid) = self.meta(path);
                a.permissions = Some(FileMode::REG.bits() | mode);
                (a.uid, a.gid) = (Some(uid), Some(gid));
                return Some(a);
            }
            let mut a = FileAttributes::empty();
            if self.dirs.contains(path) {
                Some(dir_attrs())
            } else if self.links.contains_key(path) {
                a.permissions = Some(FileMode::LNK.bits() | 0o777);
                Some(a)
            } else if self.special.contains(path) {
                a.permissions = Some(FileMode::FIFO.bits() | 0o644);
                Some(a)
            } else {
                (path == b"/home/sub").then(FileAttributes::dummy)
            }
        }

        fn follow<'a>(&'a self, path: &'a [u8]) -> &'a [u8] {
            self.links.get(path).map_or(path, Vec::as_slice)
        }

        fn mv(&mut self, from: &[u8], to: &[u8]) -> Result<(), StatusCode> {
            let data = self.files.remove(from).ok_or(StatusCode::NoSuchFile)?;
            self.files.insert(to.to_vec(), data);
            match self.meta.remove(from) {
                Some(m) => self.meta.insert(to.to_vec(), m),
                None => self.meta.remove(to),
            };
            Ok(())
        }

        /// What was not cleaned up.
        fn left_over(&self) -> Vec<String> {
            self.files
                .keys()
                .filter(|k| k.windows(6).any(|w| w == b".mugs-"))
                .map(|k| String::from_utf8_lossy(k).into_owned())
                .collect()
        }
    }

    fn dir_attrs() -> FileAttributes {
        let mut a = FileAttributes::empty();
        a.permissions = Some(FileMode::DIR.bits() | 0o755);
        a
    }

    fn id_of(p: &Path) -> Option<(u64, u64)> {
        vault::path_id(p, &std::fs::metadata(p).unwrap(), true)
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
            let p = self.0.lock().unwrap().follow(&p).to_vec();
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
        async fn readdir(&mut self, id: u32, h: SftpHandle) -> Result<Name, StatusCode> {
            let mut fs = self.0.lock().unwrap();
            if fs.endless {
                return Ok(Name {
                    id,
                    files: vec![File::dummy(".")],
                });
            }
            if let Some(pages) = &mut fs.pages {
                let page = pages.pop_front().unwrap_or(Err(StatusCode::Eof))?;
                let files = page.into_iter().map(File::dummy).collect();
                return Ok(Name { id, files });
            }
            if fs.listed {
                return Err(StatusCode::Eof);
            }
            fs.listed = true;
            let mut files = vec![File::dummy("."), File::dummy("..")];
            let at = fs.follow(h.as_bytes());
            if at == b"/home" {
                files.push(File::dummy("sub"));
            }
            let prefix = [at, b"/"].concat();
            let all = (fs.files.keys())
                .chain(&fs.dirs)
                .chain(fs.links.keys())
                .chain(&fs.special);
            for path in all {
                let Some(name) = path.strip_prefix(prefix.as_slice()) else {
                    continue;
                };
                // Deeper than this folder (a `/` in a hostile name stays).
                let deeper = name
                    .iter()
                    .position(|&b| b == b'/')
                    .is_some_and(|i| fs.dirs.contains(&path[..prefix.len() + i]));
                if !deeper {
                    files.push(File::new(name, fs.attrs_of(path).unwrap()));
                }
            }
            Ok(Name { id, files })
        }
        async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
            let fs = self.0.lock().unwrap();
            match fs.attrs_of(fs.follow(path.as_bytes())) {
                Some(attrs) => Ok(Attrs { id, attrs }),
                None => Err(StatusCode::NoSuchFile),
            }
        }
        async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
            match self.0.lock().unwrap().attrs_of(path.as_bytes()) {
                Some(attrs) => Ok(Attrs { id, attrs }),
                None => Err(StatusCode::NoSuchFile),
            }
        }
        async fn fstat(&mut self, id: u32, h: SftpHandle) -> Result<Attrs, StatusCode> {
            self.lstat(id, SftpString::from(h.as_bytes())).await
        }
        async fn fsetstat(
            &mut self,
            id: u32,
            h: SftpHandle,
            attrs: FileAttributes,
        ) -> Result<Status, StatusCode> {
            let mut fs = self.0.lock().unwrap();
            let (mut mode, mut uid, mut gid) = fs.meta(h.as_bytes());
            if let Some(u) = attrs.uid {
                if fs.no_chown && u != uid {
                    return Err(StatusCode::PermissionDenied);
                }
                (uid, gid) = (u, attrs.gid.unwrap_or(gid));
            }
            if let Some(m) = attrs.permissions {
                mode = m & 0o7777;
            }
            fs.meta.insert(h.as_bytes().to_vec(), (mode, uid, gid));
            Ok(ok(id))
        }
        async fn rename(
            &mut self,
            id: u32,
            from: SftpString,
            to: SftpString,
        ) -> Result<Status, StatusCode> {
            let mut fs = self.0.lock().unwrap();
            // As OpenSSH: never over a file that is there.
            if fs.files.contains_key(to.as_bytes())
                || (fs.fail_rename && from.as_bytes().ends_with(b".part"))
            {
                return Err(StatusCode::Failure);
            }
            fs.mv(from.as_bytes(), to.as_bytes())?;
            Ok(ok(id))
        }
        async fn mkdir(
            &mut self,
            id: u32,
            path: SftpString,
            _: FileAttributes,
        ) -> Result<Status, StatusCode> {
            let mut fs = self.0.lock().unwrap();
            if fs.files.contains_key(path.as_bytes())
                || fs.links.contains_key(path.as_bytes())
                || !fs.dirs.insert(path.as_bytes().to_vec())
            {
                return Err(StatusCode::Failure);
            }
            Ok(ok(id))
        }
        async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, StatusCode> {
            let mut fs = self.0.lock().unwrap();
            let prefix = [path.as_bytes(), b"/"].concat();
            let full = (fs.files.keys())
                .chain(&fs.dirs)
                .chain(fs.links.keys())
                .any(|p| p.starts_with(&prefix));
            if full {
                return Err(StatusCode::Failure);
            }
            if !fs.dirs.remove(path.as_bytes()) {
                return Err(StatusCode::NoSuchFile);
            }
            Ok(ok(id))
        }
        async fn open(
            &mut self,
            id: u32,
            name: SftpString,
            flags: OpenFlags,
            attrs: FileAttributes,
        ) -> Result<Handle, StatusCode> {
            let mut fs = self.0.lock().unwrap();
            let exists = fs.files.contains_key(name.as_bytes());
            if exists && flags.contains(OpenFlags::EXCLUDE) {
                return Err(StatusCode::Failure);
            }
            if !exists && !flags.contains(OpenFlags::CREATE) {
                return Err(StatusCode::NoSuchFile);
            }
            if let Some(mode) = attrs.permissions.filter(|_| !exists) {
                let path = name.as_bytes().to_vec();
                fs.meta.insert(path, (mode & 0o7777, 1000, 1000));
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
            let mut fs = self.0.lock().unwrap();
            fs.files.remove(name.as_bytes());
            fs.links.remove(name.as_bytes());
            Ok(ok(id))
        }
        /// `limits@openssh.com` as OpenSSH answers it (256 KB packets).
        async fn extended(
            &mut self,
            id: u32,
            request: String,
            data: Vec<u8>,
        ) -> Result<russh_sftp::protocol::Packet, StatusCode> {
            if request == "posix-rename@openssh.com" && !self.0.lock().unwrap().no_posix {
                let string = |d: &[u8]| {
                    let n = u32::from_be_bytes(d[..4].try_into().unwrap()) as usize;
                    (d[4..4 + n].to_vec(), 4 + n)
                };
                let (from, used) = string(&data);
                let (to, _) = string(&data[used..]);
                self.0.lock().unwrap().mv(&from, &to)?;
                return Ok(ok(id).into());
            }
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
        // Bursts far apart still end [`MAX_AWAKE`] after the start.
        let began = slot.flow.lock().unwrap().began.unwrap();
        for minutes in (0..=600).step_by(14) {
            let at = began + Duration::from_secs(minutes * 60);
            slot.moved_at(at, FLOW_BYTES);
            let until = slot.flow.lock().unwrap().active_until.unwrap();
            assert!(until <= began + MAX_AWAKE);
        }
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
    async fn pages_and_links_come_whole_in_order_and_errors_still_fail() {
        let (fs, raw) = connect(&[(b"f", b"abc")]).await;
        let names = |l: &Listing| l.entries.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        let page = |at: usize| Ok((at..at + 10).map(|i| format!("n{i:03}")).collect());
        let all: Vec<_> = (0..100).map(|i| format!("n{i:03}")).collect();
        let script = |pages| fs.lock().unwrap().pages = Some(pages);

        script((0..10).map(|p| page(p * 10)).collect());
        let l = list(&raw, Charset::UTF8, b"").await.unwrap();
        assert_eq!((names(&l), l.more), (all.clone(), false));

        // The end answered before the last page: the page still counts.
        script(VecDeque::from([page(0), Err(StatusCode::Eof), page(10)]));
        let l = list(&raw, Charset::UTF8, b"").await.unwrap();
        assert_eq!((names(&l), l.more), (all[..20].to_vec(), false));

        // Whatever is answered past the end is no error.
        script(VecDeque::from([
            page(0),
            Err(StatusCode::Eof),
            Err(StatusCode::Failure),
        ]));
        let l = list(&raw, Charset::UTF8, b"").await.unwrap();
        assert_eq!(names(&l), all[..10]);

        script(VecDeque::from([
            page(0),
            Err(StatusCode::Failure),
            page(10),
        ]));
        assert!(list(&raw, Charset::UTF8, b"").await.is_err());

        // More links than asked about at once, and than asked about at all.
        {
            let mut fs = fs.lock().unwrap();
            fs.pages = None;
            fs.dirs.insert(b"/home/d".to_vec());
            for i in 0..320 {
                let to: &[u8] = [b"/home/d" as &[u8], b"/home/f", b"/home/gone"][i % 3];
                let from = format!("/home/l{i:03}").into_bytes();
                fs.links.insert(from, to.to_vec());
            }
        }
        let l = list(&raw, Charset::UTF8, b"").await.unwrap();
        let links: Vec<_> = l.entries.iter().filter(|e| e.link).collect();
        assert_eq!(links.len(), 320);
        let (mut folders, mut sized) = (0, 0);
        for e in links {
            let i: usize = e.name[1..].parse().unwrap();
            folders += usize::from(e.dir);
            sized += usize::from(e.size.is_some());
            // The server lists links in no set order, so any 300 of them were asked about.
            assert!(!e.dir || i % 3 == 0, "{e:?}");
            assert!(
                e.size.is_none() || (i % 3 == 1 && e.size == Some(3)),
                "{e:?}"
            );
        }
        // 20 not asked about.
        assert!((87..=107).contains(&folders), "{folders}");
        assert!((87..=107).contains(&sized), "{sized}");
        assert!(folders + sized >= 193, "{folders} {sized}");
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
        let on = || Ok(());
        let mut quiet = |_, _| {};
        let p = download_one(
            &raw,
            "/home/.bashrc".into(),
            dir.path(),
            ".bashrc",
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
        let on = || Ok(());
        let mut quiet = |_, _| {};
        for size in [CHUNK as u64 + 5, 3] {
            fs.lock().unwrap().stat_size = Some(size);
            let p = download_one(&raw, "/home/big".into(), dir.path(), "big", &on, &mut quiet)
                .await
                .unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), &data[..size as usize]);
        }
        // Reads that give more than asked are cut too.
        fs.lock().unwrap().read_extra = 100;
        fs.lock().unwrap().stat_size = Some(10);
        let p = download_one(&raw, "/home/big".into(), dir.path(), "big", &on, &mut quiet)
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
        let on = || Ok(());
        let mut quiet = |_, _| {};
        let e = upload_one(
            &raw,
            &local,
            id_of(&local),
            "/home/report.txt".into(),
            None,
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
            id_of(&local),
            "/home/report.txt".into(),
            Some(b"/home/report.txt"),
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
            id_of(&local),
            "/home/new.txt".into(),
            None,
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
                id_of(&local),
                "/home/half.txt".into(),
                None,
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

    #[tokio::test]
    async fn a_replaced_file_is_whole_or_untouched() {
        let new = "mine".repeat(40_000);
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("f");
        std::fs::write(&local, &new).unwrap();
        let target: &[u8] = b"/home/f";
        for case in ["posix", "plain", "refused", "stopped", "write", "no chown"] {
            let (fs, raw) = connect(&[(b"f", b"theirs")]).await;
            {
                let mut fs = fs.lock().unwrap();
                fs.meta.insert(target.to_vec(), (0o4750, 0, 7));
                fs.no_posix = case == "plain" || case == "refused";
                fs.fail_rename = case == "refused";
                fs.fail_write_at = (case == "write").then_some(u64::from(SAFE_WRITE));
                fs.no_chown = case == "no chown";
            }
            let calls = AtomicU64::new(0);
            let on = || {
                if case == "stopped" && calls.fetch_add(1, Ordering::Relaxed) >= 2 {
                    Err("Przerwano.".to_string())
                } else {
                    Ok(())
                }
            };
            let done = upload_one(
                &raw,
                &local,
                id_of(&local),
                "/home/f".into(),
                Some(b"/home/f"),
                &on,
                &mut |_, _| {},
            )
            .await;
            let fs = fs.lock().unwrap();
            assert_eq!(fs.left_over(), Vec::<String>::new(), "{case}");
            let kept = matches!(case, "refused" | "stopped" | "write");
            assert_eq!(done.is_err(), kept, "{case}: {done:?}");
            let want: &[u8] = if kept { b"theirs" } else { new.as_bytes() };
            assert!(fs.files[target] == want, "{case}");
            let meta = match case {
                // Not set-id under another owner.
                "no chown" => (0o750, 1000, 7),
                _ => (0o4750, 0, 7),
            };
            assert_eq!(fs.meta(target), meta, "{case}");
        }
        // A link stays a link: what it leads to is replaced.
        let (fs, raw) = connect(&[(b"real", b"theirs")]).await;
        fs.lock()
            .unwrap()
            .links
            .insert(target.to_vec(), b"/home/real".to_vec());
        let on = || Ok(());
        upload_one(
            &raw,
            &local,
            id_of(&local),
            "/home/f".into(),
            Some(b"/home/real"),
            &on,
            &mut |_, _| {},
        )
        .await
        .unwrap();
        let fs = fs.lock().unwrap();
        assert!(fs.files[b"/home/real".as_slice()] == new.as_bytes());
        assert!(fs.links.contains_key(target) && !fs.files.contains_key(target));
    }

    #[tokio::test]
    async fn a_folder_that_is_a_link_is_asked_about_and_only_that_is_written_into() {
        let (fs, raw) = connect(&[]).await;
        let link = |path: &str, to: &str| {
            let mut fs = fs.lock().unwrap();
            fs.dirs.insert(to.into());
            fs.links.insert(path.into(), to.into());
        };
        let (_tmp, root) = dropped_folder();
        let items = walk(vec![root], 10).unwrap();
        link("/home/drop", "/home/real");
        let on = || Ok(());
        // No file is replaced, and it still asks.
        let asked = send(&raw, &items, None, &on).await.unwrap();
        assert_eq!(asked.sent, 0);
        assert_eq!(asked.exists, ["drop → /home/real"]);
        // Turned elsewhere between the look and each write.
        for step in items.len() + 1..=items.len() * 2 {
            link("/home/drop", "/home/real");
            let calls = AtomicU64::new(0);
            let turn = || {
                if calls.fetch_add(1, Ordering::Relaxed) + 1 == step as u64 {
                    link("/home/drop", "/home/other");
                }
                Ok(())
            };
            let e = send(&raw, &items, Some(&asked.asked), &turn).await;
            assert!(e.unwrap_err().contains("gdzie indziej"), "{step}");
            let mut fs = fs.lock().unwrap();
            fs.files.clear();
            fs.dirs.clear();
        }
        link("/home/drop", "/home/real");
        let done = send(&raw, &items, Some(&asked.asked), &on).await.unwrap();
        assert_eq!(done.sent, 2);
        // Every link is shown, however many.
        let many: Vec<_> = (0..SHOWN_EXISTS + 2)
            .map(|i| {
                link(&format!("/home/l{i}"), "/home/real");
                Item {
                    src: Source::Disk("x".into(), None),
                    rel: format!("l{i}").into(),
                    dir: true,
                }
            })
            .collect();
        let asked = send(&raw, &many, None, &on).await.unwrap();
        assert_eq!(asked.exists.len(), SHOWN_EXISTS + 2);
    }

    #[tokio::test]
    async fn a_link_is_shown_with_where_it_leads_and_only_that_is_replaced() {
        let (fs, raw) = connect(&[(b"real", b"theirs"), (b"other", b"other")]).await;
        let (_tmp, root) = dropped_folder();
        let items = walk(vec![root.join("a.txt")], 10).unwrap();
        let link = |to: &[u8]| {
            let mut fs = fs.lock().unwrap();
            fs.files.remove(b"/home/a.txt".as_slice());
            fs.links.insert(b"/home/a.txt".to_vec(), to.to_vec());
        };
        let on = || Ok(());
        // Asked about a plain file, a link by the time of the yes: asked again.
        fs.lock()
            .unwrap()
            .files
            .insert(b"/home/a.txt".to_vec(), b"plain".to_vec());
        let plain = send(&raw, &items, None, &on).await.unwrap();
        assert_eq!(plain.exists, ["a.txt"]);
        link(b"/home/real");
        let asked = send(&raw, &items, Some(&plain.asked), &on).await.unwrap();
        assert_eq!(asked.sent, 0);
        assert_eq!(asked.exists, ["a.txt → /home/real"]);
        // The link turned elsewhere since.
        link(b"/home/other");
        let again = send(&raw, &items, Some(&asked.asked), &on).await.unwrap();
        assert_eq!(again.exists, ["a.txt → /home/other"]);
        // And between the look and the write.
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("a.txt");
        std::fs::write(&local, "mine").unwrap();
        let done = upload_one(
            &raw,
            &local,
            id_of(&local),
            "/home/a.txt".into(),
            Some(b"/home/real"),
            &on,
            &mut |_, _| {},
        )
        .await;
        assert!(done.is_err());
        {
            let fs = fs.lock().unwrap();
            assert_eq!(fs.files[b"/home/real".as_slice()], b"theirs");
            assert_eq!(fs.files[b"/home/other".as_slice()], b"other");
        }
        assert_eq!(
            send(&raw, &items, Some(&again.asked), &on)
                .await
                .unwrap()
                .sent,
            1
        );
        assert_eq!(fs.lock().unwrap().files[b"/home/other".as_slice()], b"a");
    }

    #[tokio::test]
    async fn every_picked_file_has_its_own_download_limit() {
        let size = CHUNK as usize * 40;
        let (_fs, raw) = connect(&[(b"a", &vec![1; size]), (b"b", &vec![2; size])]).await;
        let on = || Ok(());
        let dir = SftpString::from("/home");
        let names = [b"a".to_vec(), b"b".to_vec()];
        let (nodes, _) = remote_tree(&raw, Charset::UTF8, &dir, &names, &on, &mut |_| {})
            .await
            .unwrap();
        let mut quiet = |_: &Path, _, _, _, _| {};
        let partial = Mutex::default();
        let mut huge = HashMap::new();
        // Each within it, both over it.
        let into = tempfile::tempdir().unwrap();
        let limit = (size as u64, &huge);
        let done = download_tree(&raw, &nodes, into.path(), &on, &mut quiet, &partial, limit).await;
        assert_eq!(done.unwrap(), 2);
        // Over it: nothing is saved, never a cut file. Unless the list showed that much.
        let into = tempfile::tempdir().unwrap();
        let limit = (u64::from(CHUNK), &huge);
        let done = download_tree(&raw, &nodes, into.path(), &on, &mut quiet, &partial, limit).await;
        assert!(done.is_err());
        assert_eq!(std::fs::read_dir(into.path()).unwrap().count(), 0);
        huge.insert(b"/home/a".to_vec(), size as u64);
        huge.insert(b"/home/b".to_vec(), size as u64);
        let into = tempfile::tempdir().unwrap();
        let limit = (u64::from(CHUNK), &huge);
        let done = download_tree(&raw, &nodes, into.path(), &on, &mut quiet, &partial, limit).await;
        assert_eq!(done.unwrap(), 2);
    }

    #[test]
    fn a_file_listed_smaller_again_loses_its_allowance() {
        let slot = Slot::default();
        let listing = |size| Listing {
            path: b64(b"/home"),
            shown: String::new(),
            parent: None,
            entries: vec![Entry {
                raw: b64(b"a"),
                name: "a".into(),
                dir: false,
                link: false,
                size: Some(size),
                modified: None,
            }],
            more: false,
        };
        remember_huge(&slot, &listing(MAX_UNSIZED * 2));
        assert_eq!(slot.huge.lock().unwrap().len(), 1);
        remember_huge(&slot, &listing(1));
        assert!(slot.huge.lock().unwrap().is_empty());
        // A link with no size asked for: no cap but the one at the download.
        let mut unknown = listing(1);
        (unknown.entries[0].link, unknown.entries[0].size) = (true, None);
        remember_huge(&slot, &unknown);
        assert_eq!(slot.huge.lock().unwrap()[b"/home/a".as_slice()], u64::MAX);
        remember_huge(&slot, &listing(1));
        assert!(slot.huge.lock().unwrap().is_empty());
    }

    async fn tree(
        raw: &RawSftpSession,
        picked: &[&str],
        into: &Path,
        on: &(dyn Fn() -> Res<()> + Sync),
    ) -> Res<(usize, Vec<String>)> {
        let names: Vec<_> = picked.iter().map(|n| n.as_bytes().to_vec()).collect();
        let dir = SftpString::from("/home");
        let (nodes, skipped) =
            remote_tree(raw, Charset::UTF8, &dir, &names, on, &mut |_| {}).await?;
        let mut quiet = |_: &Path, _, _, _, _| {};
        let partial = Mutex::default();
        let huge = HashMap::new();
        let limit = (MAX_UNSIZED, &huge);
        let saved = download_tree(raw, &nodes, into, on, &mut quiet, &partial, limit).await?;
        Ok((saved, skipped))
    }

    #[tokio::test]
    async fn folders_download_whole_with_safe_names_and_without_links() {
        let (fs, raw) = connect(&[
            (b"d/a", b"1"),
            (b"d/.gitignore", b"8"),
            (b"d/A", b"2"),
            (b"d/.bashrc", b"3"),
            (b"d/.git/config", b"4"),
            (b"d/aux", b"5"),
            (b"d/..\\x", b"6"),
            (b"d/deep/b", b"7"),
        ])
        .await;
        {
            let mut fs = fs.lock().unwrap();
            for d in ["d", "d/.git", "d/deep", "d/empty"] {
                fs.dirs.insert(format!("/home/{d}").into_bytes());
            }
            // A loop, and a FIFO that would hang the download.
            fs.links
                .insert(b"/home/d/loop".to_vec(), b"/home/d".to_vec());
            fs.special.insert(b"/home/d/fifo".to_vec());
        }
        let local = tempfile::tempdir().unwrap();
        std::fs::create_dir(local.path().join("d")).unwrap();
        std::fs::write(local.path().join("d/a"), "mine").unwrap();
        let on = || Ok(());
        let (saved, mut skipped) = tree(&raw, &["d"], local.path(), &on).await.unwrap();
        assert_eq!(saved, 8);
        skipped.sort();
        assert_eq!(skipped, ["d/fifo", "d/loop"]);
        assert_eq!(
            std::fs::read(local.path().join("d/a")).unwrap(),
            b"mine",
            "a folder that was there is not merged into"
        );
        let got = local.path().join("d (1)");
        // `a` and `A` are one name on some systems: one of them then gets ` (1)`.
        let mut pair: Vec<_> = std::fs::read_dir(&got)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                let name = p.file_name().unwrap().to_string_lossy().to_lowercase();
                name == "a" || name == "a (1)"
            })
            .map(|p| std::fs::read_to_string(p).unwrap())
            .collect();
        pair.sort();
        assert_eq!(pair, ["1", "2"]);
        for (name, data) in [
            (".gitignore", "8"),
            (".bashrc", "3"),
            ("_git/config", "4"),
            ("_aux", "5"),
            ("x", "6"),
            ("deep/b", "7"),
        ] {
            assert_eq!(
                std::fs::read_to_string(got.join(name)).unwrap(),
                data,
                "{name}"
            );
        }
        assert!(got.join("empty").is_dir());
        assert!(!got.join("loop").exists() && !got.join("fifo").exists());

        // A picked file named `HEAD` too (beside a repository's folders it would make one).
        let (_fs, raw) = connect(&[(b"HEAD", b"ref")]).await;
        let into = tempfile::tempdir().unwrap();
        tree(&raw, &["HEAD"], into.path(), &on).await.unwrap();
        assert!(into.path().join("_HEAD").is_file());

        // Stop while looking through: nothing is made. In the middle of a file: it goes.
        let big = vec![9u8; CHUNK as usize * 4];
        let (fs, raw) = connect(&[(b"e/big", &big)]).await;
        fs.lock().unwrap().dirs.insert(b"/home/e".to_vec());
        for after in [1, 7] {
            let into = tempfile::tempdir().unwrap();
            let calls = AtomicU64::new(0);
            let stop = || {
                if calls.fetch_add(1, Ordering::Relaxed) >= after {
                    Err("Przerwano.".to_string())
                } else {
                    Ok(())
                }
            };
            let e = tree(&raw, &["e"], into.path(), &stop).await.unwrap_err();
            assert!(e.contains("Przerwano"), "{e}");
            assert_eq!(into.path().join("e").exists(), after > 1);
            assert!(!into.path().join("e/big").exists());
        }
    }

    #[test]
    fn names_inside_a_downloaded_folder() {
        for (name, want) in [
            (".gitignore", ".gitignore"),
            (".git", "_git"),
            (".GIT", "_GIT"),
            (".hg", "_hg"),
            (".sl", "_sl"),
            (".JJ", "_JJ"),
            ("HEAD", "_HEAD"),
            ("..\\x", "x"),
            ("aux", "_aux"),
        ] {
            assert_eq!(tree_name(1, name), want, "{name}");
        }
        assert_eq!(tree_name(0, ".gitignore"), "_gitignore");
        for dots in [".", "..", "...", ". .", ".. "] {
            let got = tree_name(1, dots);
            assert!(
                got != "." && got != ".." && !got.is_empty(),
                "{dots:?}: {got:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_folder_too_deep_or_too_large_saves_nothing() {
        let local = tempfile::tempdir().unwrap();
        let on = || Ok(());
        let (fs, raw) = connect(&[]).await;
        let mut path = String::from("/home/d");
        for _ in 0..=MAX_DEPTH {
            fs.lock().unwrap().dirs.insert(path.clone().into_bytes());
            path.push_str("/d");
        }
        // Exactly the deepest allowed, then one more.
        tree(&raw, &["d"], local.path(), &on).await.unwrap();
        fs.lock().unwrap().dirs.insert(path.into_bytes());
        let into = tempfile::tempdir().unwrap();
        assert!(tree(&raw, &["d"], into.path(), &on).await.is_err());

        let (fs, raw) = connect(&[(b"d/big", b"x")]).await;
        fs.lock().unwrap().dirs.insert(b"/home/d".to_vec());
        fs.lock().unwrap().stat_size = Some(MAX_UNSIZED + 1);
        assert!(tree(&raw, &["d"], into.path(), &on).await.is_err());
        assert_eq!(std::fs::read_dir(into.path()).unwrap().count(), 0);
    }

    /// The real OpenSSH `sftp-server` over its pipes, where this computer has one: the
    /// posix-rename, owner and mode requests as a server takes them.
    #[cfg(unix)]
    #[tokio::test]
    async fn replacing_works_on_the_openssh_server() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::process::Stdio;
        let Some(program) = [
            "/usr/lib/ssh/sftp-server",
            "/usr/lib/openssh/sftp-server",
            "/usr/libexec/sftp-server",
        ]
        .into_iter()
        .find(|p| Path::new(p).exists()) else {
            return;
        };
        let mut child = tokio::process::Command::new(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pipes = tokio::io::join(child.stdout.take().unwrap(), child.stdin.take().unwrap());
        let raw = RawSftpSession::new(pipes);
        raw.init().await.unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let (local, target, link) = (
            tmp.path().join("local"),
            tmp.path().join("target"),
            tmp.path().join("link"),
        );
        std::fs::write(&local, "new content").unwrap();
        std::fs::write(&target, "old").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o741)).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let on = || Ok(());
        upload_one(
            &raw,
            &local,
            id_of(&local),
            link.to_str().unwrap().into(),
            // As the question has it: the server's real path (on macOS the temp folder is a link).
            Some(target.canonicalize().unwrap().to_str().unwrap().as_bytes()),
            &on,
            &mut |_, _| {},
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new content");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o7777,
            0o741
        );
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(
            std::fs::read_dir(tmp.path()).unwrap().count(),
            3,
            "no leftovers"
        );
    }

    fn no_page(_: usize, _: u64, _: usize, _: usize) -> DuplexStream {
        panic!("nothing from the page here")
    }

    async fn send(
        raw: &RawSftpSession,
        items: &[Item],
        approved: Option<&Approved>,
        on: &(dyn Fn() -> Res<()> + Sync),
    ) -> Res<Uploaded> {
        let dir = SftpString::from("/home");
        let mut quiet = |_: &Path, _, _, _, _| {};
        send_items(
            raw,
            Charset::UTF8,
            &dir,
            items,
            approved,
            &no_page,
            on,
            &mut quiet,
        )
        .await
    }

    /// `drop/a.txt`, `drop/deep/b.txt`, `drop/empty/` and (Unix) a link and a socket.
    fn dropped_folder() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("drop");
        std::fs::create_dir_all(root.join("deep")).unwrap();
        std::fs::create_dir(root.join("empty")).unwrap();
        std::fs::write(root.join("a.txt"), "a").unwrap();
        std::fs::write(root.join("deep/b.txt"), "b").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", root.join("link")).unwrap();
            std::os::unix::net::UnixListener::bind(root.join("sock")).unwrap();
        }
        (tmp, root)
    }

    #[test]
    fn a_dropped_folder_is_walked_without_links_or_special_files() {
        let (_tmp, root) = dropped_folder();
        let items = walk(vec![root.clone()], 100).unwrap();
        let mut rels: Vec<_> = items
            .iter()
            .map(|i| (i.rel.to_str().unwrap().replace('\\', "/"), i.dir))
            .collect();
        assert_eq!(
            rels[0],
            ("drop".into(), true),
            "a folder before what is in it"
        );
        rels.sort();
        let want = [
            ("drop", true),
            ("drop/a.txt", false),
            ("drop/deep", true),
            ("drop/deep/b.txt", false),
            ("drop/empty", true),
        ];
        assert_eq!(rels, want.map(|(n, d)| (n.to_string(), d)));
        assert!(walk(vec![root.clone()], 3).is_err(), "never cut short");
        assert!(walk(vec![root.join("gone")], 100).is_err());
        #[cfg(unix)]
        assert!(walk(vec![root.join("link")], 100).unwrap().is_empty());
    }

    #[test]
    fn dropped_paths_are_taken_once_and_batches_are_capped() {
        let drops = Dropped::default();
        let here = std::env::temp_dir();
        let old = drops.put(vec![here.clone()]);
        let token = drops.put(vec![here.clone(), "relative/junk".into()]);
        assert!(drops.take(old).is_empty(), "only the last drop");
        assert_eq!(drops.take(token), [here]);
        assert!(drops.take(token).is_empty());

        let slot = Slot::default();
        let items = |n| {
            (0..n)
                .map(|i| Item {
                    src: Source::Disk("x".into(), None),
                    rel: format!("{i}").into(),
                    dir: false,
                })
                .collect::<Vec<_>>()
        };
        let first = slot.keep_pick(items(MAX_QUEUED - 1)).unwrap();
        slot.keep_pick(items(1)).unwrap();
        assert_eq!(slot.room(), 0);
        assert!(slot.keep_pick(items(1)).is_err());
        assert!(slot.take_pick(first.batch).is_some());
        assert_eq!(slot.room(), MAX_QUEUED - 1);
    }

    #[test]
    fn a_backslash_name_never_leads_out_of_the_folder() {
        let named = |n: &str| {
            let item = Item {
                src: Source::Disk("x".into(), None),
                rel: n.into(),
                dir: false,
            };
            remote_names(Charset::UTF8, &[item])
        };
        for bad in [r"..\x", r"a\..\..\x", r"a\.."] {
            assert!(named(bad).is_err(), "{bad}");
        }
        // A separator on Windows, a letter of the name elsewhere.
        let kept: &[u8] = if cfg!(windows) { b"a/b..c" } else { br"a\b..c" };
        assert_eq!(named(r"a\b..c").unwrap(), [kept.to_vec()]);
    }

    #[test]
    fn a_typed_or_listed_name_stays_in_its_folder() {
        let new = |n: &str| new_name(Charset::UTF8, n);
        let long = "a".repeat(MAX_NAME + 1);
        for bad in ["", ".", "..", "a/b", "/a", r"..\x", "a\0b", &long] {
            assert!(new(bad).is_err(), "{bad:?}");
        }
        assert_eq!(new("..a b").unwrap(), b"..a b");
        let latin2 = Charset::for_label("ISO-8859-2").unwrap();
        assert_eq!(new_name(latin2, "ą").unwrap(), b"\xb1");
        assert!(new_name(latin2, "€").is_err());
        for bad in [&b""[..], b".", b"..", b"a/b", b"../a"] {
            assert!(old_name(&b64(bad)).is_err(), "{bad:?}");
        }
        assert_eq!(old_name(&b64(b"\xb1")).unwrap(), b"\xb1");
    }

    #[tokio::test]
    async fn renaming_and_deleting_never_destroy_more_than_asked() {
        let (fs, raw) = connect(&[(b"\xb1.txt", b"x"), (b"full/in", b"y"), (b"b", b"z")]).await;
        let at = |n: &str| [b"/home/", n.as_bytes()].concat();
        {
            let mut fs = fs.lock().unwrap();
            fs.dirs.extend([at("full"), at("empty")]);
            fs.links.insert(at("to-full"), at("full"));
        }
        let dir = SftpString::from("/home");
        // The server here would let a file go over a link or a folder.
        for taken in ["b", "to-full", "empty"] {
            let r = rename_entry(&raw, &dir, b"\xb1.txt", taken.as_bytes()).await;
            assert!(r.unwrap().is_err(), "{taken}");
        }
        rename_entry(&raw, &dir, b"\xb1.txt", b"\xea")
            .await
            .unwrap()
            .unwrap();
        remove_entry(&raw, &dir, b"\xea").await.unwrap().unwrap();

        let e = remove_entry(&raw, &dir, b"full")
            .await
            .unwrap()
            .unwrap_err();
        assert!(e.contains("tylko pusty folder"), "{e}");
        remove_entry(&raw, &dir, b"to-full").await.unwrap().unwrap();
        remove_entry(&raw, &dir, b"empty").await.unwrap().unwrap();
        let fs = fs.lock().unwrap();
        assert!(fs.links.is_empty());
        assert_eq!(fs.dirs, [at("full")].into());
        let mut left: Vec<_> = fs.files.keys().cloned().collect();
        left.sort();
        assert_eq!(left, [at("b"), at("full/in")]);
    }

    fn entry(path: &str, dir: bool, size: u64) -> Offered {
        Offered {
            path: path.into(),
            dir,
            size,
        }
    }

    #[test]
    fn a_page_offers_plain_paths_folders_first() {
        let one = |p: &str| offered(vec![entry(p, false, 1)], 10);
        for bad in [
            "",
            "/a",
            "a/",
            "..",
            ".",
            "../a",
            r"a\b",
            "a\nb",
            "a\u{202e}b",
            "gone/a",
        ] {
            assert!(one(bad).is_err(), "{bad:?}");
        }
        assert!(one("a..b").is_ok());
        assert!(one(&"a".repeat(MAX_NAME + 1)).is_err());
        let file_as_folder = vec![entry("a", false, 1), entry("a/b", false, 1)];
        assert!(offered(file_as_folder, 10).is_err());
        let tree = || vec![entry("d", true, 0), entry("d/b", false, 1)];
        assert_eq!(offered(tree(), 2).unwrap().len(), 2);
        assert!(offered(tree(), 1).is_err(), "never cut short");
    }

    /// Sends `items` with the page answering each request with the pieces of `give` (offset,
    /// bytes). Returns the result, the entries asked for and whether each piece was taken.
    async fn send_from_page(
        raw: &RawSftpSession,
        items: &[Item],
        approved: Option<&Approved>,
        give: &(dyn Fn(usize) -> Vec<(u64, Vec<u8>)> + Sync),
        on: &(dyn Fn() -> Res<()> + Sync),
    ) -> (Res<Uploaded>, Vec<usize>, Vec<bool>) {
        let slot = Slot::default();
        let (ask, mut asked) = tokio::sync::mpsc::unbounded_channel();
        let page = |item, size, _, _| {
            let from = slot.feed(7, item, size);
            ask.send(item).unwrap();
            from
        };
        let dir = SftpString::from("/home");
        let mut quiet = |_: &Path, _, _, _, _| {};
        let send = send_items(
            raw,
            Charset::UTF8,
            &dir,
            items,
            approved,
            &page,
            on,
            &mut quiet,
        );
        tokio::pin!(send);
        let (mut wants, mut taken) = (Vec::new(), Vec::new());
        let answer = async {
            while let Some(item) = asked.recv().await {
                wants.push(item);
                for (at, data) in give(item) {
                    taken.push(slot.fill(7, item, at, &data).await.is_ok());
                }
            }
        };
        let result = tokio::select! {
            r = &mut send => r,
            () = answer => unreachable!(),
        };
        (result, wants, taken)
    }

    #[tokio::test]
    async fn a_late_piece_of_another_file_leaves_the_running_one_alone() {
        let slot = Slot::default();
        let mut from = slot.feed(7, 1, 4);
        assert!(slot.fill(6, 1, 0, &[1]).await.is_err());
        assert!(slot.fill(7, 0, 0, &[1]).await.is_err());
        slot.fill(7, 1, 0, &[1; 4]).await.unwrap();
        let mut got = Vec::new();
        from.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, [1; 4]);
    }

    #[tokio::test]
    async fn page_files_arrive_whole_and_are_asked_for_only_after_the_replace_question() {
        let (fs, raw) = connect(&[]).await;
        let big: Vec<u8> = (0..PAGE_CHUNK * 2 + 5).map(|i| i as u8).collect();
        let items = offered(
            vec![
                entry("d", true, 0),
                entry("d/big", false, big.len() as u64),
                entry("d/none", false, 0),
                entry("d/empty", true, 0),
            ],
            10,
        )
        .unwrap();
        let on = || Ok(());
        let give = |_| {
            big.chunks(PAGE_CHUNK)
                .enumerate()
                .map(|(i, c)| ((i * PAGE_CHUNK) as u64, c.to_vec()))
                .collect()
        };
        let (done, wants, taken) = send_from_page(&raw, &items, None, &give, &on).await;
        assert_eq!(done.unwrap().sent, 2);
        assert_eq!(wants, [1], "an empty file needs no data");
        assert!(taken.iter().all(|&t| t));
        {
            let fs = fs.lock().unwrap();
            assert_eq!(fs.files[b"/home/d/big".as_slice()], big);
            assert!(fs.files[b"/home/d/none".as_slice()].is_empty());
            assert!(fs.dirs.contains(b"/home/d/empty".as_slice()));
        }
        let (done, wants, _) = send_from_page(&raw, &items, None, &give, &on).await;
        assert_eq!(done.unwrap().total, 2);
        assert!(wants.is_empty(), "nothing asked of the page before the yes");
    }

    #[tokio::test]
    async fn bad_or_missing_page_data_leaves_no_new_file_and_no_cut_one() {
        let (fs, raw) = connect(&[(b"a", b"theirs")]).await;
        let file = |name: &str| offered(vec![entry(name, false, 4)], 10).unwrap();
        let approved: Approved = [(b"/home/a".to_vec(), b"/home/a".to_vec())].into();
        let on = || Ok(());
        // Nothing comes (a stalled or reloaded page): the server's file is not even cut.
        let none = |_| Vec::new();
        let (done, _, _) = send_from_page(&raw, &file("a"), Some(&approved), &none, &on).await;
        assert!(done.unwrap_err().contains("na czas"));
        // Stopped while waiting.
        let calls = AtomicU64::new(0);
        let stop = || {
            if calls.fetch_add(1, Ordering::Relaxed) >= 4 {
                Err("Przerwano.".to_string())
            } else {
                Ok(())
            }
        };
        let (done, _, _) = send_from_page(&raw, &file("a"), Some(&approved), &none, &stop).await;
        assert!(done.unwrap_err().contains("Przerwano"));
        assert_eq!(fs.lock().unwrap().files[b"/home/a".as_slice()], b"theirs");
        // Too much, the wrong place, nothing: the file ends there.
        for (at, data) in [(0, vec![0; 5]), (1, vec![0; 2]), (0, vec![])] {
            let give = |_| vec![(at, data.clone())];
            let (done, _, taken) = send_from_page(&raw, &file("new"), None, &give, &on).await;
            assert!(done.is_err());
            assert_eq!(taken, [false]);
        }
        // Short of its size: the part written is removed.
        let half = |_| vec![(0, vec![1; 2])];
        let (done, _, _) = send_from_page(&raw, &file("new"), None, &half, &on).await;
        assert!(done.is_err());
        assert!(
            !fs.lock()
                .unwrap()
                .files
                .contains_key(b"/home/new".as_slice())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_is_read_through_its_handle_not_a_swapped_path() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, other) = (tmp.path().join("dir"), tmp.path().join("other"));
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(&other).unwrap();
        std::fs::write(dir.join("mine"), "").unwrap();
        std::fs::write(other.join("secret"), "").unwrap();
        let id = id_of(&dir);
        let (_held, from) = open_folder(&dir, id).unwrap();
        std::fs::rename(&dir, tmp.path().join("moved")).unwrap();
        std::os::unix::fs::symlink(&other, &dir).unwrap();
        let names: Vec<_> = std::fs::read_dir(&from)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["mine"]);
        assert!(open_folder(&dir, id).is_err(), "a link");
        assert!(open_folder(&other, id).is_err(), "another folder");
    }

    #[tokio::test]
    async fn folders_upload_with_their_structure_and_ask_once() {
        let (fs, raw) = connect(&[]).await;
        let (_tmp, root) = dropped_folder();
        let items = walk(vec![root], 100).unwrap();
        let on = || Ok(());
        let done = send(&raw, &items, None, &on).await.unwrap();
        assert_eq!((done.sent, done.total), (2, 0));
        {
            let fs = fs.lock().unwrap();
            assert_eq!(fs.files[b"/home/drop/deep/b.txt".as_slice()], b"b");
            assert!(fs.dirs.contains(b"/home/drop/empty".as_slice()));
        }
        // Again: the folders are joined, the files asked about together, nothing sent.
        fs.lock()
            .unwrap()
            .files
            .insert(b"/home/drop/a.txt".to_vec(), b"theirs".to_vec());
        let mut asked = 0;
        let mut count = |_: &Path, _, _, _, _| asked += 1;
        let dir = SftpString::from("/home");
        let done = send_items(
            &raw,
            Charset::UTF8,
            &dir,
            &items,
            None,
            &no_page,
            &on,
            &mut count,
        )
        .await
        .unwrap();
        assert_eq!((done.sent, done.total), (0, 2));
        assert_eq!(asked, items.len(), "the look at the server shows progress");
        assert_eq!(
            fs.lock().unwrap().files[b"/home/drop/a.txt".as_slice()],
            b"theirs"
        );
        // A yes for one of them only (the other appeared later): asked again, nothing cut.
        let mut one = done.asked.clone();
        one.remove(b"/home/drop/a.txt".as_slice());
        let again = send(&raw, &items, Some(&one), &on).await.unwrap();
        assert_eq!((again.sent, again.total), (0, 2));
        assert_eq!(
            fs.lock().unwrap().files[b"/home/drop/a.txt".as_slice()],
            b"theirs"
        );
        let done = send(&raw, &items, Some(&again.asked), &on).await.unwrap();
        assert_eq!(done.sent, 2);
        assert_eq!(
            fs.lock().unwrap().files[b"/home/drop/a.txt".as_slice()],
            b"a"
        );
        // Stop works while the server is still being looked at.
        let stop = || Err("Przerwano.".to_string());
        assert!(send(&raw, &items, None, &stop).await.is_err());
    }

    #[tokio::test]
    async fn a_file_where_a_folder_goes_fails_before_anything_is_sent() {
        let (fs, raw) = connect(&[(b"drop/deep", b"a file")]).await;
        fs.lock().unwrap().dirs.insert(b"/home/drop".to_vec());
        let (_tmp, root) = dropped_folder();
        let items = walk(vec![root], 100).unwrap();
        assert!(send(&raw, &items, None, &|| Ok(())).await.is_err());
        let fs = fs.lock().unwrap();
        assert_eq!(fs.files.len(), 1);
        assert_eq!(fs.dirs.len(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_file_swapped_after_the_pick_is_not_sent() {
        let (fs, raw) = connect(&[]).await;
        let (tmp, root) = dropped_folder();
        let items = walk(vec![root.clone()], 100).unwrap();
        let secret = tmp.path().join("secret");
        std::fs::write(&secret, "key").unwrap();
        std::fs::remove_file(root.join("a.txt")).unwrap();
        std::os::unix::fs::symlink(&secret, root.join("a.txt")).unwrap();
        assert!(send(&raw, &items, None, &|| Ok(())).await.is_err());
        assert!(!fs.lock().unwrap().files.values().any(|d| d == b"key"));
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
        let on = || Ok(());
        let mut quiet = |_, _| {};
        let mut down = async |name: &str| {
            let p = download_one(&raw, "/home/big".into(), dir.path(), name, &on, &mut quiet)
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
        let on = || Ok(());
        let mut quiet = |_, _| {};
        upload_one(
            &raw,
            &local,
            id_of(&local),
            "/home/up".into(),
            None,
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
            id_of(&local),
            "/home/up2".into(),
            None,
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
        let on = || Ok(());
        let mut quiet = |_, _| {};
        let p = download_one(&raw, "/home/big".into(), dir.path(), "big", &on, &mut quiet)
            .await
            .unwrap();
        assert!(std::fs::read(&p).unwrap() == data);
        upload_one(
            &raw,
            &p,
            id_of(&p),
            "/home/up".into(),
            None,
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
        let mut quiet = |_, _| {};
        let e = download_one(
            &raw,
            "/home/big".into(),
            dir.path(),
            "big",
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
            id_of(&local),
            "/home/half".into(),
            None,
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
        let p = download_one(&raw, "/home/big".into(), dir.path(), "big", &on, &mut quiet)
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
            default_key: None,
            cert: ssh::Cert::Off,
            kerberos: None,
        };
        let opts = ssh::Options {
            known_hosts: kh.path().join("known_hosts"),
            use_agent: false,
            cols: 80,
            rows: 24,
            term: ssh::DEFAULT_TERM.into(),
            keepalive: Some(Duration::from_secs(30)),
            timeout: Duration::from_secs(15),
            compression: false,
            forwards: Vec::new(),
            ask: None,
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
        let on = || Ok(());
        let mut quiet = |_, _| {};
        let p = download_one(
            &raw,
            remote(b".bashrc"),
            local.path(),
            ".bashrc",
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
            id_of(&up),
            remote(b"wyslany.bin"),
            None,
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
                id_of(&up),
                remote(b"istniejacy.txt"),
                None,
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
            id_of(&up),
            remote(b"istniejacy.txt"),
            Some(remote(b"istniejacy.txt").as_bytes()),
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
                id_of(&up),
                remote(b"polowa.bin"),
                None,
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
