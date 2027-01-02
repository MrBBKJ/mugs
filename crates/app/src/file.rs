//! Where the vault file lives and keeping this device in step with copies of it in a sync
//! folder: newer versions are taken, conflicting ones are put to the user, who picks one
//! whole version or each differing host on its own (a host is never merged field by field).
//! Also the master password change and auto-lock.
//!
//! The file in a sync folder is untrusted input: it is size-limited, opened only with the
//! key already held (another salt means another password or another file), and the names
//! shown from it are shortened.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use model::{Document, Group, KeyMap, Kind, Node, Settings};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sync::Relation;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, Runtime, State};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::export::{Change, fields, readable};
use crate::sessions::Sessions;
use crate::store::{Open, Store, check_master_password, parse, vault_error};

type Res<T> = Result<T, String>;

pub fn conflict_pending() -> &'static str {
    trs!(
        "Plik z hostami zmienił się na innym komputerze. Najpierw wybierz wersję, potem powtórz zmianę.",
        "The hosts file changed on another computer. Choose a version first, then repeat the change."
    )
}
fn foreign() -> &'static str {
    trs!(
        "Plik z hostami w folderze jest zaszyfrowany innym hasłem (zmienionym na innym komputerze albo plik podmieniono). Zmiany są wstrzymane: zablokuj plik i odblokuj go aktualnym hasłem.",
        "The hosts file in the folder is encrypted with another password (changed on another computer, or the file was replaced). Changes are paused: lock the file and unlock it with the current password."
    )
}
pub(crate) fn other_version() -> &'static str {
    trs!(
        "Plik z hostami zapisała inna (nowsza) wersja programu. Zmiany są wstrzymane, a plik nie zostanie nadpisany: zaktualizuj program na tym komputerze.",
        "The hosts file was saved by another (newer) version of the program. Changes are paused and the file will not be overwritten: update the program on this computer."
    )
}
fn busy() -> &'static str {
    trs!(
        "Plik z hostami jest właśnie zmieniany (synchronizacja). Spróbuj ponownie za chwilę.",
        "The hosts file is being changed right now (sync). Try again in a moment."
    )
}
/// How often the file is checked for changes from other devices.
const POLL: Duration = Duration::from_secs(2);
/// Unreadable reads in a row before a changed file counts as damaged (not half-written).
const BAD_READS: u8 = 3;
/// Salts of replaced passwords, and of keys another key was seen in place of (a warning the
/// user can override).
const RETIRED: &str = "retired-salts";
const SUSPECT: &str = "suspect-salts";
/// Other files examined per scan for sync-client conflict copies.
pub(crate) const MAX_COPIES: usize = 10;
pub(crate) const AUTO_LOCK_CHOICES: [u32; 5] = [0, 5, 15, 30, 60];

// ---- device-local configuration ----

/// This device's settings, outside the vault (`<data>/config.json`, never synced).
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    /// The vault file, when it is not in the data directory (e.g. in a sync folder).
    #[serde(default)]
    pub vault: Option<PathBuf>,
    #[serde(default = "default_auto_lock")]
    pub auto_lock_minutes: u32,
    /// Where sessions with "Zapis sesji: zawsze" are saved.
    #[serde(default)]
    pub log_folder: Option<PathBuf>,
    /// Files from servers (SFTP, RDP clipboard) are saved here without asking.
    #[serde(default)]
    pub download_folder: Option<PathBuf>,
    /// Ask before the program closes while sessions are open.
    #[serde(default = "yes")]
    pub confirm_quit: bool,
    /// Linux: the system's title bar instead of the program's own, from the next start.
    #[serde(default)]
    pub system_titlebar: bool,
    /// Ask GitHub once a day whether there is a newer version (on unless turned off).
    #[serde(default = "yes")]
    pub update_check: bool,
    /// Files copied in an RDP session: ask where to save, or straight to this computer's clipboard.
    #[serde(default)]
    pub rdp_files_clipboard: bool,
    /// Size limits of a copy from an RDP server, whole GB (invalid values mean the defaults).
    #[serde(default = "default_max_file")]
    pub rdp_max_file_gb: u32,
    #[serde(default = "default_max_total")]
    pub rdp_max_total_gb: u32,
    /// Minutes between host status checks; 0 = off.
    #[serde(default)]
    pub host_check_minutes: u32,
    /// How an RDP host's desktop is scaled on this computer, by host id; see [`SCALINGS`].
    /// Text, not an enum: an unknown value must not lose the other settings.
    #[serde(default)]
    pub rdp_scaling: std::collections::BTreeMap<String, String>,
    /// Folders shared with an RDP host from this computer, by host id.
    #[serde(default)]
    pub rdp_folders: std::collections::BTreeMap<String, Vec<crate::shared_folders::Folder>>,
    /// The key of `~/.ssh` to log in with where nothing else names one (see [`crate::ssh_keys`]):
    /// `None`: not chosen yet, empty: none.
    #[serde(default)]
    pub ssh_default_key: Option<String>,
}

/// Scalings besides the default (fit the window): 1:1, 2x and 3x.
const SCALINGS: [&str; 3] = ["1:1", "2x", "3x"];

fn default_max_file() -> u32 {
    crate::rdp_files::Limits::DEFAULT_GB.0
}

fn default_max_total() -> u32 {
    crate::rdp_files::Limits::DEFAULT_GB.1
}

impl Config {
    pub fn rdp_scaling(&self, host: uuid::Uuid) -> Option<String> {
        self.rdp_scaling
            .get(&host.to_string())
            .filter(|s| SCALINGS.contains(&s.as_str()))
            .cloned()
    }

    pub fn folders(&self, host: uuid::Uuid) -> Vec<crate::shared_folders::Folder> {
        self.rdp_folders
            .get(&host.to_string())
            .cloned()
            .unwrap_or_default()
    }

    pub fn rdp_limits(&self) -> crate::rdp_files::Limits {
        let (f, t) = crate::rdp_files::Limits::DEFAULT_GB;
        crate::rdp_files::Limits::from_gb(self.rdp_max_file_gb, self.rdp_max_total_gb)
            .unwrap_or_else(|_| {
                crate::rdp_files::Limits::from_gb(f, t).expect("defaults are valid")
            })
    }
}

fn default_auto_lock() -> u32 {
    15
}

fn yes() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Config {
            vault: None,
            auto_lock_minutes: default_auto_lock(),
            log_folder: None,
            download_folder: None,
            confirm_quit: true,
            system_titlebar: false,
            update_check: true,
            rdp_files_clipboard: false,
            rdp_max_file_gb: default_max_file(),
            rdp_max_total_gb: default_max_total(),
            host_check_minutes: 0,
            rdp_scaling: Default::default(),
            rdp_folders: Default::default(),
            ssh_default_key: None,
        }
    }
}

impl Config {
    pub fn load(data: &Path) -> Config {
        std::fs::read(data.join("config.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub(crate) fn save(&self, data: &Path) -> Res<()> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        vault::write_file(&data.join("config.json"), &json).map_err(|e| {
            tr!(
                "Nie udało się zapisać ustawień: {e}",
                "Could not save the settings: {e}"
            )
        })
    }
}

pub fn default_path(data: &Path) -> PathBuf {
    data.join("hosts.mrmv")
}

// ---- state ----

/// A file beside the vault that is not ours under the key with this salt.
type NotCopy = ([u8; 16], PathBuf, Option<Stat>);

pub struct FileState {
    events: Mutex<Option<Channel<FileEvent>>>,
    /// Both clocks: `Instant` may not advance while the system sleeps, the wall clock does.
    last_activity: Mutex<(Instant, SystemTime)>,
    pub(crate) auto_lock_minutes: AtomicU32,
    /// Files next to the vault already found not to be ours (name, size, time): not re-read.
    not_copies: Mutex<HashSet<NotCopy>>,
}

impl FileState {
    pub fn new(config: &Config) -> Self {
        FileState {
            events: Mutex::new(None),
            last_activity: Mutex::new((Instant::now(), SystemTime::now())),
            auto_lock_minutes: AtomicU32::new(config.auto_lock_minutes),
            not_copies: Mutex::new(HashSet::new()),
        }
    }

    /// `false` when no window listens (nothing was told).
    pub(crate) fn emit(&self, event: FileEvent) -> bool {
        if let Some(c) = self
            .events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            return c.send(event).is_ok();
        }
        false
    }

    pub fn touch(&self) {
        *self
            .last_activity
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = (Instant::now(), SystemTime::now());
    }

    fn auto_lock_due(&self) -> Option<u32> {
        let minutes = self.auto_lock_minutes.load(Ordering::Relaxed);
        let (instant, wall) = *self
            .last_activity
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let limit = Duration::from_secs(u64::from(minutes) * 60);
        let slept = wall.elapsed().unwrap_or_default();
        (minutes > 0 && (instant.elapsed() >= limit || slept >= limit)).then_some(minutes)
    }
}

/// Size and modification time of a file.
pub(crate) type Stat = (u64, SystemTime);

/// What a password change left for the user.
#[derive(Debug, Serialize)]
pub struct PasswordChanged {
    pub(crate) warning: Option<String>,
    /// Names of the `.bak` files not re-encrypted: they may still open with an old password.
    pub(crate) stale: Vec<String>,
}

/// A sealed version on its way to the disk.
pub(crate) struct Write {
    pub(crate) path: PathBuf,
    pub(crate) bytes: Vec<u8>,
    /// The last good version, backed up before it is replaced.
    previous: Vec<u8>,
}

/// What this device last read from or wrote to the vault file.
#[derive(Default)]
pub struct Disk {
    fingerprint: u64,
    /// Size and modification time: unchanged means no need to read the file again.
    stat: Option<(u64, SystemTime)>,
    bad_reads: u8,
    /// The last version known to be good (encrypted): what the next save backs up.
    bytes: Vec<u8>,
    /// A file sealed with another key that was already reported.
    foreign: Option<u64>,
    /// A file with our key that this version cannot read, already reported.
    other_version: Option<u64>,
}

impl Disk {
    pub(crate) fn of(path: &Path, bytes: &[u8]) -> Disk {
        Disk {
            fingerprint: fingerprint(bytes),
            stat: stat(path),
            bad_reads: 0,
            bytes: bytes.to_vec(),
            foreign: None,
            other_version: None,
        }
    }
}

/// The vault file as read (outside the store lock): size and time, then the contents.
pub(crate) struct Look {
    stat: Option<(u64, SystemTime)>,
    read: Result<Vec<u8>, vault::Error>,
}

pub(crate) fn look(path: &Path) -> Look {
    Look {
        stat: stat(path),
        read: vault::read(path),
    }
}

fn stat(path: &Path) -> Option<(u64, SystemTime)> {
    let m = std::fs::symlink_metadata(path).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// Keyed per process: tells our own writes apart from other versions, nothing more.
fn fingerprint(bytes: &[u8]) -> u64 {
    use std::hash::BuildHasher as _;
    static KEY: LazyLock<std::hash::RandomState> = LazyLock::new(std::hash::RandomState::new);
    KEY.hash_one(bytes)
}

/// Stable across runs (FNV-1a): names this vault file's last seen version.
pub(crate) fn path_id(path: &Path) -> u64 {
    path.to_string_lossy()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        })
}

/// Same directory, also when written differently (case on Windows, symlinks).
fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// This device's own directories: no other local user may read the copies kept there.
pub(crate) fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    // Narrow from the start (every missing component), not only after the fact.
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    vault::narrow_dir(dir);
    Ok(())
}

/// Removes characters that could disguise a file name shown to the user (control and
/// bidirectional-override characters), and shortens it.
fn shown_name(name: &str) -> String {
    name.chars()
        .filter(|&c| !model::hidden_char(c))
        .take(120)
        .collect()
}

/// Another version that does not continue ours.
pub struct Conflict {
    theirs: Document,
    relation: Relation,
    /// A sync client's conflict copy (otherwise: the vault file itself).
    copy: Option<PathBuf>,
}

#[derive(Serialize, Clone)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FileEvent {
    /// A newer version from another device was taken.
    Reloaded { saved_by: String, saved_at: u64 },
    /// The user has to pick a version (see `vault_conflict`).
    Conflict,
    /// The file was locked (auto-lock).
    Locked { reason: String },
    /// The file changed and cannot be read (damaged): saving would replace it.
    Unreadable,
    /// The file is now sealed with another password: changes are paused until the user
    /// locks and unlocks with the current one. Sessions keep running.
    Foreign,
    /// Another (newer) program version wrote the file: changes are paused, nothing is
    /// overwritten. Sessions keep running.
    OtherVersion,
    /// The password was changed on another device: `count` older copies on this computer
    /// (backups, kept versions) still open with the replaced one.
    OldCopies { count: usize },
    /// The window is closing with sessions open: ask, then `app_quit`.
    QuitAsked { sessions: usize },
    /// Files were dropped on the window at `x`, `y` (CSS pixels): the file panel
    /// under them takes them with `sftp_take_drop`.
    Dropped { token: u64, x: f64, y: f64 },
}

/// Outcome of looking at the vault file.
enum Check {
    Unchanged,
    Reloaded,
    Conflict,
    /// Changed but unreadable; `damaged` after several reads in a row.
    Unreadable {
        damaged: bool,
    },
    /// Sealed with another key (password changed elsewhere, or a planted file); `new` the
    /// first time this file is seen.
    Foreign {
        new: bool,
    },
    /// Opens with our key but this version cannot read the content: another program
    /// version wrote it (not damage, which the key would have caught). Never overwritten.
    OtherVersion {
        new: bool,
    },
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// This device's name, shown when versions conflict.
fn device() -> &'static str {
    static NAME: LazyLock<String> = LazyLock::new(|| {
        let from_cmd = || {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        };
        std::env::var("COMPUTERNAME")
            .ok()
            .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
            .or_else(from_cmd)
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| trs!("nieznany komputer", "unknown computer").into())
    });
    &NAME
}

/// Why an unlock was refused although the password opened the file.
/// The UI recognises this refusal by the start of either text.
pub fn old_password() -> &'static str {
    trs!(
        "Ten plik jest zaszyfrowany hasłem, które na tym komputerze zastąpiono już nowszym. Może to być przywrócona stara kopia (np. z historii wersji synchronizacji). Odblokuj aktualnym hasłem albo otwórz mimo to, jeśli to zamierzone.",
        "This file is encrypted with a password that this computer has since replaced with a newer one. It may be a restored old copy (e.g. from the sync service's version history). Unlock it with the current password, or open it anyway if that is intended."
    )
}

impl Store {
    /// Base name for this file's `.bak1..3`: always in the data directory, so a sync
    /// folder never carries one device's backups to the others.
    pub(crate) fn backups(&self, path: &Path) -> PathBuf {
        self.data.join(path.file_name().unwrap_or_default())
    }

    /// The last version this device read or wrote of the current vault file (encrypted), to
    /// notice on unlock that it was replaced by an older or a branched-off copy meanwhile.
    fn shadow(&self) -> PathBuf {
        self.shadow_for(&self.path())
    }

    fn shadow_for(&self, path: &Path) -> PathBuf {
        self.data
            .join(format!("last-seen-{:016x}.mrmv", path_id(path)))
    }

    /// Salts of master passwords this device knows were replaced. Kept here, outside the
    /// synced document, so a file sealed with an old password cannot vouch for itself.
    /// Salts are not secret; the file is plain hex, one per line.
    pub(crate) fn retired_salts(&self) -> HashSet<[u8; 16]> {
        self.salts(RETIRED)
    }

    /// One of the salt lists on this device: [`RETIRED`] or [`SUSPECT`].
    fn salts(&self, list: &str) -> HashSet<[u8; 16]> {
        let text = std::fs::read_to_string(self.data.join(list)).unwrap_or_default();
        text.lines()
            .filter_map(|l| {
                let l = l.trim();
                (l.len() == 32)
                    .then(|| {
                        let mut salt = [0u8; 16];
                        (0..16)
                            .all(|i| {
                                u8::from_str_radix(&l[2 * i..2 * i + 2], 16)
                                    .map(|b| salt[i] = b)
                                    .is_ok()
                            })
                            .then_some(salt)
                    })
                    .flatten()
            })
            .collect()
    }

    fn set_salts(&self, list: &str, salts: &HashSet<[u8; 16]>) {
        let mut lines: Vec<String> = salts.iter().map(|s| crate::yubikey::hex(s)).collect();
        lines.sort();
        let _ = private_dir(&self.data);
        let _ = vault::write_file(&self.data.join(list), lines.join("\n").as_bytes());
    }

    /// Keeps a marker sealed with a replaced password (no data in it), so a file sealed with
    /// that same password under a fresh salt is still recognised as the old password.
    fn keep_password_marker(&self, old: &vault::Key) {
        let dir = self.data.join("retired-passwords");
        let name: String = crate::yubikey::hex(&old.salt());
        if private_dir(&dir).is_ok()
            && let Ok(bytes) = old.seal(b"retired master password")
        {
            let _ = vault::write_file(&dir.join(format!("{name}.mrmv")), &bytes);
        }
    }

    /// The typed password is one this device replaced (it opens one of the newest markers),
    /// or the one in use when another was seen in its place (not yet retired then).
    /// Costs a key derivation per marker, so it runs only for a file with an unknown salt.
    pub(crate) fn is_retired_password(&self, password: &[u8]) -> bool {
        let suspect = self.salts(SUSPECT);
        if vault::read(&self.active_marker()).is_ok_and(|b| {
            vault::file_salt(&b).is_some_and(|s| suspect.contains(&s))
                && vault::open(&b, password).is_ok()
        }) {
            return true;
        }
        let Ok(entries) = std::fs::read_dir(self.data.join("retired-passwords")) else {
            return false;
        };
        let mut markers: Vec<(SystemTime, PathBuf)> = entries
            .flatten()
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .collect();
        markers.sort_by_key(|m| std::cmp::Reverse(m.0));
        markers
            .iter()
            .take(MAX_PASSWORD_MARKERS)
            .any(|(_, p)| vault::read(p).is_ok_and(|b| vault::open(&b, password).is_ok()))
    }

    fn active_marker(&self) -> PathBuf {
        self.data.join(format!(
            "active-password-{:016x}.mrmv",
            path_id(&self.path())
        ))
    }

