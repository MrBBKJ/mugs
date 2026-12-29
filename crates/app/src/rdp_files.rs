//! Files through the RDP clipboard, the app's side: what the server offers is only listed
//! (names made safe) until the user saves it into a folder they pick; local files copied here
//! are offered on focus and read only when the server asks, one piece at a time.
//!
//! Server data is untrusted: names are cut down to a plain file name, nothing is overwritten
//! (`create_new`, 0600), sizes are capped, and a file that did not finish is removed. A folder
//! is made new under a free name, so what is in it never lands in a folder that was there.

use std::collections::HashMap;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rdp_proto::{ClipFile, FILE_CHUNK, MAX_CLIPBOARD_FILES, MAX_FILE_NAME, Request};
use tokio::sync::mpsc;

const GB: u64 = 1 << 30;

/// Size limits of one copy from a server (the user's, in whole GB).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub file: u64,
    pub total: u64,
}

impl Limits {
    pub const DEFAULT_GB: (u32, u32) = (4, 16);

    /// The limits for these whole-GB values: 1..=64 per file, 1..=256 in total, total >= file.
    pub fn from_gb(file: u32, total: u32) -> Result<Limits, String> {
        if !(1..=64).contains(&file) || !(1..=256).contains(&total) || total < file {
            return Err(trs!("Limity: najwyżej od 1 do 64 GB na plik i od 1 do 256 GB razem, a razem nie mniej niż na plik.", "Limits: 1 to 64 GB per file and 1 to 256 GB in total, and the total no less than per file.").into());
        }
        Ok(Limits {
            file: u64::from(file) * GB,
            total: u64::from(total) * GB,
        })
    }

    /// Whether the sizes the server gave are within the limits.
    pub(crate) fn fit(self, files: &[(u32, ClipFile)]) -> bool {
        let sizes = files.iter().map(|(_, f)| f.size);
        sizes.clone().all(|s| s <= self.file) && sizes.fold(0, u64::saturating_add) <= self.total
    }

    fn too_big(self) -> String {
        tr!(
            "Za duże do zapisu: najwyżej {} GB na plik i {} GB razem.",
            "Too large to save: at most {} GB per file and {} GB in total.",
            self.file / GB,
            self.total / GB
        )
    }
}

/// How long one piece may take to arrive.
const PIECE_TIMEOUT: Duration = Duration::from_secs(60);

/// A piece of a server file: the file's index on the server's list and its bytes.
pub type Piece = (u32, Option<Vec<u8>>);

/// A local file or folder offered to a server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Offered {
    path: PathBuf,
    size: u64,
    /// The copied folder it is in, links followed (`None`: copied itself).
    inside: Option<PathBuf>,
    /// The file as offered (`identity`): one changed or put in its place since is not read.
    identity: Option<Identity>,
}

/// What is offered now, in the order sent.
#[derive(Debug, Default)]
pub struct Offer {
    /// Changes with the list, so that an index is never taken on another one.
    id: u32,
    files: Vec<Offered>,
}

impl Offer {
    /// Offers `files` (none: ends the offer); returns the number of the offer, the same as
    /// before for the same files.
    pub fn set(&mut self, files: Vec<Offered>) -> u32 {
        if self.files != files {
            self.id = self.id.wrapping_add(1);
            self.files = files;
        }
        self.id
    }
}

/// Per RDP session (built-in client only).
pub struct RdpFiles {
    /// Local files and folders offered to the server.
    pub offered: Mutex<Offer>,
    /// How many times the session lost focus: files still being listed then are not offered.
    pub left: AtomicUsize,
    /// The server's files: index on its list, safe name, size (0: not given).
    pub remote: Mutex<Vec<(u32, ClipFile)>>,
    /// Which of all server lists of this run `remote` is (0: none yet).
    list_id: AtomicU64,
    /// The host's clipboard is off: no list of server files is taken.
    pub no_remote: bool,
    /// Where pieces go while a save runs (one at a time).
    pub pieces: Mutex<Option<mpsc::Sender<Piece>>>,
    /// Requests to the RDP process. Not the session's command channel: closing the session
    /// must not wait for this one (it ends with the writer task).
    pub requests: mpsc::UnboundedSender<Request>,
    /// Reads of local files for the server under way (at most `MAX_READS`).
    reads: Arc<AtomicUsize>,
    /// When the server last asked for a piece of a local file.
    last_read: Mutex<Option<Instant>>,
}

/// Ends the offer of local files.
pub const NO_FILES: Request = Request::ClipboardFiles {
    offer: 0,
    files: Vec::new(),
};

/// Most reads of local files for a server at once; more requests are refused at once.
const MAX_READS: usize = 4;

/// After the session lost focus, its offer of local files ends at the latest this much later,
/// even while the server keeps reading (a server polling every few seconds kept it forever).
/// Long enough for a copy under way when the user switched windows (1 GB at ~2 MB/s).
pub const OFFER_MAX_AFTER_BLUR: Duration = Duration::from_secs(10 * 60);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl RdpFiles {
    pub fn new(requests: mpsc::UnboundedSender<Request>) -> Self {
        RdpFiles {
            offered: Mutex::default(),
            remote: Mutex::default(),
            list_id: AtomicU64::new(0),
            no_remote: false,
            pieces: Mutex::default(),
            requests,
            left: AtomicUsize::default(),
            reads: Arc::default(),
            last_read: Mutex::default(),
        }
    }

    /// The offer of a session that lost focus `since` ago may end: no local file read for the
    /// server during `quiet` (nor under way now), or `OFFER_MAX_AFTER_BLUR` has passed anyway.
    pub fn idle(&self, quiet: Duration, since: Duration) -> bool {
        since >= OFFER_MAX_AFTER_BLUR
            || (self.reads.load(Ordering::Acquire) == 0
                && lock(&self.last_read).is_none_or(|t| t.elapsed() >= quiet))
    }

    /// Ends the offer of local files; `true` if there was one.
    pub fn end_offer(&self) -> bool {
        let mut offered = lock(&self.offered);
        let had = !offered.files.is_empty();
        offered.set(Vec::new());
        had
    }

    /// Ends the offer now (the file was locked) and tells the server so.
    pub fn end_offer_now(&self) {
        if self.end_offer() {
            let _ = self.requests.send(NO_FILES);
        }
    }

    /// The server's new list; returns what the UI shows (names it can save). A list over
    /// `MAX_CLIPBOARD_FILES` stays over it (by one), so that it is refused and not cut.
    pub fn set_remote(&self, files: Vec<ClipFile>) -> Vec<ClipFile> {
        let safe: Vec<(u32, ClipFile)> = (0u32..)
            .zip(files)
            .filter(|_| !self.no_remote)
            .take(MAX_CLIPBOARD_FILES + 1)
            .map(|(i, f)| (i, incoming(f)))
            .collect();
        let shown = safe.iter().map(|(_, f)| f.clone()).collect();
        *lock(&self.remote) = safe;
        static LISTS: AtomicU64 = AtomicU64::new(0);
        self.list_id
            .store(LISTS.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Release);
        // A download under way is of the old list: dropping its sender ends it with an error.
        lock(&self.pieces).take();
        shown
    }

    /// Tells one server list from any other, of this session or another one.
    pub fn list_id(&self) -> u64 {
        self.list_id.load(Ordering::Acquire)
    }

    /// A piece arrived from the RDP process: to the save that asked for it, if one runs.
    pub fn piece(&self, piece: Piece) {
        if let Some(tx) = lock(&self.pieces).as_ref() {
            let _ = tx.try_send(piece);
        }
    }

    /// The server asks for bytes of an offered local file (`offer`, index on it): read off the async threads and
    /// answer (an error answer if it cannot be read).
    pub fn read_for_server(
        &self,
        stream_id: u32,
        (offer, index): (u32, u32),
        position: u64,
        size: u32,
    ) {
        *lock(&self.last_read) = Some(Instant::now());
        let offered = {
            let now = lock(&self.offered);
            let file = now.files.get(index as usize);
            file.filter(|_| now.id == offer).cloned()
        };
        let requests = self.requests.clone();
        // A flood of requests does not turn into as many disk reads: a few at a time.
        if offered.is_none() || self.reads.fetch_add(1, Ordering::AcqRel) >= MAX_READS {
            if offered.is_some() {
                self.reads.fetch_sub(1, Ordering::AcqRel);
            }
            let _ = requests.send(Request::FileData {
                stream_id,
                data: None,
            });
            return;
        }
        let reads = self.reads.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let data = offered.and_then(|o| read_piece(&o, position, size.min(FILE_CHUNK)).ok());
            let _ = requests.send(Request::FileData { stream_id, data });
            reads.fetch_sub(1, Ordering::AcqRel);
        });
    }
}

