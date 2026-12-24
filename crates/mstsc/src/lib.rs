//! Windows' own Remote Desktop client (mstsc) as an alternative RDP backend.
//!
//! The password never goes on a command line or into the `.rdp` file: it is stored in the
//! Windows Credential Manager as `TERMSRV/<host>` (session-only persistence), where mstsc
//! looks for it, and removed again shortly after start ([`Cleanup`]).
//! mstsc does its own server certificate checks (with its own warning dialog).

#[macro_use]
extern crate lang;

pub mod embed;
#[cfg(windows)]
pub mod files;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

pub struct Launch<'a> {
    pub host: &'a str,
    pub port: u16,
    pub username: &'a str,
    pub domain: Option<&'a str>,
    pub password: Option<&'a str>,
    pub width: u16,
    pub height: u16,
    /// Share the clipboard with the server (`redirectclipboard`).
    pub clipboard: bool,
    /// Full screen on every monitor of this computer (`use multimon`).
    pub multimon: bool,
    pub extras: Extras,
}

/// What Windows' own client (window or tab) redirects and how it draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extras {
    /// 0: play here, 1: on the server, 2: no sound (`audiomode`).
    pub sound: u8,
    /// This computer's drives on the server.
    pub drives: bool,
    /// This computer's printers on the server.
    pub printers: bool,
    /// This computer's smart cards on the server (a YubiKey's PIV card too).
    pub smart_cards: bool,
    /// Programs on the server may use a security key here (WebAuthn). Only for the window
    /// (`.rdp` file): the control in the tab has no property for it, Windows decides there.
    pub security_keys: bool,
    /// 16, 24 or 32 bits.
    pub colors: u8,
    /// RDP performance flags (wallpaper, animations, themes; see `model::RdpSpeed::flags`).
    pub performance_flags: u32,
}

impl Default for Extras {
    fn default() -> Self {
        Extras {
            sound: 0,
            drives: false,
            printers: false,
            smart_cards: false,
            security_keys: true,
            colors: 32,
            performance_flags: 0x180,
        }
    }
}

pub const fn supported() -> bool {
    cfg!(windows)
}

/// `DOMAIN\user` or `user`.
fn account(l: &Launch<'_>) -> String {
    match l.domain {
        Some(d) => format!("{d}\\{}", l.username),
        None => l.username.to_string(),
    }
}

/// The `.rdp` file (no password in it). Values are checked so nothing can inject extra lines.
pub fn rdp_file(l: &Launch<'_>) -> Result<String, String> {
    let bad = |s: &str| s.chars().any(char::is_control);
    if l.host.is_empty() || bad(l.host) || bad(l.username) || l.domain.is_some_and(bad) {
        return Err(trs!(
            "niedozwolone znaki w adresie albo nazwie użytkownika",
            "the address or user name has characters that are not allowed"
        )
        .into());
    }
    // IPv6 literals need brackets before the port.
    let host = if l.host.contains(':') {
        format!("[{}]", l.host)
    } else {
        l.host.to_string()
    };
    let prompt = if l.password.is_some() { 0 } else { 1 };
    Ok(format!(
        "full address:s:{host}:{port}\r\n\
         username:s:{user}\r\n\
         prompt for credentials:i:{prompt}\r\n\
         enablecredsspsupport:i:1\r\n\
         authentication level:i:2\r\n\
         screen mode id:i:{mode}\r\n\
         desktopwidth:i:{w}\r\n\
         desktopheight:i:{h}\r\n\
         dynamic resolution:i:1\r\n\
         redirectclipboard:i:{clip}\r\n\
         audiomode:i:{sound}\r\n\
         redirectdrives:i:{drives}\r\n\
         drivestoredirect:s:{all}\r\n\
         redirectprinters:i:{printers}\r\n\
         redirectsmartcards:i:{cards}\r\n\
         redirectwebauthn:i:{keys}\r\n\
         session bpp:i:{bpp}\r\n\
         disable wallpaper:i:{nowall}\r\n\
         disable full window drag:i:{nodrag}\r\n\
         disable menu anims:i:{noanim}\r\n\
         disable themes:i:{nothemes}\r\n\
         allow font smoothing:i:{smooth}\r\n\
         allow desktop composition:i:{compose}\r\n{multimon}",
        // It takes the monitors only in full screen (mode 2).
        mode = if l.multimon { 2 } else { 1 },
        multimon = if l.multimon {
            "use multimon:i:1\r\n"
        } else {
            ""
        },
        clip = u8::from(l.clipboard),
        sound = l.extras.sound.min(2),
        drives = u8::from(l.extras.drives),
        all = if l.extras.drives { "*" } else { "" },
        printers = u8::from(l.extras.printers),
        cards = u8::from(l.extras.smart_cards),
        keys = u8::from(l.extras.security_keys),
        bpp = if matches!(l.extras.colors, 16 | 24 | 32) {
            l.extras.colors
        } else {
            32
        },
        nowall = u8::from(l.extras.performance_flags & 0x1 != 0),
        nodrag = u8::from(l.extras.performance_flags & 0x2 != 0),
        noanim = u8::from(l.extras.performance_flags & 0x4 != 0),
        nothemes = u8::from(l.extras.performance_flags & 0x8 != 0),
        smooth = u8::from(l.extras.performance_flags & 0x80 != 0),
        compose = u8::from(l.extras.performance_flags & 0x100 != 0),
        port = l.port,
        user = account(l),
        w = l.width.clamp(200, 8192),
        h = l.height.clamp(200, 8192),
    ))
}

