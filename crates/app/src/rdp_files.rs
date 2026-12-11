//! Files through the RDP clipboard, the app's side: what the server offers is only listed
//! (names made safe) until the user saves it into a folder they pick; local files copied here
//! are offered on focus and read only when the server asks, one piece at a time.
//!
//! Server data is untrusted: names are cut down to a plain file name, nothing is overwritten
//! (`create_new`, 0600), sizes are capped, and a file that did not finish is removed.

use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rdp_proto::{ClipFile, FILE_CHUNK, MAX_CLIPBOARD_FILES, Request};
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

/// Per RDP session (built-in client only).
pub struct RdpFiles {
    /// Local files offered to the server, in the order sent.
    pub offered: Mutex<Vec<PathBuf>>,
    /// The server's files: index on its list, safe name, size (0: not given).
    pub remote: Mutex<Vec<(u32, ClipFile)>>,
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
            pieces: Mutex::default(),
            requests,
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
        let had = !offered.is_empty();
        offered.clear();
        had
    }

    /// Ends the offer now (the file was locked) and tells the server so.
    pub fn end_offer_now(&self) {
        if self.end_offer() {
            let _ = self.requests.send(Request::ClipboardFiles(Vec::new()));
        }
    }

    /// The server's new list; returns what the UI shows (names it can save).
    pub fn set_remote(&self, files: Vec<ClipFile>) -> Vec<ClipFile> {
        let safe: Vec<(u32, ClipFile)> = files
            .into_iter()
            .enumerate()
            .take(MAX_CLIPBOARD_FILES)
            .filter_map(|(i, f)| {
                let name = incoming_name(&f.name)?;
                Some((i as u32, ClipFile { name, size: f.size }))
            })
            .collect();
        let shown = safe.iter().map(|(_, f)| f.clone()).collect();
        *lock(&self.remote) = safe;
        // A download under way is of the old list: dropping its sender ends it with an error.
        lock(&self.pieces).take();
        shown
    }

    /// A piece arrived from the RDP process: to the save that asked for it, if one runs.
    pub fn piece(&self, piece: Piece) {
        if let Some(tx) = lock(&self.pieces).as_ref() {
            let _ = tx.try_send(piece);
        }
    }

    /// The server asks for bytes of an offered local file: read off the async threads and
    /// answer (an error answer if it cannot be read).
    pub fn read_for_server(&self, stream_id: u32, index: u32, position: u64, size: u32) {
        *lock(&self.last_read) = Some(Instant::now());
        let path = lock(&self.offered).get(index as usize).cloned();
        let requests = self.requests.clone();
        // A flood of requests does not turn into as many disk reads: a few at a time.
        if path.is_none() || self.reads.fetch_add(1, Ordering::AcqRel) >= MAX_READS {
            if path.is_some() {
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
            let data = path.and_then(|p| read_piece(&p, position, size.min(FILE_CHUNK)).ok());
            let _ = requests.send(Request::FileData { stream_id, data });
            reads.fetch_sub(1, Ordering::AcqRel);
        });
    }
}