/// Bytes `position..position + size` of a regular file (fewer at its end).
fn read_piece(offered: &Offered, position: u64, size: u32) -> std::io::Result<Vec<u8>> {
    // The type is checked on the descriptor: a path swapped for a FIFO cannot hold a slot.
    let mut f = vault::open_file(&offered.path)?;
    if let Some(folder) = &offered.inside {
        stays_inside(&offered.path, folder, &f)?;
    }
    if offered.identity.is_some()
        && offered.identity != identity(vault::file_id(&f), &f.metadata()?)
    {
        return Err(std::io::Error::other("not the file offered"));
    }
    f.seek(SeekFrom::Start(position))?;
    let mut buf = Vec::with_capacity(size as usize);
    f.take(size.into()).read_to_end(&mut buf)?;
    Ok(buf)
}

/// The file (`vault::file_id`, zeros if unknown), size and time of the last change.
type Identity = (u64, u64, u64, Option<std::time::SystemTime>);

fn identity(id: Option<(u64, u64)>, meta: &std::fs::Metadata) -> Option<Identity> {
    let (dev, ino) = id.unwrap_or_default();
    Some((dev, ino, meta.len(), meta.modified().ok()))
}

/// Whether `file`, opened by `path`, is really in `folder`: someone else who can write there (a
/// shared folder) may have put a link in its place since it was offered.
fn stays_inside(path: &Path, folder: &Path, file: &std::fs::File) -> std::io::Result<()> {
    let real = path.canonicalize()?;
    // Compared with what was opened: the link may be gone again by now.
    let there = std::fs::symlink_metadata(&real)?;
    if vault::path_id(&real, &there, false) == vault::file_id(file) && real.starts_with(folder) {
        return Ok(());
    }
    Err(std::io::Error::other("not in the copied folder"))
}

/// Files and folders from the OS clipboard as offered to a server: regular files, and folders
/// with everything in them except links (one could lead out of the folder, or around in it),
/// with names a server may show. All of it or an error: never a part of what was copied.
pub fn local_offer(copied: Vec<PathBuf>) -> Result<(Vec<Offered>, Vec<ClipFile>), String> {
    let mut offer = (Vec::new(), Vec::new());
    for path in copied {
        // What the user copied may itself be a link; what is in a folder may not.
        if let Ok(meta) = std::fs::metadata(&path) {
            add_to_offer(&mut offer, path, &meta, &[], None)?;
        }
    }
    Ok(offer)
}

fn add_to_offer(
    offer: &mut (Vec<Offered>, Vec<ClipFile>),
    path: PathBuf,
    meta: &std::fs::Metadata,
    folder: &[String],
    copied: Option<&Path>,
) -> Result<(), String> {
    let (Some(name), true) = (path.file_name(), meta.is_file() || meta.is_dir()) else {
        return Ok(());
    };
    let file = ClipFile {
        name: usable_name(&name.to_string_lossy()),
        size: if meta.is_file() { meta.len() } else { 0 },
        folder: folder.to_vec(),
        is_dir: meta.is_dir(),
    };
    // The length of a path also ends a very deep folder.
    if offer.1.len() >= MAX_CLIPBOARD_FILES || file.path_len() > MAX_FILE_NAME {
        return Err(tr!(
            "Za dużo plików, żeby wkleić je na serwerze: najwyżej {MAX_CLIPBOARD_FILES} naraz, ze ścieżkami do {MAX_FILE_NAME} znaków. Spakuj folder do archiwum.",
            "Too many files to paste on the server: at most {MAX_CLIPBOARD_FILES} at once, with paths of up to {MAX_FILE_NAME} characters. Pack the folder into an archive."
        ));
    }
    let inside: Vec<String> = folder.iter().chain([&file.name]).cloned().collect();
    let is_dir = file.is_dir;
    offer.0.push(Offered {
        path: path.clone(),
        size: file.size,
        inside: copied.map(Path::to_path_buf),
        identity: identity(vault::path_id(&path, meta, copied.is_none()), meta)
            .filter(|_| meta.is_file()),
    });
    offer.1.push(file);
    if is_dir {
        let unreadable = |e: std::io::Error| {
            tr!(
                "Nie można odczytać folderu „{}”: {e}",
                "Cannot read the folder “{}”: {e}",
                path.display()
            )
        };
        let copied = match copied {
            Some(folder) => folder.to_path_buf(),
            None => path.canonicalize().map_err(unreadable)?,
        };
        for entry in std::fs::read_dir(&path).map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            // Of the entry itself, links not followed.
            if let Ok(meta) = entry.metadata() {
                add_to_offer(offer, entry.path(), &meta, &inside, Some(&copied))?;
            }
        }
    }
    Ok(())
}

/// A plain file name from one a server gave: no folders (the last part of `\` or `/` paths),
/// no control, text-direction or other invisible characters, not `.`/`..`, not a Windows
/// device name, no trailing dots or spaces, at most 200 bytes (whole characters). `None`:
/// nothing usable is left.
pub fn safe_name(raw: &str) -> Option<String> {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut clean = String::new();
    for c in last.chars().filter(|&c| {
        !model::hidden_char(c) && !matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|')
    }) {
        if clean.len() + c.len_utf8() > 200 {
            break;
        }
        clean.push(c);
    }
    let clean = clean.trim().trim_end_matches(['.', ' ']).to_string();
    if clean.is_empty() || clean == "." || clean == ".." {
        return None;
    }
    // Windows takes "CON .txt" and "COM¹.txt" as devices too.
    let stem: String = clean
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            let mut c = n.chars();
            matches!(
                (c.next(), c.next()),
                (Some('0'..='9' | '¹' | '²' | '³'), None)
            )
        })
    };
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) || numbered("COM")
        || numbered("LPT");
    (!device).then_some(clean)
}