/// Marks credentials this program stored (the `Comment` field: `MARKER <run id>`), so
/// leftovers after a crash are recognised as ours and removed ([`forget_all`]), while those of
/// another running copy of the program are left alone. Kept from the program's earlier name;
/// a bare marker (older versions, no run id) counts as a leftover.
#[cfg_attr(not(windows), allow(dead_code))]
const MARKER: &str = "multiremotemanager";

/// Who a `TERMSRV/<host>` credential belongs to.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Owner {
    /// There is none.
    Absent,
    /// The user's own (`cmdkey`, mstsc's "Remember me"): never overwritten or deleted.
    User,
    /// Stored by this run of the program.
    Mine,
    /// Stored by another copy of the program that is still running.
    OtherRun,
    /// Stored by a run that has ended (crash) or by an older version.
    Orphan,
}

/// Reads our marker from a credential's `Comment` (`None`: no comment). Anything that is not
/// exactly our marker, optionally with a well-formed run id, is the user's. `alive` says whether
/// the run with that id still runs. The comment comes from the system store, where any program
/// of this user can write: parsed strictly.
#[cfg_attr(not(windows), allow(dead_code))]
fn owner(comment: Option<&str>, me: &str, alive: impl FnOnce(&str) -> bool) -> Owner {
    let Some(comment) = comment else {
        return Owner::User;
    };
    if comment == MARKER {
        return Owner::Orphan;
    }
    let Some(id) = comment
        .strip_prefix(MARKER)
        .and_then(|rest| rest.strip_prefix(' '))
    else {
        return Owner::User;
    };
    if !run_id_ok(id) {
        return Owner::User;
    }
    if id == me {
        Owner::Mine
    } else if alive(id) {
        Owner::OtherRun
    } else {
        Owner::Orphan
    }
}

/// `<pid>-<start time>`: digits and one dash, short.
#[cfg_attr(not(windows), allow(dead_code))]
fn run_id_ok(id: &str) -> bool {
    matches!(id.split_once('-'), Some((pid, t))
        if (1..=10).contains(&pid.len()) && (1..=24).contains(&t.len())
            && pid.bytes().chain(t.bytes()).all(|b| b.is_ascii_digit()))
}

/// This run's id, for the marker: the process id alone could be reused by a later process.
#[cfg_attr(not(windows), allow(dead_code))]
fn run_id() -> &'static str {
    static ID: LazyLock<String> = LazyLock::new(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        format!("{}-{nanos}", std::process::id())
    });
    &ID
}

/// What to do with the `TERMSRV/<host>` credential for a new session.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Use {
    /// Store ours.
    Write,
    /// Ours with the same account and password is already there.
    Share,
    /// The user's own entry (e.g. `cmdkey /generic:`): never overwritten or deleted.
    Theirs,
}

/// Which `TERMSRV/<host>` credentials this process stored: per target (lowercase, as the
/// Credential Manager ignores case) the number of sessions and a keyed hash of the account
/// and password. Two tabs to one host share ours; the last one removes it.
#[derive(Default)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Ours(HashMap<String, (usize, u64)>);