    /// A marker (no data in it) sealed with the key in use: should another device change the
    /// password, it becomes this device's marker of the replaced one.
    pub(crate) fn mark_active(&self, key: &vault::Key) {
        if private_dir(&self.data).is_ok()
            && let Ok(bytes) = key.seal(b"master password in use")
        {
            let _ = vault::write_file(&self.active_marker(), &bytes);
        }
    }

    /// The password with salt `old` was replaced on another device.
    fn retire_active_marker(&self, old: [u8; 16]) {
        let marker = self.active_marker();
        if !vault::read_head(&marker, vault::HEADER_BYTES)
            .is_ok_and(|h| vault::file_salt(&h) == Some(old))
        {
            return;
        }
        let dir = self.data.join("retired-passwords");
        let name: String = crate::yubikey::hex(&old);
        if private_dir(&dir).is_ok() {
            let _ = std::fs::rename(&marker, dir.join(format!("{name}.mrmv")));
        }
    }

    fn retire_locally(&self, salt: [u8; 16]) {
        self.add_salt(RETIRED, salt);
    }

    fn add_salt(&self, list: &str, salt: [u8; 16]) {
        let mut salts = self.salts(list);
        if salts.insert(salt) {
            self.set_salts(list, &salts);
        }
    }

    /// After an unlock that learnt of a password replaced elsewhere (`before`: the retired
    /// salts known until then): warns about copies on this device that it still opens. This
    /// key cannot re-encrypt them, and the user's copies are not removed for them.
    pub(crate) fn warn_old_copies(&self, before: &HashSet<[u8; 16]>) {
        let count = self.old_copies(before);
        if count > 0 {
            self.file.emit(FileEvent::OldCopies { count });
        }
    }

    fn old_copies(&self, before: &HashSet<[u8; 16]>) -> usize {
        let new: HashSet<_> = self.retired_salts().difference(before).copied().collect();
        let kept = std::fs::read_dir(self.conflicts_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path());
        // Last seen versions, also of this file under earlier paths.
        let seen = std::fs::read_dir(&self.data)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with("last-seen-") && n.ends_with(".mrmv")
            })
            .map(|e| e.path());
        vault::backup_paths(&self.backups(&self.path()))
            .into_iter()
            .chain(kept)
            .chain(seen)
            .filter(|copy| {
                vault::read_head(copy, vault::HEADER_BYTES)
                    .ok()
                    .and_then(|h| vault::file_salt(&h))
                    .is_some_and(|s| new.contains(&s))
            })
            .count()
    }

    fn conflicts_dir(&self) -> PathBuf {
        self.data.join("conflicts")
    }

    /// Saves `next` as a new version, sealed with `key` (default: the open key).
    // shortcut: the write itself happens under the store lock; a hung network share then holds
    // up locking until it returns (the key stays meanwhile; auto-lock waits on a blocking
    // thread, so the async runtime stays free).
    pub(crate) fn save(
        &self,
        open: &mut Open,
        mut next: Document,
        key: Option<&vault::Key>,
    ) -> Res<()> {
        let write = self.seal(open, &mut next, key)?;
        self.write_out(&write)?;
        open.disk = Disk::of(&write.path, &write.bytes);
        open.doc = next;
        Ok(())
    }

    /// Stamps `next` as a new version and encrypts it (no disk access: done under the lock).
    pub(crate) fn seal(
        &self,
        open: &Open,
        next: &mut Document,
        key: Option<&vault::Key>,
    ) -> Res<Write> {
        next.stamp(device(), now());
        let bytes = key
            .unwrap_or(&open.key)
            .seal(&next.to_json())
            .map_err(vault_error)?;
        Ok(Write {
            path: self.path(),
            bytes,
            previous: open.disk.bytes.clone(),
        })
    }

    /// Writes sealed bytes (atomically, with backups) and this device's copy of them.
    pub(crate) fn write_out(&self, w: &Write) -> Res<()> {
        if let Some(dir) = w.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| {
                tr!(
                    "Nie udało się utworzyć katalogu: {e}",
                    "Could not create the folder: {e}"
                )
            })?;
        }
        private_dir(&self.data).map_err(|e| {
            tr!(
                "Nie udało się utworzyć katalogu: {e}",
                "Could not create the folder: {e}"
            )
        })?;
        let previous = (!w.previous.is_empty()).then_some(w.previous.as_slice());
        match previous {
            Some(previous) => {
                vault::write_atomic(&w.path, &w.bytes, &self.backups(&w.path), Some(previous))
            }
            // A new file: never in place of one that appeared meanwhile (a sync client).
            None => vault::write_first(&w.path, &w.bytes),
        }
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => trs!("W tym miejscu pojawił się w międzyczasie plik z hostami (np. z synchronizacji). Otwórz go przez „Mam już plik”.", "A hosts file appeared here in the meantime (e.g. from sync). Open it with “I already have a file”.").to_string(),
            _ => tr!("Nie udało się zapisać pliku: {e}", "Could not save the file: {e}"),
        })?;
        let _ = vault::write_file(&self.shadow(), &w.bytes);
        Ok(())
    }

    /// The open state right after the password opened `disk_bytes` (parsed as `doc`).
    /// Refuses ([`old_password()`]) a file sealed with a password this device knows was
    /// replaced, unless `accept_old`: a restored old copy must not silently bring back a
    /// changed (maybe leaked) password.
    pub(crate) fn unlocked(
        &self,
        key: vault::Key,
        doc: Document,
        disk_bytes: &[u8],
        accept_old: bool,
        is_old_password: impl FnOnce() -> bool,
    ) -> Res<Open> {
        let path = self.path();
        let shadow_bytes = vault::read(&self.shadow()).ok();
        let seen = shadow_bytes.as_deref().and_then(vault::file_salt);
        let mut retired = self.retired_salts();
        if accept_old {
            // The user chose this copy: its password is the current one again.
            if retired.remove(&key.salt()) {
                self.set_salts(RETIRED, &retired);
            }
            let mut suspect = self.salts(SUSPECT);
            if suspect.remove(&key.salt()) {
                self.set_salts(SUSPECT, &suspect);
            }
        } else {
            // A password this device replaced, or saw another one in place of, whatever the
            // file says about itself.
            if retired.contains(&key.salt()) || self.salts(SUSPECT).contains(&key.salt()) {
                return Err(old_password().into());
            }
            // Another salt than last seen here: only a file that names ours as retired (a
            // password changed on another device) continues it, and only if the password is
            // not one this device replaced (sealed again under a fresh salt). Without a last
            // seen copy for this path (another file, an old path) the markers still decide.
            if seen != Some(key.salt()) {
                if seen.is_some_and(|seen| !doc.retired_salts.contains(&seen)) || is_old_password()
                {
                    return Err(old_password().into());
                }
                if let Some(seen) = seen {
                    self.retire_locally(seen);
                    self.retire_active_marker(seen);
                }
            }
        }
        self.file.touch();
        self.replaced();
        self.mark_active(&key);
        let shadow = shadow_bytes
            .and_then(|b| key.open(&b).ok())
            .and_then(|p| parse(&p).ok());
        let mut open = Open {
            disk: Disk::of(&path, disk_bytes),
            key,
            doc,
            conflict: None,
            pending: None,
        };
        match shadow.map(|ours| (sync::relation(&ours, &open.doc), ours)) {
            Some((relation @ (Relation::Older | Relation::Diverged), ours)) => {
                let theirs = std::mem::replace(&mut open.doc, ours);
                open.conflict = Some(Conflict {
                    theirs,
                    relation,
                    copy: None,
                });
            }
            _ => {
                let _ = private_dir(&self.data);
                let _ = vault::write_file(&self.shadow(), disk_bytes);
            }
        }
        Ok(open)
    }

    /// Before an edit: takes a newer version, refuses while the file is unreadable or foreign.
    /// `seen` is the file read just before (always read: a sync client may keep the time).
    pub(crate) fn refresh(&self, open: &mut Open, seen: Look) -> Res<()> {
        match self.judge(open, seen) {
            Check::Foreign { .. } => Err(foreign().into()),
            Check::OtherVersion { .. } => Err(other_version().into()),
            Check::Unreadable { damaged: false } => Err(busy().into()),
            // Latched until the file is locked and opened again: a file put back, deleted or
            // damaged afterwards must not let edits go out under the replaced password.
            _ if open.disk.foreign.is_some() => Err(foreign().into()),
            _ if open.disk.other_version.is_some() => Err(other_version().into()),
            _ => Ok(()),
        }
    }

    /// What the file as read means for the open state (no access to the file itself).
    fn judge(&self, open: &mut Open, seen: Look) -> Check {
        let st = seen.stat;
        let bytes = match seen.read {
            Ok(b) => b,
            // Deleted (e.g. by the sync client): the next save writes it again.
            Err(vault::Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                open.disk.stat = None;
                return Check::Unchanged;
            }
            // A read that failed proves nothing about the content: tried again, never taken
            // for damage (which would let a save replace the file).
            Err(vault::Error::Io(_)) => return Check::Unreadable { damaged: false },
            Err(_) => return unreadable(open, st),
        };
        let fp = fingerprint(&bytes);
        if fp == open.disk.fingerprint {
            open.disk.stat = st;
            open.disk.bad_reads = 0;
            return Check::Unchanged;
        }
        // Latched: nothing from the file is taken until a lock and an unlock, also what the
        // replaced key seals (whoever still knows that password can write it).
        if open.disk.foreign.is_some() {
            open.disk.stat = st;
            return Check::Foreign { new: false };
        }
        let theirs = match open.key.open(&bytes) {
            // Not read again until it changes (an edit reads it anyway, through `refresh`).
            Err(vault::Error::OtherKey) => {
                open.disk.foreign = Some(fp);
                open.disk.stat = st;
                // Kept past a lock: the open password may be the replaced one.
                self.add_salt(SUSPECT, open.key.salt());
                return Check::Foreign { new: true };
            }
            // A header this version does not know: a newer program wrote it.
            Err(vault::Error::UnsupportedVersion(_) | vault::Error::KdfOutOfRange) => {
                let new = open.disk.other_version != Some(fp);
                open.disk.other_version = Some(fp);
                open.disk.stat = st;
                return Check::OtherVersion { new };
            }
            Err(_) => return unreadable(open, st),
            Ok(plain) => match parse(&plain) {
                Ok(doc) => doc,
                Err(_) => {
                    let new = open.disk.other_version != Some(fp);
                    open.disk.other_version = Some(fp);
                    open.disk.stat = st;
                    return Check::OtherVersion { new };
                }
            },
        };
        open.disk = Disk {
            fingerprint: fp,
            stat: st,
            bad_reads: 0,
            bytes,
            foreign: None,
            other_version: open.disk.other_version,
        };
        match sync::relation(&open.doc, &theirs) {
            Relation::Same => Check::Unchanged,
            Relation::Newer => {
                let _ = vault::write_file(&self.shadow(), &open.disk.bytes);
                open.doc = theirs;
                self.replaced();
                // Continues ours: whatever conflicted with the file is settled there.
                if open.conflict.as_ref().is_some_and(|c| c.copy.is_none()) {
                    open.conflict = None;
                }
                Check::Reloaded
            }
            relation => {
                open.conflict = Some(Conflict {
                    theirs,
                    relation,
                    copy: None,
                });
                Check::Conflict
            }
        }
    }

    /// Looks for conflict copies a sync client made of the vault file (e.g.
    /// `hosts.sync-conflict-….mrmv`, `hosts (conflicted copy).mrmv`): regular files next to
    /// it whose name starts the same and whose header carries our salt. One file at a time:
    /// read without holding the store lock, then decrypted under it and dropped. Files that
    /// are not usable copies are remembered (until they change). Copies ours already
    /// contains are moved aside; the first other one becomes the conflict. `limit`: files and
    /// bytes to read per scan (`None`: all, for the password change). Returns whether a
    /// conflict is now pending.
    pub(crate) fn scan_copies(&self, limit: Option<usize>) -> bool {
        self.scan_copies_counting(limit).0
    }

    /// [`Store::scan_copies`], also counting old copies of ours that could not be moved out.
    fn scan_copies_counting(&self, limit: Option<usize>) -> (bool, usize) {
        let mut stuck = 0;
        let Some((salt, pending)) = self
            .lock()
            .as_ref()
            // A latched foreign key takes no version from elsewhere, copies neither.
            .map(|o| {
                let settled = o.conflict.is_some() || o.disk.foreign.is_some();
                (o.key.salt(), settled)
            })
        else {
            return (false, 0);
        };
        if pending {
            return (false, 0);
        }
        let path = self.path();
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return (false, 0);
        };
        // In this device's own folder there is no sync client, and the backups live there.
        if same_dir(dir, &self.data) {
            return (false, 0);
        }
        let name = name.to_string_lossy().into_owned();
        let stem = name.split('.').next().unwrap_or(&name).to_string();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return (false, 0);
        };
        let remember = |key: NotCopy| {
            let mut known = self
                .file
                .not_copies
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if known.len() < 10_000 {
                known.insert(key);
            }
        };
        let (mut files, mut bytes_read) = (0usize, 0u64);
        for entry in entries.flatten().take(5000) {
            if limit.is_some_and(|l| files >= l || bytes_read >= SCAN_BUDGET) {
                break;
            }
            let n = entry.file_name().to_string_lossy().into_owned();
            if n == name || n.starts_with('.') || !n.starts_with(&stem) {
                continue;
            }
            let candidate = entry.path();
            let key = (salt, candidate.clone(), stat(&candidate));
            // Without a limit (a password change) everything is looked at again.
            let known = limit.is_some()
                && self
                    .file
                    .not_copies
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .contains(&key);
            if known {
                continue;
            }
            let head = vault::read_head(&candidate, vault::HEADER_BYTES);
            // A read that failed (a share that went away) proves nothing: not remembered.
            if matches!(head, Err(vault::Error::Io(_))) {
                stuck += usize::from(limit.is_none());
                continue;
            }
            if !head.is_ok_and(|h| vault::file_salt(&h) == Some(salt)) {
                // Not ours (another file, an old password): never read again unless it changes.
                remember(key);
                continue;
            }
            let bytes = match vault::read(&candidate) {
                Ok(b) => b,
                Err(vault::Error::Io(_)) => {
                    stuck += usize::from(limit.is_none());
                    continue;
                }
                Err(_) => {
                    remember(key);
                    continue;
                }
            };
            files += 1;
            bytes_read += bytes.len() as u64;
            let stale = {
                let mut guard = self.lock();
                let Some(open) = guard.as_mut() else {
                    return (false, 0);
                };
                match open.key.open(&bytes).ok().and_then(|p| parse(&p).ok()) {
                    // Our header but not a readable version: junk, remembered.
                    None => {
                        drop(guard);
                        remember(key);
                        continue;
                    }
                    Some(theirs) => match sync::relation(&open.doc, &theirs) {
                        Relation::Same | Relation::Older => true,
                        relation if open.conflict.is_none() => {
                            open.conflict = Some(Conflict {
                                theirs,
                                relation,
                                copy: Some(candidate.clone()),
                            });
                            false
                        }
                        _ => false,
                    },
                }
            };
            // One that stays (no room aside, or it cannot be removed) is not read again until
            // it changes: it would use up the scan's budget and hide newer copies.
            if stale && !self.move_aside(&candidate, &bytes) {
                stuck += 1;
                remember(key);
            }
        }
        let conflict = self.lock().as_ref().is_some_and(|o| o.conflict.is_some());
        (conflict, stuck)
    }

    /// Settles the conflict with the version (or the hosts) the user picked. What is not kept
    /// stays aside in this device's data directory (after picking host by host: both versions).
    /// `view`: [`ConflictView::seen`] of what the user looked at; needed to pick by host.
    /// The saved version names both in its history, so every
    /// device sees it as the newer one. On failure the conflict stays as it was.
    pub(crate) fn resolve(&self, keep: Keep, view: Option<&str>) -> Res<()> {
        // Read before the lock, as for any edit: a version written since is taken first (and
        // may settle the conflict on its own).
        let seen = look(&self.path());
        let _writing = self.writer();
        let copy = self.with_open(|open| {
            // The version the user was shown: one that arrived meanwhile is not picked unseen.
            let shown = open
                .conflict
                .as_ref()
                .map(|c| (c.theirs.version(), c.copy.clone()));
            self.refresh(open, seen)?;
            if let (Some((version, copy)), Some(now)) = (shown, open.conflict.as_mut()) {
                if now.theirs.version() != version {
                    return Err(changed_meanwhile());
                }
                // The same version read again from the file: still the sync client's copy.
                if now.copy.is_none() {
                    now.copy = copy;
                }
            }
            let c = open.conflict.take().ok_or(trs!(
                "Nie ma konfliktu do rozstrzygnięcia.",
                "There is no conflict to resolve."
            ))?;
            let ours = open.doc.clone();
            let outdated = match view {
                Some(view) => view != seen_ids(&ours, &c.theirs),
                None => matches!(keep, Keep::Each { .. }),
            };
            let built = match &keep {
                _ if outdated => Err(changed_meanwhile()),
                Keep::Ours => Ok((ours.clone(), vec![(&c.theirs, "druga-wersja")])),
                Keep::Theirs => Ok((c.theirs.clone(), vec![(&ours, "ta-wersja")])),
                Keep::Each { hosts, rest } => {
                    let picks = hosts.iter().map(|(id, s)| (*id, s.0)).collect();
                    sync::merge(&ours, &c.theirs, &picks, rest.map(|s| s.0))
                        .map(|m| (m, vec![(&c.theirs, "druga-wersja"), (&ours, "ta-wersja")]))
                        .map_err(merge_error)
                }
            };
            let saved = built.and_then(|(mut next, aside)| {
                for (doc, label) in aside {
                    if let Some(v) = doc.version()
                        && !next.history.contains(&v)
                    {
                        next.history.push(v);
                    }
                    self.keep_aside(&open.key, doc, label)?;
                }
                // A pick is not an edit of a form: what was loaded before is out of date.
                self.replaced();
                self.save(open, next, None)
            });
            match saved {
                Ok(()) => Ok(c.copy),
                Err(e) => {
                    open.conflict = Some(c);
                    Err(e)
                }
            }
        })?;
        // The copy's content is kept (aside, or as the file itself): its original in the sync
        // folder only has to go. After the lock, and only unlinked: nothing is opened there.
        if let Some(copy) = copy {
            let _ = std::fs::remove_file(copy);
        }
        Ok(())
    }

    /// Re-encrypts everything with `new` (password change), after the caller checked the
    /// current password: the file (which records the old password as retired), the backups,
    /// the last seen version and the versions kept aside. Backups that cannot be re-encrypted
    /// stay and are listed (the user decides); files of another vault in `conflicts/` stay.
    /// Returns a warning when something else could not be handled.
    /// `expected`: the salt of the key the caller checked the user against (current password
    /// or YubiKey); another key in memory by now (locked and reopened) refuses the change.
    pub(crate) fn change_key(
        &self,
        new: vault::Key,
        expected: Option<[u8; 16]>,
    ) -> Res<PasswordChanged> {
        // Copies still lying in the sync folder would keep the old password: move them out.
        let stuck = self.scan_copies_counting(None).1;
        let _writing = self.writer();
        let seen = look(&self.path());
        let failed = self.with_open(|open| {
            if expected.is_some_and(|s| s != open.key.salt()) {
                return Err(trs!(
                    "Plik z hostami zmienił się w międzyczasie. Spróbuj ponownie.",
                    "The hosts file changed in the meantime. Try again."
                )
                .into());
            }
            self.refresh(open, seen)?;
            if open.conflict.is_some() {
                return Err(conflict_pending().into());
            }
            let mut doc = open.doc.clone();
            doc.retire_salt(open.key.salt());
            self.save(open, doc, Some(&new))?;
            self.retire_locally(open.key.salt());
            self.keep_password_marker(&open.key);
            let old = std::mem::replace(&mut open.key, new);
            let path = self.path();
            // Markers of earlier paths hold the old key too; its retired one was just written.
            if let Ok(entries) = std::fs::read_dir(&self.data) {
                for e in entries.flatten() {
                    // Only this key's: other hosts files keep theirs.
                    if e.file_name()
                        .to_string_lossy()
                        .starts_with("active-password-")
                        && vault::read_head(&e.path(), vault::HEADER_BYTES)
                            .is_ok_and(|h| old.owns(&h))
                    {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
            self.mark_active(&open.key);
            let backups = self.backups(&path);
            let _ = std::fs::remove_file(PathBuf::from(format!("{}.bak.tmp", backups.display())));
            remove_temp_files(&path);
            remove_temp_files(&backups);
            let mut failed = 0;
            // `save` just wrote the last seen version with the new key; if that write failed,
            // the old one (old key) must not stay.
            let shadow = self.shadow();
            if !vault::read_head(&shadow, vault::HEADER_BYTES).is_ok_and(|h| open.key.owns(&h)) {
                let _ = std::fs::remove_file(&shadow);
            }
            let mut stale = Vec::new();
            let mut remembered = Vec::new();
            for copy in vault::backup_paths(&backups) {
                match old.rekey_file(&copy, &open.key, vault::Leftover::KeepAll) {
                    Ok(vault::Rekeyed::Kept) | Err(_) => {
                        let name = copy.file_name().unwrap_or_default();
                        stale.push(name.to_string_lossy().into_owned());
                        remembered.extend(stat(&copy));
                    }
                    Ok(_) => {}
                }
            }
            // Under the store lock: locking right after still clears it.
            *self.stale() = remembered;
            // Last seen versions of this vault under earlier paths (before a move) too;
            // those of other vaults stay as they are.
            if let Ok(entries) = std::fs::read_dir(&self.data) {
                for e in entries.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if n.starts_with("last-seen-") && n.ends_with(".mrmv") {
                        failed += usize::from(
                            old.rekey_file(&e.path(), &open.key, vault::Leftover::KeepForeign)
                                .is_err(),
                        );
                    }
                }
            }
            if let Ok(entries) = std::fs::read_dir(self.conflicts_dir()) {
                for e in entries.flatten() {
                    failed += usize::from(
                        old.rekey_file(&e.path(), &open.key, vault::Leftover::KeepAll)
                            .is_err(),
                    );
                }
            }
            // Kept aside under a password replaced earlier (here or on another device).
            let retired = self.retired_salts();
            if let Ok(entries) = std::fs::read_dir(self.conflicts_dir()) {
                for e in entries.flatten() {
                    failed += usize::from(
                        vault::read_head(&e.path(), vault::HEADER_BYTES)
                            .ok()
                            .and_then(|h| vault::file_salt(&h))
                            // The old key's own were tried above.
                            .is_some_and(|s| s != old.salt() && retired.contains(&s)),
                    );
                }
            }
            Ok((failed, old.salt(), stale))
        })?;
        let (failed, old_salt, stale) = failed;
        // YubiKey entries hold the old file key: they open nothing any more.
        crate::yubikey::forget_all(self, old_salt);
        let local = (failed > 0).then(|| {
            tr!("Hasło zmienione, ale {failed} kopii na tym komputerze nie udało się przeszyfrować ani usunąć.", "Password changed, but {failed} copies on this computer could not be re-encrypted or removed.")
        });
        let synced = (stuck > 0).then(|| {
            tr!("W folderze pliku z hostami zostały kopie ze starym hasłem ({stuck}): usuń je ręcznie.", "Copies with the old password are left in the hosts file's folder ({stuck}): remove them by hand.")
        });
        let warning = match (local, synced) {
            (Some(a), Some(b)) => Some(format!("{a} {b}")),
            (a, b) => a.or(b),
        };
        Ok(PasswordChanged { warning, stale })
    }

    /// Deletes the backups the last password change listed, wherever rotation moved them
    /// since; a slot holding anything else (or what the key opens) stays. An error names what
    /// is left that the key does not open.
    fn delete_stale_backups(&self) -> Res<()> {
        let _writing = self.writer();
        self.with_open(|open| {
            let mut stale = self.stale();
            let mut left = Vec::new();
            let mut error = None;
            let mut closed = Vec::new();
            for copy in vault::backup_paths(&self.backups(&self.path())) {
                let Some(found) = stat(&copy) else {
                    continue;
                };
                if vault::read(&copy).is_ok_and(|b| open.key.open(&b).is_ok()) {
                    continue;
                }
                if stale.contains(&found) {
                    match std::fs::remove_file(&copy) {
                        Ok(()) => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(e) => {
                            left.push(found);
                            error = Some(e);
                        }
                    }
                }
                let name = copy.file_name().unwrap_or_default();
                closed.push(name.to_string_lossy().into_owned());
            }
            *stale = left;
            let names = closed.join(", ");
            let why = error.map(|e| format!(" ({e})")).unwrap_or_default();
            if closed.is_empty() {
                Ok(())
            } else {
                Err(tr!(
                    "Zostały kopie, których obecne hasło nie otwiera: {names}{why}",
                    "Copies the current password does not open are left: {names}{why}"
                ))
            }
        })
    }

    /// Moves a sync client's conflict copy out of the sync folder into this device's data
    /// directory (the newest `MAX_KEPT` are kept there, older ones deleted).
    /// `bytes` is what was read (as a regular file, size-limited) and verified: that is what
    /// is kept, and the original is only unlinked, never opened again.
    /// Whether the copy is gone from the sync folder.
    fn move_aside(&self, copy: &Path, bytes: &[u8]) -> bool {
        let dir = self.conflicts_dir();
        if private_dir(&dir).is_err() {
            return false;
        }
        let name = shown_name(&copy.file_name().unwrap_or_default().to_string_lossy());
        // Marked, so that pruning keeps these apart from what the user's own choices kept.
        let kept = dir.join(format!("{}-{FROM_SYNC}{name}", now()));
        if vault::write_file(&kept, bytes).is_err() {
            return false;
        }
        prune_kept(&dir, &kept);
        std::fs::remove_file(copy).is_ok()
    }

    /// Keeps the version the user did not pick, encrypted, in this device's data directory.
    fn keep_aside(&self, key: &vault::Key, doc: &Document, label: &str) -> Res<()> {
        let bytes = key.seal(&doc.to_json()).map_err(vault_error)?;
        let dir = self.conflicts_dir();
        private_dir(&dir).map_err(|e| {
            tr!(
                "Nie udało się zachować drugiej wersji: {e}",
                "Could not keep the other version: {e}"
            )
        })?;
        let kept = dir.join(format!("{}-{label}.mrmv", now()));
        vault::write_file(&kept, &bytes).map_err(|e| {
            tr!(
                "Nie udało się zachować drugiej wersji: {e}",
                "Could not keep the other version: {e}"
            )
        })?;
        prune_kept(&dir, &kept);
        Ok(())
    }
}

/// Removes leftover temporary files of `path` (`.<name>.<random>.tmp`, after a crash).
fn remove_temp_files(path: &Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return;
    };
    let prefix = format!(".{}.", name.to_string_lossy());
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with(&prefix) && n.ends_with(".tmp") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Deletes the oldest versions in `conflicts/` beyond [`MAX_KEPT`]. Only files named as this
/// app names them (`<seconds>-…`) count, and only those of `newest`'s kind (from the sync
/// folder or not): whoever writes there cannot push the others out. `newest` always stays.
fn prune_kept(dir: &Path, newest: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let from_sync = |p: &Path| {
        p.file_name()
            .and_then(|n| n.to_str()?.split_once('-'))
            .is_some_and(|(_, rest)| rest.starts_with(FROM_SYNC))
    };
    let mut older: Vec<(u64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let time = e.file_name().to_str()?.split_once('-')?.0.parse().ok()?;
            Some((time, e.path()))
        })
        .filter(|(_, p)| p != newest && from_sync(p) == from_sync(newest))
        .collect();
    older.sort();
    let excess = older.len().saturating_sub(MAX_KEPT - 1);
    for (_, path) in older.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

/// Replaced-password markers checked at an unlock with an unknown salt (newest first).
const MAX_PASSWORD_MARKERS: usize = 8;
/// Versions kept aside in `conflicts/` at most.
const MAX_KEPT: usize = 50;
/// Name part of a version that came from the sync folder; [`MAX_KEPT`] of those on their own.
const FROM_SYNC: &str = "sync-";
/// Bytes a periodic or unlock-time scan for conflict copies reads at most.
const SCAN_BUDGET: u64 = 64 * 1024 * 1024;

fn unreadable(open: &mut Open, st: Option<(u64, SystemTime)>) -> Check {
    open.disk.bad_reads = open.disk.bad_reads.saturating_add(1);
    let damaged = open.disk.bad_reads >= BAD_READS;
    if damaged {
        // Stop re-reading until it changes again; a save may now replace it (the backups hold
        // the last version read on this computer, not this one).
        open.disk.stat = st;
    }
    Check::Unreadable { damaged }
}

/// Locks: wipes the key (and documents), then stops connects in progress. Open sessions keep
/// running behind the lock screen (decision of the user, 2026-12-04), without the keyboard:
/// Windows' own client in a tab is hidden and mstsc's window minimized; either one sharing
/// smart cards is closed (they cannot be taken from it); session logs and offers of local
/// files to RDP servers end. Nothing new can start until the file is unlocked (connecting needs the file).
pub fn lock_now(store: &Store, sessions: &Sessions) {
    let open = store.end_session();
    drop(open);
    crate::import::forget_picked();
    sessions.cancel_pending();
    sessions.locked();
    crate::embed::hide_all();
    // A password waiting for mstsc does not stay behind the lock screen.
    mstsc::forget_credentials();
}

/// Background work while the app runs: auto-lock (its own task, no file access, so a hung
/// network share cannot keep the file open) and checking the file (every 2 s, conflict
/// copies every ~20 s; reads happen on a blocking thread). The tray icon is redrawn by a
/// task of its own too.
pub fn start(app: AppHandle) {
    let lock_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(POLL);
        loop {
            interval.tick().await;
            // It waits for the store lock, which a save to a slow share may hold: not on an
            // async thread, and one at a time.
            let app = lock_app.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || {
                auto_lock(&app.state::<Store>(), &app.state::<Sessions>());
            })
            .await;
        }
    });
    // On its own: redrawing the icon can hang (the main thread, the desktop's tray) and must
    // not hold up the auto-lock.
    let tray_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(POLL);
        loop {
            interval.tick().await;
            let app = tray_app.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || crate::tray::refresh(&app)).await;
        }
    });
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(POLL);
        let mut n: u32 = 0;
        loop {
            interval.tick().await;
            n = n.wrapping_add(1);
            let app = app.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || {
                tick(&app.state::<Store>(), n);
            })
            .await;
        }
    });
}