/// A name for a file from a server: `safe_name`, and a leading dot becomes `_` (a hidden file
/// such as `.bash_profile` or `.profile` saved into a home folder would run at the next login).
/// Downloads use [`incoming_usable_name`]; this one is what the tests compare it with.
#[cfg(test)]
fn incoming_name(raw: &str) -> Option<String> {
    let name = safe_name(raw)?;
    Some(match name.strip_prefix('.') {
        Some(rest) => format!("_{rest}"),
        None => name,
    })
}

/// `safe_name`, or the name with `_` before it where Windows does not take it (`aux.c`): a file
/// of a folder is never left out without a word.
fn usable_name(raw: &str) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    safe_name(raw)
        .or_else(|| safe_name(&format!("_{last}")))
        .unwrap_or_else(|| "_".into())
}

/// `incoming_name`, or with `_` before it where Windows does not take it (as `usable_name`):
/// never `None`, so one such file does not stop a download of several.
pub(crate) fn incoming_usable_name(raw: &str) -> String {
    let name = usable_name(raw);
    match name.strip_prefix('.') {
        Some(rest) => format!("_{rest}"),
        None => name,
    }
}

/// Names a tool takes as its own settings at any depth: a `.git` folder (or file, `gitdir:`)
/// makes a repository whose `core.fsmonitor` runs a command when git looks at the folder,
/// Mercurial's `.hg` has hooks, and so have Sapling's `.sl` and Jujutsu's `.jj`.
pub(crate) const TOOL_FOLDERS: [&str; 4] = [".git", ".hg", ".sl", ".jj"];

/// A server's file or folder with names made safe.
/// What lands in the folder the user picked loses its leading dot; inside a copied folder only
/// the names of `TOOL_FOLDERS` do (a copied repository then has `_git`): `.gitignore` stays
/// as it is in that new folder, where no program looks for it. `HEAD` gets `_` too: beside
/// `objects` and `refs` it makes a folder a bare repository.
fn incoming(f: ClipFile) -> ClipFile {
    let name = |i: usize, n: &str| {
        let n = usable_name(n);
        let tool = TOOL_FOLDERS.iter().any(|t| n.eq_ignore_ascii_case(t));
        if n.eq_ignore_ascii_case("HEAD") {
            return format!("_{n}");
        }
        match n.strip_prefix('.') {
            Some(rest) if i == 0 || tool => format!("_{rest}"),
            _ => n,
        }
    };
    ClipFile {
        name: name(f.folder.len(), &f.name),
        size: f.size,
        folder: f
            .folder
            .iter()
            .enumerate()
            .map(|(i, n)| name(i, n))
            .collect(),
        is_dir: f.is_dir,
    }
}

/// Whether `dir` (links followed) is inside a hidden folder such as `~/.ssh`, `~/.config` or
/// `~/.local/bin`: files from a server saved there could be read as keys, settings or programs.
/// On Windows also a folder marked hidden: `AppData` and `ProgramData` hold the Startup folders.
pub fn in_hidden_folder(dir: &Path) -> bool {
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let dotted = dir.components().any(
        |c| matches!(c, std::path::Component::Normal(n) if n.to_string_lossy().starts_with('.')),
    );
    #[cfg(windows)]
    let dotted = dotted || {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN: u32 = 0x2; // FILE_ATTRIBUTE_HIDDEN
        // Not the drive itself: a drive's root reads as hidden.
        dir.ancestors()
            .filter(|a| a.file_name().is_some())
            .any(|a| std::fs::metadata(a).is_ok_and(|m| m.file_attributes() & HIDDEN != 0))
    };
    // On macOS `~/Library` (with `LaunchAgents`, run at login) is hidden by a flag, not a dot
    // (audit run-2). Only that folder: `/Volumes` and `/private` carry the flag too.
    #[cfg(target_os = "macos")]
    let dotted = dotted
        || std::env::var_os("HOME").is_some_and(|home| {
            let library = std::path::Path::new(&home).join("Library");
            dir.starts_with(library.canonicalize().unwrap_or(library))
        });
    dotted
}

/// Refuses a folder for files from a server: the program's own folders (a server could add a
/// file the program would take for its own) and hidden folders. The data folder counts with
/// everything in it (the program reads its subfolders too); the hosts file's folder only
/// itself, since only its own files are read (sync conflict copies). A hosts file kept in the
/// home folder must not rule out every folder under it.
pub(crate) fn check_save_folder(store: &crate::store::Store, dir: &Path) -> Result<(), String> {
    let target = dir.canonicalize().ok();
    let canonical = |d: &Path| d.canonicalize().ok().zip(target.as_deref());
    let inside = |d: &Path| canonical(d).is_some_and(|(d, t)| t.starts_with(d));
    let same = |d: &Path| canonical(d).is_some_and(|(d, t)| t == d);
    if inside(&store.data) || store.path().parent().is_some_and(same) {
        return Err(trs!(
            "Wybierz inny folder: tu są pliki programu (dane albo plik z hostami).",
            "Choose another folder: the program's files are here (data or the hosts file)."
        )
        .into());
    }
    if in_hidden_folder(dir) {
        return Err(
            trs!("Wybierz inny folder: ukryte foldery (np. .ssh, .config, AppData) trzymają klucze, ustawienia i programy uruchamiane przy logowaniu.", "Choose another folder: hidden folders (e.g. .ssh, .config, AppData) hold keys, settings and programs started at login.")
                .into(),
        );
    }
    Ok(())
}

