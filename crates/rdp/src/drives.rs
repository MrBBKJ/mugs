//! Folders of this computer as drives on the server (MS-RDPEFS), only those the user picked and
//! approved for the host.
//!
//! Server data is untrusted. Every path is checked by [`parts`] and resolved by `cap-std`
//! inside the folder, so neither `..` nor a link leads out of it. Only plain files and folders
//! are served. A folder shared for reading refuses every change, and `.git`/`.hg` and bare
//! repositories are never created or changed (they hold programs run by the user's own git).
//! Each folder has a thread, so a slow disk does not stop the picture; requests, open files and bytes written are limited.

use std::collections::HashMap;
use std::io::{ErrorKind, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cap_std::fs::{Dir, File, Metadata, OpenOptions};
use ironrdp_rdpdr::pdu::RdpdrPdu;
use ironrdp_rdpdr::pdu::efs::{
    Boolean, Characteristics, ClientDriveLockControlResponse, ClientDriveQueryDirectoryResponse,
    ClientDriveQueryInformationResponse, ClientDriveQueryVolumeInformationResponse,
    ClientDriveSetInformationResponse, CreateDisposition as Disposition, CreateOptions,
    DesiredAccess as Access, DeviceCloseResponse, DeviceControlResponse, DeviceCreateRequest,
    DeviceCreateResponse, DeviceFlushBuffersResponse, DeviceIoRequest, DeviceIoResponse,
    DeviceReadResponse, DeviceWriteResponse, FileAttributeTagInformation, FileAttributes,
    FileBasicInformation, FileBothDirectoryInformation, FileDirectoryInformation,
    FileFsAttributeInformation, FileFsDeviceInformation, FileFsFullSizeInformation,
    FileFsSizeInformation, FileFsVolumeInformation, FileFullDirectoryInformation,
    FileInformationClass, FileInformationClassLevel as Level, FileNamesInformation,
    FileStandardInformation, FileSystemAttributes, FileSystemInformationClass,
    FileSystemInformationClassLevel as FsLevel, Information, MajorFunction, MinorFunction,
    NtStatus, ServerDriveIoRequest as Request,
};
use ironrdp_svc::SvcMessage;
use rdp_proto::SharedFolder;
use sha2::{Digest as _, Sha256};
use tokio::sync::Notify;

/// Device ids of the folders, one after another.
pub const FIRST_DEVICE: u32 = 2;
/// Longer reads get a shorter answer (the server asks again for the rest).
const MAX_READ: usize = 1024 * 1024;
/// Requests not answered yet, over all folders. Closing has room of its own above it.
const MAX_QUEUED: usize = 64;
/// Characters of a path and of a listing pattern (Windows' own limits).
const MAX_PATH: usize = 32_767;
const MAX_PATTERN: usize = 255;
/// Files and folders open at once, over all folders.
const MAX_OPEN: usize = 256;
/// Sizes are told in clusters of 8 sectors of 512 bytes.
const CLUSTER: u64 = 4096;
/// Between 1601 (Windows' file times) and 1970, in 100 ns.
const EPOCH_DIFF: u64 = 116_444_736_000_000_000;

type Status<T> = Result<T, NtStatus>;

/// Answers ready to send; `ready` wakes the session loop.
struct Replies {
    queue: Mutex<Vec<(SvcMessage, Option<Ticket>)>>,
    ready: Arc<Notify>,
}

impl Replies {
    fn send(&self, reply: RdpdrPdu, queued: Option<Ticket>) {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((SvcMessage::from(reply), queued));
        self.ready.notify_one();
    }
}

/// Refuses requests about a folder that cannot be processed, so the server does not wait.
pub struct Refuser {
    replies: Arc<Replies>,
    folders: u32,
}

impl Refuser {
    /// `message`: an RDPDR PDU, or its beginning.
    pub fn refuse(&self, message: &[u8]) {
        let folders = FIRST_DEVICE..FIRST_DEVICE.saturating_add(self.folders);
        if let Some(io) = io_request(message).filter(|io| folders.contains(&io.device_id)) {
            self.replies
                .send(refused(io, NtStatus::INSUFFICIENT_RESOURCES), None);
        }
    }
}

/// The header of a device I/O request (an RDPDR PDU, or its beginning). `None` for anything
/// else, and for a function the library answers itself.
pub fn io_request(message: &[u8]) -> Option<DeviceIoRequest> {
    let word = |i: usize| {
        message
            .get(i..i + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    // RDPDR_CTYP_CORE, PAKID_CORE_DEVICE_IOREQUEST.
    if word(0) != Some(0x4952_4472) {
        return None;
    }
    Some(DeviceIoRequest {
        device_id: word(4)?,
        file_id: word(8)?,
        completion_id: word(12)?,
        major_function: MajorFunction::try_from(word(16)?).ok()?,
        minor_function: MinorFunction::from(word(20).unwrap_or(0)),
    })
}

/// The answer that fits the request, with nothing but `status`.
pub fn refused(io: DeviceIoRequest, status: NtStatus) -> RdpdrPdu {
    let done = |io| DeviceIoResponse::new(io, status);
    match io.major_function {
        MajorFunction::Create => RdpdrPdu::DeviceCreateResponse(DeviceCreateResponse {
            device_io_reply: done(io),
            file_id: 0,
            information: Information::empty(),
        }),
        MajorFunction::Close => RdpdrPdu::DeviceCloseResponse(DeviceCloseResponse {
            device_io_response: done(io),
        }),
        MajorFunction::Read => RdpdrPdu::DeviceReadResponse(DeviceReadResponse {
            device_io_reply: done(io),
            read_data: Vec::new(),
        }),
        MajorFunction::FlushBuffers => {
            RdpdrPdu::DeviceFlushBuffersResponse(DeviceFlushBuffersResponse {
                device_io_response: done(io),
            })
        }
        MajorFunction::QueryInformation => {
            RdpdrPdu::ClientDriveQueryInformationResponse(ClientDriveQueryInformationResponse {
                device_io_response: done(io),
                buffer: None,
            })
        }
        MajorFunction::QueryVolumeInformation => {
            RdpdrPdu::ClientDriveQueryVolumeInformationResponse(
                ClientDriveQueryVolumeInformationResponse::new(io, status, None),
            )
        }
        MajorFunction::DirectoryControl => {
            RdpdrPdu::ClientDriveQueryDirectoryResponse(ClientDriveQueryDirectoryResponse {
                device_io_reply: done(io),
                buffer: None,
            })
        }
        MajorFunction::DeviceControl => {
            let req = ironrdp_rdpdr::pdu::efs::DeviceControlRequest {
                header: io,
                output_buffer_length: 0,
                input_buffer_length: 0,
                io_control_code: ironrdp_rdpdr::pdu::efs::AnyIoCtlCode(0),
            };
            RdpdrPdu::DeviceControlResponse(DeviceControlResponse::new(req, status, None))
        }
        MajorFunction::LockControl => RdpdrPdu::ClientDriveLockControlResponse(
            ClientDriveLockControlResponse::new(io, status),
        ),
        // Header and a length of 0: what write, set information and security answers hold.
        _ => RdpdrPdu::DeviceWriteResponse(DeviceWriteResponse {
            device_io_reply: done(io),
            length: 0,
        }),
    }
}

/// What the session shares among its folders.
#[derive(Clone)]
pub struct Budget {
    /// Bytes written so far (kept over a reconnect) and the most allowed.
    pub written: Arc<AtomicU64>,
    pub limit: u64,
    /// Requests not answered yet.
    pub queued: Arc<AtomicUsize>,
}

/// One queued request; counted until its answer is taken, or dropped.
struct Ticket(Arc<AtomicUsize>);

impl Ticket {
    fn new(queued: &Arc<AtomicUsize>) -> Ticket {
        queued.fetch_add(1, Ordering::AcqRel);
        Ticket(Arc::clone(queued))
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Budget {
    fn left(&self) -> u64 {
        self.limit
            .saturating_sub(self.written.load(Ordering::Relaxed))
    }

    fn take(&self, bytes: u64) -> Status<()> {
        // `bytes` is within the limit before it is added, so the sum cannot wrap.
        if bytes > self.limit {
            return Err(NtStatus::DISK_FULL);
        }
        if self.written.fetch_add(bytes, Ordering::Relaxed) > self.limit - bytes {
            self.written.fetch_sub(bytes, Ordering::Relaxed);
            return Err(NtStatus::DISK_FULL);
        }
        Ok(())
    }
}

/// A shared folder, open. Once per session: a link put in its place later is not followed.
#[derive(Clone)]
pub struct Root {
    folder: SharedFolder,
    dir: Arc<Dir>,
}

/// Opens the folders. One that cannot be opened, or is not where the path that was approved
/// says (a link took its place), is left out.
pub fn open_roots(folders: &[SharedFolder]) -> Vec<Root> {
    folders
        .iter()
        .filter_map(|folder| {
            let dir = Dir::open_ambient_dir(&folder.path, cap_std::ambient_authority()).ok()?;
            let real = std::fs::canonicalize(&folder.path).ok()?;
            (real == Path::new(&folder.path)).then(|| Root {
                folder: folder.clone(),
                dir: Arc::new(dir),
            })
        })
        .collect()
}

/// The folders' side of the channel.
pub struct Drives {
    folders: Vec<Root>,
    workers: HashMap<u32, Worker>,
    refuser: Arc<Refuser>,
    locked: Arc<AtomicBool>,
    budget: Budget,
}

struct Worker {
    jobs: Sender<Option<(Request, Ticket)>>,
    /// Answers of a folder that was reset or removed are not sent.
    dead: Arc<AtomicBool>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.dead.store(true, Ordering::Release);
    }
}

impl std::fmt::Debug for Drives {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Drives")
            .field("folders", &self.folders.len())
            .finish_non_exhaustive()
    }
}

impl Drives {
    /// `None` when there is nothing to share.
    pub fn new(
        roots: &[Root],
        ready: Arc<Notify>,
        locked: Arc<AtomicBool>,
        budget: Budget,
    ) -> Option<Drives> {
        let folders = roots.to_vec();
        let count = u32::try_from(folders.len()).ok().filter(|n| *n > 0)?;
        let replies = Arc::new(Replies {
            queue: Mutex::default(),
            ready,
        });
        let mut drives = Drives {
            folders,
            workers: HashMap::new(),
            refuser: Arc::new(Refuser {
                replies,
                folders: count,
            }),
            locked,
            budget,
        };
        drives.reset();
        Some(drives)
    }

    /// Device id and name of each, for the announcement.
    pub fn announced(&self) -> Vec<(u32, String)> {
        (FIRST_DEVICE..)
            .zip(&self.folders)
            .map(|(id, r)| (id, r.folder.name.clone()))
            .collect()
    }

    pub fn refuser(&self) -> Arc<Refuser> {
        Arc::clone(&self.refuser)
    }

    /// A new sequence: every open file is closed, answers not sent yet are forgotten.
    pub fn reset(&mut self) {
        self.workers.clear();
        self.queue().clear();
        let open = Arc::new(AtomicUsize::new(0));
        for (device, root) in (FIRST_DEVICE..).zip(&self.folders) {
            let folder = &root.folder;
            let (jobs, inbox) = channel::<Option<(Request, Ticket)>>();
            let dead = Arc::new(AtomicBool::new(false));
            let mut served = Folder {
                root: Arc::clone(&root.dir),
                dead: Arc::clone(&dead),
                name: folder.name.clone(),
                write: folder.write,
                handles: HashMap::new(),
                next: 0,
                open: Arc::clone(&open),
                budget: self.budget.clone(),
                locked: Arc::clone(&self.locked),
                lock: lock_file(&folder.path),
            };
            let (replies, gone, locked) = (
                Arc::clone(&self.refuser.replies),
                Arc::clone(&dead),
                Arc::clone(&self.locked),
            );
            let thread = std::thread::Builder::new()
                .name("shared-folder".into())
                .spawn(move || {
                    while let Ok(job) = inbox.recv() {
                        if gone.load(Ordering::Acquire) {
                            break;
                        }
                        let locked = locked.load(Ordering::Acquire);
                        if locked || job.is_none() {
                            served.close_all();
                        }
                        let Some((request, ticket)) = job else {
                            continue;
                        };
                        let reply = served.answer(request, locked);
                        if !gone.load(Ordering::Acquire) {
                            replies.send(reply, Some(ticket));
                        }
                    }
                });
            if thread.is_ok() {
                self.workers.insert(device, Worker { jobs, dead });
            }
        }
    }

    pub fn remove(&mut self, device: u32) {
        self.workers.remove(&device);
    }

    /// The hosts file was locked: every file is closed, and stays so after unlocking.
    pub fn lock(&self) {
        for worker in self.workers.values() {
            let _ = worker.jobs.send(None);
        }
    }

    pub fn submit(&self, request: Request) {
        let io = header(&request).clone();
        let close = io.major_function == MajorFunction::Close;
        let Some(worker) = self.workers.get(&io.device_id) else {
            let reply = refused(io, NtStatus::UNSUCCESSFUL);
            return self.refuser.replies.send(reply, None);
        };
        // Every open file may be closed on top of what is queued; more is not a real server.
        let most = MAX_QUEUED + if close { MAX_OPEN } else { 0 };
        if self.budget.queued.load(Ordering::Acquire) >= most {
            let reply = refused(io, NtStatus::INSUFFICIENT_RESOURCES);
            return self.refuser.replies.send(reply, None);
        }
        let job = (request, Ticket::new(&self.budget.queued));
        if worker.jobs.send(Some(job)).is_err() {
            let reply = refused(io, NtStatus::UNSUCCESSFUL);
            self.refuser.replies.send(reply, None);
        }
    }

    fn queue(&self) -> std::sync::MutexGuard<'_, Vec<(SvcMessage, Option<Ticket>)>> {
        self.refuser
            .replies
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn take(&self) -> Vec<SvcMessage> {
        std::mem::take(&mut *self.queue())
            .into_iter()
            .map(|(message, _)| message)
            .collect()
    }
}

fn header(request: &Request) -> &DeviceIoRequest {
    match request {
        Request::ServerCreateDriveRequest(r) => &r.device_io_request,
        Request::ServerDriveQueryInformationRequest(r) => &r.device_io_request,
        Request::DeviceCloseRequest(r) => &r.device_io_request,
        Request::ServerDriveQueryDirectoryRequest(r) => &r.device_io_request,
        Request::ServerDriveNotifyChangeDirectoryRequest(r) => &r.device_io_request,
        Request::ServerDriveQueryVolumeInformationRequest(r) => &r.device_io_request,
        Request::DeviceControlRequest(r) => &r.header,
        Request::DeviceReadRequest(r) => &r.device_io_request,
        Request::DeviceWriteRequest(r) => &r.device_io_request,
        Request::DeviceFlushBuffersRequest(r) => &r.device_io_request,
        Request::ServerDriveSetInformationRequest(r) => &r.device_io_request,
        Request::ServerDriveLockControlRequest(r) => &r.device_io_request,
        Request::ServerDriveQuerySecurityRequest(r) => &r.device_io_request,
        Request::ServerDriveSetSecurityRequest(r) => &r.device_io_request,
    }
}

/// The names in a server's path (`\a\b`); `None` if any could mean something else here:
/// `..`, another separator, a stream, a Windows device, or a name Windows would shorten.
fn parts(path: &str) -> Option<Vec<&str>> {
    if path.len() > MAX_PATH {
        return None;
    }
    path.split('\\')
        .filter(|p| !p.is_empty())
        .map(|p| name_ok(p).then_some(p))
        .collect()
}

fn name_ok(name: &str) -> bool {
    let odd = |c: char| c.is_control() || "/\\:*?\"<>|".contains(c);
    if name.is_empty() || name.chars().any(odd) || name.ends_with(['.', ' ']) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    let numbered = ["COM", "LPT"].iter().any(|p| {
        stem.strip_prefix(p).is_some_and(|n| {
            n.chars().count() == 1 && n.chars().all(|c| c.is_ascii_digit() || "¹²³".contains(c))
        })
    });
    !numbered && !["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str())
}

/// Unicode's Default_Ignorable_Code_Point: some file systems skip them in names.
fn ignorable(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
        | '\u{ffa0}' | '\u{fff0}'..='\u{fff8}' | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// Whether a part of `path` is a short or mangled name (`NAME~1`: Windows, or a file server
/// behind a network mount) of something listed under another name: what would be changed through it is not what its name says.
fn short_alias(root: &Dir, path: &Path) -> bool {
    let mut at = PathBuf::from(".");
    path.components().any(|c| {
        let parent = at.clone();
        at.push(c);
        let name = c.as_os_str().to_string_lossy();
        // shortcut: a Samba server set to another mangling character is not seen through.
        let short = name.contains('~');
        let low = name.to_lowercase();
        short
            && root.symlink_metadata(&at).is_ok()
            && !root.read_dir(&parent).is_ok_and(|entries| {
                entries
                    .flatten()
                    .any(|e| e.file_name().to_string_lossy().to_lowercase() == low)
            })
    })
}

/// A folder of git, Mercurial, Sapling or Jujutsu, also as a file system could take it: any case, Windows' short name, or
/// with characters macOS ignores in names.
fn repository(path: &Path) -> bool {
    path.components().any(|c| {
        let name = plain(c.as_os_str());
        let short = ["git~", "hg~", "sl~", "jj~"].iter().any(|p| {
            name.strip_prefix(p)
                .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
        });
        short || [".git", ".hg", ".sl", ".jj"].contains(&name.as_str())
    })
}

/// A name as a file system could take it: lowercase, without the characters macOS ignores.
fn plain(name: &std::ffi::OsStr) -> String {
    name.to_string_lossy()
        .chars()
        .filter(|c| !ignorable(*c))
        .collect::<String>()
        .to_lowercase()
}

/// A file or folder called `HEAD`: with `objects` and `refs` beside it, git takes the folder
/// for a bare repository and runs what its `config` says.
fn head(path: &Path) -> bool {
    path.file_name().is_some_and(|n| plain(n) == "head")
}

/// How long another session is waited for before the request is refused.
const LOCK_WAIT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });

/// The lock of one shared folder, the same file for every session that shares it (each a
/// process of its own). `path`: the folder as approved, resolved.
// shortcut: a folder shared inside another shared one has a lock of its own; lock the outer
// ones too if sessions ever share nested folders at once.
fn lock_file(path: &str) -> Option<PathBuf> {
    let hash = Sha256::digest(path.to_lowercase());
    let name: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
    Some(lock_dir()?.join(format!("mugs-shared-folder-{name}.lock")))
}

/// A folder of this user alone: never a `/tmp` shared with others.
fn lock_dir() -> Option<PathBuf> {
    // `temp_dir` is per user on Windows and macOS.
    if cfg!(any(windows, target_os = "macos")) {
        return Some(std::env::temp_dir());
    }
    let run = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    run.filter(|d| d.is_absolute()).or_else(|| {
        let home = std::env::home_dir().filter(|d| d.is_absolute())?;
        let cache = home.join(".cache");
        let _ = std::fs::create_dir_all(&cache);
        Some(cache)
    })
}

/// `stop`: asked while waiting, the request is refused then.
fn wait_lock(
    path: &Path,
    limit: Duration,
    stop: &dyn Fn() -> bool,
) -> Status<Option<std::fs::File>> {
    let mut options = std::fs::OpenOptions::new();
    // Read too: Windows does not lock a file open only for appending.
    options.read(true).append(true).create(true);
    let Ok(file) = options.open(path) else {
        return Ok(None);
    };
    let until = std::time::Instant::now() + limit;
    loop {
        if stop() {
            return Err(NtStatus::ACCESS_DENIED);
        }
        match file.try_lock() {
            Ok(()) if stop() => return Err(NtStatus::ACCESS_DENIED),
            Ok(()) => return Ok(Some(file)),
            Err(std::fs::TryLockError::Error(_)) => return Ok(None),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::WouldBlock) => return Err(NtStatus::ACCESS_DENIED),
        }
    }
}

/// What of `path` is below `from` (empty: the same). `any_case`: as Windows compares names.
fn below(path: &Path, from: &Path, any_case: bool) -> Option<PathBuf> {
    let lower = |c: std::path::Component| c.as_os_str().to_string_lossy().to_lowercase();
    let mut rest = path.components();
    for part in from.components() {
        let own = rest.next()?;
        if own != part && !(any_case && lower(own) == lower(part)) {
            return None;
        }
    }
    Some(rest.as_path().to_path_buf())
}

/// Marks a file whose contents come from the server, as for other files from one
/// (`rdp_files`): SmartScreen and Gatekeeper then ask. Best effort: a volume without
/// alternate streams or attributes still gets the file. Nothing to do on Linux.
/// `false`: the file is no longer at `path`.
fn mark(root: &Dir, path: &Path, file: &File) -> bool {
    #[cfg(windows)]
    {
        let _ = file;
        // By path: not when another session has renamed the file (it would make a new one).
        if root.symlink_metadata(path).is_err() {
            return false;
        }
        // `.\`: a one-letter name before a colon would read as a drive.
        let mut zone = Path::new(".").join(path).into_os_string();
        zone.push(":Zone.Identifier");
        let _ = root.write(zone, b"[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (root, path);
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_secs());
        let _ = rustix::fs::fsetxattr(
            file,
            "com.apple.quarantine",
            format!("0081;{secs:x};Mugs;").as_bytes(),
            rustix::fs::XattrFlags::empty(),
        );
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = (root, path, file);
    true
}

/// Whether `path`, or a folder above it up to the shared one, is a bare repository.
fn in_bare_repository(root: &Dir, path: &Path) -> bool {
    path.ancestors().any(|a| {
        ["HEAD", "objects", "refs"]
            .iter()
            .all(|n| root.symlink_metadata(a.join(n)).is_ok())
    })
}

/// Lowercase, with the DOS wildcards Windows sends written as the usual ones.
fn folded(s: &str) -> Vec<char> {
    s.chars()
        .map(|c| match c {
            '<' => '*',
            '>' => '?',
            '"' => '.',
            c => c.to_lowercase().next().unwrap_or(c),
        })
        .collect()
}

/// Whether `name` fits `pattern` (already [`folded`]), without regard to case.
fn matches(p: &[char], name: &str) -> bool {
    let n = folded(name);
    let (mut i, mut j, mut star) = (0, 0, None);
    while j < n.len() {
        if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            (i, j) = (i + 1, j + 1);
        } else if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if let Some((si, sj)) = star {
            (i, j) = (si + 1, sj + 1);
            star = Some((si, sj + 1));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

fn status(e: std::io::Error) -> NtStatus {
    match e.kind() {
        ErrorKind::NotFound => NtStatus::NO_SUCH_FILE,
        ErrorKind::AlreadyExists => NtStatus::OBJECT_NAME_COLLISION,
        ErrorKind::DirectoryNotEmpty => NtStatus::DIRECTORY_NOT_EMPTY,
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => NtStatus::DISK_FULL,
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => NtStatus::ACCESS_DENIED,
        _ => NtStatus::UNSUCCESSFUL,
    }
}

fn filetime(time: std::io::Result<cap_std::time::SystemTime>) -> i64 {
    time.ok()
        .and_then(|t| t.into_std().duration_since(UNIX_EPOCH).ok())
        .and_then(|d| u64::try_from(d.as_nanos() / 100).ok())
        .and_then(|n| i64::try_from(n.saturating_add(EPOCH_DIFF)).ok())
        .unwrap_or(0)
}

fn from_filetime(time: i64) -> Option<SystemTime> {
    let since = u64::try_from(time).ok()?.checked_sub(EPOCH_DIFF)?;
    let nanos = u32::try_from(since % 10_000_000).ok()? * 100;
    UNIX_EPOCH.checked_add(Duration::new(since / 10_000_000, nanos))
}

/// What the server is told about a file or folder.
struct Facts {
    created: i64,
    accessed: i64,
    written: i64,
    size: i64,
    allocated: i64,
    attributes: FileAttributes,
    dir: bool,
}

fn facts(m: &Metadata, name: &str) -> Facts {
    let dir = m.is_dir();
    let mut attributes = if dir {
        FileAttributes::FILE_ATTRIBUTE_DIRECTORY
    } else {
        FileAttributes::FILE_ATTRIBUTE_ARCHIVE
    };
    if !dir && m.permissions().readonly() {
        attributes |= FileAttributes::FILE_ATTRIBUTE_READONLY;
    }
    if name.starts_with('.') && name.len() > 1 && name != ".." {
        attributes |= FileAttributes::FILE_ATTRIBUTE_HIDDEN;
    }
    let size = if dir { 0 } else { m.len() };
    Facts {
        created: filetime(m.created().or_else(|_| m.modified())),
        accessed: filetime(m.accessed()),
        written: filetime(m.modified()),
        size: i64::try_from(size).unwrap_or(i64::MAX),
        allocated: i64::try_from(size.div_ceil(CLUSTER).saturating_mul(CLUSTER))
            .unwrap_or(i64::MAX),
        attributes,
        dir,
    }
}

/// A listing is read from the disk as the server asks, one name per request: nothing is
/// collected, so a folder of any size costs the same memory.
struct Listing {
    pattern: Vec<char>,
    /// `.` and `..` not told yet, last first.
    dots: Vec<&'static str>,
    /// `None` once read to the end.
    entries: Option<cap_std::fs::ReadDir>,
}

struct Handle {
    /// Inside the folder; `.` is the folder itself.
    path: PathBuf,
    /// `None` for a folder.
    file: Option<File>,
    /// Asked for with a right to change something.
    change: bool,
    delete: bool,
    /// A listing in progress.
    listing: Option<Listing>,
    /// The download mark is set (see [`mark`]).
    marked: bool,
}

struct Folder {
    root: Arc<Dir>,
    /// Reset or removed: a long listing stops.
    dead: Arc<AtomicBool>,
    name: String,
    write: bool,
    handles: HashMap<u32, Handle>,
    next: u32,
    /// Handles open over all folders.
    open: Arc<AtomicUsize>,
    budget: Budget,
    /// The hosts file is locked.
    locked: Arc<AtomicBool>,
    lock: Option<PathBuf>,
}

impl Drop for Folder {
    fn drop(&mut self) {
        self.close_all();
    }
}

impl Folder {
    /// Closes everything; files asked to be deleted stay.
    fn close_all(&mut self) {
        self.open.fetch_sub(self.handles.len(), Ordering::AcqRel);
        self.handles.clear();
    }

    /// Nothing more is done: the hosts file was locked, or the folder reset or removed.
    fn stopped(&self) -> bool {
        self.locked.load(Ordering::Acquire) || self.dead.load(Ordering::Acquire)
    }

    /// Held between the check of a path and what is done with it: another session must not
    /// rename folders under it meanwhile. Refused when another holds it too long, or when
    /// [`Folder::stopped`]. Best effort otherwise: without the lock file the request still
    /// goes on. Never taken twice at once.
    fn changing(&self) -> Status<Option<std::fs::File>> {
        match &self.lock {
            Some(path) => wait_lock(path, LOCK_WAIT, &|| self.stopped()),
            None => Ok(None),
        }
    }

    /// Whether `path` may be created, changed or removed: the folder is shared for writing,
    /// it is not the folder itself and not in a repository, links followed.
    fn may_change(&self, path: &Path) -> Status<()> {
        if !self.write {
            return Err(NtStatus::ACCESS_DENIED);
        }
        // The longest part that exists, as the disk resolves it.
        let real = path
            .ancestors()
            .filter(|a| !a.as_os_str().is_empty())
            .find_map(|a| self.root.canonicalize(a).ok());
        let alias = short_alias(&self.root, path);
        if alias
            || path == Path::new(".")
            || repository(path)
            || in_bare_repository(&self.root, path)
            || real.is_some_and(|r| repository(&r) || in_bare_repository(&self.root, &r))
        {
            return Err(NtStatus::ACCESS_DENIED);
        }
        Ok(())
    }

    fn handle(&mut self, id: u32) -> Status<&mut Handle> {
        self.handles.get_mut(&id).ok_or(NtStatus::INVALID_HANDLE)
    }

    fn metadata(&self, handle: &Handle) -> Status<Metadata> {
        match &handle.file {
            Some(file) => file.metadata(),
            None => self.root.metadata(&handle.path),
        }
        .map_err(status)
    }

    fn create(&mut self, r: &DeviceCreateRequest) -> Status<(u32, Information)> {
        if self.open.load(Ordering::Acquire) >= MAX_OPEN {
            return Err(NtStatus::INSUFFICIENT_RESOURCES);
        }
        let parts = parts(&r.path).ok_or(NtStatus::OBJECT_NAME_INVALID)?;
        let _changing = self.write.then(|| self.changing()).transpose()?;
        let path: PathBuf = if parts.is_empty() {
            ".".into()
        } else {
            parts.iter().collect()
        };
        let found = match self.root.metadata(&path) {
            Ok(m) if m.is_file() || m.is_dir() => Some(m.is_dir()),
            // A device, pipe or socket is never opened.
            Ok(_) => return Err(NtStatus::ACCESS_DENIED),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(status(e)),
        };
        let disposition = r.create_disposition;
        let folder = r
            .create_options
            .contains(CreateOptions::FILE_DIRECTORY_FILE);
        let truncate = found == Some(false)
            && [
                Disposition::FILE_SUPERSEDE,
                Disposition::FILE_OVERWRITE,
                Disposition::FILE_OVERWRITE_IF,
            ]
            .contains(&disposition);
        match (found, disposition) {
            (None, Disposition::FILE_OPEN | Disposition::FILE_OVERWRITE) => {
                return Err(NtStatus::NO_SUCH_FILE);
            }
            (Some(_), Disposition::FILE_CREATE) => return Err(NtStatus::OBJECT_NAME_COLLISION),
            (Some(false), _) if folder => return Err(NtStatus::NOT_A_DIRECTORY),
            (Some(true), _)
                if r.create_options
                    .contains(CreateOptions::FILE_NON_DIRECTORY_FILE) =>
            {
                return Err(NtStatus::FILE_IS_A_DIRECTORY);
            }
            _ => {}
        }
        let data = Access::FILE_WRITE_DATA_OR_FILE_ADD_FILE
            | Access::FILE_APPEND_DATA_OR_FILE_ADD_SUBDIRECTORY
            | Access::GENERIC_WRITE
            | Access::GENERIC_ALL;
        let others = Access::FILE_WRITE_EA
            | Access::FILE_WRITE_ATTRIBUTES
            | Access::FILE_DELETE_CHILD
            | Access::DELETE
            | Access::WRITE_DAC
            | Access::WRITE_OWNER;
        let delete = r
            .create_options
            .contains(CreateOptions::FILE_DELETE_ON_CLOSE);
        let writes = r.desired_access.intersects(data)
            || (self.write && r.desired_access.contains(Access::MAXIMUM_ALLOWED));
        let change = writes || r.desired_access.intersects(others);
        // Opening the folder itself with such rights is what Explorer does; nothing done with
        // that handle is allowed to it (see `may_change`).
        if (found.is_none() || truncate || delete || (change && found == Some(false)))
            || (change && !self.write)
        {
            if path == Path::new(".") && self.write && !delete {
            } else {
                self.may_change(&path)?;
            }
        }
        // Empty files and folders take room too: without this their number had no end.
        if found.is_none() {
            // After the match above: git only looking for one hears that there is none.
            if head(&path) {
                return Err(NtStatus::ACCESS_DENIED);
            }
            self.budget.take(CLUSTER)?;
        }
        let file = if found == Some(true) || (found.is_none() && folder) {
            if found.is_none() {
                self.root.create_dir(&path).map_err(status)?;
            }
            None
        } else {
            let mut options = OpenOptions::new();
            options
                .read(true)
                .write(truncate || found.is_none() || (writes && self.may_change(&path).is_ok()))
                .create_new(found.is_none());
            // Never wait for the other end of a pipe that took the file's place meanwhile.
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt as _;
                options.custom_flags(O_NONBLOCK);
            }
            let file = self.root.open_with(&path, &options).map_err(status)?;
            if !file.metadata().map_err(status)?.is_file() {
                return Err(NtStatus::ACCESS_DENIED);
            }
            if truncate {
                file.set_len(0).map_err(status)?;
            }
            Some(file)
        };
        // New contents: if the mark fails, the first write tries again.
        let marked = (found.is_none() || truncate)
            && file.as_ref().is_none_or(|f| mark(&self.root, &path, f));
        self.next = self.next.wrapping_add(1).max(1);
        while self.handles.contains_key(&self.next) {
            self.next = self.next.wrapping_add(1).max(1);
        }
        let handle = Handle {
            path,
            file,
            change,
            delete,
            listing: None,
            marked,
        };
        self.handles.insert(self.next, handle);
        self.open.fetch_add(1, Ordering::AcqRel);
        let information = match found {
            None => Information::FILE_CREATED,
            Some(_) if truncate => Information::FILE_OVERWRITTEN,
            Some(_) => Information::FILE_OPENED,
        };
        Ok((self.next, information))
    }

    fn close(&mut self, id: u32) -> Status<()> {
        let handle = self.handles.remove(&id).ok_or(NtStatus::INVALID_HANDLE)?;
        self.open.fetch_sub(1, Ordering::AcqRel);
        if handle.delete {
            // The handle is gone, so a delete refused here would be lost: a lock held too
            // long is gone without, as a missing lock file is.
            let _changing = match self.changing() {
                Err(e) if self.stopped() => return Err(e),
                lock => lock.unwrap_or_default(),
            };
            self.may_change(&handle.path)?;
            let dir = handle.file.is_none();
            drop(handle.file);
            if dir {
                self.root.remove_dir(&handle.path)
            } else {
                self.root.remove_file(&handle.path)
            }
            .map_err(status)?;
        }
        Ok(())
    }

    fn read(&mut self, id: u32, length: u32, offset: u64) -> Status<Vec<u8>> {
        let file = self.handle(id)?.file.as_mut();
        let file = file.ok_or(NtStatus::INVALID_PARAMETER)?;
        let length = usize::try_from(length).map_or(MAX_READ, |l| l.min(MAX_READ));
        file.seek(SeekFrom::Start(offset)).map_err(status)?;
        let mut data = Vec::new();
        (&mut *file)
            .take(length as u64)
            .read_to_end(&mut data)
            .map_err(status)?;
        Ok(data)
    }

    /// The file of a handle that may be written to now.
    fn writable(&mut self, id: u32) -> Status<&mut File> {
        let path = self.handle(id)?.path.clone();
        self.may_change(&path)?;
        let handle = self.handle(id)?;
        if !handle.change {
            return Err(NtStatus::ACCESS_DENIED);
        }
        handle.file.as_mut().ok_or(NtStatus::INVALID_PARAMETER)
    }

    /// The file is about to get the server's contents: not without the mark.
    fn mark(&mut self, id: u32) -> Status<()> {
        if self.handle(id)?.marked {
            return Ok(());
        }
        // No rename by another session between finding the file and marking it. Only Windows
        // marks by path.
        let _changing = cfg!(windows).then(|| self.changing()).transpose()?;
        let handle = self.handles.get_mut(&id).ok_or(NtStatus::INVALID_HANDLE)?;
        if let Some(file) = &handle.file {
            if !mark(&self.root, &handle.path, file) {
                return Err(NtStatus::ACCESS_DENIED);
            }
            handle.marked = true;
        }
        Ok(())
    }

    fn write_at(&mut self, id: u32, offset: u64, data: &[u8]) -> Status<u32> {
        let file = self.writable(id)?;
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or(NtStatus::INVALID_PARAMETER)?;
        // A write far past the end grows the file by the gap too.
        let size = file.metadata().map_err(status)?.len();
        // Marked first: a write refused for the mark costs nothing.
        self.mark(id)?;
        self.budget
            .take(end.saturating_sub(size).max(data.len() as u64))?;
        let file = self.handle(id)?.file.as_mut();
        let file = file.ok_or(NtStatus::INVALID_PARAMETER)?;
        file.seek(SeekFrom::Start(offset)).map_err(status)?;
        file.write_all(data).map_err(status)?;
        u32::try_from(data.len()).map_err(|_| NtStatus::INVALID_PARAMETER)
    }

    fn resize(&mut self, id: u32, size: i64) -> Status<()> {
        let size = u64::try_from(size).map_err(|_| NtStatus::INVALID_PARAMETER)?;
        let file = self.writable(id)?;
        let now = file.metadata().map_err(status)?.len();
        self.mark(id)?;
        self.budget.take(size.saturating_sub(now))?;
        let file = self.handle(id)?.file.as_mut();
        let file = file.ok_or(NtStatus::INVALID_PARAMETER)?;
        file.set_len(size).map_err(status)
    }

    fn rename(&mut self, id: u32, to: &str, replace: bool) -> Status<()> {
        let from = self.handle(id)?.path.clone();
        let parts = parts(to).filter(|p| !p.is_empty());
        let to: PathBuf = parts.ok_or(NtStatus::OBJECT_NAME_INVALID)?.iter().collect();
        let _changing = self.changing()?;
        self.may_change(&from)?;
        self.may_change(&to)?;
        if head(&to) {
            return Err(NtStatus::ACCESS_DENIED);
        }
        if !self.handle(id)?.change {
            return Err(NtStatus::ACCESS_DENIED);
        }
        // Only the case of the name changes: the "other file" is this one.
        let same = from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase();
        if !replace && !same && self.root.symlink_metadata(&to).is_ok() {
            return Err(NtStatus::OBJECT_NAME_COLLISION);
        }
        self.root.rename(&from, &self.root, &to).map_err(status)?;
        // Every handle of it, or below it: the download mark goes by path.
        for handle in self.handles.values_mut() {
            if let Some(rest) = below(&handle.path, &from, cfg!(windows)) {
                handle.path.clone_from(&to);
                // Joining nothing would add a separator.
                if !rest.as_os_str().is_empty() {
                    handle.path.push(rest);
                }
            }
        }
        Ok(())
    }

    fn set(&mut self, id: u32, what: &FileInformationClass) -> Status<()> {
        let handle = self.handle(id)?;
        let (path, change) = (handle.path.clone(), handle.change);
        // Every change of information is a change.
        if !self.write || !change {
            return Err(NtStatus::ACCESS_DENIED);
        }
        match what {
            FileInformationClass::Basic(b) => {
                if path != Path::new(".") {
                    self.may_change(&path)?;
                }
                // shortcut: only the time of writing is kept (copying files sets it), of a
                // file open for writing; add the others if a program on a server needs them.
                if let Some(time) = from_filetime(b.last_write_time)
                    && let Some(file) = &self.handle(id)?.file
                {
                    let file = file.try_clone().map_err(status)?.into_std();
                    let _ = file.set_modified(time);
                }
                Ok(())
            }
            FileInformationClass::EndOfFile(e) => self.resize(id, e.end_of_file),
            FileInformationClass::Allocation(a) => {
                let size = self.writable(id)?.metadata().map_err(status)?.len();
                // Room is not reserved ahead; only a smaller size cuts the file.
                match u64::try_from(a.allocation_size) {
                    Ok(n) if n < size => self.resize(id, a.allocation_size),
                    _ => Ok(()),
                }
            }
            FileInformationClass::Disposition(d) => {
                let delete = d.delete_pending != 0;
                if delete {
                    self.may_change(&path)?;
                    if self.root.metadata(&path).map_err(status)?.is_dir()
                        && self.root.read_dir(&path).map_err(status)?.next().is_some()
                    {
                        return Err(NtStatus::DIRECTORY_NOT_EMPTY);
                    }
                }
                self.handle(id)?.delete = delete;
                Ok(())
            }
            FileInformationClass::Rename(r) => {
                self.rename(id, &r.file_name, r.replace_if_exists == Boolean::True)
            }
            _ => Err(NtStatus::NOT_SUPPORTED),
        }
    }

    fn information(&mut self, id: u32, class: &Level) -> Status<FileInformationClass> {
        let handle = self.handles.get(&id).ok_or(NtStatus::INVALID_HANDLE)?;
        let name = handle.path.file_name().unwrap_or_default();
        let f = facts(&self.metadata(handle)?, &name.to_string_lossy());
        Ok(match *class {
            Level::FILE_BASIC_INFORMATION => FileInformationClass::Basic(FileBasicInformation {
                creation_time: f.created,
                last_access_time: f.accessed,
                last_write_time: f.written,
                change_time: f.written,
                file_attributes: f.attributes,
            }),
            Level::FILE_STANDARD_INFORMATION => {
                FileInformationClass::Standard(FileStandardInformation {
                    allocation_size: f.allocated,
                    end_of_file: f.size,
                    number_of_links: 1,
                    delete_pending: if handle.delete {
                        Boolean::True
                    } else {
                        Boolean::False
                    },
                    directory: if f.dir { Boolean::True } else { Boolean::False },
                })
            }
            Level::FILE_ATTRIBUTE_TAG_INFORMATION => {
                FileInformationClass::AttributeTag(FileAttributeTagInformation {
                    file_attributes: f.attributes,
                    reparse_tag: 0,
                })
            }
            _ => return Err(NtStatus::NOT_SUPPORTED),
        })
    }

    /// The names of `dir` that may be shown and match, in reverse order.
    fn list(&self, dir: &Path, pattern: &str) -> Status<Listing> {
        if pattern.len() > MAX_PATTERN {
            return Err(NtStatus::OBJECT_NAME_INVALID);
        }
        Ok(Listing {
            pattern: folded(pattern),
            dots: if pattern == "*" {
                vec!["..", "."]
            } else {
                Vec::new()
            },
            entries: Some(self.root.read_dir(dir).map_err(status)?),
        })
    }

    /// The next name to tell, with what is known about it.
    fn next_listed(&self, dir: &Path, listing: &mut Listing) -> Status<Option<(String, Metadata)>> {
        // `..` is told as the folder itself: nothing outside is looked at.
        if let Some(dot) = listing.dots.pop() {
            return Ok(Some((dot.into(), self.root.metadata(dir).map_err(status)?)));
        }
        let Some(entries) = &mut listing.entries else {
            return Ok(None);
        };
        for entry in entries {
            if self.dead.load(Ordering::Acquire) {
                return Err(NtStatus::CANCELLED);
            }
            let Ok(name) = entry.map_err(status)?.file_name().into_string() else {
                continue;
            };
            if !name_ok(&name) || !matches(&listing.pattern, &name) {
                continue;
            }
            // Links are followed here: one leading out of the folder has no metadata.
            let Ok(m) = self.root.metadata(dir.join(&name)) else {
                continue;
            };
            if m.is_file() || m.is_dir() {
                return Ok(Some((name, m)));
            }
        }
        listing.entries = None;
        Ok(None)
    }

    fn entry(
        &mut self,
        id: u32,
        class: &Level,
        query: Option<&str>,
    ) -> Status<FileInformationClass> {
        let dir = self.handle(id)?.path.clone();
        let new = query.is_some();
        if let Some(query) = query {
            if query.len() > MAX_PATH {
                return Err(NtStatus::OBJECT_NAME_INVALID);
            }
            // Only the last part says what to list; the folder is the one that was opened.
            let pattern = query.rsplit('\\').next().filter(|p| !p.is_empty());
            // A new listing replaces the old one; the other handles keep theirs.
            self.handle(id)?.listing = None;
            let listing = self.list(&dir, pattern.unwrap_or("*"))?;
            self.handle(id)?.listing = Some(listing);
        }
        let mut listing = self.handle(id)?.listing.take();
        let next = match &mut listing {
            Some(listing) => self.next_listed(&dir, listing),
            None => Ok(None),
        };
        self.handle(id)?.listing = listing;
        let Some((name, m)) = next? else {
            return Err(if new {
                NtStatus::NO_SUCH_FILE
            } else {
                NtStatus::NO_MORE_FILES
            });
        };
        let f = facts(&m, &name);
        Ok(match *class {
            Level::FILE_BOTH_DIRECTORY_INFORMATION => {
                FileInformationClass::BothDirectory(FileBothDirectoryInformation::new(
                    f.created,
                    f.accessed,
                    f.written,
                    f.written,
                    f.size,
                    f.attributes,
                    name,
                ))
            }
            Level::FILE_FULL_DIRECTORY_INFORMATION => {
                FileInformationClass::FullDirectory(FileFullDirectoryInformation::new(
                    f.created,
                    f.accessed,
                    f.written,
                    f.written,
                    f.size,
                    f.attributes,
                    name,
                ))
            }
            Level::FILE_DIRECTORY_INFORMATION => {
                FileInformationClass::Directory(FileDirectoryInformation::new(
                    f.created,
                    f.accessed,
                    f.written,
                    f.written,
                    f.size,
                    f.attributes,
                    name,
                ))
            }
            Level::FILE_NAMES_INFORMATION => {
                FileInformationClass::Names(FileNamesInformation::new(name))
            }
            _ => return Err(NtStatus::NOT_SUPPORTED),
        })
    }

    /// The free space told is what this session may still write.
    fn volume(&self, class: &FsLevel) -> Status<FileSystemInformationClass> {
        let clusters = |bytes: u64| i64::try_from(bytes / CLUSTER).unwrap_or(i64::MAX);
        let total = clusters(self.budget.limit);
        let free = if self.write {
            clusters(self.budget.left())
        } else {
            0
        };
        Ok(match *class {
            FsLevel::FILE_FS_VOLUME_INFORMATION => {
                FileSystemInformationClass::FileFsVolumeInformation(FileFsVolumeInformation {
                    volume_creation_time: 0,
                    volume_serial_number: 0,
                    supports_objects: Boolean::False,
                    volume_label: self.name.as_str().into(),
                })
            }
            FsLevel::FILE_FS_SIZE_INFORMATION => {
                FileSystemInformationClass::FileFsSizeInformation(FileFsSizeInformation {
                    total_alloc_units: total,
                    available_alloc_units: free,
                    sectors_per_alloc_unit: 8,
                    bytes_per_sector: 512,
                })
            }
            FsLevel::FILE_FS_FULL_SIZE_INFORMATION => {
                FileSystemInformationClass::FileFsFullSizeInformation(FileFsFullSizeInformation {
                    total_alloc_units: total,
                    caller_available_alloc_units: free,
                    actual_available_alloc_units: free,
                    sectors_per_alloc_unit: 8,
                    bytes_per_sector: 512,
                })
            }
            FsLevel::FILE_FS_ATTRIBUTE_INFORMATION => {
                let mut attributes = FileSystemAttributes::FILE_CASE_PRESERVED_NAMES
                    | FileSystemAttributes::FILE_UNICODE_ON_DISK;
                if !self.write {
                    attributes |= FileSystemAttributes::FILE_READ_ONLY_VOLUME;
                }
                FileSystemInformationClass::FileFsAttributeInformation(FileFsAttributeInformation {
                    file_system_attributes: attributes,
                    max_component_name_len: 255,
                    file_system_name: "FAT32".into(),
                })
            }
            FsLevel::FILE_FS_DEVICE_INFORMATION => {
                FileSystemInformationClass::FileFsDeviceInformation(FileFsDeviceInformation {
                    device_type: 7, // FILE_DEVICE_DISK
                    characteristics: Characteristics::empty(),
                })
            }
            _ => return Err(NtStatus::NOT_SUPPORTED),
        })
    }

    /// One request, always with one answer.
    fn answer(&mut self, request: Request, locked: bool) -> RdpdrPdu {
        let io = header(&request).clone();
        let id = io.file_id;
        if locked {
            // Closing is what the server should do; it is told it worked.
            let status = if io.major_function == MajorFunction::Close {
                NtStatus::SUCCESS
            } else {
                NtStatus::ACCESS_DENIED
            };
            return refused(io, status);
        }
        let ok = |io| DeviceIoResponse::new(io, NtStatus::SUCCESS);
        let answer = match &request {
            Request::ServerCreateDriveRequest(r) => self.create(r).map(|(file_id, information)| {
                RdpdrPdu::DeviceCreateResponse(DeviceCreateResponse {
                    device_io_reply: ok(io.clone()),
                    file_id,
                    information,
                })
            }),
            Request::DeviceCloseRequest(_) => self.close(id).map(|()| {
                RdpdrPdu::DeviceCloseResponse(DeviceCloseResponse {
                    device_io_response: ok(io.clone()),
                })
            }),
            Request::DeviceReadRequest(r) => self.read(id, r.length, r.offset).map(|read_data| {
                RdpdrPdu::DeviceReadResponse(DeviceReadResponse {
                    device_io_reply: ok(io.clone()),
                    read_data,
                })
            }),
            Request::DeviceWriteRequest(r) => {
                self.write_at(id, r.offset, &r.write_data).map(|length| {
                    RdpdrPdu::DeviceWriteResponse(DeviceWriteResponse {
                        device_io_reply: ok(io.clone()),
                        length,
                    })
                })
            }
            Request::DeviceFlushBuffersRequest(_) => self.handle(id).map(|h| {
                let status = match &mut h.file {
                    Some(f) if h.change => f.sync_data().err().map(status),
                    _ => None,
                };
                RdpdrPdu::DeviceFlushBuffersResponse(DeviceFlushBuffersResponse {
                    device_io_response: DeviceIoResponse::new(
                        io.clone(),
                        status.unwrap_or(NtStatus::SUCCESS),
                    ),
                })
            }),
            Request::ServerDriveQueryInformationRequest(r) => {
                self.information(id, &r.file_info_class_lvl).map(|info| {
                    RdpdrPdu::ClientDriveQueryInformationResponse(
                        ClientDriveQueryInformationResponse {
                            device_io_response: ok(io.clone()),
                            buffer: Some(info),
                        },
                    )
                })
            }
            Request::ServerDriveSetInformationRequest(r) => {
                let done = self.set(id, &r.set_buffer).err();
                ClientDriveSetInformationResponse::new(r, done.unwrap_or(NtStatus::SUCCESS))
                    .map(RdpdrPdu::ClientDriveSetInformationResponse)
                    .map_err(|_| NtStatus::UNSUCCESSFUL)
            }
            Request::ServerDriveQueryDirectoryRequest(r) => {
                let query = (r.initial_query != 0).then_some(r.path.as_str());
                self.entry(id, &r.file_info_class_lvl, query).map(|entry| {
                    RdpdrPdu::ClientDriveQueryDirectoryResponse(ClientDriveQueryDirectoryResponse {
                        device_io_reply: ok(io.clone()),
                        buffer: Some(entry),
                    })
                })
            }
            Request::ServerDriveQueryVolumeInformationRequest(r) => {
                self.volume(&r.fs_info_class_lvl).map(|info| {
                    RdpdrPdu::ClientDriveQueryVolumeInformationResponse(
                        ClientDriveQueryVolumeInformationResponse::new(
                            io.clone(),
                            NtStatus::SUCCESS,
                            Some(info),
                        ),
                    )
                })
            }
            // No watching, locks, rights or control codes (links are made with those).
            _ => Err(NtStatus::NOT_SUPPORTED),
        };
        answer.unwrap_or_else(|status| refused(io, status))
    }
}

/// `O_NONBLOCK`, which std does not name.
#[cfg(any(target_os = "linux", target_os = "android"))]
const O_NONBLOCK: i32 = 0o4000;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
const O_NONBLOCK: i32 = 0x0004;

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_rdpdr::pdu::efs::{
        DeviceCloseRequest, DeviceReadRequest, FileAttributes as Attributes,
        FileDispositionInformation, FileEndOfFileInformation, FileRenameInformation, SharedAccess,
    };

    const READ: u32 = 0x8000_0000; // GENERIC_READ
    const WRITE: u32 = 0x4000_0000 | 0x0001_0000; // GENERIC_WRITE | DELETE

    fn io(file_id: u32, major: MajorFunction) -> DeviceIoRequest {
        DeviceIoRequest {
            device_id: FIRST_DEVICE,
            file_id,
            completion_id: 1,
            major_function: major,
            minor_function: MinorFunction::from(0),
        }
    }

    fn request(path: &str, access: u32, disposition: Disposition) -> DeviceCreateRequest {
        DeviceCreateRequest {
            device_io_request: io(0, MajorFunction::Create),
            desired_access: Access::from_bits_retain(access),
            allocation_size: 0,
            file_attributes: Attributes::empty(),
            shared_access: SharedAccess::empty(),
            create_disposition: disposition,
            create_options: CreateOptions::empty(),
            path: path.into(),
        }
    }

    fn budget(limit: u64) -> Budget {
        Budget {
            written: Arc::default(),
            limit,
            queued: Arc::default(),
        }
    }

    /// `dir/share` with a file, a folder and a repository; `dir/outside.txt` beside it.
    fn folder(write: bool, limit: u64) -> (tempfile::TempDir, Folder, SharedFolder) {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        std::fs::create_dir_all(share.join("sub")).unwrap();
        std::fs::create_dir(share.join(".git")).unwrap();
        std::fs::write(share.join(".git/config"), "config").unwrap();
        std::fs::write(share.join("a.txt"), "hello").unwrap();
        std::fs::write(dir.path().join("outside.txt"), "secret").unwrap();
        let shared = SharedFolder {
            name: "share".into(),
            // Resolved, as the app sends it (on macOS the temporary folder is behind a link).
            path: share.canonicalize().unwrap().to_str().unwrap().into(),
            write,
        };
        let folder = Folder {
            root: open_roots(std::slice::from_ref(&shared))[0].dir.clone(),
            dead: Arc::default(),
            name: shared.name.clone(),
            write,
            handles: HashMap::new(),
            next: 0,
            open: Arc::default(),
            budget: budget(limit),
            locked: Arc::default(),
            lock: Some(dir.path().join("lock")),
        };
        (dir, folder, shared)
    }

    fn open(f: &mut Folder, path: &str, access: u32, disposition: Disposition) -> Status<u32> {
        f.create(&request(path, access, disposition))
            .map(|(id, _)| id)
    }

    fn read(f: &mut Folder, path: &str) -> Status<Vec<u8>> {
        let id = open(f, path, READ, Disposition::FILE_OPEN)?;
        f.read(id, u32::MAX, 0)
    }

    fn rename(f: &mut Folder, id: u32, to: &str) -> Status<()> {
        let to = FileRenameInformation {
            replace_if_exists: Boolean::True,
            file_name: to.into(),
        };
        f.set(id, &FileInformationClass::Rename(to))
    }

    fn delete(f: &mut Folder, id: u32) -> Status<()> {
        let yes = FileDispositionInformation { delete_pending: 1 };
        f.set(id, &FileInformationClass::Disposition(yes))
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn what_the_server_writes_is_quarantined() {
        let (dir, mut f, _) = folder(true, 1 << 20);
        open(&mut f, r"\new.command", WRITE, Disposition::FILE_CREATE).unwrap();
        let mut value = [0u8; 64];
        let made = dir.path().join("share/new.command");
        rustix::fs::getxattr(made, "com.apple.quarantine", &mut value).unwrap();
    }

    #[test]
    fn names_that_could_mean_something_else_are_refused() {
        for path in [
            r"\..\outside.txt",
            r"\sub\..\..\outside.txt",
            r"\.",
            r"\sub/../../outside.txt",
            r"\C:\x",
            r"\a.txt:stream",
            "\\a\0b",
            r"\NUL",
            r"\sub\com1.txt",
            "\\LPT\u{b9}",
            r"\CON .x",
            r"\a.",
            r"\a ",
            r"\a*",
        ] {
            assert!(parts(path).is_none(), "{path:?}");
        }
        assert_eq!(parts(r"\sub\a b.txt").unwrap(), ["sub", "a b.txt"]);
        assert_eq!(parts(r"\console\com10").unwrap().len(), 2);
        assert!(parts("").unwrap().is_empty() && parts(r"\").unwrap().is_empty());
        for path in [
            ".git",
            "a/.GIT/x",
            "GIT~1",
            ".g\u{200c}it",
            ".hg/hgrc",
            "hg~2",
        ] {
            assert!(repository(Path::new(path)), "{path}");
        }
        // `a.git` is no repository by its name: a bare one is told by what it holds.
        assert!(!repository(Path::new("a.git/x.github/.gitignore")));
    }

    #[test]
    fn a_bare_repository_is_not_made_nor_changed() {
        let (dir, mut f, _) = folder(true, 1 << 20);
        let share = dir.path().join("share");
        for path in [r"\HEAD", r"\sub\head", "\\sub\\HE\u{200c}AD"] {
            assert_eq!(
                open(&mut f, path, WRITE, Disposition::FILE_CREATE),
                Err(NtStatus::ACCESS_DENIED),
                "{path:?}"
            );
        }
        assert_eq!(read(&mut f, r"\HEAD"), Err(NtStatus::NO_SUCH_FILE));
        let id = open(&mut f, r"\a.txt", WRITE, Disposition::FILE_OPEN).unwrap();
        assert_eq!(
            rename(&mut f, id, r"\sub\Head"),
            Err(NtStatus::ACCESS_DENIED)
        );
        f.close(id).unwrap();

        let bare = share.join("sub/a.git");
        for made in ["objects", "refs", "hooks"] {
            std::fs::create_dir_all(bare.join(made)).unwrap();
        }
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main").unwrap();
        std::fs::write(bare.join("config"), "config").unwrap();
        for path in [r"\sub\a.git\config", r"\sub\a.git\hooks\post-update"] {
            assert_eq!(
                open(&mut f, path, WRITE, Disposition::FILE_OVERWRITE_IF),
                Err(NtStatus::ACCESS_DENIED),
                "{path}"
            );
        }
        assert_eq!(read(&mut f, r"\sub\a.git\config").unwrap(), b"config");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("sub/a.git/hooks", share.join("hooks")).unwrap();
            let into = open(&mut f, r"\hooks\x", WRITE, Disposition::FILE_CREATE);
            assert_eq!(into, Err(NtStatus::ACCESS_DENIED));
        }
        // The folders around it are as before.
        open(&mut f, r"\sub\beside", WRITE, Disposition::FILE_CREATE).unwrap();

        // The shared folder itself being one, nothing in it changes.
        std::fs::write(share.join("HEAD"), "x").unwrap();
        std::fs::create_dir(share.join("objects")).unwrap();
        std::fs::create_dir(share.join("refs")).unwrap();
        for path in [r"\new", r"\config", r"\sub\new"] {
            assert_eq!(
                open(&mut f, path, WRITE, Disposition::FILE_OVERWRITE_IF),
                Err(NtStatus::ACCESS_DENIED),
                "{path}"
            );
        }
    }

    #[test]
    fn nothing_outside_the_folder_is_reached() {
        let (dir, mut f, _) = folder(true, 1 << 20);
        assert_eq!(read(&mut f, r"\a.txt").unwrap(), b"hello");
        assert_eq!(
            read(&mut f, r"\..\outside.txt"),
            Err(NtStatus::OBJECT_NAME_INVALID)
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let share = dir.path().join("share");
            symlink(dir.path().join("outside.txt"), share.join("abs")).unwrap();
            symlink("../outside.txt", share.join("rel")).unwrap();
            symlink("..", share.join("up")).unwrap();
            symlink("../new.txt", share.join("dangling")).unwrap();
            symlink(".git", share.join("link")).unwrap();
            for path in [r"\abs", r"\rel", r"\up\outside.txt"] {
                assert!(read(&mut f, path).is_err(), "{path}");
                for d in [Disposition::FILE_OPEN_IF, Disposition::FILE_OVERWRITE_IF] {
                    assert!(open(&mut f, path, WRITE, d).is_err(), "{path}");
                }
            }
            assert!(open(&mut f, r"\dangling", WRITE, Disposition::FILE_OPEN_IF).is_err());
            assert!(!dir.path().join("new.txt").exists());
            // Into the repository through a link of the folder itself.
            let config = open(&mut f, r"\link\config", WRITE, Disposition::FILE_OPEN);
            let written = config.and_then(|id| f.write_at(id, 0, b"x"));
            assert_eq!(written, Err(NtStatus::ACCESS_DENIED));
            let listed = names(&f, "*");
            assert!(listed.contains(&"a.txt".to_string()));
            assert!(!listed.iter().any(|n| ["abs", "rel", "up"].contains(&&**n)));

            // A pipe is refused without waiting for its other end.
            let made = std::process::Command::new("mkfifo")
                .arg(share.join("pipe"))
                .status()
                .unwrap();
            assert!(made.success());
            assert_eq!(read(&mut f, r"\pipe"), Err(NtStatus::ACCESS_DENIED));
        }
        assert_eq!(
            std::fs::read(dir.path().join("outside.txt")).unwrap(),
            b"secret"
        );
    }

    #[test]
    fn a_folder_for_reading_is_not_changed() {
        let (dir, mut f, _) = folder(false, 1 << 20);
        for d in [
            Disposition::FILE_CREATE,
            Disposition::FILE_OPEN_IF,
            Disposition::FILE_OVERWRITE_IF,
        ] {
            assert!(open(&mut f, r"\new", READ, d).is_err());
        }
        assert!(open(&mut f, r"\a.txt", READ, Disposition::FILE_OVERWRITE).is_err());
        assert!(open(&mut f, r"\a.txt", WRITE, Disposition::FILE_OPEN).is_err());
        let id = open(&mut f, r"\a.txt", READ, Disposition::FILE_OPEN).unwrap();
        assert_eq!(f.write_at(id, 0, b"x"), Err(NtStatus::ACCESS_DENIED));
        assert!(delete(&mut f, id).is_err() && rename(&mut f, id, r"\b").is_err());
        assert!(f.resize(id, 0).is_err());
        f.close(id).unwrap();
        let share = dir.path().join("share");
        assert_eq!(std::fs::read(share.join("a.txt")).unwrap(), b"hello");
        assert_eq!(std::fs::read_dir(share).unwrap().count(), 3);
    }

    #[test]
    fn writing_works_but_not_in_a_repository_nor_on_the_folder_itself() {
        let (dir, mut f, _) = folder(true, 1 << 20);
        let share = dir.path().join("share");
        let id = open(&mut f, r"\sub\new", WRITE, Disposition::FILE_CREATE).unwrap();
        assert_eq!(f.write_at(id, 0, b"data"), Ok(4));
        rename(&mut f, id, r"\sub\moved").unwrap();
        for to in [r"\.git\hooks", r"\sub\.GIT", r"\..\x"] {
            assert!(rename(&mut f, id, to).is_err(), "{to}");
        }
        delete(&mut f, id).unwrap();
        f.close(id).unwrap();
        assert!(!share.join("sub/moved").exists());
        for path in [r"\.git\new", r"\.git\config", r"\.hg"] {
            assert_eq!(
                open(&mut f, path, WRITE, Disposition::FILE_OVERWRITE_IF),
                Err(NtStatus::ACCESS_DENIED),
                "{path}"
            );
        }
        assert_eq!(read(&mut f, r"\.git\config").unwrap(), b"config");
        let root = open(&mut f, "", WRITE, Disposition::FILE_OPEN).unwrap();
        assert!(delete(&mut f, root).is_err() && rename(&mut f, root, r"\x").is_err());
    }

    #[test]
    fn written_bytes_and_open_files_are_limited() {
        let (_dir, mut f, _) = folder(true, CLUSTER + 10);
        let id = open(&mut f, r"\new", WRITE, Disposition::FILE_CREATE).unwrap();
        assert_eq!(f.write_at(id, 0, b"12345678"), Ok(8));
        assert_eq!(f.write_at(id, 0, b"123"), Err(NtStatus::DISK_FULL));
        assert_eq!(f.write_at(id, 1 << 40, b"1"), Err(NtStatus::DISK_FULL));
        assert_eq!(
            f.write_at(id, u64::MAX, b"1"),
            Err(NtStatus::INVALID_PARAMETER)
        );
        let big = FileEndOfFileInformation {
            end_of_file: 1 << 40,
        };
        assert_eq!(
            f.set(id, &FileInformationClass::EndOfFile(big)),
            Err(NtStatus::DISK_FULL)
        );
        for _ in f.handles.len()..MAX_OPEN {
            open(&mut f, r"\a.txt", READ, Disposition::FILE_OPEN).unwrap();
        }
        assert_eq!(
            open(&mut f, r"\a.txt", READ, Disposition::FILE_OPEN),
            Err(NtStatus::INSUFFICIENT_RESOURCES)
        );
        f.close(id).unwrap();
        // Empty files are not free.
        assert_eq!(
            open(&mut f, r"\empty", WRITE, Disposition::FILE_CREATE),
            Err(NtStatus::DISK_FULL)
        );
        open(&mut f, r"\a.txt", READ, Disposition::FILE_OPEN).unwrap();
    }

    #[test]
    fn a_link_in_the_folders_place_is_not_followed() {
        let (dir, _, mut shared) = folder(false, 0);
        let sub = dir.path().join("share/sub").canonicalize().unwrap();
        std::fs::write(sub.join("in"), "mine").unwrap();
        shared.path = sub.to_str().unwrap().into();
        let roots = open_roots(std::slice::from_ref(&shared));
        let locked = Arc::default();
        let mut drives = Drives::new(&roots, Arc::default(), locked, budget(0)).unwrap();
        #[cfg(unix)]
        {
            let other = dir.path().join("other");
            std::fs::create_dir(&other).unwrap();
            std::fs::write(other.join("in"), "secret").unwrap();
            std::fs::rename(&sub, dir.path().join("moved")).unwrap();
            std::os::unix::fs::symlink(&other, &sub).unwrap();
            // Another connection opens the channel anew: still the folder opened first.
            drives.reset();
            assert_eq!(drives.folders[0].dir.read_to_string("in").unwrap(), "mine");
            // Through the link from the start it is not shared at all.
            assert!(open_roots(std::slice::from_ref(&shared)).is_empty());
        }
        drives.reset();
    }

    #[test]
    fn short_names_and_ignored_characters_are_seen_through() {
        let (dir, f, _) = folder(true, 0);
        std::fs::write(dir.path().join("share/long~1"), "x").unwrap();
        assert!(!short_alias(&f.root, Path::new("long~1")));
        assert!(!short_alias(&f.root, Path::new("new~1")));
        for path in [
            r".sl",
            ".JJ",
            "sl~1",
            ".g\u{ad}it",
            ".git\u{2060}",
            ".h\u{e0001}g",
        ] {
            assert!(repository(Path::new(path)), "{path:?}");
        }
    }

    #[test]
    fn every_request_is_answered_and_locking_closes_the_files() {
        let (_dir, _, shared) = folder(true, 0);
        let locked = Arc::new(AtomicBool::new(false));
        let roots = open_roots(&[shared]);
        let lock = Arc::clone(&locked);
        let drives = Drives::new(&roots, Arc::default(), lock, budget(100)).unwrap();
        let answers = |n: usize| {
            let mut out = Vec::new();
            for _ in 0..500 {
                out.extend(drives.take());
                if out.len() >= n {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            out.iter()
                .map(|m| m.encode_unframed_pdu().unwrap())
                .collect::<Vec<_>>()
        };
        // DR_DEVICE_IOCOMPLETION: header, device, completion, status.
        let status = |pdu: &[u8]| u32::from_le_bytes(pdu[12..16].try_into().unwrap());
        let read = || {
            Request::DeviceReadRequest(DeviceReadRequest {
                device_io_request: io(1, MajorFunction::Read),
                length: 5,
                offset: 0,
            })
        };
        drives.submit(Request::ServerCreateDriveRequest(request(
            r"\a.txt",
            READ,
            Disposition::FILE_OPEN,
        )));
        drives.submit(read());
        let got = answers(2);
        assert_eq!((status(&got[0]), status(&got[1])), (0, 0));
        assert!(got[1].ends_with(b"hello"));

        // Locked, then unlocked: the handle stays closed.
        locked.store(true, Ordering::Release);
        drives.lock();
        drives.submit(read());
        assert_eq!(status(&answers(1)[0]), u32::from(NtStatus::ACCESS_DENIED));
        locked.store(false, Ordering::Release);
        drives.submit(read());
        assert_eq!(status(&answers(1)[0]), u32::from(NtStatus::INVALID_HANDLE));

        // More than the queue holds (nothing is taken meanwhile): each gets an answer, and
        // closing is not refused.
        for _ in 0..MAX_QUEUED + 3 {
            drives.submit(read());
        }
        drives.submit(Request::DeviceCloseRequest(DeviceCloseRequest {
            device_io_request: io(1, MajorFunction::Close),
        }));
        let got = answers(MAX_QUEUED + 4);
        assert_eq!(got.len(), MAX_QUEUED + 4);
        let over = u32::from(NtStatus::INSUFFICIENT_RESOURCES);
        assert_eq!(got.iter().filter(|p| status(p) == over).count(), 3);

        // A write too large to reach the channel: answered from its first bytes.
        let mut piece = 0x4952_4472u32.to_le_bytes().to_vec();
        for word in [FIRST_DEVICE, 1, 7, 4, 0] {
            piece.extend(word.to_le_bytes());
        }
        drives.refuser().refuse(&piece);
        assert_eq!(status(&answers(1)[0]), over);
    }

    /// As a file server's mangled name: another name for the same file, not listed as such.
    /// Every name of a listing of the shared folder itself.
    fn names(f: &Folder, pattern: &str) -> Vec<String> {
        let mut listing = f.list(Path::new("."), pattern).unwrap();
        std::iter::from_fn(|| f.next_listed(Path::new("."), &mut listing).unwrap())
            .map(|(name, _)| name)
            .collect()
    }

    #[test]
    fn a_listing_is_read_as_it_is_asked_for() {
        let (dir, f, _) = folder(false, 0);
        for i in 0..300 {
            std::fs::write(dir.path().join(format!("share/{i}.log")), "x").unwrap();
        }
        assert_eq!(names(&f, "*.log").len(), 300);
        let all = names(&f, "*");
        assert_eq!(all[..2], [".", ".."]);
        assert!(all.len() >= 302);
        assert!(names(&f, "none.*").is_empty());
    }

    #[test]
    fn a_tilde_name_that_is_listed_as_written_is_no_alias() {
        let (dir, f, _) = folder(true, 0);
        std::fs::write(dir.path().join("share/a~b"), "x").unwrap();
        assert!(!short_alias(&f.root, Path::new("a~b")));
    }

    #[test]
    fn an_old_file_is_marked_once_the_server_changes_it() {
        let (_dir, mut f, _) = folder(true, 1 << 20);
        let id = open(&mut f, "a.txt", WRITE, Disposition::FILE_OPEN).unwrap();
        assert!(!f.handles[&id].marked, "opening alone changes nothing");
        f.write_at(id, 0, b"x").unwrap();
        assert!(f.handles[&id].marked);
        let id = open(&mut f, "a.txt", WRITE, Disposition::FILE_OPEN).unwrap();
        f.resize(id, 0).unwrap();
        assert!(f.handles[&id].marked);
    }

    #[test]
    fn a_rename_moves_the_other_handles_too() {
        let (_dir, mut f, _) = folder(true, 1 << 20);
        let other = open(&mut f, "a.txt", WRITE, Disposition::FILE_OPEN).unwrap();
        let id = open(&mut f, "a.txt", WRITE, Disposition::FILE_OPEN).unwrap();
        rename(&mut f, id, r"\b.txt").unwrap();
        assert_eq!(f.handles[&other].path, Path::new("b.txt"));
        f.write_at(other, 0, b"x").unwrap();
    }

    #[test]
    fn another_session_does_not_rename_between_the_check_and_the_open() {
        let (_dir, mut f, _) = folder(true, 1 << 20);
        let other = f.changing().unwrap().expect("the lock file");
        let thread = std::thread::spawn(move || {
            open(&mut f, "a.txt", WRITE, Disposition::FILE_OVERWRITE).map(|_| ())
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(!thread.is_finished(), "waits for the other session");
        drop(other);
        assert_eq!(thread.join().unwrap(), Ok(()));
    }

    #[test]
    fn a_held_lock_is_waited_for_only_so_long() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let limit = Duration::from_millis(50);
        let go = || false;
        let held = wait_lock(&path, limit, &go)
            .unwrap()
            .expect("the lock file");
        assert_eq!(
            wait_lock(&path, limit, &go).unwrap_err(),
            NtStatus::ACCESS_DENIED
        );
        // Told to stop: not waited for to the end.
        let since = std::time::Instant::now();
        assert!(wait_lock(&path, Duration::from_secs(60), &|| true).is_err());
        assert!(since.elapsed() < Duration::from_secs(5));
        drop(held);
        assert!(wait_lock(&path, limit, &go).unwrap().is_some());
    }

    #[test]
    fn each_shared_folder_has_a_lock_of_its_own() {
        assert_eq!(lock_file("/a"), lock_file("/A"));
        assert_ne!(lock_file("/a"), lock_file("/b"));
    }

    #[test]
    fn a_lock_held_too_long_does_not_forget_a_delete() {
        let (dir, mut f, _) = folder(true, 1 << 20);
        let id = open(&mut f, "a.txt", WRITE, Disposition::FILE_OPEN).unwrap();
        delete(&mut f, id).unwrap();
        let _other = f.changing().unwrap().expect("the lock file");
        f.close(id).unwrap();
        assert!(!dir.path().join("share/a.txt").exists());
    }

    #[test]
    fn a_file_locked_while_waiting_for_another_session_is_not_changed() {
        let (_dir, mut f, _) = folder(true, 1 << 20);
        let locked = Arc::clone(&f.locked);
        let other = f.changing().unwrap().expect("the lock file");
        let thread = std::thread::spawn(move || {
            open(&mut f, "a.txt", WRITE, Disposition::FILE_OVERWRITE).map(|_| ())
        });
        std::thread::sleep(Duration::from_millis(200));
        locked.store(true, Ordering::Release);
        drop(other);
        assert_eq!(thread.join().unwrap(), Err(NtStatus::ACCESS_DENIED));
    }

    #[test]
    fn paths_below_a_renamed_one_are_found() {
        let below = |path, from, any| below(Path::new(path), Path::new(from), any);
        assert_eq!(below("a/b", "a", false), Some("b".into()));
        assert_eq!(below("a", "a", false), Some("".into()));
        assert_eq!(below("ab", "a", true), None);
        assert_eq!(below("Dir/x", "dir", false), None);
        assert_eq!(below("Dir/x", "dir", true), Some("x".into()));
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_cannot_be_marked_is_not_written() {
        let (_dir, mut f, _) = folder(true, 1 << 20);
        let id = open(&mut f, "a.txt", WRITE, Disposition::FILE_OPEN).unwrap();
        f.handles.get_mut(&id).unwrap().path = "gone.txt".into();
        assert_eq!(f.write_at(id, 0, b"x"), Err(NtStatus::ACCESS_DENIED));
    }
}