pub(crate) fn auto_lock(store: &Store, sessions: &Sessions) {
    auto_lock_after(store, sessions, mstsc::input_idle);
}

/// Keys and mouse this recent count: the check runs every [`POLL`].
const RECENT_INPUT: Duration = Duration::from_secs(10);

/// `idle`: how long ago this computer last had keyboard or mouse input.
fn auto_lock_after(store: &Store, sessions: &Sessions, idle: fn() -> Duration) {
    {
        let open = store.lock();
        if open.is_none() {
            return;
        }
        // Unlocked by whichever way: sessions open since before the lock hear of it here.
        // Under the store lock, so never after a lock that came meanwhile.
        sessions.unlocked();
    }
    if let Some(minutes) = store.file.auto_lock_due() {
        lock_now(store, sessions);
        store.file.emit(FileEvent::Locked {
            reason: tr!(
                "Plik zablokowano po {minutes} min bez aktywności.",
                "The file was locked after {minutes} min without activity."
            ),
        });
    } else if sessions.transferring() || (sessions.windows_client_open() && idle() < RECENT_INPUT) {
        // Work in Windows' own client never reaches the page (so the system is asked whether
        // anyone types at all), and a long transfer needs no keys (decisions of the user,
        // 2026-12-03). Checked after the due time, so a long sleep still locks.
        store.file.touch();
    }
}

/// One check of the file. It is read without holding the store lock.
pub(crate) fn tick(store: &Store, n: u32) {
    let Some(known) = store.lock().as_ref().map(|o| o.disk.stat) else {
        return; // locked
    };
    let path = store.path();
    let st = stat(&path);
    let check = if st.is_none() || st != known {
        let seen = look(&path);
        let mut guard = store.lock();
        let Some(open) = guard.as_mut() else { return };
        // Saved here meanwhile (a password change): what was read is already old.
        if open.disk.stat != known {
            return;
        }
        store.judge(open, seen)
    } else if n.is_multiple_of(10) && store.scan_copies(Some(MAX_COPIES)) {
        Check::Conflict
    } else {
        Check::Unchanged
    };
    match check {
        Check::Foreign { new: true } => {
            store.file.emit(FileEvent::Foreign);
        }
        Check::OtherVersion { new: true } => {
            store.file.emit(FileEvent::OtherVersion);
        }
        Check::Reloaded => {
            let by = store
                .lock()
                .as_ref()
                .map(|o| (o.doc.saved_by.clone(), o.doc.saved_at));
            if let Some((saved_by, saved_at)) = by {
                store.file.emit(FileEvent::Reloaded { saved_by, saved_at });
            }
        }
        Check::Conflict => {
            store.file.emit(FileEvent::Conflict);
        }
        Check::Unreadable { damaged: true } => {
            store.file.emit(FileEvent::Unreadable);
        }
        Check::Unchanged
        | Check::Unreadable { damaged: false }
        | Check::Foreign { new: false }
        | Check::OtherVersion { new: false } => {}
    }
}

// ---- commands ----

/// The UI's channel for file events; kept across lock and unlock.
#[tauri::command]
pub fn vault_events(store: State<'_, Store>, events: Channel<FileEvent>) {
    *store
        .file
        .events
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(events);
}