/// A new file in `dir` for a file from a server (RDP, SFTP), as [`create_unique_own`]. On
/// Windows it is marked as downloaded from the internet (Mark-of-the-Web: SmartScreen and
/// Office's Protected View then treat it so), on macOS with the quarantine attribute
/// (Gatekeeper checks it before opening).
pub(crate) fn create_unique(dir: &Path, name: &str) -> std::io::Result<(PathBuf, std::fs::File)> {
    let made = create_unique_own(dir, name)?;
    #[cfg(windows)]
    {
        let mut zone = made.0.clone().into_os_string();
        zone.push(":Zone.Identifier");
        // Best effort: a volume without alternate streams (FAT, some shares) still gets the file.
        let _ = std::fs::write(zone, b"[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(target_os = "macos")]
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_secs());
        // Best effort, as above. shortcut: one `xattr` process per file (setting it here needs
        // `unsafe` or a new dependency); use `rustix::fs::fsetxattr` if big folders get slow.
        let _ = std::process::Command::new("/usr/bin/xattr")
            .args(["-w", "com.apple.quarantine"])
            .arg(format!("0081;{secs:x};Mugs;"))
            .arg(&made.0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    Ok(made)
}

/// A new file in `dir` named `name`, or `name (1)`, `name (2)`… if taken: never an existing
/// file, never through a link (`create_new`), readable by this user only.
pub(crate) fn create_unique_own(
    dir: &Path,
    name: &str,
) -> std::io::Result<(PathBuf, std::fs::File)> {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    unique(dir, stem, ext, |path| {
        vault::open_private(
            std::fs::OpenOptions::new().write(true).create_new(true),
            path,
        )
    })
}

/// A new folder in `dir` named `name` (or `name (1)`…), never one that was there, readable by
/// this user only.
fn create_unique_dir(dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    unique(dir, name, "", |path| {
        private_dir().create(path)?;
        vault::narrow_dir(path);
        Ok(())
    })
    .map(|(path, ())| path)
}

fn private_dir() -> std::fs::DirBuilder {
    #[allow(unused_mut)]
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b
}

/// The first free name of `stem` + `ext`, `stem (1)` + `ext`…, taken by `make` (which must
/// refuse an existing one).
fn unique<T>(
    dir: &Path,
    stem: &str,
    ext: &str,
    make: impl Fn(&Path) -> std::io::Result<T>,
) -> std::io::Result<(PathBuf, T)> {
    for n in 0..1000 {
        let path = dir.join(match n {
            0 => format!("{stem}{ext}"),
            _ => format!("{stem} ({n}){ext}"),
        });
        match make(&path) {
            Ok(made) => return Ok((path, made)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other(trs!(
        "za dużo plików o tej nazwie",
        "too many files with this name"
    )))
}

/// What a copy from a server left on the disk.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Saved {
    /// What the user copied there: the files and folders themselves, not what is in a folder.
    pub top: Vec<PathBuf>,
    /// Files saved, those in folders too.
    pub files: usize,
}

/// Whether a server's list is too long to save: folders count also when they are only named in
/// a path (5000 short entries could name half a million of them).
pub(crate) fn too_many(files: &[(u32, ClipFile)]) -> bool {
    // A folder by its parent (0: the top) and name; the value is its own number.
    let mut folders: HashMap<(usize, &str), usize> = HashMap::new();
    let mut count = 0;
    for (_, f) in files {
        let mut parent = 0;
        for name in f.folder.iter().chain(f.is_dir.then_some(&f.name)) {
            let next = folders.len() + 1;
            parent = *folders.entry((parent, name)).or_insert(next);
        }
        count += usize::from(!f.is_dir);
        if count + folders.len() > MAX_CLIPBOARD_FILES {
            return true;
        }
    }
    false
}

/// The folders of one copy made so far, each new: by the folder they are in and their name on
/// the server's list.
struct Folders<'a> {
    dir: &'a Path,
    made: HashMap<(PathBuf, String), PathBuf>,
}

impl Folders<'_> {
    /// Where `folder` is, made now if needed (also when the server listed a file before the
    /// folder it is in).
    fn place(&mut self, folder: &[String], top: &mut Vec<PathBuf>) -> std::io::Result<PathBuf> {
        let mut at = self.dir.to_path_buf();
        for (depth, name) in folder.iter().enumerate() {
            let key = (at, name.clone());
            at = match self.made.get(&key) {
                Some(known) => known.clone(),
                None => {
                    let new = create_unique_dir(&key.0, name)?;
                    if depth == 0 {
                        top.push(new.clone());
                    }
                    self.made.insert(key, new.clone());
                    new
                }
            };
        }
        Ok(at)
    }
}

fn gone() -> &'static str {
    trs!(
        "Serwer skopiował coś nowego albo sesja została zamknięta.",
        "The server copied something new or the session was closed."
    )
}

/// Saves the server's files into `dir`. `ask(index, position)` requests the next piece; pieces
/// come on `pieces`. Stops at the size the server gave (without one, on a short or empty
/// piece), or at the limits; a file that did not finish is removed. Returns what was saved, or the error and
/// how many files were saved before it.
pub async fn save_all(
    dir: &Path,
    files: &[(u32, ClipFile)],
    ask: impl Fn(u32, u64) -> bool,
    pieces: &mut mpsc::Receiver<Piece>,
    limits: Limits,
) -> Result<Saved, (String, usize)> {
    // Sizes the server gave already over the limits: nothing is downloaded.
    if !limits.fit(files) {
        return Err((limits.too_big(), 0));
    }
    let mut total = 0u64;
    let mut saved = Saved::default();
    let mut folders = Folders {
        dir,
        made: HashMap::new(),
    };
    for (index, f) in files {
        if f.is_dir {
            // Folders wait for nothing: others get their turn here, and a new list ends this.
            tokio::task::yield_now().await;
            if pieces.is_closed() {
                return Err((gone().into(), saved.files));
            }
            let path: Vec<String> = f.folder.iter().chain([&f.name]).cloned().collect();
            folders.place(&path, &mut saved.top).map_err(|e| {
                (
                    tr!(
                        "Nie można utworzyć folderu „{}”: {e}",
                        "Cannot create the folder “{}”: {e}",
                        f.name
                    ),
                    saved.files,
                )
            })?;
            continue;
        }
        let (path, mut out) = folders
            .place(&f.folder, &mut saved.top)
            .and_then(|folder| create_unique(&folder, &f.name))
            .map_err(|e| {
                (
                    tr!(
                        "Nie można utworzyć pliku „{}”: {e}",
                        "Cannot create the file “{}”: {e}",
                        f.name
                    ),
                    saved.files,
                )
            })?;
        let result = async {
            let mut position = 0u64;
            loop {
                if !ask(*index, position) {
                    return Err(
                        trs!("Sesja została zamknięta.", "The session was closed.").to_string()
                    );
                }
                let (got, data) = tokio::time::timeout(PIECE_TIMEOUT, pieces.recv())
                    .await
                    .map_err(|_| {
                        trs!(
                            "Serwer nie przysłał danych na czas.",
                            "The server did not send the data in time."
                        )
                        .to_string()
                    })?
                    .ok_or_else(gone)?;
                if got != *index {
                    return Err(trs!(
                        "Serwer przysłał nie ten plik.",
                        "The server sent the wrong file."
                    )
                    .into());
                }
                let mut data = data.ok_or_else(|| {
                    tr!(
                        "Serwer odmówił pliku „{}”.",
                        "The server refused the file “{}”.",
                        f.name
                    )
                })?;
                // Never more than asked for: the rest of a file of known size, one piece.
                let room = if f.size > 0 {
                    (f.size - position.min(f.size)).min(FILE_CHUNK.into())
                } else {
                    FILE_CHUNK.into()
                };
                data.truncate(usize::try_from(room).unwrap_or(usize::MAX));
                position += data.len() as u64;
                total += data.len() as u64;
                if position > limits.file || total > limits.total {
                    return Err(tr!(
                        "Plik „{}”: {}",
                        "File “{}”: {}",
                        f.name,
                        limits.too_big()
                    ));
                }
                out.write_all(&data)
                    .map_err(|e| tr!("Zapis „{}”: {e}", "Saving “{}”: {e}", f.name))?;
                // Of a known size: done only there (a short piece asks for the rest; an empty one
                // before the end is a file cut short, never saved as whole).
                let done = if f.size > 0 {
                    if data.is_empty() && position < f.size {
                        return Err(tr!(
                            "Plik „{}” jest krótszy, niż podał serwer.",
                            "The file “{}” is shorter than the server said.",
                            f.name
                        ));
                    }
                    position >= f.size
                } else {
                    data.len() < FILE_CHUNK as usize
                };
                // Not forced to the disk: with thousands of small files that takes most of the time.
                if done {
                    return Ok(());
                }
            }
        }
        .await;
        if let Err(e) = result {
            drop(out);
            let _ = std::fs::remove_file(&path);
            return Err((e, saved.files));
        }
        saved.files += 1;
        if f.folder.is_empty() {
            saved.top.push(path);
        }
    }
    Ok(saved)
}

/// Makes a new private subfolder in the staging folder. Never removes anything: another
/// download's folder (or the one on the clipboard) may be in use.
pub(crate) fn fresh_staging(root: &Path) -> std::io::Result<PathBuf> {
    let dir = root.join(uuid::Uuid::new_v4().to_string());
    private_dir().recursive(true).create(&dir)?;
    vault::narrow_dir(&dir);
    Ok(dir)
}