#[cfg_attr(not(windows), allow(dead_code))]
impl Ours {
    /// `secret` identifies the account and password ([`secret_id`]); `existing` asks the system
    /// whose entry is there now.
    fn acquire(
        &mut self,
        target: &str,
        secret: u64,
        existing: impl FnOnce() -> Owner,
    ) -> Result<Use, String> {
        let key = target.to_lowercase();
        if let Some((n, s)) = self.0.get_mut(&key) {
            // Overwriting would hand this password to the session still logging in.
            if *s != secret {
                return Err(trs!(
                    "Inna sesja mstsc do tego adresu jeszcze się loguje innym kontem. \
                     Spróbuj ponownie za minutę.",
                    "Another mstsc session to this address is still logging in with another \
                     account. Try again in a minute."
                )
                .into());
            }
            *n += 1;
            return Ok(Use::Share);
        }
        match existing() {
            Owner::User => return Ok(Use::Theirs),
            // Overwriting (and later deleting) it would break that copy's login.
            Owner::OtherRun => {
                return Err(trs!(
                    "Druga uruchomiona kopia programu loguje się teraz do tego adresu przez \
                     mstsc. Spróbuj ponownie za minutę.",
                    "Another running copy of the program is logging in to this address through \
                     mstsc right now. Try again in a minute."
                )
                .into());
            }
            Owner::Absent | Owner::Mine | Owner::Orphan => {}
        }
        self.0.insert(key, (1, secret));
        Ok(Use::Write)
    }

    /// One session no longer needs it; `true` = the last one, delete it now.
    fn release(&mut self, target: &str) -> bool {
        let key = target.to_lowercase();
        match self.0.get_mut(&key) {
            Some((n, _)) if *n > 1 => {
                *n -= 1;
                false
            }
            Some(_) => {
                self.0.remove(&key);
                true
            }
            None => false,
        }
    }
}

/// Keyed (random per process) hash of account and password: compares them without keeping
/// the password around.
#[cfg_attr(not(windows), allow(dead_code))]
fn secret_id(account: &str, password: &str) -> u64 {
    use std::hash::BuildHasher as _;
    static KEY: LazyLock<std::hash::RandomState> = LazyLock::new(std::hash::RandomState::new);
    KEY.hash_one((account, password))
}

/// Removes every `TERMSRV/*` credential this run stored, and leftovers of runs that ended
/// without cleaning up (never those of another running copy). Call at start and at exit; at
/// exit it also ends the mstsc windows and RDP processes this run started (their Job Object),
/// so they do not stay open after the program is closed. A no-op outside Windows.
pub fn forget_all() {
    #[cfg(windows)]
    {
        win::end_children();
        win::forget_all();
        sweep(&files_dir(), std::process::id(), FILE_KEPT);
    }
}

/// A connection to `host` without a password of its own follows: removes the password
/// [`prepare`] left for that host name. A no-op outside Windows.
pub fn forget_credential(host: &str) {
    #[cfg(windows)]
    {
        let target = format!("TERMSRV/{host}");
        let mut ours = ours();
        ours.0.remove(&target.to_lowercase());
        win::forget(&target);
    }
    #[cfg(not(windows))]
    let _ = host;
}

/// The hosts file was locked: removes what
/// [`prepare`] left for mstsc (the stored passwords and `.rdp` files) without waiting for
/// its time limit. Open windows stay. A no-op outside Windows.
pub fn forget_credentials() {
    #[cfg(windows)]
    {
        // Held over the deletion: no session stores one in between.
        let mut ours = ours();
        ours.0.clear();
        win::forget_all();
        sweep(&files_dir(), std::process::id(), FILE_KEPT);
    }
}

/// Where the `.rdp` files go (only this program's files are there).
#[cfg_attr(not(windows), allow(dead_code))]
fn files_dir() -> PathBuf {
    std::env::temp_dir().join("mugs-mstsc")
}