/// The user did something in the app (resets the auto-lock timer).
#[tauri::command]
pub fn vault_activity(store: State<'_, Store>) {
    store.file.touch();
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionView {
    saved_by: String,
    saved_at: u64,
    hosts: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictView {
    /// The other version is an older copy of ours (restored or rolled back).
    older: bool,
    /// The other version was saved earlier than ours (whatever its history says).
    older_date: bool,
    /// The other version is a sync client's conflict copy with this name.
    copy: Option<String>,
    ours: VersionView,
    theirs: VersionView,
    /// Ids of both versions, handed back with the pick: one made of an outdated view is refused.
    seen: String,
    hosts: Vec<HostView>,
    /// What is not a host, by name, and how the default settings differ.
    rest: Vec<String>,
    rest_changes: Vec<Change>,
    /// The folders whose settings differ, or that only one version has with settings.
    folders: Vec<HostView>,
    more: bool,
}

/// A differing host: its path in each version (`None`: not there) and how they differ.
#[derive(Serialize)]
struct HostView {
    id: Uuid,
    ours: Option<String>,
    theirs: Option<String>,
    changes: Vec<Change>,
}

fn seen_ids(ours: &Document, theirs: &Document) -> String {
    format!("{:?} {:?}", ours.version(), theirs.version())
}

/// Fields that differ, ours to theirs. Passwords and tokens: only whether one is set
/// (`true`), never the value; notes: only the field's name.
fn setting_changes(
    section: &'static str,
    (ours, a): (&Document, &Settings),
    (theirs, b): (&Document, &Settings),
    out: &mut Vec<Change>,
) {
    let mut push = |field: &str, from: Option<Value>, to: Option<Value>| {
        out.push(Change {
            section,
            field: field.to_string(),
            from: from.map(readable),
            to: to.map(readable),
        });
    };
    let set = |s: &Option<model::Secret>| s.as_ref().map(|_| Value::Bool(true));
    if a.password != b.password {
        push("password", set(&a.password), set(&b.password));
    }
    if a.proxmox_token != b.proxmox_token {
        push(
            "proxmox_token",
            set(&a.proxmox_token),
            set(&b.proxmox_token),
        );
    }
    let (mut x, mut y) = (fields(a), fields(b));
    // Compared as stored: two bastions (or key maps) of one name still differ.
    let names: std::collections::BTreeSet<String> = x
        .keys()
        .chain(y.keys())
        .filter(|f| x.get(*f) != y.get(*f))
        .cloned()
        .collect();
    // Ids of other nodes and of own key maps: shown by name (and address).
    for (doc, s, map) in [(ours, a, &mut x), (theirs, b, &mut y)] {
        let name = |id: Uuid| {
            doc.find(id).map(|n| match &n.kind {
                Kind::Host { address } => Value::String(format!("{} ({address})", n.name)),
                Kind::Folder { .. } => Value::String(n.name.clone()),
            })
        };
        for (field, id) in [("jump", s.jump), ("proxmox_host", s.proxmox_host)] {
            if let Some(name) = id.and_then(name) {
                map.insert(field.into(), name);
            }
        }
        if let Some(KeyMap::Custom(id)) = s.keymap
            && let Some(m) = doc.keymaps.iter().find(|m| m.id == id)
        {
            map.insert("keymap".into(), serde_json::json!({ "custom": m.name }));
        }
    }
    for f in names {
        push(&f, x.remove(&f), y.remove(&f));
    }
}

// shortcut: a tree walk per differing node; index the nodes if thousands differ.
/// How a host or folder differs. One that only one version has is compared with an empty one:
/// its address and settings are what picking it brings.
fn host_view(ours: &Document, theirs: &Document, h: sync::HostDiff) -> HostView {
    let mut changes = Vec::new();
    let (a, b) = (ours.find(h.id), theirs.find(h.id));
    let both = a.is_some() && b.is_some();
    let text = |v: &str| Some(Value::String(crate::approvals::shown(v)));
    let folder = |p: &Option<String>| {
        let p = p.as_deref().unwrap_or_default();
        text(p.rsplit_once('/').map_or("/", |f| f.0))
    };
    let mut push = |field: &str, from, to| {
        changes.push(Change {
            section: "terminal",
            field: field.into(),
            from,
            to,
        });
    };
    if let (Some(a), Some(b)) = (a, b)
        && a.name != b.name
    {
        push("name", text(&a.name), text(&b.name));
    }
    let address = |n: Option<&Node>| match n.map(|n| &n.kind) {
        Some(Kind::Host { address }) => text(address),
        _ => None,
    };
    if address(a) != address(b) {
        push("address", address(a), address(b));
    }
    if both && h.moved {
        push("folder", folder(&h.ours), folder(&h.theirs));
    }
    if a.map_or("", |n| &n.notes) != b.map_or("", |n| &n.notes) {
        push("notes", None, None);
    }
    let notes = |n: Option<&'_ Node>| n.map(|n| n.connection_notes.clone()).unwrap_or_default();
    if notes(a) != notes(b) {
        push("connection_notes", None, None);
    }
    // A folder's colour is its own field, not a setting.
    let color = |n: Option<&Node>| {
        n.and_then(|n| n.color)
            .and_then(|c| serde_json::to_value(c).ok())
    };
    if color(a) != color(b) {
        push("appearance.tabColor", color(a), color(b));
    }
    let empty = Settings::default();
    setting_changes(
        "terminal",
        (ours, a.map_or(&empty, |n| &n.settings)),
        (theirs, b.map_or(&empty, |n| &n.settings)),
        &mut changes,
    );
    // Names are the other device's text.
    let shown = |p: Option<String>| p.map(|p| crate::approvals::shown(&p));
    HostView {
        id: h.id,
        ours: shown(h.ours),
        theirs: shown(h.theirs),
        changes,
    }
}

/// How the default settings of the two versions differ.
fn default_changes(ours: &Document, theirs: &Document) -> Vec<Change> {
    let mut out = Vec::new();
    for (group, section) in [(Group::Terminal, "terminal"), (Group::Rdp, "rdp")] {
        setting_changes(
            section,
            (ours, ours.defaults_of(group)),
            (theirs, theirs.defaults_of(group)),
            &mut out,
        );
    }
    out
}

fn version_view(doc: &Document) -> VersionView {
    fn hosts(nodes: &[Node]) -> usize {
        nodes
            .iter()
            .map(|n| match &n.kind {
                Kind::Host { .. } => 1,
                Kind::Folder { children } => hosts(children),
            })
            .sum()
    }
    VersionView {
        saved_by: doc.saved_by.clone(),
        saved_at: doc.saved_at,
        hosts: hosts(&doc.nodes),
    }
}

/// The pending conflict, if any (names only, never passwords).
#[tauri::command]
pub fn vault_conflict(store: State<'_, Store>) -> Res<Option<ConflictView>> {
    store.with_open(|open| {
        Ok(open.conflict.as_ref().map(|c| {
            let d = sync::diff(&open.doc, &c.theirs);
            ConflictView {
                older: c.relation == Relation::Older,
                older_date: c.theirs.saved_at < open.doc.saved_at,
                copy: c
                    .copy
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| shown_name(&n.to_string_lossy())),
                ours: version_view(&open.doc),
                theirs: version_view(&c.theirs),
                seen: seen_ids(&open.doc, &c.theirs),
                hosts: d
                    .hosts
                    .into_iter()
                    .map(|h| host_view(&open.doc, &c.theirs, h))
                    .collect(),
                rest: d.rest,
                rest_changes: default_changes(&open.doc, &c.theirs),
                folders: d
                    .folders
                    .into_iter()
                    .map(|f| host_view(&open.doc, &c.theirs, f))
                    .filter(|f| !f.changes.is_empty())
                    .collect(),
                more: d.more,
            }
        }))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Keep {
    Ours,
    Theirs,
    /// Every differing host on its own, the rest (when it differs) as one.
    Each {
        hosts: HashMap<Uuid, Side>,
        rest: Option<Side>,
    },
}

#[derive(Deserialize, Clone, Copy)]
#[serde(remote = "sync::Side", rename_all = "camelCase")]
enum SideDef {
    Ours,
    Theirs,
}

#[derive(Deserialize, Clone, Copy)]
pub struct Side(#[serde(with = "SideDef")] sync::Side);

fn merge_error(e: sync::MergeError) -> String {
    match e {
        sync::MergeError::Picks => changed_meanwhile(),
        sync::MergeError::Tree(e) => crate::store::tree_error(e),
        sync::MergeError::TooManyKeymaps => {
            trs!("Za dużo map klawiszy.", "Too many key maps.").into()
        }
    }
}

fn changed_meanwhile() -> String {
    trs!(
        "W międzyczasie przyszła inna wersja pliku. Sprawdź konflikt jeszcze raz.",
        "Another version of the file arrived meanwhile. Check the conflict again."
    )
    .into()
}

/// Settles the conflict with the version the user picked (see [`Store::resolve`]).
#[tauri::command(async)]
pub fn vault_resolve(store: State<'_, Store>, keep: Keep, seen: Option<String>) -> Res<()> {
    store.resolve(keep, seen.as_deref())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    vault_path: String,
    /// In this device's data directory (not a sync folder).
    local: bool,
    auto_lock_minutes: u32,
    log_folder: Option<String>,
    download_folder: Option<String>,
    confirm_quit: bool,
    update_check: bool,
    rdp_files_clipboard: bool,
    rdp_max_file_gb: u32,
    rdp_max_total_gb: u32,
    host_check_minutes: u32,
    /// The previous version's data folder (copied at the first start of Mugs), while it is
    /// there: it still opens with the password it had then.
    old_folder: Option<String>,
}

#[tauri::command]
pub fn settings_get(store: State<'_, Store>) -> SettingsView {
    let path = store.path();
    let config = Config::load(&store.data);
    let limits = config.rdp_limits();
    SettingsView {
        local: path == default_path(&store.data),
        vault_path: path.display().to_string(),
        auto_lock_minutes: store.file.auto_lock_minutes.load(Ordering::Relaxed),
        log_folder: config.log_folder.map(|p| p.display().to_string()),
        download_folder: config.download_folder.map(|p| p.display().to_string()),
        confirm_quit: config.confirm_quit,
        update_check: config.update_check,
        rdp_files_clipboard: config.rdp_files_clipboard,
        rdp_max_file_gb: (limits.file >> 30) as u32,
        rdp_max_total_gb: (limits.total >> 30) as u32,
        host_check_minutes: store.reach.minutes(),
        old_folder: crate::migrate::old_folder(&store.data).map(|p| p.display().to_string()),
    }
}

/// Removes the previous version's data folder (the user confirmed in the UI). Not while it
/// holds the hosts file in use.
#[tauri::command]
pub async fn old_data_remove(store: State<'_, Store>) -> Res<()> {
    store.require_unlocked()?;
    let Some(old) = crate::migrate::old_folder(&store.data) else {
        return Ok(());
    };
    if store.path().starts_with(&old) {
        return Err(trs!(
            "Plik z hostami w użyciu leży w tym folderze.",
            "The hosts file in use is in this folder."
        )
        .into());
    }
    // `remove_dir_all` does not follow links inside the folder.
    tauri::async_runtime::spawn_blocking(move || std::fs::remove_dir_all(&old))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| {
            tr!(
                "Nie udało się usunąć folderu: {e}",
                "Could not remove the folder: {e}"
            )
        })
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub enum FolderKind {
    /// Session logs ("Zapis sesji: zawsze").
    Log,
    /// Files from servers.
    Download,
}

/// Picks (or with `clear` forgets) a folder of this computer; returns what is set now.
#[tauri::command]
pub async fn settings_folder<R: Runtime>(
    app: AppHandle<R>,
    store: State<'_, Store>,
    kind: FolderKind,
    clear: bool,
) -> Res<Option<String>> {
    store.require_unlocked()?;
    let picked = if clear {
        None
    } else {
        let Some(dir) = pick(&app, true).await else {
            let config = Config::load(&store.data);
            let slot = match kind {
                FolderKind::Log => &config.log_folder,
                FolderKind::Download => &config.download_folder,
            };
            return Ok(slot.as_ref().map(|p| p.display().to_string()));
        };
        Some(dir)
    };
    // After the dialog: the lock may have come meanwhile, and the settings may have changed.
    store.require_unlocked()?;
    if let Some(dir) = &picked {
        // The same rules as a folder picked for each save: never the program's own or a
        // hidden one (a server's file there could act as a key, setting or program).
        crate::rdp_files::check_save_folder(&store, dir)?;
    }
    let mut config = Config::load(&store.data);
    let slot = match kind {
        FolderKind::Log => &mut config.log_folder,
        FolderKind::Download => &mut config.download_folder,
    };
    *slot = picked;
    let now = slot.as_ref().map(|p| p.display().to_string());
    config.save(&store.data)?;
    Ok(now)
}

#[tauri::command]
pub fn settings_confirm_quit(store: State<'_, Store>, on: bool) -> Res<()> {
    store.require_unlocked()?;
    let mut config = Config::load(&store.data);
    config.confirm_quit = on;
    config.save(&store.data)
}

#[tauri::command]
pub fn set_system_titlebar(store: State<'_, Store>, on: bool) -> Res<()> {
    store.require_unlocked()?;
    let mut config = Config::load(&store.data);
    config.system_titlebar = on;
    config.save(&store.data)
}

#[tauri::command]
pub fn settings_update_check(store: State<'_, Store>, on: bool) -> Res<()> {
    store.require_unlocked()?;
    let mut config = Config::load(&store.data);
    config.update_check = on;
    config.save(&store.data)
}

/// Files copied in an RDP session: the mode and the size limits (whole GB), checked here.
#[tauri::command]
pub fn settings_rdp_files(
    store: State<'_, Store>,
    clipboard: bool,
    max_file_gb: u32,
    max_total_gb: u32,
) -> Res<()> {
    store.require_unlocked()?;
    crate::rdp_files::Limits::from_gb(max_file_gb, max_total_gb)?;
    let mut config = Config::load(&store.data);
    config.rdp_files_clipboard = clipboard;
    config.rdp_max_file_gb = max_file_gb;
    config.rdp_max_total_gb = max_total_gb;
    config.save(&store.data)
}

/// Remembers on this computer how a host's desktop is scaled: "fit" (the default), "1:1",
/// "2x" or "3x".
#[tauri::command]
pub fn settings_rdp_scaling(store: State<'_, Store>, host: uuid::Uuid, mode: String) -> Res<()> {
    store.require_unlocked()?;
    let mut config = Config::load(&store.data);
    if mode == "fit" {
        config.rdp_scaling.remove(&host.to_string());
    } else if SCALINGS.contains(&mode.as_str()) {
        config.rdp_scaling.insert(host.to_string(), mode);
    } else {
        return Err(trs!("Nieznane skalowanie.", "Unknown scaling.").into());
    }
    config.save(&store.data)
}

/// The user said yes to closing with sessions open.
#[tauri::command]
pub fn app_quit<R: Runtime>(app: AppHandle<R>) {
    app.exit(0);
}

#[tauri::command]
pub fn settings_auto_lock(store: State<'_, Store>, minutes: u32) -> Res<()> {
    store.require_unlocked()?;
    if !AUTO_LOCK_CHOICES.contains(&minutes) {
        return Err(trs!(
            "Niedozwolony czas automatycznej blokady.",
            "This auto-lock time is not allowed."
        )
        .into());
    }
    let mut config = Config::load(&store.data);
    config.auto_lock_minutes = minutes;
    config.save(&store.data)?;
    store
        .file
        .auto_lock_minutes
        .store(minutes, Ordering::Relaxed);
    store.file.touch();
    Ok(())
}

/// Where files from a server go: the download folder set on this computer, else one the user
/// picks now (`None`: cancelled). The caller still checks it (`check_save_folder`).
pub(crate) async fn download_folder<R: Runtime>(
    app: &AppHandle<R>,
    store: &Store,
) -> Option<PathBuf> {
    match Config::load(&store.data)
        .download_folder
        .filter(|d| d.is_dir())
    {
        Some(d) => Some(d),
        None => pick(app, true).await,
    }
}

pub(crate) async fn pick<R: Runtime>(app: &AppHandle<R>, folder: bool) -> Option<PathBuf> {
    use tauri_plugin_dialog::DialogExt as _;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let dialog = app.dialog().file();
    if folder {
        dialog.pick_folder(move |p| {
            let _ = tx.send(p);
        });
    } else {
        dialog
            .add_filter(trs!("Plik z hostami", "Hosts file"), &["mrmv"])
            .pick_file(move |p| {
                let _ = tx.send(p);
            });
    }
    rx.await.ok().flatten().and_then(|p| p.into_path().ok())
}

fn remember_path(store: &Store, path: &Path) -> Res<()> {
    let mut config = Config::load(&store.data);
    config.vault = (path != default_path(&store.data)).then(|| path.to_path_buf());
    config.save(&store.data)
}

/// A copy kept on this device ([`Store::copies`]): which one, and what it says about itself.
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CopyView {
    /// `last-seen`, `bak1`, `bak2` or `bak3`.
    which: String,
    saved_by: String,
    saved_at: u64,
    hosts: usize,
}

/// A copy that opened with the password typed.
struct Opened {
    which: String,
    bytes: Vec<u8>,
    /// Shared by the copies of one password (`vault::Key` is not `Clone`).
    key: std::rc::Rc<vault::Key>,
    doc: Document,
}

impl Store {
    /// Copies on this device that open with `password` while the main file does not: only
    /// when the main file is damaged (unreadable, not a vault file, or sealed with the same
    /// password but broken). A main file with another password (changed on another computer)
    /// gets no offer: an old copy must not replace a newer file. Nothing is written.
    fn copies(&self, password: &[u8], only: Option<&str>) -> Vec<Opened> {
        let path = self.path();
        let main_salt = match vault::read(&path) {
            Ok(bytes) => match vault::open(&bytes, password) {
                // Opens, or a newer program wrote it: no older copy is to replace it.
                Ok(_) | Err(vault::Error::UnsupportedVersion(_) | vault::Error::KdfOutOfRange) => {
                    return Vec::new();
                }
                Err(_) => vault::file_salt(&bytes),
            },
            // A read that failed (not a missing file) proves nothing about the content.
            Err(vault::Error::Io(e)) if e.kind() != std::io::ErrorKind::NotFound => {
                return Vec::new();
            }
            Err(_) => None,
        };
        let backups = self.backups(&path);
        // One key derivation for the copies of one password: the same salt and cost give
        // the same key, so the key of the first copy opens the others.
        let mut shared: Option<std::rc::Rc<vault::Key>> = None;
        let mut found: Vec<Opened> = std::iter::once(("last-seen".to_string(), self.shadow()))
            .chain(
                vault::backup_paths(&backups)
                    .into_iter()
                    .enumerate()
                    .map(|(i, p)| (format!("bak{}", i + 1), p)),
            )
            .filter(|(which, _)| only.is_none_or(|w| w == which))
            .filter_map(|(which, p)| {
                let bytes = vault::read(&p).ok()?;
                let salt = vault::file_salt(&bytes)?;
                if main_salt.is_some_and(|m| m != salt) {
                    return None;
                }
                let (key, plain) = match shared.as_ref().map(|k| (k.clone(), k.open(&bytes))) {
                    Some((key, Ok(plain))) => (key, plain),
                    // Same salt and cost: deriving again would give the same key and fail too.
                    Some((_, Err(e))) if !matches!(e, vault::Error::OtherKey) => return None,
                    _ => {
                        let (key, plain) = vault::open(&bytes, password).ok()?;
                        let key = std::rc::Rc::new(key);
                        shared.get_or_insert_with(|| key.clone());
                        (key, plain)
                    }
                };
                let doc = parse(&plain).ok()?;
                Some(Opened {
                    which,
                    bytes,
                    key,
                    doc,
                })
            })
            .collect();
        found.sort_by_key(|c| std::cmp::Reverse(c.doc.saved_at));
        found
    }
}

/// After an unlock failed: the copies that would open with this password instead (newest
/// first). Empty for a mistyped password or a file whose password was changed elsewhere.
// Off the main thread: a key derivation for the main file and one for its copies.
#[tauri::command]
pub async fn vault_copies<R: Runtime>(app: AppHandle<R>, password: String) -> Res<Vec<CopyView>> {
    let password = Zeroizing::new(password);
    blocking(app, move |store| {
        if store.lock().is_some() {
            return Ok(Vec::new());
        }
        Ok(store
            .copies(password.as_bytes(), None)
            .into_iter()
            .map(|c| CopyView {
                which: c.which,
                hosts: c.doc.host_names().len(),
                saved_by: c.doc.saved_by,
                saved_at: c.doc.saved_at,
            })
            .collect())
    })
    .await
}

/// Opens the copy `which` and makes it the main file again. The damaged main file is kept
/// in `conflicts/` (never deleted). Same checks as an unlock (a replaced password is refused
/// unless `accept_old`).
#[tauri::command]
pub async fn vault_restore<R: Runtime>(
    app: AppHandle<R>,
    password: String,
    which: String,
    accept_old: Option<bool>,
) -> Res<()> {
    let password = Zeroizing::new(password);
    let handle = app.clone();
    blocking(app, move |store| {
        let accept_old = accept_old.unwrap_or(false);
        store.restore(&password, &which, accept_old, &handle.state::<Sessions>())
    })
    .await
}

impl Store {
    fn restore(
        &self,
        password: &Zeroizing<String>,
        which: &str,
        accept_old: bool,
        sessions: &Sessions,
    ) -> Res<()> {
        let store = self;
        if store.lock().is_some() {
            return Err(trs!(
                "Plik z hostami jest już odblokowany.",
                "The hosts file is already unlocked."
            )
            .into());
        }
        let copy = store
            .copies(password.as_bytes(), Some(which))
            .pop()
            .ok_or(trs!(
                "Ta kopia już się nie otwiera tym hasłem. Spróbuj ponownie.",
                "This copy no longer opens with this password. Try again."
            ))?;
        // The only copy opened, so the only owner of its key.
        let key = std::rc::Rc::into_inner(copy.key)
            .ok_or(trs!("Błąd klucza kopii.", "Copy key error."))?;
        let is_old = || store.is_retired_password(password.as_bytes());
        let retired = store.retired_salts();
        let mut open = store.unlocked(key, copy.doc, &copy.bytes, accept_old, is_old)?;
        // The copy differs from the version last seen here (`unlocked` made that the open one,
        // with the copy as a conflict): the user picked the copy, so it is settled as a pick of
        // "theirs" would be. The last seen version is kept aside and named in the history,
        // before anything on disk moves: a failure here leaves the file where it was.
        if let Some(c) = open.conflict.take() {
            let ours = std::mem::replace(&mut open.doc, c.theirs);
            store.keep_aside(&open.key, &ours, "ta-wersja")?;
            if let Some(v) = ours.version()
                && !open.doc.history.contains(&v)
            {
                open.doc.history.push(v);
            }
        }
        let path = store.path();
        if path.exists() {
            let dir = store.conflicts_dir();
            private_dir(&dir).map_err(|e| {
                tr!(
                    "Nie udało się utworzyć katalogu: {e}",
                    "Could not create the folder: {e}"
                )
            })?;
            let name = shown_name(&path.file_name().unwrap_or_default().to_string_lossy());
            let kept = dir.join(format!("{}-uszkodzony-{name}", now()));
            // Moved, not read: a damaged file may be anything (too large, not a regular file).
            // On another disk (USB, a network share) a move is a copy: only of a regular file
            // within the size limit, then the original is removed.
            if let Err(e) = std::fs::rename(&path, &kept) {
                vault::read(&path)
                    .ok()
                    .and_then(|bytes| vault::write_file(&kept, &bytes).ok())
                    .and_then(|()| std::fs::remove_file(&path).ok())
                    .ok_or_else(|| {
                        tr!(
                            "Nie udało się odłożyć uszkodzonego pliku (zostaje na miejscu): {e}",
                            "Could not move the damaged file aside (it stays in place): {e}"
                        )
                    })?;
            }
            prune_kept(&dir, &kept);
        }
        let doc = open.doc.clone();
        let _writing = store.writer();
        store.save(&mut open, doc, None)?;
        store.install(open, sessions);
        store.warn_old_copies(&retired);
        Ok(())
    }
}

/// One of the backups of the open file (`bak1` is the newest) and what restoring it would
/// change. Names only, never secrets. A copy the key held cannot open: no content.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupView {
    which: &'static str,
    saved_at: u64,
    saved_by: Option<String>,
    hosts: Option<usize>,
    /// Hosts only the copy has.
    returns: Vec<String>,
    /// Hosts only the open document has.
    disappears: Vec<String>,
    /// Hosts that differ between the two.
    changes: Vec<String>,
    /// What is not a host, as in [`ConflictView`]: names, the default settings, folders.
    rest: Vec<String>,
    rest_changes: Vec<Change>,
    folders: Vec<HostView>,
    more: bool,
    /// Ids of the open version and of the copy's, handed back to restore.
    seen: Option<String>,
}

const BACKUP_NAMES: [&str; 3] = ["bak1", "bak2", "bak3"];

impl Store {
    fn backup_views(&self) -> Res<Vec<BackupView>> {
        self.session()?;
        let backups = self.backups(&self.path());
        // Read before the store lock is taken.
        let files: Vec<_> = BACKUP_NAMES
            .into_iter()
            .zip(vault::backup_paths(&backups))
            .filter_map(|(which, p)| {
                let modified = std::fs::metadata(&p).ok()?.modified().ok();
                let saved_at = modified
                    .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
                Some((which, saved_at, vault::read(&p).ok()))
            })
            .collect();
        self.with_open(|open| {
            Ok(files
                .into_iter()
                .map(|(which, saved_at, bytes)| {
                    let mut view = BackupView {
                        which,
                        saved_at,
                        saved_by: None,
                        hosts: None,
                        returns: Vec::new(),
                        disappears: Vec::new(),
                        changes: Vec::new(),
                        rest: Vec::new(),
                        rest_changes: Vec::new(),
                        folders: Vec::new(),
                        more: false,
                        seen: None,
                    };
                    let copy = bytes
                        .and_then(|b| open.key.open(&b).ok())
                        .and_then(|plain| parse(&plain).ok());
                    let Some(copy) = copy else {
                        return view;
                    };
                    view.saved_at = copy.saved_at;
                    view.saved_by = Some(crate::approvals::shown(&copy.saved_by));
                    view.hosts = Some(copy.host_names().len());
                    view.seen = Some(seen_ids(&open.doc, &copy));
                    let d = sync::diff(&open.doc, &copy);
                    view.rest = d.rest.iter().map(|n| crate::approvals::shown(n)).collect();
                    view.rest_changes = default_changes(&open.doc, &copy);
                    view.folders = d
                        .folders
                        .into_iter()
                        .map(|f| host_view(&open.doc, &copy, f))
                        .filter(|f| !f.changes.is_empty())
                        .collect();
                    view.more = d.more;
                    for h in d.hosts {
                        let (doc, list) = match (h.ours, h.theirs) {
                            (None, _) => (&copy, &mut view.returns),
                            (_, None) => (&open.doc, &mut view.disappears),
                            _ => (&open.doc, &mut view.changes),
                        };
                        if let Some(node) = doc.find(h.id) {
                            list.push(crate::approvals::shown(&node.name));
                        }
                    }
                    view
                })
                .collect())
        })
    }

    /// Puts the content of the backup `which` into the open document as an ordinary edit:
    /// the version replaced becomes `bak1`. What tells versions apart (history, retired
    /// passwords) stays; nothing is approved. `seen`: what the list showed, so that neither
    /// another copy nor a version that arrived since is restored or replaced unseen.
    fn restore_backup(&self, password: &Zeroizing<String>, which: &str, seen: &str) -> Res<()> {
        let session = self.session()?;
        check_current(self, password)?;
        let unreadable = || {
            trs!(
                "Tej kopii nie da się otworzyć.",
                "This copy cannot be opened."
            )
            .to_string()
        };
        let index = BACKUP_NAMES
            .iter()
            .position(|n| *n == which)
            .ok_or_else(unreadable)?;
        // Read before the save rotates the backups.
        let path = vault::backup_paths(&self.backups(&self.path())).swap_remove(index);
        let bytes = vault::read(&path).map_err(|_| unreadable())?;
        let copy = self.with_open(|open| {
            let plain = open.key.open(&bytes).map_err(|_| unreadable())?;
            parse(&plain)
        })?;
        self.change_replacing(|doc| {
            // Locked and opened again meanwhile: maybe another file.
            if self.session_now() != session {
                return Err(trs!(
                    "Plik z hostami zmienił się w międzyczasie. Spróbuj ponownie.",
                    "The hosts file changed in the meantime. Try again."
                )
                .into());
            }
            // Here: a newer version from another device has just been taken.
            if seen_ids(doc, &copy) != seen {
                return Err(trs!(
                    "Plik z hostami lub kopie zmieniły się w międzyczasie. Wybierz jeszcze raz.",
                    "The hosts file or the backups changed in the meantime. Choose again."
                )
                .into());
            }
            *doc = Document {
                history: std::mem::take(&mut doc.history),
                retired_salts: std::mem::take(&mut doc.retired_salts),
                ..copy
            };
            Ok(())
        })
    }
}

/// The backups of the open file, newest first, each compared with the open document.
#[tauri::command]
pub async fn vault_backups<R: Runtime>(app: AppHandle<R>) -> Res<Vec<BackupView>> {
    blocking(app, |store| store.backup_views()).await
}

/// See [`Store::restore_backup`]. Off the main thread: the password check derives a key.
#[tauri::command]
pub async fn vault_restore_backup<R: Runtime>(
    app: AppHandle<R>,
    password: String,
    which: String,
    seen: String,
) -> Res<()> {
    let password = Zeroizing::new(password);
    blocking(app, move |store| {
        store.restore_backup(&password, &which, &seen)
    })
    .await
}

/// Moves the open vault file into a folder the user picks (e.g. a sync folder), or back
/// into this device's data directory (`local`). Returns false if the user cancelled.
#[tauri::command]
pub async fn vault_move<R: Runtime>(
    app: AppHandle<R>,
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    local: bool,
) -> Res<bool> {
    let dir = if local {
        store.data.clone()
    } else {
        match pick(&app, true).await {
            Some(d) => d,
            None => return Ok(false),
        }
    };
    let old = store.path();
    let target = dir.join(old.file_name().unwrap_or_default());
    if target == old {
        return Ok(true);
    }
    if target.exists() {
        return Err(trs!(
            "W tym folderze jest już plik z hostami. Użyj „Otwórz inny plik”.",
            "This folder already has a hosts file. Use “Open another file”."
        )
        .into());
    }
    let _writing = store.writer();
    let seen = look(&old);
    store.with_open(|open| {
        store.refresh(open, seen)?;
        if open.conflict.is_some() {
            return Err(conflict_pending().into());
        }
        store.set_path(target.clone());
        let doc = open.doc.clone();
        // Nothing written there yet as far as this device knows: the first write is exclusive,
        // so a file that appeared there after the check above is never replaced.
        let before = std::mem::take(&mut open.disk);
        let saved = store.save(open, doc, None);
        let moved = saved.and_then(|()| {
            remember_path(&store, &target).inspect_err(|_| {
                // Not recorded: the next start would look for the old file. Undone.
                let _ = std::fs::remove_file(&target);
                let _ = std::fs::remove_file(store.shadow_for(&target));
            })
        });
        if let Err(e) = moved {
            open.disk = before;
            store.set_path(old.clone());
            return Err(e);
        }
        Ok(())
    })?;
    // Failing only means being asked again.
    let tag = crate::approvals::file_tag;
    let _ = sessions.approved().moved(&tag(&old), &tag(&target));
    let _ = std::fs::remove_file(&old);
    // Its last seen version under the old path would keep today's key past a later
    // password change; the new path has its own now.
    let _ = std::fs::remove_file(store.shadow_for(&old));
    crate::yubikey::moved(&store, &old, &target);
    let _ = store.with_open(|open| {
        store.mark_active(&open.key);
        Ok(())
    });
    Ok(true)
}

/// Switches to another vault file the user picks (e.g. one already in a sync folder).
/// Locks first; the UI then asks for that file's password. Returns false if cancelled.
#[tauri::command]
pub async fn vault_open_other<R: Runtime>(
    app: AppHandle<R>,
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
) -> Res<bool> {
    let Some(file) = pick(&app, false).await else {
        return Ok(false);
    };
    lock_now(&store, &sessions);
    // Sessions of the other file's hosts do not go on under this one.
    sessions.close_all();
    store.set_path(file.clone());
    remember_path(&store, &file)?;
    Ok(true)
}

/// Forgotten master password: a new, empty file under a new name in the app's folder (the UI
/// then asks for its password). The old file and its copies stay as they are: without the
/// password nothing opens it, and it may be another device's too (a sync folder); "open
/// another file" opens it again. Sessions of the old file end. Returns the old file's path.
#[tauri::command]
pub async fn vault_start_over(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
) -> Res<String> {
    lock_now(&store, &sessions);
    sessions.close_all();
    start_over(&store)
}

fn start_over(store: &Store) -> Res<String> {
    let old = store.path();
    let dir = default_path(&store.data)
        .parent()
        .ok_or(trs!(
            "Brak folderu programu.",
            "The program folder is missing."
        ))?
        .to_path_buf();
    let path = free_name(store, &dir, &old)?;
    store.set_path(path.clone());
    remember_path(store, &path)?;
    Ok(old.display().to_string())
}

/// A name for a new file in `dir`: `hosts.mrmv`, or `hosts-<time>-<n>.mrmv` when that one (or
/// its copies, kept by file name) is taken; never `old`.
fn free_name(store: &Store, dir: &Path, old: &Path) -> Res<PathBuf> {
    let free = |p: &Path| p != old && !p.exists() && !vault::has_backups(&store.backups(p));
    let name = default_path(&store.data)
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_else(|| "hosts.mrmv".into());
    std::iter::once(dir.join(name))
        .chain((1..100).map(|n| dir.join(format!("hosts-{}-{n}.mrmv", now()))))
        .find(|p| free(p))
        .ok_or_else(|| {
            trs!(
                "Nie udało się wybrać nazwy nowego pliku.",
                "Could not choose a name for the new file."
            )
            .into()
        })
}

/// Before the file is made: where it will be (`local`: the app's folder, else a folder the user
/// picks, e.g. a sync folder). A folder that already holds a hosts file is refused (that one is
/// opened with "I have a file"). Returns false if cancelled.
#[tauri::command]
pub async fn vault_new_location<R: Runtime>(
    app: AppHandle<R>,
    store: State<'_, Store>,
    local: bool,
) -> Res<bool> {
    let dir = if local {
        store.data.clone()
    } else {
        match pick(&app, true).await {
            Some(d) => d,
            None => return Ok(false),
        }
    };
    new_location(&store, &dir)?;
    Ok(true)
}

fn new_location(store: &Store, dir: &Path) -> Res<()> {
    let old = store.path();
    if old.exists() {
        return Err(trs!(
            "Plik z hostami już istnieje.",
            "The hosts file already exists."
        )
        .into());
    }
    if old.parent() == Some(dir) {
        return Ok(());
    }
    if dir
        .join(default_path(&store.data).file_name().unwrap_or_default())
        .exists()
    {
        return Err(trs!(
            "W tym folderze jest już plik z hostami. Otwórz go przez „Mam już plik”.",
            "This folder already has a hosts file. Open it with “I already have a file”."
        )
        .into());
    }
    let path = free_name(store, dir, &old)?;
    store.set_path(path.clone());
    remember_path(store, &path)
}

/// Changes the master password (see [`Store::change_key`]). Other devices notice the new
/// key, pause changes and ask for the new password.
#[tauri::command]
pub async fn vault_change_password<R: Runtime>(
    app: AppHandle<R>,
    current: String,
    new: String,
) -> Res<PasswordChanged> {
    let (current, new) = (Zeroizing::new(current), Zeroizing::new(new));
    blocking(app, move |store| {
        check_master_password(&new)?;
        let checked = check_current(store, &current)?;
        let new_key = vault::Key::new(new.as_bytes()).map_err(vault_error)?;
        password_changed(store, new_key, checked)
    })
    .await
}

/// Runs `job` on a blocking thread: Argon2 (~1 s) or a YubiKey touch inside an async command
/// would hold a runtime worker, and with one CPU every session would wait for it.
pub(crate) async fn blocking<R: Runtime, T: Send + 'static>(
    app: AppHandle<R>,
    job: impl FnOnce(&Store) -> Res<T> + Send + 'static,
) -> Res<T> {
    tauri::async_runtime::spawn_blocking(move || job(&app.state::<Store>()))
        .await
        .map_err(|e| e.to_string())?
}

/// The typed master password opens the file open now (a probe sealed with our key, opened
/// with it). Returns the salt of the key it was checked against.
pub(crate) fn check_current(store: &Store, current: &Zeroizing<String>) -> Res<[u8; 16]> {
    let (salt, probe) =
        store.with_open(|o| Ok((o.key.salt(), o.key.seal(b"probe").map_err(vault_error)?)))?;
    vault::open(&probe, current.as_bytes()).map_err(|_| {
        trs!(
            "Obecne hasło jest nieprawidłowe.",
            "The current password is wrong."
        )
        .to_string()
    })?;
    Ok(salt)
}

/// A new master password without the old one (forgotten, the file opened with a YubiKey):
/// the touch of a key added for the current password stands in for it.
#[tauri::command]
pub async fn vault_change_password_yubikey<R: Runtime>(
    app: AppHandle<R>,
    new: String,
) -> Res<PasswordChanged> {
    let new = Zeroizing::new(new);
    blocking(app, move |store| change_password_yubikey(store, new)).await
}

pub(crate) fn change_password_yubikey(
    store: &Store,
    new: Zeroizing<String>,
) -> Res<PasswordChanged> {
    check_master_password(&new)?;
    let proven = crate::yubikey::prove(store)?;
    let new_key = vault::Key::new(new.as_bytes()).map_err(vault_error)?;
    password_changed(store, new_key, proven)
}

/// The rest of both password changes: the new key, and what still opens with the old one.
fn password_changed(store: &Store, new_key: vault::Key, checked: [u8; 16]) -> Res<PasswordChanged> {
    // Still the key the user was checked against (not locked and reopened meanwhile).
    let mut changed = store.change_key(new_key, Some(checked))?;
    // The copy the previous version left still opens with the old password.
    let old = crate::migrate::old_folder(&store.data).map(|p| {
        tr!(
            "Folder poprzedniej wersji ({}) dalej otwiera się starym hasłem: usuń go w tej sekcji (Dane poprzedniej wersji).",
            "The previous version's folder ({}) still opens with the old password: remove it in this section (Previous version data).",
            p.display()
        )
    });
    let elsewhere = trs!(
        "Starym hasłem dalej otwierają się kopie spoza Mugs (historia chmury, kopie systemu, inne komputery).",
        "Copies outside Mugs (cloud history, system backups, other computers) still open with the old password."
    );
    let warnings: Vec<String> = [changed.warning, old, Some(elsewhere.into())]
        .into_iter()
        .flatten()
        .collect();
    changed.warning = Some(warnings.join(" "));
    Ok(changed)
}

/// Deletes the backups the last password change could not re-encrypt ([`PasswordChanged`]).
/// No arguments: the page names no path.
#[tauri::command]
pub async fn vault_delete_stale_backups<R: Runtime>(app: AppHandle<R>) -> Res<()> {
    blocking(app, |store| store.delete_stale_backups()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const PW: &[u8] = b"master password 123";

    /// A store whose vault sits in a "sync" folder next to (not in) the data directory.
    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        store.set_path(dir.path().join("sync").join("hosts.mrmv"));
        (dir, store)
    }

    #[test]
    fn a_conflict_shows_what_one_side_brings_without_secrets() {
        let ours = Document::new();
        let mut theirs = ours.clone();
        let mut lab = Node::folder("lab");
        lab.color = Some(model::TabColor::Green);
        let lab_id = lab.id;
        theirs.add(None, lab).unwrap();
        // As another program could write it: names are not checked on load.
        theirs.node_mut(lab_id).unwrap().name = "lab\u{202e}".into();
        let mut host = Node::host("web", "10.6.6.6");
        host.settings.username = Some("evil".into());
        host.settings.password = Some(model::Secret::new("hunter2".into()));
        theirs.add(Some(lab_id), host).unwrap();
        let d = sync::diff(&ours, &theirs);
        let views: Vec<HostView> = d
            .hosts
            .into_iter()
            .chain(d.folders)
            .map(|h| host_view(&ours, &theirs, h))
            .collect();
        let shown = serde_json::to_string(&views).unwrap();
        for part in ["10.6.6.6", "evil", "password", "appearance.tabColor"] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
        assert!(!shown.contains("hunter2") && !shown.contains('\u{202e}'));
    }

    #[test]
    fn a_damaged_file_is_restored_from_a_copy_only_with_the_same_password() {
        let (_dir, store) = store();
        open_new(&store);
        for name in ["a", "b"] {
            store
                .change(|d| d.add(None, Node::folder(name)).map(|_| ()))
                .unwrap();
        }
        store.lock().take();
        let path = store.path();
        let mut bytes = std::fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        assert!(vault::open(&bytes, PW).is_err());

        assert!(
            store.copies(b"zle haslo glowne", None).is_empty(),
            "a typo offers nothing"
        );
        let copies = store.copies(PW, None);
        assert!(copies.len() >= 2, "{}", copies.len());
        assert_eq!(copies[0].which, "last-seen", "the newest first");
        assert!(
            copies
                .iter()
                .all(|c| std::rc::Rc::ptr_eq(&c.key, &copies[0].key)),
            "one key derivation for all copies of one password"
        );
        let names: Vec<_> = copies.iter().map(|c| c.which.clone()).collect();
        drop(copies);
        assert!(
            store
                .restore(
                    &Zeroizing::new("zle haslo glowne".into()),
                    "last-seen",
                    false,
                    &sessions(&_dir)
                )
                .is_err()
        );

        let pw = Zeroizing::new(String::from_utf8(PW.to_vec()).unwrap());
        store
            .restore(&pw, "last-seen", false, &sessions(&_dir))
            .unwrap();
        assert!(store.lock().is_some());
        let restored = vault::read(&path).unwrap();
        assert!(
            vault::open(&restored, PW).is_ok(),
            "the main file opens again"
        );
        let kept: Vec<_> = std::fs::read_dir(store.conflicts_dir())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("-uszkodzony-"))
            .collect();
        assert_eq!(kept.len(), 1, "the damaged file is kept, not deleted");
        assert_eq!(std::fs::read(kept[0].path()).unwrap(), bytes);

        // Main file gone: a copy under the same password but its own salt (a file made again)
        // still opens, with its own key; a damaged copy is left out.
        store.lock().take();
        std::fs::remove_file(&path).unwrap();
        let baks = vault::backup_paths(&store.backups(&path));
        let again = vault::Key::new(PW).unwrap();
        std::fs::write(&baks[0], again.seal(&Document::new().to_json()).unwrap()).unwrap();
        let mut damaged = std::fs::read(&baks[1]).unwrap();
        let end = damaged.len() - 1;
        damaged[end] ^= 1;
        std::fs::write(&baks[1], damaged).unwrap();
        let listed: Vec<_> = store
            .copies(PW, None)
            .into_iter()
            .map(|c| c.which)
            .collect();
        assert!(
            listed.contains(&"bak1".to_string()),
            "{listed:?} of {names:?}"
        );
        assert!(!listed.contains(&"bak2".to_string()), "{listed:?}");
        assert!(listed.contains(&"last-seen".to_string()), "{listed:?}");

        // The main file sealed with another password (changed elsewhere): no copy is offered.
        store.lock().take();
        let other = vault::Key::new(b"zupelnie inne haslo 99").unwrap();
        std::fs::write(&path, other.seal(&Document::new().to_json()).unwrap()).unwrap();
        assert!(store.copies(PW, None).is_empty());
    }

    #[test]
    fn a_backup_is_listed_compared_and_restored_into_the_open_document() {
        let (_dir, store) = store();
        open_new(&store);
        let add_host = |name: &str| {
            store
                .change(|d| d.add(None, Node::host(name, "10.0.0.1")).map(|_| ()))
                .unwrap();
        };
        add_host("old");
        add_host("edited");
        // bak1: "old" and "edited".
        store
            .change(|d| {
                let id = |d: &Document, n: &str| d.nodes.iter().find(|x| x.name == n).unwrap().id;
                d.remove(id(d, "old"))?;
                let edited = id(d, "edited");
                d.settings_mut(Some(edited))?.password = Some(model::Secret::new("hunter2".into()));
                Ok(())
            })
            .unwrap();
        add_host("new");
        let baks = vault::backup_paths(&store.backups(&store.path()));
        let other = vault::Key::new(b"zupelnie inne haslo 99").unwrap();
        std::fs::write(&baks[2], other.seal(&Document::new().to_json()).unwrap()).unwrap();

        let views = store.backup_views().unwrap();
        let which: Vec<_> = views.iter().map(|v| v.which).collect();
        assert_eq!(which, BACKUP_NAMES);
        let bak2 = &views[1];
        assert_eq!(bak2.hosts, Some(2));
        assert_eq!(bak2.returns, ["old"]);
        assert_eq!(bak2.disappears, ["new"]);
        assert_eq!(bak2.changes, ["edited"]);
        assert!(!serde_json::to_string(&views).unwrap().contains("hunter2"));
        assert!(views[2].hosts.is_none() && views[2].saved_by.is_none());
        assert!(views[2].saved_at > 0);

        let before = std::fs::read(store.path()).unwrap();
        let seen = views[1].seen.clone().unwrap();
        assert!(views[2].seen.is_none());
        let wrong = Zeroizing::new("zle haslo glowne".into());
        assert!(store.restore_backup(&wrong, "bak2", &seen).is_err());
        let pw = Zeroizing::new(String::from_utf8(PW.to_vec()).unwrap());
        assert!(store.restore_backup(&pw, "bak3", &seen).is_err());
        assert!(
            store.restore_backup(&pw, "bak1", &seen).is_err(),
            "another copy"
        );
        assert_eq!(std::fs::read(store.path()).unwrap(), before);

        let history = store.with_open(|o| Ok(o.doc.history.clone())).unwrap();
        let version = store.version();
        store.restore_backup(&pw, "bak2", &seen).unwrap();
        assert!(store.version() > version);
        assert_eq!(names(&store), ["edited", "old"]);
        assert_eq!(std::fs::read(&baks[0]).unwrap(), before);
        let now = store.with_open(|o| Ok(o.doc.history.clone())).unwrap();
        assert!(now.len() > history.len() && now.starts_with(&history));
    }

    #[test]
    fn a_version_from_elsewhere_arriving_after_the_list_is_not_replaced() {
        let (_dir, store) = store();
        open_new(&store);
        for name in ["a", "b"] {
            add(&store, name).unwrap();
        }
        store
            .change(|d| {
                d.defaults.username = None;
                d.defaults.keepalive = Some(30);
                Ok(())
            })
            .unwrap();
        let view = store.backup_views().unwrap().swap_remove(0);
        assert!(!view.rest.is_empty() && !view.rest_changes.is_empty());
        edit_elsewhere(&store.path(), |d| {
            d.add(None, Node::folder("there")).unwrap()
        });
        let pw = Zeroizing::new(String::from_utf8(PW.to_vec()).unwrap());
        let seen = view.seen.unwrap();
        assert!(store.restore_backup(&pw, view.which, &seen).is_err());
        assert_eq!(names(&store), ["a", "b", "there"], "taken, not replaced");
    }

    #[test]
    fn the_backup_picked_is_the_one_restored() {
        let (_dir, store) = store();
        open_new(&store);
        for name in ["first-folder", "second-folder"] {
            store
                .change(|d| d.add(None, Node::folder(name)).map(|_| ()))
                .unwrap();
        }
        store.lock().take();
        let path = store.path();
        std::fs::write(&path, b"damaged").unwrap();
        let pw = Zeroizing::new(String::from_utf8(PW.to_vec()).unwrap());
        store.restore(&pw, "bak1", false, &sessions(&_dir)).unwrap();
        let json =
            String::from_utf8(store.with_open(|o| Ok(o.doc.to_json())).unwrap().to_vec()).unwrap();
        assert!(json.contains("first-folder"), "{json}");
        assert!(
            !json.contains("second-folder"),
            "the copy, not the last seen version"
        );
        assert!(store.lock().as_ref().unwrap().conflict.is_none());
        let aside = std::fs::read_dir(store.conflicts_dir())
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains("ta-wersja"));
        assert!(aside, "the last seen version is kept aside");
    }

    #[test]
    fn a_copy_under_a_replaced_password_is_not_restored() {
        let (_dir, store) = store();
        open_new(&store);
        store
            .change(|d| d.add(None, Node::folder("a")).map(|_| ()))
            .unwrap();
        store.lock().take();
        let path = store.path();
        let mut bytes = std::fs::read(&path).unwrap();
        store.retire_locally(vault::file_salt(&bytes).unwrap());
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        let pw = Zeroizing::new(String::from_utf8(PW.to_vec()).unwrap());
        let e = store
            .restore(&pw, "last-seen", false, &sessions(&_dir))
            .unwrap_err();
        assert_eq!(e, old_password());
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes,
            "nothing moved or written"
        );
    }

    #[test]
    fn locking_does_not_wait_for_a_hung_write_and_the_edit_is_not_kept() {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        static HOLD: AtomicBool = AtomicBool::new(false);
        static ENTERED: AtomicBool = AtomicBool::new(false);
        // Only the edit made on our thread hangs (other tests run alongside).
        *crate::store::WRITE_HOOK.lock().unwrap() = || {
            if std::thread::current().name() == Some("hung-write") {
                ENTERED.store(true, SeqCst);
                while HOLD.load(SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        };
        let (_dir, store) = store();
        open_new(&store);
        let store = std::sync::Arc::new(store);
        HOLD.store(true, SeqCst);
        let edit = {
            let store = store.clone();
            std::thread::Builder::new()
                .name("hung-write".into())
                .spawn(move || {
                    store.change(|d| d.add(None, model::Node::folder("nowy")).map(|_| ()))
                })
                .unwrap()
        };
        while !ENTERED.load(SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // The write hangs; locking must still go through at once and take the edit with it.
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let store = store.clone();
            std::thread::spawn(move || {
                let open = store.lock().take();
                tx.send(open.is_some_and(|o| o.pending.is_some())).unwrap();
            });
        }
        let had_pending = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("locking waited for the write");
        assert!(had_pending, "the edited document went away with the key");
        HOLD.store(false, SeqCst);
        let result = edit.join().unwrap();
        assert!(result.unwrap_err().contains("zablokowany"));
        assert!(
            store.lock().is_none(),
            "not unlocked again by the late write"
        );

        // A normal edit afterwards (the hook does nothing on other threads).
        open_new(&store);
        store
            .change(|d| d.add(None, model::Node::folder("drugi")).map(|_| ()))
            .unwrap();
        assert!(
            store
                .with_open(|o| Ok(o.pending.is_none() && o.doc.nodes.len() == 1))
                .unwrap()
        );
    }

    /// A new vault at the store's path, or (when a file is there) a fresh key saved over it as
    /// an ordinary save with a backup (a first write never replaces a file).
    fn open_new(store: &Store) {
        let path = store.path();
        let disk = std::fs::read(&path).map_or_else(|_| Disk::default(), |b| Disk::of(&path, &b));
        let mut open = Open {
            key: vault::Key::new(PW).unwrap(),
            doc: Document::new(),
            disk,
            conflict: None,
            pending: None,
        };
        store.save(&mut open, Document::new(), None).unwrap();
        *store.lock() = Some(open);
    }

    /// What another device does: open the file with the password, change, save.
    fn edit_elsewhere(path: &Path, f: impl FnOnce(&mut Document)) {
        let (key, plain) = vault::open(&vault::read(path).unwrap(), PW).unwrap();
        let mut doc = parse(&plain).unwrap();
        f(&mut doc);
        doc.stamp("other-pc", 2);
        std::fs::write(path, key.seal(&doc.to_json()).unwrap()).unwrap();
    }

    fn names(store: &Store) -> Vec<String> {
        let mut n: Vec<String> = store
            .with_open(|o| Ok(o.doc.nodes.iter().map(|n| n.name.clone()).collect()))
            .unwrap();
        n.sort();
        n
    }

    fn add(store: &Store, name: &str) -> Res<()> {
        store.change(|d| d.add(None, Node::folder(name)))
    }

    /// Here and elsewhere both change the same version.
    fn diverge(store: &Store) {
        let path = store.path();
        let before = std::fs::read(&path).unwrap();
        add(store, "here").unwrap();
        std::fs::write(&path, &before).unwrap();
        edit_elsewhere(&path, |d| d.add(None, Node::folder("there")).unwrap());
    }

    fn sessions(dir: &tempfile::TempDir) -> Sessions {
        Sessions::new(dir.path().join("known_hosts"))
    }

    #[test]
    fn a_newer_version_is_taken_before_an_edit_lands_on_it() {
        let (_d, store) = store();
        open_new(&store);
        edit_elsewhere(&store.path(), |d| {
            d.add(None, Node::folder("from-other")).unwrap()
        });
        add(&store, "here").unwrap();
        assert_eq!(names(&store), ["from-other", "here"], "nothing lost");
    }

    #[test]
    fn a_branched_version_stops_edits_until_one_is_picked() {
        let (_d, store) = store();
        open_new(&store);
        diverge(&store);
        assert_eq!(add(&store, "more").unwrap_err(), conflict_pending());
        let d = store
            .with_open(|o| Ok(sync::diff(&o.doc, &o.conflict.as_ref().unwrap().theirs)))
            .unwrap();
        assert_eq!(d.rest.len(), 2);

        store.resolve(Keep::Theirs, None).unwrap();
        assert_eq!(names(&store), ["there"]);
        assert_eq!(
            std::fs::read_dir(store.conflicts_dir()).unwrap().count(),
            1,
            "ours kept aside"
        );
        add(&store, "more").unwrap();
        assert!(
            store.resolve(Keep::Ours, None).is_err(),
            "nothing left to resolve"
        );
    }

    #[test]
    fn hosts_are_picked_one_by_one() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        let web = Node::host("web", "10.0.0.1");
        let id = web.id;
        store.change(|d| d.add(None, web)).unwrap();
        let before = std::fs::read(&path).unwrap();
        let password = |d: &mut Document, p: &str| {
            d.settings_mut(Some(id)).unwrap().password = Some(model::Secret::new(p.into()));
        };
        store
            .change(|d| {
                password(d, "secret-here");
                d.add(None, Node::host("here", "10.0.0.2"))
            })
            .unwrap();
        std::fs::write(&path, &before).unwrap();
        edit_elsewhere(&path, |d| {
            password(d, "secret-there");
            d.settings_mut(Some(id)).unwrap().login_commands = Some("rm x".into());
        });
        add(&store, "x").unwrap_err();

        let (seen, view) = store
            .with_open(|o| {
                let theirs = &o.conflict.as_ref().unwrap().theirs;
                let view: Vec<_> = sync::diff(&o.doc, theirs)
                    .hosts
                    .into_iter()
                    .map(|h| host_view(&o.doc, theirs, h))
                    .collect();
                Ok((
                    seen_ids(&o.doc, theirs),
                    serde_json::to_string(&view).unwrap(),
                ))
            })
            .unwrap();
        assert!(view.contains("\"password\"") && view.contains("rm x"));
        assert!(!view.contains("secret-"), "no password in what is shown");

        let other = store
            .with_open(|o| {
                Ok(sync::diff(&o.doc, &o.conflict.as_ref().unwrap().theirs)
                    .hosts
                    .iter()
                    .find(|h| h.id != id)
                    .unwrap()
                    .id)
            })
            .unwrap();
        let each = |hosts: &[(Uuid, sync::Side)]| Keep::Each {
            hosts: hosts.iter().map(|(id, s)| (*id, Side(*s))).collect(),
            rest: None,
        };
        let all = [(id, sync::Side::Theirs), (other, sync::Side::Ours)];
        // A host without a pick, an outdated view, no view: refused, nothing decided.
        assert!(store.resolve(each(&all[..1]), Some(&seen)).is_err());
        assert!(store.resolve(each(&all), Some("old")).is_err());
        assert!(store.resolve(each(&all), None).is_err());
        assert_eq!(add(&store, "x").unwrap_err(), conflict_pending());

        store.resolve(each(&all), Some(&seen)).unwrap();
        let doc = store.with_open(|o| Ok(o.doc.clone())).unwrap();
        let web = &doc.find(id).unwrap().settings;
        assert_eq!(web.password.as_ref().unwrap().expose(), "secret-there");
        assert!(doc.find(other).is_some());
        assert_eq!(
            std::fs::read_dir(store.conflicts_dir()).unwrap().count(),
            2,
            "both versions kept aside"
        );
    }

    #[test]
    fn what_the_ui_sends_is_a_pick_and_bastions_of_one_name_differ() {
        let id = Uuid::new_v4();
        for rest in [Value::Null, "ours".into()] {
            let sent = serde_json::json!({ "each": { "hosts": { id.to_string(): "theirs" }, "rest": rest } });
            assert!(matches!(
                serde_json::from_value(sent),
                Ok(Keep::Each { hosts, .. }) if hosts[&id].0 == sync::Side::Theirs
            ));
        }

        let mut doc = Document::new();
        let (a, b) = (Node::host("gw", "10.0.0.1"), Node::host("gw", "10.0.0.2"));
        let (x, y) = (
            Settings {
                jump: Some(a.id),
                ..Default::default()
            },
            Settings {
                jump: Some(b.id),
                ..Default::default()
            },
        );
        doc.add(None, a).unwrap();
        doc.add(None, b).unwrap();
        let mut out = Vec::new();
        setting_changes("terminal", (&doc, &x), (&doc, &y), &mut out);
        assert_eq!(out[0].field, "jump");
        assert_ne!(out[0].from, out[0].to);
    }

    #[test]
    fn keeping_ours_makes_the_other_device_take_it_as_newer() {
        let (_d, store) = store();
        open_new(&store);
        diverge(&store);
        add(&store, "x").unwrap_err();
        let theirs = store
            .with_open(|o| Ok(o.conflict.as_ref().unwrap().theirs.clone()))
            .unwrap();
        store.resolve(Keep::Ours, None).unwrap();
        let saved = store.with_open(|o| Ok(o.doc.clone())).unwrap();
        assert_eq!(sync::relation(&theirs, &saved), Relation::Newer);
        assert_eq!(names(&store), ["here"]);
    }

    #[test]
    fn a_failed_resolve_keeps_the_conflict() {
        let (dir, store) = store();
        open_new(&store);
        diverge(&store);
        add(&store, "x").unwrap_err();
        // The versions kept aside cannot be written: `conflicts` is a file.
        std::fs::create_dir_all(dir.path().join("data")).unwrap();
        std::fs::write(store.conflicts_dir(), b"").unwrap();
        assert!(store.resolve(Keep::Theirs, None).is_err());
        assert_eq!(
            add(&store, "x").unwrap_err(),
            conflict_pending(),
            "nothing overwritten"
        );
    }

    #[test]
    fn an_older_copy_put_back_is_a_conflict_not_a_silent_rollback() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        let old = std::fs::read(&path).unwrap();
        add(&store, "newer").unwrap();
        std::fs::write(&path, &old).unwrap();
        assert_eq!(add(&store, "x").unwrap_err(), conflict_pending());
        let relation = store
            .with_open(|o| Ok(o.conflict.as_ref().unwrap().relation))
            .unwrap();
        assert_eq!(relation, Relation::Older);
    }

    #[test]
    fn another_password_on_disk_is_foreign_and_never_tried() {
        let (_d, store) = store();
        open_new(&store);
        let other = vault::Key::new(PW).unwrap(); // same password, new salt
        std::fs::write(
            store.path(),
            other.seal(&Document::new().to_json()).unwrap(),
        )
        .unwrap();
        assert_eq!(add(&store, "x").unwrap_err(), foreign());
    }

    #[test]
    fn a_file_from_another_program_version_pauses_edits_and_is_never_overwritten() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        // Sealed with our key, content this version does not know (as a newer one would write).
        let (key, plain) = vault::open(&vault::read(&path).unwrap(), PW).unwrap();
        let mut json: serde_json::Value = serde_json::from_slice(&plain).unwrap();
        json["schema"] = 99.into();
        json["defaults"]["keymap"] = "from-the-future".into();
        let newer = key.seal(&serde_json::to_vec(&json).unwrap()).unwrap();
        std::fs::write(&path, &newer).unwrap();
        for _ in 0..5 {
            assert_eq!(add(&store, "x").unwrap_err(), other_version());
        }
        assert_eq!(std::fs::read(&path).unwrap(), newer, "never overwritten");
        let seen = look(&path);
        let mut guard = store.lock();
        let open = guard.as_mut().unwrap();
        assert!(matches!(
            store.judge(open, seen),
            Check::OtherVersion { new: false }
        ));
    }

    #[test]
    fn a_file_with_a_newer_format_is_never_taken_for_damage() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        let mut newer = std::fs::read(&path).unwrap();
        newer[4] = 2; // the format version byte
        std::fs::write(&path, &newer).unwrap();
        for _ in 0..5 {
            assert_eq!(add(&store, "x").unwrap_err(), other_version());
        }
        assert_eq!(std::fs::read(&path).unwrap(), newer, "never overwritten");
        // Nor are older copies offered in its place.
        assert!(store.copies(PW, None).is_empty());
    }

    #[test]
    fn a_half_written_file_is_retried_then_treated_as_damaged() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.truncate(bytes.len() / 2);
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(add(&store, "x").unwrap_err(), busy());
        let _ = add(&store, "x");
        add(&store, "x").unwrap();
        assert_eq!(names(&store), ["x"]);
    }

    #[test]
    fn sync_client_conflict_copies_are_found_and_stale_ones_moved_aside() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        let dir = path.parent().unwrap();
        let stale = dir.join("hosts.sync-conflict-1.mrmv");
        std::fs::copy(&path, &stale).unwrap();
        let unrelated = dir.join("notes.txt");
        std::fs::write(&unrelated, b"x").unwrap();
        let before = std::fs::read(&path).unwrap();
        add(&store, "here").unwrap();
        let branched = dir.join("hosts (conflicted copy).mrmv");
        std::fs::write(&branched, &before).unwrap();
        edit_elsewhere(&branched, |d| d.add(None, Node::folder("there")).unwrap());

        let decoy = dir.join("hosts-old.mrmv");
        std::fs::write(&decoy, vec![b'x'; 4096]).unwrap();
        assert!(store.scan_copies(Some(MAX_COPIES)));
        assert!(!stale.exists(), "contained in ours: moved aside");
        assert!(unrelated.exists() && decoy.exists());
        let copy = store
            .with_open(|o| Ok(o.conflict.as_ref().unwrap().copy.clone()))
            .unwrap();
        assert_eq!(copy.as_deref(), Some(branched.as_path()));
        let remembered = store.file.not_copies.lock().unwrap();
        assert!(
            remembered.iter().any(|(_, p, _)| p == &decoy),
            "not ours: not read again"
        );
    }

    #[test]
    fn versions_from_the_sync_folder_do_not_push_out_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let mine = dir.path().join("1-druga-wersja.mrmv");
        std::fs::write(&mine, b"x").unwrap();
        for i in 2..=MAX_KEPT + 5 {
            std::fs::write(dir.path().join(format!("{i}-{FROM_SYNC}x.mrmv")), b"x").unwrap();
        }
        let newest = dir.path().join(format!("99-{FROM_SYNC}y.mrmv"));
        std::fs::write(&newest, b"x").unwrap();
        prune_kept(dir.path(), &newest);
        assert!(mine.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), MAX_KEPT + 1);
    }

    #[test]
    fn only_the_newest_kept_versions_stay() {
        let dir = tempfile::tempdir().unwrap();
        for i in 1..=MAX_KEPT + 5 {
            std::fs::write(dir.path().join(format!("{i}-x.mrmv")), b"x").unwrap();
        }
        std::fs::write(dir.path().join("notes.txt"), b"x").unwrap();
        // Just written, but with the clock set back: it stays anyway.
        let newest = dir.path().join("0-x.mrmv");
        std::fs::write(&newest, b"x").unwrap();
        prune_kept(dir.path(), &newest);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), MAX_KEPT + 1);
        assert!(newest.exists() && dir.path().join("notes.txt").exists());
        assert!(!dir.path().join("6-x.mrmv").exists());
        assert!(dir.path().join("7-x.mrmv").exists());
    }

    #[test]
    fn backups_in_the_local_folder_are_never_taken_for_conflict_copies() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data")); // default: vault in the data folder
        open_new(&store);
        for i in 0..4 {
            add(&store, &format!("f{i}")).unwrap();
        }
        let backups = vault::backup_paths(&store.backups(&store.path()));
        assert!(backups.iter().all(|b| b.exists()));
        assert!(!store.scan_copies(None));
        assert!(
            backups.iter().all(|b| b.exists()),
            "backups stay where they are"
        );
        assert!(!store.conflicts_dir().exists());
    }

    #[test]
    fn unlock_notices_the_file_was_replaced_while_closed() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        let before = std::fs::read(&path).unwrap();
        add(&store, "mine").unwrap();
        drop(store.lock().take()); // locked
        std::fs::write(&path, &before).unwrap();
        edit_elsewhere(&path, |d| d.add(None, Node::folder("theirs")).unwrap());

        let bytes = std::fs::read(&path).unwrap();
        let (key, plain) = vault::open(&bytes, PW).unwrap();
        let open = store
            .unlocked(key, parse(&plain).unwrap(), &bytes, false, || false)
            .unwrap();
        let c = open
            .conflict
            .as_ref()
            .expect("this device's changes are not in the file");
        assert_eq!(c.relation, Relation::Diverged);
        assert_eq!(
            open.doc.nodes[0].name, "mine",
            "ours shown until the user picks"
        );
    }

    #[test]
    fn password_change_leaves_nothing_the_old_password_opens() {
        let (_d, store) = store();
        open_new(&store);
        for i in 0..3 {
            add(&store, &format!("f{i}")).unwrap();
        }
        diverge(&store);
        add(&store, "x").unwrap_err();
        store.resolve(Keep::Ours, None).unwrap(); // something in conflicts/
        assert_eq!(
            store
                .change_key(vault::Key::new(b"a brand new password").unwrap(), None)
                .unwrap()
                .warning,
            None
        );
        let mut files = vault::backup_paths(&store.backups(&store.path()));
        files.push(store.path());
        files.push(store.shadow());
        files.extend(
            std::fs::read_dir(store.conflicts_dir())
                .unwrap()
                .map(|e| e.unwrap().path()),
        );
        let existing: Vec<_> = files.iter().filter(|f| f.exists()).collect();
        assert!(existing.len() >= 5);
        for f in existing {
            let bytes = std::fs::read(f).unwrap();
            assert!(
                vault::open(&bytes, PW).is_err(),
                "{} opens with the old password",
                f.display()
            );
            assert!(
                vault::open(&bytes, b"a brand new password").is_ok(),
                "{}",
                f.display()
            );
        }
        add(&store, "after").unwrap();
    }

    #[test]
    fn the_background_check_takes_changes_and_pauses_on_a_foreign_key() {
        let (_d, store) = store();
        open_new(&store);
        tick(&store, 1);
        edit_elsewhere(&store.path(), |d| {
            d.add(None, Node::folder("other")).unwrap()
        });
        tick(&store, 2);
        assert_eq!(names(&store), ["other"], "another device's save taken");

        // A file sealed with another key (or just such a header): no lock, sessions keep
        // running, but nothing is written over it.
        let other = vault::Key::new(PW).unwrap();
        std::fs::write(
            store.path(),
            other.seal(&Document::new().to_json()).unwrap(),
        )
        .unwrap();
        tick(&store, 3);
        assert!(store.lock().is_some(), "not locked");
        assert_eq!(add(&store, "x").unwrap_err(), foreign());

        // Deleting the file (or putting the old one back) does not lift the pause.
        std::fs::remove_file(store.path()).unwrap();
        tick(&store, 4);
        assert_eq!(add(&store, "x").unwrap_err(), foreign());
    }

    #[test]
    fn after_a_foreign_key_nothing_is_taken_and_the_old_password_is_suspect() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        let old = std::fs::read(&path).unwrap();
        let other = vault::Key::new(b"nowe haslo glowne 456").unwrap();
        std::fs::write(&path, other.seal(&Document::new().to_json()).unwrap()).unwrap();
        tick(&store, 1);
        // The replaced key writes a version that continues ours.
        std::fs::write(&path, &old).unwrap();
        edit_elsewhere(&path, |d| d.add(None, Node::folder("planted")).unwrap());
        tick(&store, 2);
        assert!(names(&store).is_empty(), "not taken");
        assert_eq!(add(&store, "x").unwrap_err(), foreign());

        store.end_session();
        let unlock = |accept| {
            let bytes = std::fs::read(&path).unwrap();
            let (key, plain) = vault::open(&bytes, PW).unwrap();
            store
                .unlocked(key, parse(&plain).unwrap(), &bytes, accept, || false)
                .map(drop)
        };
        assert_eq!(unlock(false).unwrap_err(), old_password());
        unlock(true).unwrap();
        unlock(false).expect("accepted once, not asked again");
    }

    #[test]
    fn a_suspect_password_can_still_be_restored_from_a_copy_on_request() {
        let (dir, store) = store();
        let sessions = sessions(&dir);
        open_new(&store);
        let other = vault::Key::new(PW).unwrap();
        std::fs::write(
            store.path(),
            other.seal(&Document::new().to_json()).unwrap(),
        )
        .unwrap();
        tick(&store, 1);
        store.end_session();
        std::fs::write(store.path(), b"damaged").unwrap();
        let pw = Zeroizing::new(String::from_utf8(PW.to_vec()).unwrap());
        let restore = |accept| store.restore(&pw, "last-seen", accept, &sessions);
        assert_eq!(restore(false).unwrap_err(), old_password());
        restore(true).unwrap();
    }

    #[test]
    fn another_key_than_the_locked_one_ends_the_sessions_first() {
        let (dir, store) = store();
        let sessions = sessions(&dir);
        open_new(&store);
        sessions.fake_session(false);
        let open = store.end_session().unwrap();
        lock_now(&store, &sessions); // locked already: what was remembered stays
        store.install(open, &sessions);
        assert_eq!(sessions.count(), 1, "the same key");
        let epoch = || {
            store
                .sessions_epoch
                .load(std::sync::atomic::Ordering::SeqCst)
        };
        assert_eq!(epoch(), 0);

        // The same password under another key, as for a planted or a new file.
        lock_now(&store, &sessions);
        std::fs::remove_file(store.path()).unwrap();
        let open = Open {
            key: vault::Key::new(PW).unwrap(),
            doc: Document::new(),
            disk: Disk::default(),
            conflict: None,
            pending: None,
        };
        store.install(open, &sessions);
        assert_eq!(sessions.count(), 0);
        assert_eq!(epoch(), 1);
    }

    #[test]
    fn auto_lock_counts_idle_time_including_sleep() {
        let (dir, store) = store();
        let sessions = sessions(&dir);
        open_new(&store);
        auto_lock(&store, &sessions);
        assert!(store.lock().is_some());
        // Asleep: the monotonic clock may stand still, the wall clock moves on.
        store.file.last_activity.lock().unwrap().1 =
            SystemTime::now() - Duration::from_secs(16 * 60);
        auto_lock(&store, &sessions);
        assert!(store.lock().is_none(), "auto-locked");
    }

    #[test]
    fn an_open_windows_client_counts_as_activity_but_a_long_sleep_still_locks() {
        let (dir, store) = store();
        let sessions = sessions(&dir);
        open_new(&store);
        sessions.fake_windows_client();
        let idle = |secs| {
            *store.file.last_activity.lock().unwrap() = (
                Instant::now() - Duration::from_secs(secs),
                SystemTime::now(),
            );
        };
        // Just under the limit: not locked, and the activity is renewed.
        idle(14 * 60);
        auto_lock_after(&store, &sessions, || Duration::ZERO);
        assert!(store.lock().is_some());
        assert!(store.file.last_activity.lock().unwrap().0.elapsed() < Duration::from_secs(5));
        // Over it (e.g. the computer slept): locked even with the session open.
        store.file.last_activity.lock().unwrap().1 =
            SystemTime::now() - Duration::from_secs(16 * 60);
        auto_lock_after(&store, &sessions, || Duration::ZERO);
        assert!(store.lock().is_none(), "auto-locked");
        // A client left open with nobody at the computer does not keep the file unlocked.
        let before = (Instant::now() - Duration::from_secs(60), SystemTime::now());
        *store.file.last_activity.lock().unwrap() = before;
        sessions.fake_windows_client();
        auto_lock_after(&store, &sessions, || RECENT_INPUT);
        assert_eq!(*store.file.last_activity.lock().unwrap(), before);
    }

    #[test]
    fn a_running_transfer_counts_as_activity_and_stops_counting_when_done() {
        let (dir, store) = store();
        let sessions = sessions(&dir);
        open_new(&store);
        let id = sessions.fake_session(false);
        let slot = sessions.sftp_slot(id).unwrap();
        slot.fake_transfer(true);
        let idle = || {
            *store.file.last_activity.lock().unwrap() = (
                Instant::now() - Duration::from_secs(14 * 60),
                SystemTime::now(),
            );
        };
        idle();
        auto_lock(&store, &sessions);
        assert!(store.file.last_activity.lock().unwrap().0.elapsed() < Duration::from_secs(5));
        slot.fake_transfer(false);
        idle();
        auto_lock(&store, &sessions);
        assert!(store.file.last_activity.lock().unwrap().0.elapsed() > Duration::from_secs(60));
    }

    #[test]
    fn a_copy_from_before_a_password_change_is_not_opened_silently() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        let before = std::fs::read(&path).unwrap(); // sealed with the old password
        store
            .change_key(vault::Key::new(b"a brand new password").unwrap(), None)
            .unwrap();
        drop(store.lock().take());
        std::fs::write(&path, &before).unwrap(); // put back from version history

        let (key, plain) = vault::open(&before, PW).unwrap();
        let doc = parse(&plain).unwrap();
        let err = store
            .unlocked(key, doc.clone(), &before, false, || false)
            .err()
            .unwrap();
        assert_eq!(err, old_password());
        let (key, _) = vault::open(&before, PW).unwrap();
        assert!(
            store.unlocked(key, doc, &before, true, || false).is_ok(),
            "only when the user insists"
        );
    }

    #[test]
    fn a_password_changed_on_another_device_is_accepted() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        drop(store.lock().take());
        // The other device changes the password: its file names ours as retired.
        let (old, plain) = vault::open(&std::fs::read(&path).unwrap(), PW).unwrap();
        let mut doc = parse(&plain).unwrap();
        doc.retire_salt(old.salt());
        doc.stamp("other-pc", 3);
        let new = vault::Key::new(b"a brand new password").unwrap();
        std::fs::write(&path, new.seal(&doc.to_json()).unwrap()).unwrap();

        let bytes = std::fs::read(&path).unwrap();
        let (key, plain) = vault::open(&bytes, b"a brand new password").unwrap();
        let open = store
            .unlocked(key, parse(&plain).unwrap(), &bytes, false, || false)
            .unwrap();
        assert!(open.conflict.is_none());
    }

    #[test]
    fn backups_that_keep_an_old_password_are_listed_and_deleted_only_from_the_list() {
        let (_d, store) = store();
        open_new(&store);
        let baks = vault::backup_paths(&store.backups(&store.path()));
        std::fs::create_dir_all(baks[0].parent().unwrap()).unwrap();
        let foreign = vault::Key::new(b"some other password").unwrap();
        std::fs::write(&baks[0], foreign.seal(b"{}").unwrap()).unwrap();
        std::fs::write(&baks[1], b"damaged").unwrap();
        let change = |pw: &[u8]| {
            store
                .change_key(vault::Key::new(pw).unwrap(), None)
                .unwrap()
        };
        let changed = change(b"a brand new password");
        // Kept, one place further on (the save of the change rotated them).
        let names: Vec<_> = changed.stale.iter().map(String::as_str).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names[0].ends_with(".bak2") && names[1].ends_with(".bak3"));
        assert_eq!(std::fs::read(&baks[2]).unwrap(), b"damaged");

        // Another save moves one on and drops the other; a file not listed appears.
        let save = || {
            let _writing = store.writer();
            store
                .with_open(|o| {
                    let doc = o.doc.clone();
                    store.save(o, doc, None)
                })
                .unwrap();
        };
        save();
        std::fs::write(&baks[0], b"not listed").unwrap();
        let good = std::fs::read(&baks[1]).unwrap();
        let error = store.delete_stale_backups().unwrap_err();
        assert!(
            error.contains(".bak1") && !error.contains(".bak2"),
            "{error}"
        );
        assert!(!baks[2].exists(), "found where rotation put it");
        assert_eq!(std::fs::read(&baks[0]).unwrap(), b"not listed");
        assert_eq!(std::fs::read(&baks[1]).unwrap(), good);
        std::fs::write(&baks[0], &good).unwrap();
        store.delete_stale_backups().unwrap();

        // The list goes with a lock, a change of file and the next password change.
        let remembered = || vec![stat(&baks[0]).unwrap()];
        *store.stale() = remembered();
        store.set_path(store.path());
        assert!(store.stale().is_empty());
        *store.stale() = remembered();
        drop(store.end_session());
        assert!(store.stale().is_empty());
        assert!(store.delete_stale_backups().is_err(), "locked");
        assert!(baks[0].exists());
    }

    #[test]
    fn a_backup_that_cannot_be_deleted_is_an_error_and_stays_listed() {
        let (_d, store) = store();
        open_new(&store);
        let baks = vault::backup_paths(&store.backups(&store.path()));
        // A directory: listed like any copy, and not removable as a file.
        std::fs::create_dir_all(&baks[0]).unwrap();
        let new = vault::Key::new(b"a brand new password").unwrap();
        assert_eq!(store.change_key(new, None).unwrap().stale.len(), 1);
        assert!(store.delete_stale_backups().unwrap_err().contains(".bak"));
        assert_eq!(store.stale().len(), 1, "another try is possible");
    }

    #[test]
    fn restoring_a_copy_warns_about_older_ones() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        drop(store.lock().take());
        let bytes = std::fs::read(&path).unwrap();
        let (old, plain) = vault::open(&bytes, PW).unwrap();
        let mut doc = parse(&plain).unwrap();
        doc.retire_salt(old.salt());
        doc.stamp("other-pc", 3);
        let pw = "a brand new password";
        let new = vault::Key::new(pw.as_bytes()).unwrap();
        // Last seen still under the old password; the newer one is in the first backup.
        let backups = vault::backup_paths(&store.backups(&path));
        std::fs::write(&backups[0], new.seal(&doc.to_json()).unwrap()).unwrap();
        std::fs::write(&backups[1], &bytes).unwrap();
        std::fs::write(store.shadow(), &bytes).unwrap();
        std::fs::write(&path, b"damaged").unwrap();
        let heard = std::sync::Arc::new(Mutex::new(Vec::new()));
        *store.file.events.lock().unwrap() = Some(Channel::new({
            let heard = heard.clone();
            move |body| {
                if let tauri::ipc::InvokeResponseBody::Json(s) = body {
                    heard.lock().unwrap().push(s);
                }
                Ok(())
            }
        }));
        store
            .restore(&Zeroizing::new(pw.into()), "bak1", false, &sessions(&_d))
            .unwrap();
        let heard = heard.lock().unwrap();
        assert!(heard.iter().any(|e| e.contains("oldCopies")), "{heard:?}");
    }

    #[test]
    fn the_trays_lock_locks_once_and_tells_the_page() {
        let (d, store) = store();
        open_new(&store);
        let heard = std::sync::Arc::new(Mutex::new(Vec::new()));
        *store.file.events.lock().unwrap() = Some(Channel::new({
            let heard = heard.clone();
            move |body| {
                if let tauri::ipc::InvokeResponseBody::Json(s) = body {
                    heard.lock().unwrap().push(s);
                }
                Ok(())
            }
        }));
        let sessions = sessions(&d);
        crate::tray::lock_file(&store, &sessions);
        crate::tray::lock_file(&store, &sessions);
        assert!(store.require_unlocked().is_err());
        assert_eq!(*heard.lock().unwrap(), [r#"{"kind":"locked","reason":""}"#]);
    }

    #[test]
    fn a_password_changed_elsewhere_is_marked_as_replaced_here_too() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        drop(store.lock().take());
        // Unlocked here once with the first password.
        let bytes = std::fs::read(&path).unwrap();
        let (key, plain) = vault::open(&bytes, PW).unwrap();
        let open = store
            .unlocked(key, parse(&plain).unwrap(), &bytes, false, || false)
            .unwrap();
        drop(open);
        // Another device changes it.
        let (old, plain) = vault::open(&bytes, PW).unwrap();
        let mut doc = parse(&plain).unwrap();
        doc.retire_salt(old.salt());
        doc.stamp("other-pc", 3);
        let new = vault::Key::new(b"a brand new password").unwrap();
        let changed = new.seal(&doc.to_json()).unwrap();
        std::fs::write(&path, &changed).unwrap();
        assert!(!store.is_retired_password(PW));
        let backup = vault::backup_paths(&store.backups(&path))[0].clone();
        std::fs::write(&backup, &bytes).unwrap();
        let conflicts = store.conflicts_dir();
        private_dir(&conflicts).unwrap();
        std::fs::write(conflicts.join("1-druga-wersja.mrmv"), &bytes).unwrap();
        // Last seen under an earlier path of the file.
        std::fs::write(store.data.join("last-seen-0000000000000001.mrmv"), &bytes).unwrap();
        let before = store.retired_salts();
        assert_eq!(store.old_copies(&before), 0, "nothing retired yet");
        let open = store.unlocked(new, doc, &changed, false, || false).unwrap();
        assert!(store.is_retired_password(PW));
        assert_eq!(store.old_copies(&before), 3);
        assert!(backup.exists(), "warned about, not removed");
        *store.lock() = Some(open);
        // A password change here says the version kept aside stayed under the old one.
        let warning = store
            .change_key(vault::Key::new(b"yet another password").unwrap(), None)
            .unwrap();
        assert!(warning.warning.is_some());
        assert!(conflicts.join("1-druga-wersja.mrmv").exists());
    }

    // ---- regressions from the M7 audit (findings.json) ----

    #[test]
    fn a_file_cannot_vouch_for_its_own_old_password() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        let before = std::fs::read(&path).unwrap(); // sealed with PW
        store
            .change_key(vault::Key::new(b"a brand new password").unwrap(), None)
            .unwrap();
        drop(store.lock().take());
        // The holder of the old password crafts a file that names the current salt retired.
        let current = vault::file_salt(&std::fs::read(&path).unwrap()).unwrap();
        let (key, plain) = vault::open(&before, PW).unwrap();
        let mut doc = parse(&plain).unwrap();
        doc.retire_salt(current);
        let crafted = key.seal(&doc.to_json()).unwrap();
        std::fs::write(&path, &crafted).unwrap();

        let (key, plain) = vault::open(&crafted, PW).unwrap();
        let err = store
            .unlocked(key, parse(&plain).unwrap(), &crafted, false, || false)
            .err()
            .unwrap();
        assert_eq!(
            err,
            old_password(),
            "this device retired that password itself"
        );
    }

    #[test]
    fn the_old_password_under_a_fresh_salt_is_still_refused() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        store
            .change_key(vault::Key::new(b"a brand new password").unwrap(), None)
            .unwrap();
        drop(store.lock().take());
        // Old password, new salt, and a document naming the current salt retired.
        let current = vault::file_salt(&std::fs::read(&path).unwrap()).unwrap();
        let mut doc = Document::new();
        doc.retire_salt(current);
        doc.stamp("attacker", 9);
        let crafted = vault::Key::new(PW).unwrap().seal(&doc.to_json()).unwrap();
        std::fs::write(&path, &crafted).unwrap();

        let (key, plain) = vault::open(&crafted, PW).unwrap();
        let is_old = || store.is_retired_password(PW);
        let err = store
            .unlocked(key, parse(&plain).unwrap(), &crafted, false, is_old)
            .err()
            .unwrap();
        assert_eq!(err, old_password());
        assert!(
            !store.retired_salts().contains(&current),
            "the genuine current password is not retired by the attempt"
        );
        assert!(!store.is_retired_password(b"a brand new password"));
    }

    #[test]
    fn a_suspect_password_under_a_fresh_salt_is_refused() {
        let (_d, store) = store();
        open_new(&store);
        let current = vault::file_salt(&std::fs::read(store.path()).unwrap()).unwrap();
        let open = store.lock().take().unwrap();
        store.mark_active(&open.key);
        // Another password was seen in place of the file; then the old one comes back.
        store.add_salt(SUSPECT, current);
        let mut doc = Document::new();
        doc.retire_salt(current);
        let crafted = vault::Key::new(PW).unwrap().seal(&doc.to_json()).unwrap();
        std::fs::write(store.path(), &crafted).unwrap();

        let (key, plain) = vault::open(&crafted, PW).unwrap();
        let err = store
            .unlocked(key, parse(&plain).unwrap(), &crafted, false, || {
                store.is_retired_password(PW)
            })
            .err()
            .unwrap();
        assert_eq!(err, old_password());
        assert!(!store.is_retired_password(b"a brand new password"));
    }

    #[test]
    fn the_old_password_is_refused_also_where_this_device_has_no_last_seen_copy() {
        let (dir, store) = store();
        open_new(&store);
        store
            .change_key(vault::Key::new(b"a brand new password").unwrap(), None)
            .unwrap();
        drop(store.lock().take());
        // A file sealed again with the replaced password, opened as "another file" (no last
        // seen copy for that path), and the same at the usual path after its copy is gone.
        let crafted = vault::Key::new(PW)
            .unwrap()
            .seal(&Document::new().to_json())
            .unwrap();
        let elsewhere = dir.path().join("elsewhere").join("hosts.mrmv");
        for path in [elsewhere, store.path()] {
            store.set_path(path);
            let (key, plain) = vault::open(&crafted, PW).unwrap();
            let _ = std::fs::remove_file(store.shadow());
            let err = store
                .unlocked(key, parse(&plain).unwrap(), &crafted, false, || {
                    store.is_retired_password(PW)
                })
                .err()
                .unwrap();
            assert_eq!(err, old_password());
            drop(store.lock().take());
        }
        // The user may still choose that copy, and a password never replaced opens.
        let (key, plain) = vault::open(&crafted, PW).unwrap();
        assert!(
            store
                .unlocked(key, parse(&plain).unwrap(), &crafted, true, || true)
                .is_ok()
        );
        drop(store.lock().take());
        let fresh = vault::Key::new(b"another fresh password").unwrap();
        let bytes = fresh.seal(&Document::new().to_json()).unwrap();
        let (key, plain) = vault::open(&bytes, b"another fresh password").unwrap();
        let _ = std::fs::remove_file(store.shadow());
        assert!(
            store
                .unlocked(key, parse(&plain).unwrap(), &bytes, false, || {
                    store.is_retired_password(b"another fresh password")
                })
                .is_ok()
        );
    }

    #[test]
    fn a_password_change_also_rekeys_last_seen_copies_of_earlier_paths() {
        let (dir, store) = store();
        open_new(&store);
        add(&store, "secret-host").unwrap();
        // The vault lived elsewhere before (its last seen copy there stays behind).
        let old_path = store.path();
        store.set_path(dir.path().join("elsewhere").join("hosts.mrmv"));
        store
            .with_open(|open| {
                let doc = open.doc.clone();
                store.save(open, doc, None)
            })
            .unwrap();
        assert!(store.shadow_for(&old_path).exists());
        store
            .change_key(vault::Key::new(b"a brand new password").unwrap(), None)
            .unwrap();
        for e in std::fs::read_dir(&store.data).unwrap().flatten() {
            if let Ok(bytes) = vault::read(&e.path()) {
                assert!(
                    vault::open(&bytes, PW).is_err(),
                    "{} opens with the old password",
                    e.path().display()
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn resolving_never_opens_the_copy_again_under_the_lock() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        let dir = path.parent().unwrap().to_path_buf();
        let before = std::fs::read(&path).unwrap();
        add(&store, "here").unwrap();
        let copy = dir.join("hosts.sync-conflict-1.mrmv");
        std::fs::write(&copy, &before).unwrap();
        edit_elsewhere(&copy, |d| d.add(None, Node::folder("there")).unwrap());
        assert!(store.scan_copies(Some(MAX_COPIES)));
        // Swapped for a FIFO after the scan: opening it would block until a writer appears.
        std::fs::remove_file(&copy).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&copy)
                .status()
                .unwrap()
                .success()
        );
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| tx.send(store.resolve(Keep::Ours, None)).unwrap());
            let done = rx.recv_timeout(Duration::from_secs(5));
            if done.is_err() {
                // Unblock the stuck thread before failing.
                let _ = std::fs::OpenOptions::new().write(true).open(&copy);
            }
            assert!(done.expect("resolve blocked on the FIFO").is_ok());
        });
        assert!(!copy.exists(), "the original is gone");
        assert!(store.lock().is_some());
        for e in std::fs::read_dir(store.conflicts_dir()).unwrap().flatten() {
            assert!(
                std::fs::symlink_metadata(e.path())
                    .unwrap()
                    .file_type()
                    .is_file(),
                "only regular files are kept aside"
            );
        }
    }

    #[test]
    fn junk_with_our_header_is_read_once_and_scans_stay_bounded() {
        let (_d, store) = store();
        open_new(&store);
        let path = store.path();
        let header = std::fs::read(&path).unwrap()[..vault::HEADER_BYTES].to_vec();
        let dir = path.parent().unwrap();
        for i in 0..4 {
            let mut junk = header.clone();
            junk.resize(1024 * 1024, 0);
            std::fs::write(dir.join(format!("hosts-junk-{i}.mrmv")), junk).unwrap();
        }
        assert!(!store.scan_copies(Some(MAX_COPIES)));
        let remembered = store.file.not_copies.lock().unwrap().len();
        assert_eq!(remembered, 4, "junk remembered after one read");
        assert!(!store.scan_copies(None));
        assert_eq!(
            store.file.not_copies.lock().unwrap().len(),
            4,
            "not read again"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_or_a_link_in_the_sync_folder_never_blocks_a_scan() {
        let (dir, store) = store();
        open_new(&store);
        let path = store.path();
        let folder = path.parent().unwrap().to_path_buf();
        let fifo = |p: &Path| {
            let made = std::process::Command::new("mkfifo")
                .arg(p)
                .status()
                .unwrap();
            assert!(made.success());
        };
        fifo(&folder.join("hosts-fifo.mrmv"));
        std::os::unix::fs::symlink(&path, folder.join("hosts-link.mrmv")).unwrap();
        let main_fifo = folder.join("other.mrmv");
        fifo(&main_fifo);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let found = store.scan_copies(None);
            let main = look(&main_fifo).read;
            let _ = tx.send((found, matches!(main, Err(vault::Error::NotAVaultFile))));
            drop(dir);
        });
        // A blocking open would hang forever: fail instead.
        let got = rx.recv_timeout(std::time::Duration::from_secs(10));
        assert_eq!(
            got,
            Ok((false, true)),
            "no copy taken, the FIFO refused at once"
        );
    }

    #[test]
    fn starting_over_leaves_the_old_file_and_picks_a_free_name() {
        let (_dir, store) = store();
        open_new(&store);
        let synced = store.path();
        let before = std::fs::read(&synced).unwrap();
        *store.lock() = None;
        // The file in the sync folder stays; the new one goes to the app's folder.
        assert_eq!(start_over(&store).unwrap(), synced.display().to_string());
        assert_eq!(store.path(), default_path(&store.data));
        assert_eq!(std::fs::read(&synced).unwrap(), before);
        assert_eq!(Config::load(&store.data).vault, None);
        // There is a file there now (and copies of it): the next one gets a name of its own.
        open_new(&store);
        open_new(&store);
        let first = store.path();
        *store.lock() = None;
        start_over(&store).unwrap();
        let next = store.path();
        assert_ne!(next, first);
        assert!(!next.exists() && !vault::has_backups(&store.backups(&next)));
        assert_eq!(Config::load(&store.data).vault, Some(next));
        assert!(first.exists());
    }

    #[test]
    fn a_new_file_goes_where_the_user_picks_but_never_over_another() {
        let (dir, store) = store();
        let sync = dir.path().join("Sync");
        std::fs::create_dir_all(&sync).unwrap();
        new_location(&store, &sync).unwrap();
        assert_eq!(store.path(), sync.join("hosts.mrmv"));
        assert_eq!(
            Config::load(&store.data).vault,
            Some(sync.join("hosts.mrmv"))
        );
        // Back to the app's folder.
        new_location(&store, &store.data.clone()).unwrap();
        assert_eq!(store.path(), default_path(&store.data));
        // A folder with a hosts file in it: refused, nothing changes.
        std::fs::write(sync.join("hosts.mrmv"), b"x").unwrap();
        assert!(new_location(&store, &sync).is_err());
        assert_eq!(store.path(), default_path(&store.data));
        // Once the file exists, it is moved elsewhere ("Przenieś"), not here.
        open_new(&store);
        let other = dir.path().join("Other");
        std::fs::create_dir_all(&other).unwrap();
        assert!(new_location(&store, &other).is_err());
    }

    #[test]
    fn a_config_of_an_older_version_keeps_its_settings() {
        let (_dir, store) = store();
        std::fs::create_dir_all(&store.data).unwrap();
        std::fs::write(
            store.data.join("config.json"),
            r#"{"hostCheckMinutes":5,"rdpMonitors":{"x":"all"}}"#,
        )
        .unwrap();
        assert_eq!(Config::load(&store.data).host_check_minutes, 5);
    }
}