/// What a copy from the server put on the clipboard: its staging folder, the server's list
/// and what was saved. Only this folder is kept between downloads.
struct Staged {
    dir: PathBuf,
    /// [`RdpFiles::list_id`]: names and sizes alone are the server's word, another server (or a
    /// later copy) may give the same ones.
    listed: u64,
    list: Vec<ClipFile>,
    saved: Saved,
}

static ON_CLIPBOARD: Mutex<Option<Staged>> = Mutex::new(None);

/// `saved` in `dir` is now on the clipboard: the previous staging folder is no longer needed.
pub(crate) fn staging_on_clipboard(dir: PathBuf, listed: u64, list: Vec<ClipFile>, saved: Saved) {
    let new = Staged {
        dir,
        listed,
        list,
        saved,
    };
    if let Some(old) = lock(&ON_CLIPBOARD).replace(new) {
        let _ = std::fs::remove_dir_all(old.dir);
    }
}

/// How many files, if `list` is what the clipboard (`current` paths) already holds from us.
pub(crate) fn already_on_clipboard(
    listed: u64,
    list: &[ClipFile],
    current: &[PathBuf],
) -> Option<usize> {
    let on = lock(&ON_CLIPBOARD);
    let s = on.as_ref()?;
    (s.listed == listed && s.list == list && s.saved.top == current).then_some(s.saved.files)
}

/// Most an automatic download (no question asked) may take.
const AUTO_MAX: u64 = 2 * GB;

impl Limits {
    /// For an automatic download: at most `AUTO_MAX` arrives, whatever sizes the server gave
    /// (0 is an empty file, or a size it did not give).
    pub(crate) fn auto(self) -> Limits {
        Limits {
            file: self.file.min(AUTO_MAX),
            total: self.total.min(AUTO_MAX),
        }
    }
}