/// How long another copy's `.rdp` file is left alone (mstsc reads it only when it starts).
#[cfg_attr(not(windows), allow(dead_code))]
const FILE_KEPT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Removes the `.rdp` files in `dir` of this process (`pid`), and older ones of runs that ended
/// without cleaning up. Another running copy's recent files stay.
#[cfg_attr(not(windows), allow(dead_code))]
fn sweep(dir: &std::path::Path, pid: u32, kept: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let own = format!("mugs-{pid}-");
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with("mugs-") || !name.ends_with(".rdp") {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > kept);
        if name.starts_with(&own) || old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The `.rdp` file's bytes: UTF-16LE with a BOM, as mstsc writes them itself (without a BOM it
/// may read the text in the ANSI code page, which garbles a user name like `Łukasz`).
#[cfg_attr(not(windows), allow(dead_code))]
fn file_bytes(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.extend([0xFF, 0xFE]);
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

/// Ties a child process to this program (Windows): it is ended when the program ends, even
/// if it crashes, because the job's last handle closes with the process. `memory`: also cap
/// the child's committed memory (bytes). A no-op elsewhere (Linux: the RDP process limits
/// itself; mstsc does not exist). `handle` is the child's process handle.
#[cfg_attr(not(windows), allow(unused_variables))]
pub fn contain(handle: isize, memory: Option<usize>) {
    #[cfg(windows)]
    win::contain(handle, memory);
}

#[cfg_attr(not(windows), allow(dead_code))]
fn ours() -> MutexGuard<'static, Ours> {
    static OURS: LazyLock<Mutex<Ours>> = LazyLock::new(Mutex::default);
    OURS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Minimizes, without activating anything, the visible windows of the process `pid` not yet
/// in `done`, and adds them there. A no-op outside Windows.
#[cfg_attr(not(windows), allow(unused_variables))]
pub fn minimize_windows(pid: u32, done: &mut std::collections::HashSet<isize>) {
    #[cfg(windows)]
    win::minimize_windows(pid, done);
}

/// Removes the `.rdp` file and our credential (if this session stored one); runs once
/// (also on drop).
pub struct Cleanup {
    #[cfg_attr(not(windows), allow(dead_code))]
    target: String,
    #[cfg_attr(not(windows), allow(dead_code))]
    stored: bool,
    file: PathBuf,
    done: AtomicBool,
}

impl Cleanup {
    pub fn now(&self) {
        if self.done.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = std::fs::remove_file(&self.file);
        #[cfg(windows)]
        if self.stored && ours().release(&self.target) {
            win::forget(&self.target);
        }
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        self.now();
    }
}

pub struct Prepared {
    pub command: std::process::Command,
    pub cleanup: Cleanup,
}

/// Writes the `.rdp` file and the credential, and returns the mstsc command to spawn.
pub fn prepare(l: &Launch<'_>) -> Result<Prepared, String> {
    let file_text = rdp_file(l)?;
    #[cfg(not(windows))]
    {
        let _ = file_text;
        Err(trs!(
            "Systemowy klient RDP (mstsc) jest dostępny tylko na Windows.",
            "The system RDP client (mstsc) is only available on Windows."
        )
        .into())
    }
    #[cfg(windows)]
    {
        use std::io::Write as _;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let dir = files_dir();
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join(format!("mugs-{}-{nonce}.rdp", std::process::id()));
        let target = format!("TERMSRV/{}", l.host);
        let mut cleanup = Cleanup {
            target: target.clone(),
            stored: false,
            file: file.clone(),
            done: AtomicBool::new(false),
        };
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)
            .and_then(|mut f| f.write_all(&file_bytes(&file_text)))
            .map_err(|e| {
                tr!(
                    "Nie udało się zapisać pliku .rdp: {e}",
                    "Could not save the .rdp file: {e}"
                )
            })?;
        if let Some(password) = l.password {
            // Held across check and write, so two tabs opening at once agree.
            let mut ours = ours();
            let account = account(l);
            let secret = secret_id(&account, password);
            let using = ours.acquire(&target, secret, || win::existing(&target))?;
            if using == Use::Write
                && let Err(e) = win::store(&target, &account, password)
            {
                ours.release(&target);
                return Err(e);
            }
            // Ours (written now or shared): this session's cleanup releases it.
            cleanup.stored = using != Use::Theirs;
        }
        // Full path: never pick up an `mstsc.exe` from the current directory or PATH.
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let mut command =
            std::process::Command::new(PathBuf::from(root).join("System32").join("mstsc.exe"));
        command.arg(&file);
        Ok(Prepared { command, cleanup })
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win {
    use super::Owner;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, HWND, LPARAM,
    };
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_SESSION, CRED_TYPE_DOMAIN_PASSWORD, CRED_TYPE_GENERIC, CREDENTIALW,
        CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible, SW_SHOWMINNOACTIVE, ShowWindowAsync,
    };
    use windows_sys::core::BOOL;
    use zeroize::Zeroize;

    static PLAIN: OnceLock<usize> = OnceLock::new();
    static CAPPED: OnceLock<usize> = OnceLock::new();

    /// A named mutex that exists exactly while the run with `id` is running (the system
    /// removes it with the process's last handle): how another copy tells a live run from a
    /// leftover. Same user session (`Local\`).
    fn liveness_name(id: &str) -> Vec<u16> {
        wide(&format!("Local\\mugs-mstsc-{id}"))
    }

    /// This run's marker, with its liveness mutex created first (handle kept until exit).
    /// Without the mutex another copy would take our live credential for a leftover and
    /// delete it, so nothing is stored then (retried on the next call).
    fn marker() -> Result<&'static str, String> {
        static MARKER: OnceLock<String> = OnceLock::new();
        if let Some(m) = MARKER.get() {
            return Ok(m);
        }
        let id = super::run_id();
        let name = liveness_name(id);
        // SAFETY: NUL-terminated name, default security; the handle is kept on purpose (a
        // racing second call opens the same mutex, its extra handle is harmless).
        let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if h.is_null() {
            return Err(tr!(
                "Nie udało się utworzyć znacznika sesji: {}",
                "Could not create the session marker: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(MARKER.get_or_init(|| format!("{} {id}", super::MARKER)))
    }

    fn alive(id: &str) -> bool {
        let name = liveness_name(id);
        // SAFETY: NUL-terminated name; a handle we get is closed right away.
        unsafe {
            let h = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
            if h.is_null() {
                // Access denied: the mutex exists (another run holds it), so the run is alive.
                return GetLastError() == ERROR_ACCESS_DENIED;
            }
            CloseHandle(h);
            true
        }
    }

    /// Ends every process in our jobs now (the jobs stay usable). Jobs not created yet are
    /// not created here.
    pub fn end_children() {
        for cell in [&PLAIN, &CAPPED] {
            if let Some(&job) = cell.get().filter(|&&j| j != 0) {
                // SAFETY: a job handle we created and never close.
                unsafe {
                    TerminateJobObject(job as HANDLE, 0);
                }
            }
        }
    }

    pub fn minimize_windows(pid: u32, done: &mut std::collections::HashSet<isize>) {
        struct Found {
            pid: u32,
            windows: Vec<isize>,
        }
        unsafe extern "system" fn visit(window: HWND, found: LPARAM) -> BOOL {
            // SAFETY: `found` is the `Found` below, alive and not otherwise used while
            // `EnumWindows` runs.
            unsafe {
                let found = &mut *(found as *mut Found);
                let mut pid = 0;
                GetWindowThreadProcessId(window, &mut pid);
                if pid == found.pid && IsWindowVisible(window) != 0 {
                    found.windows.push(window as isize);
                }
            }
            1
        }
        let mut found = Found {
            pid,
            windows: Vec::new(),
        };
        // SAFETY: the callback gets a pointer to `found`, which outlives the call.
        unsafe {
            EnumWindows(Some(visit), (&raw mut found) as LPARAM);
        }
        for window in found.windows {
            if done.insert(window) {
                // SAFETY: any value is a safe HWND here. Async: a hung client does not hold us.
                unsafe {
                    ShowWindowAsync(window as HWND, SW_SHOWMINNOACTIVE);
                }
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// A job that kills its processes when its last handle closes (when this program ends),
    /// with an optional per-process memory cap. Created once per kind; the handle is kept
    /// open on purpose until the process ends. 0: creating it failed.
    fn job(memory: Option<usize>) -> HANDLE {
        let cell = if memory.is_some() { &CAPPED } else { &PLAIN };
        *cell.get_or_init(|| {
            // SAFETY: no name and default security; returns null on failure.
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return 0;
            }
            // SAFETY: an all-zero JOBOBJECT_EXTENDED_LIMIT_INFORMATION is valid (plain data).
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if let Some(bytes) = memory {
                info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
                info.ProcessMemoryLimit = bytes;
            }
            // SAFETY: `job` is a valid job handle; `info` lives across the call and the size
            // is its own.
            let ok = unsafe {
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 { 0 } else { job as usize }
        }) as HANDLE
    }

    pub fn contain(process: isize, memory: Option<usize>) {
        let job = job(memory);
        if job.is_null() || process == 0 {
            return;
        }
        // SAFETY: both handles are valid (the job is never closed; `process` belongs to a
        // child we just spawned and still own). Failure leaves the child as it was.
        unsafe {
            AssignProcessToJobObject(job, process as HANDLE);
        }
    }

    /// Who the credential belongs to, by its `Comment` ([`super::owner`]).
    ///
    /// # Safety
    /// `c` points to a valid `CREDENTIALW` (as returned by CredReadW / CredEnumerateW).
    unsafe fn owner_of(c: *const CREDENTIALW) -> Owner {
        // Longer than any marker we write: such a comment is the user's.
        const MAX: usize = 96;
        // SAFETY: valid per the contract; `Comment` is null or NUL-terminated.
        let comment = unsafe { (*c).Comment };
        if comment.is_null() {
            return super::owner(None, super::run_id(), alive);
        }
        let mut units = Vec::new();
        for i in 0..=MAX {
            // SAFETY: reading stops at the first NUL, so every read is inside the string.
            let unit = unsafe { *comment.add(i) };
            if unit == 0 {
                let text = String::from_utf16_lossy(&units);
                return super::owner(Some(&text), super::run_id(), alive);
            }
            units.push(unit);
        }
        Owner::User
    }

    /// Stores `TERMSRV/<host>` for mstsc, marked as ours; kept only for this logon session.
    pub fn store(target: &str, account: &str, password: &str) -> Result<(), String> {
        let mut target_w = wide(target);
        let mut user_w = wide(account);
        let mut comment_w = wide(marker()?);
        // Sized up front (UTF-16 units never outnumber UTF-8 bytes): no reallocation leaves
        // unzeroed copies of the password behind.
        let mut blob: Vec<u8> = Vec::with_capacity(password.len() * 2);
        blob.extend(password.encode_utf16().flat_map(u16::to_le_bytes));
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target_w.as_mut_ptr(),
            Comment: comment_w.as_mut_ptr(),
            UserName: user_w.as_mut_ptr(),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_SESSION,
            ..Default::default()
        };
        // SAFETY: every pointer refers to a live buffer above, NUL-terminated where required.
        let ok = unsafe { CredWriteW(&credential, 0) } != 0;
        blob.zeroize();
        if ok {
            Ok(())
        } else {
            Err(tr!(
                "Nie udało się zapisać poświadczeń: {}",
                "Could not save the credentials: {}",
                std::io::Error::last_os_error()
            ))
        }
    }

    /// Whose `target` credential is there: a domain one (mstsc's "Remember me") is always the
    /// user's; a generic one is ours only with our marker.
    pub fn existing(target: &str) -> Owner {
        let target_w = wide(target);
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: NUL-terminated name; `found` is a valid out-pointer, read while valid and
        // then freed with CredFree.
        unsafe {
            if CredReadW(target_w.as_ptr(), CRED_TYPE_DOMAIN_PASSWORD, 0, &mut found) != 0 {
                CredFree(found.cast());
                return Owner::User;
            }
            if CredReadW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) == 0 {
                return Owner::Absent;
            }
            let owner = owner_of(found);
            CredFree(found.cast());
            owner
        }
    }

    /// Deletes `target` only while it still carries this run's marker (the user or another
    /// copy may have replaced it since it was written).
    pub fn forget(target: &str) {
        let target_w = wide(target);
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: as in `existing`: NUL-terminated wide string that outlives the calls; `found`
        // is freed with CredFree.
        unsafe {
            if CredReadW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) == 0 {
                return;
            }
            let mine = owner_of(found) == Owner::Mine;
            CredFree(found.cast());
            if mine {
                CredDeleteW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0);
            }
        }
    }

    /// Deletes every generic `TERMSRV/*` credential of this run or of a run that has ended.
    pub fn forget_all() {
        let filter = wide("TERMSRV/*");
        let mut count = 0u32;
        let mut list: *mut *mut CREDENTIALW = std::ptr::null_mut();
        let mut targets: Vec<Vec<u16>> = Vec::new();
        // SAFETY: valid filter and out-pointers; `list` holds `count` valid credential
        // pointers until CredFree. Names are copied out before it is freed.
        unsafe {
            if CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut list) == 0 {
                return;
            }
            for i in 0..count as usize {
                let c = *list.add(i);
                if (*c).Type == CRED_TYPE_GENERIC
                    && matches!(owner_of(c), Owner::Mine | Owner::Orphan)
                {
                    let name = (*c).TargetName;
                    let len = (0..).take_while(|&k| *name.add(k) != 0).count();
                    let mut owned = std::slice::from_raw_parts(name, len).to_vec();
                    owned.push(0);
                    targets.push(owned);
                }
            }
            CredFree(list.cast());
        }
        for t in targets {
            // SAFETY: NUL-terminated name copied above.
            unsafe {
                CredDeleteW(t.as_ptr(), CRED_TYPE_GENERIC, 0);
            }
        }
    }
}

/// How long ago this computer had keyboard or mouse input, in any window. Elsewhere than on
/// Windows (no client of its own there) zero.
#[cfg_attr(windows, allow(unsafe_code))]
pub fn input_idle() -> std::time::Duration {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::GetTickCount;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut last = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: a structure of the size it says; GetTickCount takes nothing.
        unsafe {
            if GetLastInputInfo(&mut last) == 0 {
                // Unknown: not counted, so the lock comes.
                return std::time::Duration::MAX;
            }
            std::time::Duration::from_millis(GetTickCount().wrapping_sub(last.dwTime).into())
        }
    }
    #[cfg(not(windows))]
    std::time::Duration::ZERO
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch<'a>(host: &'a str, user: &'a str, password: Option<&'a str>) -> Launch<'a> {
        Launch {
            host,
            port: 3390,
            username: user,
            domain: Some("CORP"),
            password,
            width: 1280,
            height: 720,
            clipboard: true,
            multimon: false,
            extras: Extras::default(),
        }
    }

    #[test]
    fn the_file_is_utf16_with_a_bom_as_mstsc_writes_it() {
        let text = rdp_file(&launch("srv", "Łukasz", None)).unwrap();
        let bytes = file_bytes(&text);
        assert_eq!(bytes[..2], [0xFF, 0xFE]);
        let units: Vec<u16> = bytes[2..]
            .chunks(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        assert_eq!(String::from_utf16(&units).unwrap(), text);
        assert!(text.contains("Łukasz"));
    }

    #[test]
    fn files_of_this_run_and_old_ones_are_swept_but_not_another_copys() {
        let dir = std::env::temp_dir().join(format!("mugs-sweep-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, age: u64| {
            let path = dir.join(name);
            let f = std::fs::File::create(&path).unwrap();
            let t = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            f.set_modified(t).unwrap();
            path
        };
        let own = file("mugs-7-1.rdp", 0);
        let other = file("mugs-8-1.rdp", 0);
        let stale = file("mugs-9-1.rdp", 3600);
        let foreign = file("notes.rdp", 3600);
        sweep(&dir, 7, std::time::Duration::from_secs(600));
        assert!(!own.exists() && !stale.exists());
        assert!(other.exists() && foreign.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rdp_file_takes_every_monitor_only_when_asked() {
        let one = rdp_file(&launch("win01", "admin", None)).unwrap();
        assert!(one.contains("screen mode id:i:1\r\n") && !one.contains("multimon"));
        let all = rdp_file(&Launch {
            multimon: true,
            ..launch("win01", "admin", None)
        })
        .unwrap();
        assert!(all.contains("screen mode id:i:2\r\n"));
        assert!(all.ends_with("\r\nuse multimon:i:1\r\n"));
    }

    #[test]
    fn rdp_file_has_target_and_account_but_never_the_password() {
        let f = rdp_file(&launch("win01.corp", "admin", Some("s3cret"))).unwrap();
        assert!(f.contains("full address:s:win01.corp:3390\r\n"));
        assert!(f.contains("username:s:CORP\\admin\r\n"));
        assert!(f.contains("prompt for credentials:i:0\r\n"));
        assert!(!f.contains("s3cret"));
        assert!(f.contains("redirectclipboard:i:1\r\n"));
        let off = Launch {
            clipboard: false,
            ..launch("win01.corp", "admin", None)
        };
        assert!(
            rdp_file(&off)
                .unwrap()
                .contains("redirectclipboard:i:0\r\n")
        );
        // Drives, printers, smart cards, sound and effects as set; nothing redirected unless asked.
        assert!(f.contains("redirectdrives:i:0\r\n") && f.contains("drivestoredirect:s:\r\n"));
        assert!(f.contains("redirectsmartcards:i:0\r\n"));
        assert!(f.contains("redirectwebauthn:i:1\r\n"));
        let slow = Launch {
            extras: Extras {
                sound: 2,
                drives: true,
                printers: true,
                smart_cards: true,
                security_keys: false,
                colors: 16,
                performance_flags: 0x2f,
            },
            ..launch("win01.corp", "admin", None)
        };
        let f = rdp_file(&slow).unwrap();
        for line in [
            "audiomode:i:2",
            "redirectdrives:i:1",
            "drivestoredirect:s:*",
            "redirectprinters:i:1",
            "redirectsmartcards:i:1",
            "redirectwebauthn:i:0",
            "session bpp:i:16",
            "disable wallpaper:i:1",
            "disable themes:i:1",
            "allow font smoothing:i:0",
        ] {
            assert!(f.contains(&format!("{line}\r\n")), "{line}");
        }
        let f = rdp_file(&launch("fe80::1", "admin", None)).unwrap();
        assert!(f.contains("full address:s:[fe80::1]:3390\r\n"));
        assert!(
            f.contains("prompt for credentials:i:1\r\n"),
            "no stored password: mstsc asks"
        );
    }

    #[test]
    fn line_injection_is_refused() {
        assert!(rdp_file(&launch("win01", "admin\r\nalternate shell:s:cmd.exe", None)).is_err());
        assert!(rdp_file(&launch("win01\nx", "admin", None)).is_err());
    }

    #[test]
    fn credentials_we_did_not_store_are_left_alone() {
        let mut ours = Ours::default();
        let alice = secret_id("CORP\\alice", "pw1");
        assert_eq!(
            ours.acquire("TERMSRV/a", alice, || Owner::User),
            Ok(Use::Theirs)
        );
        assert!(
            !ours.release("TERMSRV/a"),
            "the user's own entry is never deleted"
        );
        assert_eq!(
            ours.acquire("TERMSRV/b", alice, || Owner::Absent),
            Ok(Use::Write)
        );
        let ask = || panic!("ours: no need to ask the system");
        assert_eq!(
            ours.acquire("TERMSRV/B", alice, ask),
            Ok(Use::Share),
            "case-insensitive"
        );
        assert!(!ours.release("TERMSRV/b"), "second tab still needs it");
        assert!(ours.release("TERMSRV/b"), "last one deletes it");
        assert!(!ours.release("TERMSRV/b"));
    }

    #[test]
    fn another_account_never_overwrites_ours_while_in_use() {
        let mut ours = Ours::default();
        let (alice, bob) = (secret_id("alice", "pw1"), secret_id("bob", "pw2"));
        assert_ne!(alice, bob);
        assert_eq!(secret_id("alice", "pw1"), alice);
        assert_eq!(
            ours.acquire("TERMSRV/gw", alice, || Owner::Absent),
            Ok(Use::Write)
        );
        assert!(ours.acquire("TERMSRV/gw", bob, || Owner::Absent).is_err());
        assert!(
            ours.acquire("TERMSRV/gw", secret_id("alice", "pw2"), || Owner::Absent)
                .is_err()
        );
        assert!(ours.release("TERMSRV/gw"));
        assert_eq!(
            ours.acquire("TERMSRV/gw", bob, || Owner::Absent),
            Ok(Use::Write),
            "free again"
        );
    }

    #[test]
    fn another_running_copy_keeps_its_credential_and_leftovers_are_replaced() {
        let mut ours = Ours::default();
        let s = secret_id("alice", "pw1");
        assert!(
            ours.acquire("TERMSRV/x", s, || Owner::OtherRun).is_err(),
            "never overwrite a live copy's credential"
        );
        assert!(!ours.release("TERMSRV/x"), "and never delete it");
        for o in [Owner::Orphan, Owner::Mine] {
            let mut ours = Ours::default();
            assert_eq!(ours.acquire("TERMSRV/x", s, || o), Ok(Use::Write));
        }
    }

    #[test]
    fn the_marker_is_read_strictly() {
        let me = "4242-1765000000000000000";
        let live = |_: &str| true;
        let dead = |_: &str| false;
        let o = |c: Option<&str>, alive: &dyn Fn(&str) -> bool| owner(c, me, alive);
        assert_eq!(o(None, &live), Owner::User);
        assert_eq!(o(Some(""), &live), Owner::User);
        assert_eq!(o(Some("my own note"), &live), Owner::User);
        assert_eq!(o(Some(MARKER), &live), Owner::Orphan, "older version");
        assert_eq!(o(Some(&format!("{MARKER} {me}")), &dead), Owner::Mine);
        let other = format!("{MARKER} 17-123");
        assert_eq!(o(Some(&other), &live), Owner::OtherRun);
        assert_eq!(o(Some(&other), &dead), Owner::Orphan);
        // Anything else that starts like the marker is not ours to delete.
        for bad in [
            format!("{MARKER}x 17-123"),
            format!("{MARKER} "),
            format!("{MARKER} 17"),
            format!("{MARKER} 17-"),
            format!("{MARKER} -123"),
            format!("{MARKER} 17-123 "),
            format!("{MARKER} 17-12a"),
            format!("{MARKER} 17-123-4"),
            format!("{MARKER} 12345678901-1"),
            format!("{MARKER} 1-{}", "9".repeat(25)),
            format!("{MARKER}  17-123"),
            format!("{MARKER} １7-123"),
        ] {
            assert_eq!(
                o(Some(&bad), &|_| panic!("not parsed")),
                Owner::User,
                "{bad}"
            );
        }
        assert!(run_id_ok(run_id()), "our own id passes our own check");
    }

    #[test]
    #[cfg(not(windows))]
    fn prepare_is_windows_only() {
        assert!(prepare(&launch("win01", "admin", Some("pw"))).is_err());
    }
}