/// Bytes `position..position + size` of a regular file (fewer at its end).
fn read_piece(path: &Path, position: u64, size: u32) -> std::io::Result<Vec<u8>> {
    // The type is checked on the descriptor: a path swapped for a FIFO cannot hold a slot.
    let mut f = vault::open_file(path)?;
    f.seek(SeekFrom::Start(position))?;
    let mut buf = Vec::with_capacity(size as usize);
    f.take(size.into()).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Local files from the OS clipboard as offered to a server: regular files only (no folders),
/// at most `MAX_CLIPBOARD_FILES`, with names a server may show.
pub fn local_offer(paths: Vec<PathBuf>) -> (Vec<PathBuf>, Vec<ClipFile>) {
    paths
        .into_iter()
        .filter_map(|p| {
            let meta = std::fs::metadata(&p).ok()?;
            let name = safe_name(&p.file_name()?.to_string_lossy())?;
            meta.is_file().then_some({
                (
                    p,
                    ClipFile {
                        name,
                        size: meta.len(),
                    },
                )
            })
        })
        .take(MAX_CLIPBOARD_FILES)
        .unzip()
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
pub fn incoming_name(raw: &str) -> Option<String> {
    let name = safe_name(raw)?;
    Some(match name.strip_prefix('.') {
        Some(rest) => format!("_{rest}"),
        None => name,
    })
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
/// Office's Protected View then treat it so).
pub(crate) fn create_unique(dir: &Path, name: &str) -> std::io::Result<(PathBuf, std::fs::File)> {
    let made = create_unique_own(dir, name)?;
    #[cfg(windows)]
    {
        let mut zone = made.0.clone().into_os_string();
        zone.push(":Zone.Identifier");
        // Best effort: a volume without alternate streams (FAT, some shares) still gets the file.
        let _ = std::fs::write(zone, b"[ZoneTransfer]\r\nZoneId=3\r\n");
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
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 0..1000 {
        let candidate = if n == 0 {
            name.to_string()
        } else {
            format!("{stem} ({n}){ext}")
        };
        let path = dir.join(candidate);
        match vault::open_private(
            std::fs::OpenOptions::new().write(true).create_new(true),
            &path,
        ) {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other(trs!(
        "za dużo plików o tej nazwie",
        "too many files with this name"
    )))
}

/// Saves the server's files into `dir`. `ask(index, position)` requests the next piece; pieces
/// come on `pieces`. Stops on a short or empty piece, at the size the server gave, or at the
/// limits; a file that did not finish is removed. Returns the paths of the saved files, or
/// the error and how many files were saved before it.
pub async fn save_all(
    dir: &Path,
    files: &[(u32, ClipFile)],
    ask: impl Fn(u32, u64) -> bool,
    pieces: &mut mpsc::Receiver<Piece>,
    limits: Limits,
) -> Result<Vec<PathBuf>, (String, usize)> {
    // Sizes the server gave already over the limits: nothing is downloaded.
    let given = files
        .iter()
        .fold(0u64, |a, (_, f)| a.saturating_add(f.size));
    if given > limits.total || files.iter().any(|(_, f)| f.size > limits.file) {
        return Err((limits.too_big(), 0));
    }
    let mut total = 0u64;
    let mut made = Vec::new();
    for (saved, (index, f)) in files.iter().enumerate() {
        let (path, mut out) = create_unique(dir, &f.name).map_err(|e| {
            (
                tr!(
                    "Nie można utworzyć pliku „{}”: {e}",
                    "Cannot create the file “{}”: {e}",
                    f.name
                ),
                saved,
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
                    .ok_or(trs!(
                        "Serwer skopiował coś nowego albo sesja została zamknięta.",
                        "The server copied something new or the session was closed."
                    ))?;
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
                let done = data.len() < FILE_CHUNK as usize || (f.size > 0 && position >= f.size);
                if done {
                    return out
                        .sync_all()
                        .map_err(|e| tr!("Zapis „{}”: {e}", "Saving “{}”: {e}", f.name));
                }
            }
        }
        .await;
        if let Err(e) = result {
            drop(out);
            let _ = std::fs::remove_file(&path);
            return Err((e, saved));
        }
        made.push(path);
    }
    Ok(made)
}

/// Makes a new private subfolder in the staging folder. Never removes anything: another
/// download's folder (or the one on the clipboard) may be in use.
pub(crate) fn fresh_staging(root: &Path) -> std::io::Result<PathBuf> {
    let dir = root.join(uuid::Uuid::new_v4().to_string());
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(&dir)?;
    Ok(dir)
}

/// What a copy from the server put on the clipboard: its staging folder, the server's list
/// and the paths. Only this folder is kept between downloads.
struct Staged {
    dir: PathBuf,
    list: Vec<ClipFile>,
    paths: Vec<PathBuf>,
}

static ON_CLIPBOARD: Mutex<Option<Staged>> = Mutex::new(None);

/// `paths` in `dir` are now on the clipboard: the previous staging folder is no longer needed.
pub(crate) fn staging_on_clipboard(dir: PathBuf, list: Vec<ClipFile>, paths: Vec<PathBuf>) {
    let new = Staged { dir, list, paths };
    if let Some(old) = lock(&ON_CLIPBOARD).replace(new) {
        let _ = std::fs::remove_dir_all(old.dir);
    }
}

/// How many files, if `list` is what the clipboard (`current` paths) already holds from us.
pub(crate) fn already_on_clipboard(list: &[ClipFile], current: &[PathBuf]) -> Option<usize> {
    let on = lock(&ON_CLIPBOARD);
    let s = on.as_ref()?;
    (s.list == list && s.paths == current).then_some(s.paths.len())
}

/// Automatic download (no question asked) only for lists of known sizes up to this much.
const AUTO_MAX: u64 = 2 * GB;

/// Whether `list` may be downloaded without asking: every size given, the total small.
pub(crate) fn auto_ok(list: &[(u32, ClipFile)]) -> bool {
    list.iter().all(|(_, f)| f.size > 0)
        && list.iter().fold(0u64, |a, (_, f)| a.saturating_add(f.size)) <= AUTO_MAX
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
    }

    #[test]
    fn a_server_list_with_a_hidden_file_is_shown_and_kept_without_the_dot() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let files = RdpFiles::new(tx);
        let file = |name: &str| ClipFile {
            name: name.into(),
            size: 1,
        };
        let shown = files.set_remote(vec![file("raport.pdf"), file(".bash_profile"), file("CON")]);
        let names: Vec<_> = shown.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["raport.pdf", "_bash_profile"]);
        let kept: Vec<_> = lock(&files.remote)
            .iter()
            .map(|(i, f)| (*i, f.name.clone()))
            .collect();
        assert_eq!(
            kept,
            [(0, "raport.pdf".into()), (1, "_bash_profile".into())]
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
            },
        )];
        let (dir, saved) = run(files, vec![vec![7; FILE_CHUNK as usize]], None).await;
        assert_eq!(saved.unwrap().len(), 1);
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
        *files.offered.lock().unwrap() = vec![PathBuf::from("/brak")];
        files.read_for_server(1, 5, 0, 3); // just asked (for a file not on the list)
        assert!(!files.idle(quiet, now), "a copy may be under way");
        assert!(files.idle(Duration::ZERO, now));
        files.reads.store(1, Ordering::Release);
        assert!(!files.idle(Duration::ZERO, now), "a read is under way");
        // A server that keeps reading cannot keep the offer past the hard limit.
        assert!(files.idle(quiet, OFFER_MAX_AFTER_BLUR));
        assert!(files.end_offer());
        assert!(!files.end_offer() && files.offered.lock().unwrap().is_empty());
    }

    #[test]
    fn a_lock_ends_the_offer_and_tells_the_server() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let files = RdpFiles::new(tx);
        files.end_offer_now();
        assert!(rx.try_recv().is_err(), "nothing offered, nothing sent");
        *files.offered.lock().unwrap() = vec![PathBuf::from("/a")];
        files.end_offer_now();
        assert!(files.offered.lock().unwrap().is_empty());
        assert!(matches!(rx.try_recv(), Ok(Request::ClipboardFiles(l)) if l.is_empty()));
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
        assert!(read_piece(&fifo, 0, 3).is_err());
        let file = dir.path().join("b.txt");
        std::fs::write(&file, b"abcdef").unwrap();
        assert_eq!(read_piece(&file, 2, 3).unwrap(), b"cde");
    }

    #[test]
    fn requests_for_local_files_beyond_a_few_at_once_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"abc").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let files = RdpFiles::new(tx);
        *files.offered.lock().unwrap() = vec![file];
        // Reads under way: the next request is answered with a refusal at once.
        files.reads.store(MAX_READS, Ordering::Release);
        files.read_for_server(9, 0, 0, 3);
        assert!(matches!(
            rx.try_recv(),
            Ok(Request::FileData {
                stream_id: 9,
                data: None
            })
        ));
        // A file that is not on offer: refused too.
        files.reads.store(0, Ordering::Release);
        files.read_for_server(10, 5, 0, 3);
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
    ) -> (tempfile::TempDir, Result<Vec<PathBuf>, String>) {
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
    async fn pieces_are_saved_in_order_and_a_failed_file_is_removed() {
        let big = vec![7u8; FILE_CHUNK as usize * 2 + 5];
        let files = vec![
            (
                0,
                ClipFile {
                    name: "maly.txt".into(),
                    size: 3,
                },
            ),
            (
                1,
                ClipFile {
                    name: "duzy.bin".into(),
                    size: big.len() as u64,
                },
            ),
        ];
        let (dir, r) = run(files.clone(), vec![b"abc".to_vec(), big.clone()], None).await;
        assert_eq!(
            r.unwrap(),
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

    #[test]
    fn only_regular_files_are_offered() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("plik.txt");
        std::fs::write(&f, b"12345").unwrap();
        let (paths, list) = local_offer(vec![
            f.clone(),
            dir.path().to_path_buf(),
            dir.path().join("brak"),
        ]);
        assert_eq!(paths, vec![f]);
        assert_eq!(
            list,
            vec![ClipFile {
                name: "plik.txt".into(),
                size: 5
            }]
        );
        assert_eq!(read_piece(&paths[0], 1, 3).unwrap(), b"234");
        assert_eq!(read_piece(&paths[0], 4, 10).unwrap(), b"5");
    }
}