/// Removes everything in `root` (at start and exit only); `remove_dir_all` and `remove_file`
/// act on a link itself. A `root` that is not a real folder (a link) is left alone.
pub(crate) fn clear_staging(root: &Path) {
    if !std::fs::symlink_metadata(root).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        let _ = match e.file_type() {
            Ok(t) if t.is_dir() => std::fs::remove_dir_all(&path),
            _ => std::fs::remove_file(&path),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copied(path: impl Into<PathBuf>) -> Offered {
        Offered {
            path: path.into(),
            ..Offered::default()
        }
    }

    #[test]
    fn an_index_counts_only_on_the_list_it_was_sent_with() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let files = RdpFiles::new(tx);
        let set = |names: &[&str]| lock(&files.offered).set(names.iter().map(copied).collect());
        let first = set(&["/a", "/b"]);
        assert_eq!(set(&["/a", "/b"]), first, "the same files again");
        assert_ne!(set(&["/a", "/c"]), first);
        files.read_for_server(4, (first, 1), 0, 3);
        assert!(
            matches!(
                rx.try_recv(),
                Ok(Request::FileData {
                    stream_id: 4,
                    data: None
                })
            ),
            "refused at once, not read"
        );
    }

    #[test]
    fn folders_only_named_in_paths_count_too() {
        let entry = |i: usize| ClipFile {
            name: "a".into(),
            folder: [&format!("{i}")]
                .into_iter()
                .cloned()
                .chain(vec!["a".into(); 100])
                .collect(),
            ..ClipFile::default()
        };
        let list = |n| (0..).zip((0..n).map(entry)).collect::<Vec<_>>();
        assert!(!too_many(&list(49)));
        assert!(too_many(&list(50)), "50 files in 5050 folders");
        // Folders shared by many files count once.
        let mut one = list(1);
        one = (0..4899).map(|i| (i, one[0].1.clone())).collect();
        assert!(!too_many(&one));
        one.extend(one.clone());
        assert!(too_many(&one));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_put_in_a_copied_folder_after_the_offer_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let (secret, docs) = (dir.path().join("secret"), dir.path().join("docs"));
        std::fs::write(&secret, "klucz").unwrap();
        std::fs::create_dir_all(docs.join("sub")).unwrap();
        std::fs::write(docs.join("sub/secret"), "jawne").unwrap();
        // The copied folder may itself be a link.
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&docs, &link).unwrap();
        let (offer, _) = local_offer(vec![link]).unwrap();
        let file = offer.last().unwrap();
        assert_eq!(read_piece(file, 0, 10).unwrap(), b"jawne");
        // Changed in place since it was offered.
        std::fs::write(docs.join("sub/secret"), "nowe dane").unwrap();
        assert!(read_piece(file, 0, 10).is_err(), "the file has changed");
        std::fs::remove_file(docs.join("sub/secret")).unwrap();
        std::os::unix::fs::symlink(&secret, docs.join("sub/secret")).unwrap();
        assert!(read_piece(file, 0, 10).is_err(), "the file is a link");
        std::fs::remove_dir_all(docs.join("sub")).unwrap();
        std::os::unix::fs::symlink(dir.path(), docs.join("sub")).unwrap();
        assert!(read_piece(file, 0, 10).is_err(), "its folder is a link");
    }

    const TEST: Limits = Limits {
        file: 4 * GB,
        total: 16 * GB,
    };

    #[test]
    fn names_from_a_server_become_plain_file_names() {
        assert_eq!(safe_name("raport.txt").as_deref(), Some("raport.txt"));
        assert_eq!(
            safe_name(r"..\..\Windows\system.ini").as_deref(),
            Some("system.ini")
        );
        assert_eq!(safe_name("../../.bashrc").as_deref(), Some(".bashrc"));
        assert_eq!(
            safe_name("a\u{202e}txt.exe").as_deref(),
            Some("atxt.exe"),
            "no direction tricks"
        );
        assert_eq!(safe_name("zły\nplik.txt").as_deref(), Some("złyplik.txt"));
        assert_eq!(safe_name("dane.txt.  ").as_deref(), Some("dane.txt"));
        for bad in [
            "", ".", "..", "dir/", "CON", "nul.txt", "COM1", "lpt9.log", "  ",
        ] {
            assert_eq!(safe_name(bad), None, "{bad:?}");
        }
        assert_eq!(safe_name("COM10").as_deref(), Some("COM10"));
        assert_eq!(safe_name(&"x".repeat(500)).unwrap().len(), 200);
        // Devices Windows also takes for one; invisible characters; 200 bytes, whole letters.
        for bad in [
            "CON .txt",
            "COM¹.txt",
            "lpt³",
            "CONIN$",
            "conout$.log",
            "CLOCK$",
        ] {
            assert_eq!(safe_name(bad), None, "{bad:?}");
        }
        assert_eq!(
            safe_name("a\u{200b}b\u{feff}c\u{061c}.txt").as_deref(),
            Some("abc.txt")
        );
        let long = safe_name(&"ż".repeat(250)).unwrap();
        assert_eq!((long.len(), long.chars().count()), (200, 100));
        // From a server, a hidden file is not hidden (it would run at login in a home folder).
        assert_eq!(incoming_name("../../.bashrc").as_deref(), Some("_bashrc"));
        assert_eq!(
            incoming_name(".bash_profile").as_deref(),
            Some("_bash_profile")
        );
        assert_eq!(incoming_name("raport.pdf").as_deref(), Some("raport.pdf"));
        // A name Windows does not take still gives a file (SFTP downloads go on past it).
        assert_eq!(incoming_name("aux.c"), None);
        assert_eq!(incoming_usable_name("aux.c"), "_aux.c");
        assert_eq!(incoming_usable_name(".profile"), "_profile");
        assert_eq!(incoming_usable_name("raport.pdf"), "raport.pdf");
        let file = |name: &str, folder: &[&str]| {
            incoming(ClipFile {
                name: name.into(),
                size: 0,
                folder: folder.iter().map(|f| f.to_string()).collect(),
                is_dir: false,
            })
        };
        assert_eq!(file("HEAD", &[]).name, "_HEAD");
        assert_eq!(file("head", &["a.git"]).name, "_head");
    }

    #[test]
    fn a_server_list_with_a_hidden_file_is_shown_and_kept_without_the_dot() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let files = RdpFiles::new(tx);
        let file = |name: &str| ClipFile {
            name: name.into(),
            size: 1,
            ..ClipFile::default()
        };
        let shown = files.set_remote(vec![file("raport.pdf"), file(".bash_profile"), file("CON")]);
        let names: Vec<_> = shown.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["raport.pdf", "_bash_profile", "_CON"]);
        let kept: Vec<_> = lock(&files.remote)
            .iter()
            .map(|(i, f)| (*i, f.name.clone()))
            .collect();
        assert_eq!(
            kept,
            [
                (0, "raport.pdf".into()),
                (1, "_bash_profile".into()),
                (2, "_CON".into())
            ]
        );
    }

    #[test]
    fn hidden_folders_are_refused_as_a_place_to_save() {
        // Not `tempdir()`: its folders are named `.tmp…`, hidden themselves, and on Windows the
        // system temp folder is under the hidden `AppData`. Next to the test binary (target/)
        // nothing is hidden.
        let exe = std::env::current_exe().unwrap();
        let home = tempfile::Builder::new()
            .prefix("dom")
            .tempdir_in(exe.parent().unwrap())
            .unwrap();
        let ssh = home.path().join(".ssh");
        std::fs::create_dir(&ssh).unwrap();
        assert!(in_hidden_folder(&ssh));
        assert!(in_hidden_folder(&home.path().join(".config/autostart")));
        assert!(!in_hidden_folder(home.path()));
        assert!(!in_hidden_folder(&home.path().join("Pobrane")));
        #[cfg(unix)]
        {
            // A plain-looking link into a hidden folder is still that folder.
            let link = home.path().join("klucze");
            std::os::unix::fs::symlink(&ssh, &link).unwrap();
            assert!(in_hidden_folder(&link));
        }
    }

    #[test]
    fn a_hosts_file_in_the_home_folder_leaves_the_folders_under_it_free() {
        let exe = std::env::current_exe().unwrap();
        let home = tempfile::Builder::new()
            .prefix("dom")
            .tempdir_in(exe.parent().unwrap())
            .unwrap();
        let data = home.path().join("dane");
        let downloads = home.path().join("Pobrane");
        std::fs::create_dir_all(data.join("conflicts")).unwrap();
        std::fs::create_dir(&downloads).unwrap();
        let store = crate::store::Store::new(data.clone());
        store.set_path(home.path().join("hosts.mrmv"));

        assert!(check_save_folder(&store, &downloads).is_ok());
        let own = |d: &Path| {
            check_save_folder(&store, d)
                .unwrap_err()
                .contains("pliki programu")
        };
        assert!(own(home.path()), "the hosts file's own folder");
        assert!(own(&data));
        assert!(
            own(&data.join("conflicts")),
            "the data folder with everything in it"
        );
    }

    #[tokio::test]
    async fn a_piece_larger_than_asked_for_is_cut() {
        let files = vec![(
            0,
            ClipFile {
                name: "a.txt".into(),
                size: 3,
                ..ClipFile::default()
            },
        )];
        let (dir, saved) = run(files, vec![vec![7; FILE_CHUNK as usize]], None).await;
        assert_eq!(saved.unwrap().files, 1);
        assert_eq!(std::fs::read(dir.path().join("a.txt")).unwrap(), vec![7; 3]);
    }

    #[test]
    fn the_offer_ends_only_once_the_server_has_stopped_reading() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let files = RdpFiles::new(tx);
        let quiet = Duration::from_secs(10);
        let now = Duration::ZERO;
        assert!(
            files.idle(quiet, now) && !files.end_offer(),
            "nothing offered, nothing read"
        );
        lock(&files.offered).set(vec![copied("/brak")]);
        files.read_for_server(1, (1, 5), 0, 3); // just asked (for a file not on the list)
        assert!(!files.idle(quiet, now), "a copy may be under way");
        assert!(files.idle(Duration::ZERO, now));
        files.reads.store(1, Ordering::Release);
        assert!(!files.idle(Duration::ZERO, now), "a read is under way");
        // A server that keeps reading cannot keep the offer past the hard limit.
        assert!(files.idle(quiet, OFFER_MAX_AFTER_BLUR));
        assert!(files.end_offer());
        assert!(!files.end_offer() && files.offered.lock().unwrap().files.is_empty());
    }

    #[test]
    fn a_lock_ends_the_offer_and_tells_the_server() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let files = RdpFiles::new(tx);
        files.end_offer_now();
        assert!(rx.try_recv().is_err(), "nothing offered, nothing sent");
        lock(&files.offered).set(vec![copied("/a")]);
        files.end_offer_now();
        assert!(files.offered.lock().unwrap().files.is_empty());
        assert!(
            matches!(rx.try_recv(), Ok(Request::ClipboardFiles { files, .. }) if files.is_empty())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_in_place_of_an_offered_file_does_not_hold_a_read() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("a.txt");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        // Without a writer, a plain open would block here for good.
        assert!(read_piece(&copied(&fifo), 0, 3).is_err());
        let file = dir.path().join("b.txt");
        std::fs::write(&file, b"abcdef").unwrap();
        assert_eq!(read_piece(&copied(&file), 2, 3).unwrap(), b"cde");
    }

    #[test]
    fn requests_for_local_files_beyond_a_few_at_once_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"abc").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let files = RdpFiles::new(tx);
        lock(&files.offered).set(vec![copied(file)]);
        // Reads under way: the next request is answered with a refusal at once.
        files.reads.store(MAX_READS, Ordering::Release);
        files.read_for_server(9, (1, 0), 0, 3);
        assert!(matches!(
            rx.try_recv(),
            Ok(Request::FileData {
                stream_id: 9,
                data: None
            })
        ));
        // A file that is not on offer: refused too.
        files.reads.store(0, Ordering::Release);
        files.read_for_server(10, (1, 5), 0, 3);
        assert!(matches!(
            rx.try_recv(),
            Ok(Request::FileData {
                stream_id: 10,
                data: None
            })
        ));
        assert_eq!(files.reads.load(Ordering::Acquire), 0);
    }

    #[test]
    fn nothing_is_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"stary").unwrap();
        let (p1, _) = create_unique(dir.path(), "a.txt").unwrap();
        #[cfg(target_os = "macos")]
        assert!(
            std::process::Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(&p1)
                .status()
                .unwrap()
                .success()
        );
        let (p2, _) = create_unique(dir.path(), "a.txt").unwrap();
        assert_eq!(p1.file_name().unwrap(), "a (1).txt");
        assert_eq!(p2.file_name().unwrap(), "a (2).txt");
        assert_eq!(std::fs::read(dir.path().join("a.txt")).unwrap(), b"stary");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&p1).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    /// A fake server: answers each request with the next piece of `files`.
    async fn run(
        files: Vec<(u32, ClipFile)>,
        contents: Vec<Vec<u8>>,
        refuse: Option<u32>,
    ) -> (tempfile::TempDir, Result<Saved, String>) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        let ask = |index: u32, position: u64| {
            let body = &contents[index as usize];
            let from = (position as usize).min(body.len());
            let to = (from + FILE_CHUNK as usize).min(body.len());
            let data = (refuse != Some(index)).then(|| body[from..to].to_vec());
            tx.try_send((index, data)).is_ok()
        };
        let r = save_all(dir.path(), &files, ask, &mut rx, TEST).await;
        (dir, r.map_err(|e| e.0))
    }

    #[tokio::test]
    async fn sizes_over_the_limits_are_refused_before_anything_is_downloaded() {
        let f = |size| ClipFile {
            name: "a.bin".into(),
            size,
            ..ClipFile::default()
        };
        for files in [
            vec![(0, f(u64::MAX)), (1, f(u64::MAX))],
            vec![(0, f(TEST.file + 1))],
            vec![
                (0, f(TEST.file)),
                (1, f(TEST.file)),
                (2, f(TEST.file)),
                (3, f(TEST.file)),
                (4, f(1)),
            ],
        ] {
            let n = files.len();
            let (dir, r) = run(files, vec![Vec::new(); n], None).await;
            assert_eq!(r, Err(TEST.too_big()));
            assert_eq!(
                std::fs::read_dir(dir.path()).unwrap().count(),
                0,
                "no file created"
            );
        }
    }

    #[test]
    fn limits_outside_the_bounds_are_refused() {
        assert!(Limits::from_gb(4, 16).is_ok());
        for (f, t) in [(0, 16), (65, 100), (4, 0), (4, 257), (8, 4)] {
            assert!(Limits::from_gb(f, t).is_err(), "{f} {t}");
        }
    }

    #[tokio::test]
    async fn a_lower_limit_is_honoured_and_named() {
        let l = Limits::from_gb(1, 2).unwrap();
        let big = ClipFile {
            name: "a.bin".into(),
            size: GB + 1,
            ..ClipFile::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let (_tx, mut rx) = mpsc::channel(1);
        let r = save_all(dir.path(), &[(0, big)], |_, _| true, &mut rx, l).await;
        assert!(r.unwrap_err().0.contains("1 GB na plik i 2 GB razem"));
    }

    #[test]
    fn staging_is_cleared_without_touching_what_a_link_points_to() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("keep.txt"), b"x").unwrap();
        let root = tempfile::tempdir().unwrap();
        let old = fresh_staging(root.path()).unwrap();
        std::fs::write(old.join("a.txt"), b"a").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), root.path().join("link")).unwrap();
            std::os::unix::fs::symlink(outside.path(), old.join("inner")).unwrap();
        }
        // A second download does not touch the first one's folder.
        let new = fresh_staging(root.path()).unwrap();
        assert!(old.join("a.txt").exists() && new.is_dir());
        clear_staging(root.path());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
        assert!(outside.path().join("keep.txt").exists());
        // A root that is itself a link is not emptied.
        #[cfg(unix)]
        {
            let link = root.path().join("root-link");
            std::os::unix::fs::symlink(outside.path(), &link).unwrap();
            clear_staging(&link);
            assert!(outside.path().join("keep.txt").exists());
        }
    }

    #[tokio::test]
    async fn a_new_list_during_a_download_ends_it_and_leaves_no_file() {
        let (req, _requests) = mpsc::unbounded_channel();
        let files = Arc::new(RdpFiles::new(req));
        let (tx, mut rx) = mpsc::channel(2);
        *lock(&files.pieces) = Some(tx);
        let dir = tempfile::tempdir().unwrap();
        let f = vec![(
            0,
            ClipFile {
                name: "a.bin".into(),
                size: 10,
                ..ClipFile::default()
            },
        )];
        let f2 = Arc::clone(&files);
        let ask = move |_: u32, _: u64| {
            // The server's list changes while the first piece is awaited.
            f2.set_remote(Vec::new());
            true
        };
        let r = save_all(dir.path(), &f, ask, &mut rx, TEST).await;
        assert!(r.is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn a_file_of_known_size_is_whole_or_not_saved() {
        let file = |i: u32, name: &str| {
            (
                i,
                ClipFile {
                    name: name.into(),
                    size: 10,
                    ..ClipFile::default()
                },
            )
        };
        let dir = tempfile::tempdir().unwrap();
        // A short piece asks for the rest.
        let (tx, mut rx) = mpsc::channel(8);
        tx.try_send((0, Some(vec![1; 4]))).unwrap();
        tx.try_send((0, Some(vec![2; 6]))).unwrap();
        let r = save_all(dir.path(), &[file(0, "a.bin")], |_, _| true, &mut rx, TEST).await;
        assert!(r.is_ok());
        assert_eq!(std::fs::read(dir.path().join("a.bin")).unwrap().len(), 10);
        // An empty one before the end: cut short, not kept.
        let (tx, mut rx) = mpsc::channel(8);
        tx.try_send((1, Some(vec![1; 4]))).unwrap();
        tx.try_send((1, Some(Vec::new()))).unwrap();
        let r = save_all(dir.path(), &[file(1, "b.bin")], |_, _| true, &mut rx, TEST).await;
        assert!(r.is_err());
        assert!(!dir.path().join("b.bin").exists());
    }

    #[tokio::test]
    async fn pieces_are_saved_in_order_and_a_failed_file_is_removed() {
        let big = vec![7u8; FILE_CHUNK as usize * 2 + 5];
        let files = vec![
            (
                0,
                ClipFile {
                    name: "maly.txt".into(),
                    size: 3,
                    ..ClipFile::default()
                },
            ),
            (
                1,
                ClipFile {
                    name: "duzy.bin".into(),
                    size: big.len() as u64,
                    ..ClipFile::default()
                },
            ),
        ];
        let (dir, r) = run(files.clone(), vec![b"abc".to_vec(), big.clone()], None).await;
        assert_eq!(
            r.unwrap().top,
            [dir.path().join("maly.txt"), dir.path().join("duzy.bin")]
        );
        assert_eq!(std::fs::read(dir.path().join("maly.txt")).unwrap(), b"abc");
        assert_eq!(std::fs::read(dir.path().join("duzy.bin")).unwrap(), big);

        let (dir, r) = run(files, vec![b"abc".to_vec(), big], Some(1)).await;
        assert!(r.unwrap_err().contains("odmówił"));
        assert!(
            dir.path().join("maly.txt").exists(),
            "the finished one stays"
        );
        assert!(
            !dir.path().join("duzy.bin").exists(),
            "the unfinished one is removed"
        );
    }

    fn entry(path: &str, size: u64, is_dir: bool) -> ClipFile {
        let mut folder: Vec<String> = path.split('/').map(str::to_owned).collect();
        ClipFile {
            name: folder.pop().unwrap(),
            size,
            folder,
            is_dir,
        }
    }

    #[test]
    fn files_and_whole_folders_are_offered_but_no_links_inside_them() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("plik.txt");
        std::fs::write(&f, b"12345").unwrap();
        let docs = dir.path().join("dokumenty");
        std::fs::create_dir_all(docs.join("2026/puste")).unwrap();
        std::fs::write(docs.join("2026/umowa.txt"), b"abc").unwrap();
        #[cfg(unix)]
        {
            // Windows has no such name: offered under one it takes.
            std::fs::write(docs.join("2026/aux.c"), b"abc").unwrap();
            std::os::unix::fs::symlink(&f, docs.join("link.txt")).unwrap();
            std::os::unix::fs::symlink(&docs, docs.join("w-kolko")).unwrap();
        }
        let (paths, list) =
            local_offer(vec![f.clone(), docs.clone(), dir.path().join("brak")]).unwrap();
        assert_eq!(paths.len(), list.len());
        assert_eq!(list[0], entry("plik.txt", 5, false));
        assert_eq!(list[1], entry("dokumenty", 0, true));
        assert_eq!(
            list[2],
            entry("dokumenty/2026", 0, true),
            "before what is in it"
        );
        let mut rest: Vec<_> = list[3..].to_vec();
        rest.sort_by(|a, b| a.name.cmp(&b.name));
        #[cfg(unix)]
        assert_eq!(rest.remove(0), entry("dokumenty/2026/_aux.c", 3, false));
        assert_eq!(
            rest,
            [
                entry("dokumenty/2026/puste", 0, true),
                entry("dokumenty/2026/umowa.txt", 3, false)
            ]
        );
        assert_eq!(read_piece(&paths[0], 1, 3).unwrap(), b"234");
        assert_eq!(read_piece(&paths[0], 4, 10).unwrap(), b"5");
        assert!(
            read_piece(&paths[1], 0, 3).is_err(),
            "a folder has no bytes"
        );
    }

    #[test]
    fn a_folder_too_big_or_too_deep_is_not_offered_in_part() {
        let dir = tempfile::tempdir().unwrap();
        let many = dir.path().join("duzo");
        std::fs::create_dir(&many).unwrap();
        for i in 0..MAX_CLIPBOARD_FILES {
            std::fs::write(many.join(i.to_string()), b"").unwrap();
        }
        assert!(
            local_offer(vec![many.clone()]).is_err(),
            "the folder counts"
        );
        std::fs::remove_file(many.join("0")).unwrap();
        assert_eq!(
            local_offer(vec![many]).unwrap().1.len(),
            MAX_CLIPBOARD_FILES
        );
        let deep = dir.path().join("a".repeat(100));
        std::fs::create_dir_all(deep.join("b".repeat(100)).join("c".repeat(100))).unwrap();
        assert!(local_offer(vec![deep]).is_err());
    }

    #[test]
    fn paths_from_a_server_are_made_safe_part_by_part() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let files = RdpFiles::new(tx);
        let shown = files.set_remote(vec![
            entry(".ssh", 0, true),
            entry(".ssh/authorized_keys", 3, false),
            entry("projekt/.gitignore", 3, false),
            entry("projekt/CON/x.txt", 3, false),
            entry("../x.txt", 3, false),
            entry("projekt/a:b/c?.txt", 3, false),
            entry("projekt/.GIT/config", 3, false),
            entry("projekt/sub/.git", 3, false),
            entry("projekt/.hg/hgrc", 3, false),
            entry("projekt/.sl/config", 3, false),
            entry("projekt/.jj/repo/config.toml", 3, false),
        ]);
        assert_eq!(
            shown,
            [
                entry("_ssh", 0, true),
                entry("_ssh/authorized_keys", 3, false),
                entry("projekt/.gitignore", 3, false),
                entry("projekt/_CON/x.txt", 3, false),
                entry("_/x.txt", 3, false),
                entry("projekt/ab/c.txt", 3, false),
                entry("projekt/_GIT/config", 3, false),
                entry("projekt/sub/_git", 3, false),
                entry("projekt/_hg/hgrc", 3, false),
                entry("projekt/_sl/config", 3, false),
                entry("projekt/_jj/repo/config.toml", 3, false),
            ]
        );
        // Too long a list is kept too long, not cut to one that could be saved.
        // (also with names that cannot be used as they are).
        let mut long = vec![entry("a", 1, false); MAX_CLIPBOARD_FILES + 9];
        long[7] = entry("aux.c", 1, false);
        let shown = files.set_remote(long);
        assert_eq!(shown.len(), MAX_CLIPBOARD_FILES + 1);
    }

    #[tokio::test]
    async fn folders_are_saved_as_they_were_and_never_into_one_that_is_there() {
        let files: Vec<_> = (0..)
            .zip([
                entry("plan", 0, true),
                entry("plan/a.txt", 1, false),
                entry("plan/puste", 0, true),
                // Its folder was not listed first.
                entry("plan/2026/b.txt", 2, false),
                entry("plan/pusty.txt", 0, false),
                entry("luzem.txt", 1, false),
            ])
            .collect();
        let contents: Vec<Vec<u8>> = [&b""[..], b"a", b"", b"bb", b"", b"c"]
            .map(<[u8]>::to_vec)
            .into();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("plan")).unwrap();
        std::fs::write(dir.path().join("plan/a.txt"), b"stary").unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        let ask = |index: u32, _: u64| {
            tx.try_send((index, Some(contents[index as usize].clone())))
                .is_ok()
        };
        let saved = save_all(dir.path(), &files, ask, &mut rx, TEST)
            .await
            .unwrap();
        let new = dir.path().join("plan (1)");
        assert_eq!(
            saved,
            Saved {
                top: vec![new.clone(), dir.path().join("luzem.txt")],
                files: 4
            }
        );
        assert_eq!(std::fs::read(new.join("a.txt")).unwrap(), b"a");
        assert_eq!(std::fs::read(new.join("2026/b.txt")).unwrap(), b"bb");
        assert_eq!(std::fs::read(new.join("pusty.txt")).unwrap(), b"");
        assert!(new.join("puste").is_dir());
        assert_eq!(
            std::fs::read(dir.path().join("plan/a.txt")).unwrap(),
            b"stary"
        );
        assert_eq!(
            std::fs::read_dir(dir.path().join("plan")).unwrap().count(),
            1
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&new).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[test]
    fn an_automatic_download_stops_at_2_gb_whatever_the_server_said() {
        assert_eq!(
            TEST.auto(),
            Limits {
                file: AUTO_MAX,
                total: AUTO_MAX
            }
        );
        let small = Limits::from_gb(1, 1).unwrap();
        assert_eq!(small.auto(), small);
    }

    /// The same names and sizes from another copy (or another server) are not what is on the
    /// clipboard; a host with the clipboard off has no server files at all.
    #[test]
    fn server_lists_are_told_apart_and_refused_with_the_clipboard_off() {
        let file = ClipFile {
            name: "a".into(),
            size: 1,
            ..ClipFile::default()
        };
        let (tx, _rx) = mpsc::unbounded_channel();
        let (one, mut off) = (RdpFiles::new(tx.clone()), RdpFiles::new(tx));
        off.no_remote = true;
        assert!(off.set_remote(vec![file.clone()]).is_empty());
        one.set_remote(vec![file.clone()]);
        let first = one.list_id();
        one.set_remote(vec![file.clone()]);
        assert_ne!(one.list_id(), first);
        assert_ne!(off.list_id(), one.list_id());
    }
}
