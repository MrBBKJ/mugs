//! The open vault file and the Tauri commands that read and edit it.
//!
//! Passwords travel one way only: the UI can set or clear one, but never gets one back
//! (it sees only `hasPassword`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use model::{
    Document, Effective, Group, Inherited, KeyMap, Kind, Node, Protocol, RdpBackend, Screen,
    Secret, Settings, Source, TreeError,
};
use serde::{Deserialize, Serialize};
use tauri::{Manager, State};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::approvals::snippet_need;
use crate::sessions::Sessions;

pub(crate) const MIN_PASSWORD_CHARS: usize = 8;

/// A new master password (decision of the user, 2026-12-05): at least 8 characters, among them
/// an upper-case letter and a special character (anything not a letter, digit or space). The
/// file's slow key derivation (Argon2id) carries the rest. Opening a file never checks this:
/// older files may have other passwords.
pub(crate) fn check_master_password(password: &str) -> Res<()> {
    let ok = password.chars().count() >= MIN_PASSWORD_CHARS
        && password.chars().any(char::is_uppercase)
        && password
            .chars()
            .any(|c| !c.is_alphanumeric() && !c.is_whitespace());
    if ok {
        Ok(())
    } else {
        Err(tr!(
            "Hasło główne musi mieć co najmniej {MIN_PASSWORD_CHARS} znaków, w tym wielką literę i znak specjalny (np. ! ? # % -).",
            "The master password needs at least {MIN_PASSWORD_CHARS} characters, including an upper-case letter and a special character (e.g. ! ? # % -)."
        ))
    }
}
use model::MAX_USERNAME_CHARS;
pub(crate) const MAX_HOST_PASSWORD_CHARS: usize = model::MAX_PASSWORD_CHARS;

type Res<T> = Result<T, String>;

/// Tests: runs between sealing an edit and writing it (to hang the write like a dead share).
#[cfg(test)]
pub(crate) static WRITE_HOOK: Mutex<fn()> = Mutex::new(|| {});

pub struct Store {
    /// This device's app data directory: config, backups, the last seen version, conflicts.
    pub(crate) data: PathBuf,
    /// The vault file (in `data`, or in a sync folder). Lock order: `open`, then `path`.
    path: Mutex<PathBuf>,
    open: Arc<Mutex<Option<Open>>>,
    pub(crate) file: crate::file::FileState,
    pub(crate) reach: crate::status::Reach,
    /// One edit writes at a time; held while writing the file, which happens without `open`
    /// locked, so a hung network share cannot hold up locking. Lock order: `writing`, `open`.
    writing: Mutex<()>,
    /// See [`Store::version`].
    external: AtomicU64,
    /// Backups the last password change could not re-encrypt (size and time, which rotation
    /// keeps): all that [`Store::delete_stale_backups`] may delete.
    pub(crate) stale: Mutex<Vec<crate::file::Stat>>,
    /// Counts locks: tells one unlocked session of a file from the next.
    session: AtomicU64,
    /// A probe sealed with the key that was open at the last lock (no data in it).
    locked_key: Mutex<Option<Vec<u8>>>,
    /// Grows each time another key's unlock ends the sessions: the page starts afresh.
    pub(crate) sessions_epoch: AtomicU64,
    /// Hosts typed into the quick connect field: never written to the file.
    quick: Mutex<std::collections::HashMap<Uuid, model::Node>>,
}

/// Field order matters: on drop the key is wiped first, then the documents.
pub(crate) struct Open {
    pub(crate) key: vault::Key,
    pub(crate) doc: Document,
    /// What this device last read from or wrote to the vault file.
    pub(crate) disk: crate::file::Disk,
    /// Another version that does not continue ours: edits wait until the user picks one.
    pub(crate) conflict: Option<crate::file::Conflict>,
    /// The edited document while its file is being written (outside the lock); taken in when
    /// the write is done. Here, not with the writer, so locking drops it with the key.
    pub(crate) pending: Option<Pending>,
}

/// An edit on its way to the disk: the edited document, and the one before it when the caller
/// compares them afterwards.
pub(crate) struct Pending {
    next: Document,
    before: Option<Document>,
}

impl Store {
    pub fn new(data: PathBuf) -> Self {
        let config = crate::file::Config::load(&data);
        let path = config
            .vault
            .clone()
            .unwrap_or_else(|| crate::file::default_path(&data));
        Store {
            path: Mutex::new(path),
            open: Arc::default(),
            file: crate::file::FileState::new(&config),
            reach: crate::status::Reach::new(config.host_check_minutes),
            writing: Mutex::new(()),
            external: AtomicU64::new(0),
            stale: Mutex::default(),
            session: AtomicU64::new(0),
            locked_key: Mutex::default(),
            sessions_epoch: AtomicU64::new(0),
            quick: Default::default(),
            data,
        }
    }

    pub(crate) fn path(&self) -> PathBuf {
        self.path
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn set_path(&self, path: PathBuf) {
        *self.path.lock().unwrap_or_else(PoisonError::into_inner) = path;
        self.stale().clear();
    }

    pub(crate) fn stale(&self) -> MutexGuard<'_, Vec<crate::file::Stat>> {
        self.stale.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for an edit being written ([`Store::change_with`] writes without `open`
    /// locked) and keeps new ones out: every other save takes this first, so a late write
    /// cannot land after it (e.g. a version sealed with the old key after a password change).
    pub(crate) fn writer(&self) -> MutexGuard<'_, ()> {
        self.writing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A poisoned mutex is still used: locking must always be able to wipe the key.
    pub(crate) fn lock(&self) -> MutexGuard<'_, Option<Open>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// For what only the user asks for (settings of this computer, files, clipboard, logs):
    /// refused under the lock screen, where nobody without the password may act. Never for what
    /// running sessions need themselves (output, acks, resizing).
    pub(crate) fn require_unlocked(&self) -> Res<()> {
        if self.lock().is_some() {
            Ok(())
        } else {
            Err(trs!(
                "Plik z hostami jest zablokowany: odblokuj go, aby to zrobić.",
                "The hosts file is locked: unlock it to do this."
            )
            .into())
        }
    }

    /// Whether the file is open, for what outlives a command (takes the same lock).
    pub(crate) fn is_unlocked(&self) -> impl Fn() -> bool + Send + Sync + use<> {
        let open = Arc::clone(&self.open);
        move || {
            open.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some()
        }
    }

    /// The session open now (refused when locked): what was chosen in one (a picked file, a
    /// preview) is not used in another.
    pub(crate) fn session(&self) -> Res<u64> {
        self.with_open(|_| Ok(self.session_now()))
    }

    pub(crate) fn session_now(&self) -> u64 {
        self.session.load(Ordering::SeqCst)
    }

    /// Takes the open file out (locking); a new session starts with the next unlock.
    pub(crate) fn end_session(&self) -> Option<Open> {
        let mut open = self.lock();
        self.session.fetch_add(1, Ordering::SeqCst);
        self.stale().clear();
        if let Some(o) = open.as_ref() {
            // An empty probe (sealing failed) opens with no key: sessions then end.
            *self.locked_key() = Some(o.key.seal(b"locked").unwrap_or_default());
        }
        open.take()
    }

    fn locked_key(&self) -> MutexGuard<'_, Option<Vec<u8>>> {
        self.locked_key
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The one way an unlock (or a new file) becomes the open one. Sessions left running
    /// behind the lock belong to its key: with another key they end first, before the page
    /// can see them. The key itself is compared, not the salt, which anyone can copy.
    pub(crate) fn install(&self, open: Open, sessions: &Sessions) {
        let other = self
            .locked_key()
            .as_ref()
            .is_some_and(|probe| open.key.open(probe).is_err());
        if other {
            sessions.close_all();
            self.sessions_epoch.fetch_add(1, Ordering::SeqCst);
        }
        *self.lock() = Some(open);
    }

    pub(crate) fn with_open<T>(&self, f: impl FnOnce(&mut Open) -> Res<T>) -> Res<T> {
        f(self.lock().as_mut().ok_or(trs!(
            "Plik z hostami jest zablokowany.",
            "The hosts file is locked."
        ))?)
    }

    /// Applies `edit` to a copy of the document and saves it; memory and disk change together.
    /// A newer version from another device is taken first, so the edit lands on top of it;
    /// a conflicting one stops the edit until the user has picked a version.
    pub(crate) fn change<T>(
        &self,
        edit: impl FnOnce(&mut Document) -> Result<T, TreeError>,
    ) -> Res<T> {
        self.change_with(|doc| edit(doc).map_err(tree_error))
    }

    /// [`Store::change`] for edits with their own error messages.
    pub(crate) fn change_with<T>(&self, edit: impl FnOnce(&mut Document) -> Res<T>) -> Res<T> {
        Ok(self.change_keeping(false, false, edit)?.0)
    }

    /// [`Store::change_with`] for an edit that brings in another version of the document:
    /// [`Store::version`] moves on as the new one takes its place in memory.
    pub(crate) fn change_replacing(&self, edit: impl FnOnce(&mut Document) -> Res<()>) -> Res<()> {
        self.change_keeping(false, true, edit)?;
        Ok(())
    }

    /// [`Store::change_with`] that also gives back the document before and after the edit,
    /// when `keep`. Neither is held by the writer while it writes: locking drops both.
    fn change_keeping<T>(
        &self,
        keep: bool,
        replacing: bool,
        edit: impl FnOnce(&mut Document) -> Res<T>,
    ) -> Res<(T, Option<(Document, Document)>)> {
        let _writing = self.writer();
        // Read after an edit before this one has landed (`writing`), so that it is not taken
        // for an older version from elsewhere; but before `open`: a slow share must not hold
        // up locking.
        let seen = crate::file::look(&self.path());
        let (out, write) = self.with_open(|open| {
            self.refresh(open, seen)?;
            if open.conflict.is_some() {
                return Err(crate::file::conflict_pending().into());
            }
            let mut next = open.doc.clone();
            let out = edit(&mut next)?;
            let write = self.seal(open, &mut next, None)?;
            let before = keep.then(|| open.doc.clone());
            open.pending = Some(Pending { next, before });
            Ok((out, write))
        })?;
        // The disk work without the lock: locking meanwhile drops the key and `pending`.
        #[cfg(test)]
        (WRITE_HOOK.lock().unwrap_or_else(PoisonError::into_inner))();
        let written = self.write_out(&write);
        let mut guard = self.lock();
        let open = guard.as_mut();
        let pending = open
            .as_ref()
            .and_then(|o| o.pending.is_some().then_some(()));
        match (written, open, pending) {
            (Ok(()), Some(open), Some(())) => {
                let Pending { next, before } = open.pending.take().expect("checked");
                let both = before.map(|b| (b, next.clone()));
                open.doc = next;
                open.disk = crate::file::Disk::of(&write.path, &write.bytes);
                if replacing {
                    self.replaced();
                }
                Ok((out, both))
            }
            (Err(e), Some(open), _) => {
                open.pending = None;
                Err(e)
            }
            (Err(e), None, _) => Err(e),
            // Locked (and maybe opened again) while writing: the change is on disk, but this
            // session of the file never sees it in memory.
            (Ok(()), _, _) => Err(trs!(
                "Plik z hostami został zablokowany w trakcie zapisu.",
                "The hosts file was locked while saving."
            )
            .into()),
        }
    }
}

pub(crate) fn vault_error(e: vault::Error) -> String {
    match e {
        vault::Error::WrongPasswordOrCorrupt => trs!(
            "Nieprawidłowe hasło albo uszkodzony plik.",
            "Wrong password or damaged file."
        )
        .into(),
        vault::Error::TooLarge => trs!("Plik jest za duży.", "The file is too large.").into(),
        vault::Error::NotAVaultFile => trs!(
            "To nie jest plik Menedżera sesji.",
            "This is not a Mugs hosts file."
        )
        .into(),
        vault::Error::UnsupportedVersion(_) => trs!(
            "Plik pochodzi z nowszej wersji programu.",
            "The file comes from a newer version of the program."
        )
        .into(),
        vault::Error::KdfOutOfRange => trs!(
            "Plik ma niedozwolone parametry szyfrowania.",
            "The file has encryption parameters that are not allowed."
        )
        .into(),
        vault::Error::OtherKey => trs!(
            "Plik jest zaszyfrowany innym hasłem.",
            "The file is encrypted with another password."
        )
        .into(),
        vault::Error::Io(e) => tr!("Błąd odczytu/zapisu: {e}", "Read/write error: {e}"),
        vault::Error::Crypto => trs!("Błąd szyfrowania.", "Encryption error.").into(),
    }
}

pub(crate) fn tree_error(e: TreeError) -> String {
    match e {
        TreeError::NotFound => trs!("Element nie istnieje.", "The item does not exist."),
        TreeError::ParentNotFolder => trs!("Elementy można umieszczać tylko w folderach.", "Items can only be placed in folders."),
        TreeError::IntoItself => trs!("Folderu nie można przenieść do niego samego.", "A folder cannot be moved into itself."),
        TreeError::TooDeep => trs!("Za dużo zagnieżdżonych folderów.", "Too many nested folders."),
        TreeError::BadName => trs!("Nazwa jest pusta, za długa albo ma niewidoczne znaki.", "The name is empty, too long or has invisible characters."),
        TreeError::BadAddress => trs!("Adres jest pusty, za długi albo zawiera spacje.", "The address is empty, too long or contains spaces."),
        TreeError::BadJump => {
            trs!("Bastion nie istnieje, nie jest hostem albo łańcuch bastionów się zapętla (lub jest dłuższy niż 5).", "The jump host does not exist, is not a host, or the jump host chain loops (or is longer than 5).")
        }
    }
    .into()
}

impl Store {
    /// [`Store::change_with`] for an edit the user made here: the approvals follow it (see
    /// [`crate::approvals::Approved::record`]). Never for what came from another file.
    pub(crate) fn change_here<T>(
        &self,
        approved: &crate::approvals::Approved,
        // The [`Store::version`] the edited form was loaded from; `None`: no form of saved values.
        from: Option<u64>,
        edit: impl FnOnce(&mut Document) -> Res<T>,
    ) -> Res<T> {
        let mut current = false;
        let (out, both) = self.change_keeping(true, false, |doc| {
            let out = edit(doc)?;
            // In here: a newer version from another device has just been taken.
            current = from.is_none_or(|v| v == self.version());
            Ok(out)
        })?;
        if let Some((before, after)) = both {
            // shortcut: a failure is not reported. A new approval is then asked for at the next
            // connect; one that should have gone stays until that connect prunes it.
            let _ = approved.record(&before, &after, &self.file_tag(), cfg!(windows), current);
        }
        Ok(out)
    }
}

/// Parses decrypted file contents; serde errors can quote file content, so none is passed on.
pub(crate) fn parse(plain: &[u8]) -> Res<Document> {
    // It decrypted with the key, so it is not damage: another program version wrote it.
    let other = || {
        trs!(
            "Plik z hostami zapisała inna (nowsza) wersja programu. Zaktualizuj program na tym komputerze.",
            "The hosts file was saved by another (newer) version of the program. Update the program on this computer."
        )
    };
    let doc = Document::from_json(plain).map_err(|_| other())?;
    if doc.schema != Document::SCHEMA {
        return Err(other().into());
    }
    Ok(doc)
}

// ---- vault ----

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    path: String,
    exists: bool,
    /// `.bak` copies exist (relevant when the main file is missing).
    backups: bool,
    unlocked: bool,
    sessions_epoch: u64,
    /** The file is (or will be made) in the app's own folder, not one the user picked. */
    in_app_folder: bool,
    /// Copying the previous version's data failed at this start (shown on the unlock screen).
    migration_error: Option<String>,
}

#[tauri::command]
pub fn vault_status(store: State<'_, Store>) -> Res<Status> {
    let path = store.path();
    Ok(Status {
        path: path.display().to_string(),
        exists: path.exists(),
        backups: vault::has_backups(&store.backups(&path)),
        unlocked: store.lock().is_some(),
        sessions_epoch: store.sessions_epoch.load(Ordering::SeqCst),
        in_app_folder: path.parent() == Some(store.data.as_path()),
        migration_error: crate::migrate::failure(),
    })
}

/// A new, unlocked vault (what `vault_create` does), for tests elsewhere in the crate.
#[cfg(test)]
pub(crate) fn create_for_test(store: &Store, password: &str) {
    let mut open = Open {
        key: vault::Key::new(password.as_bytes()).unwrap(),
        doc: Document::new(),
        disk: Default::default(),
        conflict: None,
        pending: None,
    };
    store.save(&mut open, Document::new(), None).unwrap();
    *store.lock() = Some(open);
}

#[tauri::command]
pub async fn vault_create(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    password: String,
) -> Res<()> {
    let password = Zeroizing::new(password);
    check_master_password(&password)?;
    let path = store.path();
    if path.exists() {
        return Err(trs!(
            "Plik z hostami już istnieje.",
            "The hosts file already exists."
        )
        .into());
    }
    // A new file would rotate the old backups out after three edits.
    if vault::has_backups(&store.backups(&path)) {
        return Err(
            trs!("Są kopie zapasowe (.bak1–.bak3) poprzedniego pliku. Przywróć jedną z nich jako plik główny albo przenieś je w inne miejsce, zanim utworzysz nowy plik.", "There are backups (.bak1–.bak3) of the previous file. Restore one of them as the main file or move them elsewhere before you create a new file.")
                .into(),
        );
    }
    let key = tauri::async_runtime::spawn_blocking(move || vault::Key::new(password.as_bytes()))
        .await
        .map_err(|e| e.to_string())?
        .map_err(vault_error)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| {
            tr!(
                "Nie udało się utworzyć katalogu: {e}",
                "Could not create the folder: {e}"
            )
        })?;
    }
    let mut open = Open {
        key,
        doc: Document::new(),
        disk: Default::default(),
        conflict: None,
        pending: None,
    };
    store.save(&mut open, Document::new(), None)?;
    store.mark_active(&open.key);
    store.file.touch();
    store.install(open, &sessions);
    Ok(())
}

#[tauri::command]
/// `accept_old`: open even a file sealed with a password this device knows was replaced
/// (the user confirmed after [`crate::file::old_password()`]).
pub async fn vault_unlock<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    password: String,
    accept_old: Option<bool>,
) -> Res<()> {
    let password = Zeroizing::new(password);
    // All of it on a blocking thread: the key, up to 8 more derivations for replaced-password
    // markers, and the scan of conflict copies.
    let handle = app.clone();
    crate::file::blocking(app, move |store| {
        let bytes = vault::read(&store.path()).map_err(vault_error)?;
        let (key, plain) = vault::open(&bytes, password.as_bytes()).map_err(vault_error)?;
        let doc = parse(&plain)?;
        let is_old = || store.is_retired_password(password.as_bytes());
        let retired = store.retired_salts();
        let open = store.unlocked(key, doc, &bytes, accept_old.unwrap_or(false), is_old)?;
        store.install(open, &handle.state::<Sessions>());
        store.warn_old_copies(&retired);
        store.scan_copies(Some(crate::file::MAX_COPIES));
        Ok(())
    })
    .await
}

// Off the main thread: it waits for the store lock, which a slow save may hold a moment.
#[tauri::command(async)]
pub fn vault_lock(
    store: State<'_, Store>,
    sessions: State<'_, crate::sessions::Sessions>,
) -> Res<()> {
    crate::file::lock_now(&store, &sessions);
    Ok(())
}

/// One machine on the way to a host (bastions first, the host last).
/// Holds the password; never sent to the UI.
pub struct Hop {
    pub name: String,
    pub protocol: Protocol,
    pub address: String,
    pub port: u16,
    pub user: Option<String>,
    pub password: Option<Zeroizing<String>>,
    pub legacy_ssh: bool,
    /// Also trust the keys in the user's `~/.ssh/known_hosts`.
    pub user_known_hosts: bool,
    /// Private key file for SSH (path on this computer).
    pub ssh_key: Option<String>,
    /// The certificate file set for it; `None`: the one beside the key, unless `no_cert`.
    pub ssh_cert: Option<String>,
    /// The certificate file was not approved and was skipped: none is looked for.
    pub no_cert: bool,
    /// Kerberos, when on for this host.
    pub kerberos: Option<Kerberos>,
    /// The key file was not approved and was skipped: no `~/.ssh` key stands in for it.
    pub no_default_keys: bool,
    /// What a learned SSH key is tied to in `known_hosts`: the tree host's id, or [`QUICK_TAG`].
    pub key_tag: String,
}

/// A host's Kerberos options in effect; also what is approved of them.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Kerberos {
    pub realm: Option<String>,
    pub kdc: Option<String>,
    pub name: Option<String>,
    pub delegate: bool,
    pub fallback: bool,
}

pub struct Connection {
    /// Ids parallel to `hops`, for one-time passwords the UI supplies per host.
    pub ids: Vec<Uuid>,
    pub hops: Vec<Hop>,
    pub encoding: crate::codec::Charset,
    /// The host's key map, template and own bindings merged.
    pub keys: model::Resolved,
    /// The own map behind `keys`, if one: what it types needs approval.
    pub keymap: Option<model::KeyMapDef>,
    /// What of the default settings needs approval (see [`crate::approvals::default_needs`]).
    pub defaults: Vec<crate::approvals::Need>,
    /// Which hosts file this is from (see [`crate::approvals::file_tag`]).
    pub file: String,
    pub look: LookValues,
    pub udk: bool,
    pub nrcs: Option<model::Nrcs>,
    pub answerback: Option<String>,
    pub rdp_backend: RdpBackend,
    /// RDP: share the clipboard with the server (off: no channel, the local one is not read).
    pub rdp_clipboard: bool,
    /// Keepalive every this many seconds; 0: off.
    pub keepalive: u32,
    pub auto_reconnect: bool,
    pub connect_timeout: u32,
    pub ssh_compression: bool,
    pub login_commands: Option<String>,
    pub ssh_forwards: Option<String>,
    pub bell: model::Bell,
    pub copy_on_select: bool,
    pub right_click_paste: bool,
    pub auto_log: bool,
    pub rdp_sound: model::RdpSound,
    pub rdp_drives: bool,
    pub rdp_printers: bool,
    pub rdp_smart_cards: bool,
    /// Folders of this computer shared with the host: from this computer's settings, not the
    /// file ([`connection_in`] leaves it empty).
    pub rdp_folders: Vec<crate::shared_folders::Folder>,
    pub rdp_security_keys: bool,
    pub rdp_without_nla: bool,
    pub rdp_colors: u8,
    pub rdp_speed: model::RdpSpeed,
    /// Checked again here: the file may come from another device. `None`: protocol default.
    pub terminal_type: Option<String>,
    pub screen: Screen,
    pub column_switch: bool,
}

/// Quick hosts remembered at most (one per thing typed).
const MAX_QUICK: usize = 256;

/// The `known_hosts` tag of every typed host: the lookup is by address and port first, so a
/// key trusted there holds whatever user is typed. Not a UUID: no node in the file can have it.
pub(crate) const QUICK_TAG: &str = "quick";

/// The same for the same target, stable across builds (FNV-1a). Anyone can compute it, so
/// [`Store::quick_node`] refuses a node of the file with the same id.
fn quick_id(text: &str) -> Uuid {
    let hash = text
        .bytes()
        .fold(0x6c62_272e_07bb_0142_62b8_2175_6295_c58d_u128, |h, b| {
            (h ^ u128::from(b)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b)
        });
    Uuid::from_u128(hash)
}

/// A host from the quick connect field; returns the id to connect to.
#[tauri::command]
pub fn quick_host(
    store: State<'_, Store>,
    protocol: Protocol,
    user: Option<String>,
    address: String,
    port: Option<u16>,
) -> Res<Uuid> {
    store.require_unlocked()?;
    if protocol == Protocol::Vnc {
        return Err(trs!(
            "Szybkie łączenie działa dla SSH, Telnet i RDP.",
            "Quick connect works for SSH, Telnet and RDP."
        )
        .into());
    }
    let address = model::check_address(&address)
        .map_err(tree_error)?
        .to_string();
    let user = user.map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
    if user
        .as_ref()
        .is_some_and(|u| u.len() > 128 || u.chars().any(char::is_control))
    {
        return Err(trs!("Zła nazwa użytkownika.", "Invalid user name.").into());
    }
    let port = port.unwrap_or(protocol.default_port());
    let id = quick_id(&format!(
        "{protocol:?}\n{}\n{address}\n{port}",
        user.as_deref().unwrap_or_default()
    ));
    let mut node = model::Node::host(&address, &address);
    node.id = id;
    node.settings.protocol = Some(protocol);
    node.settings.port = Some(port);
    node.settings.username = user;
    let mut quick = store.quick();
    if quick.len() >= MAX_QUICK {
        quick.clear();
    }
    quick.insert(id, node);
    Ok(id)
}

/// What a terminal that is no host in the file takes from the defaults.
pub struct TerminalDefaults {
    pub file: String,
    pub keys: model::Resolved,
    pub keymap: Option<model::KeyMapDef>,
    pub look: LookValues,
    pub bell: model::Bell,
    pub copy_on_select: bool,
    pub right_click_paste: bool,
}

impl Store {
    fn quick(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<Uuid, model::Node>> {
        self.quick
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The typed host with this id, if it is one. An id that the file has too is refused: that
    /// node (from whoever can write the file) would take over the connection.
    fn quick_node(
        quick: Option<model::Node>,
        doc: &Document,
        id: Uuid,
    ) -> Res<Option<model::Node>> {
        if quick.is_some() && doc.find(id).is_some() {
            return Err(trs!(
                "Plik hostów zawiera wpis o identyfikatorze szybkiego połączenia. Połączenie odrzucone.",
                "The hosts file has an entry with the id of a quick connection. Connection refused."
            )
            .into());
        }
        Ok(quick)
    }

    pub(crate) fn file_tag(&self) -> String {
        crate::approvals::file_tag(&self.path())
    }

    /// Number of the document's version as far as this computer's forms care: it changes when
    /// another version is taken in (another device, a conflict pick, an unlock). Never 0.
    pub(crate) fn version(&self) -> u64 {
        self.external.load(Ordering::Acquire) + 1
    }

    /// A version that was not edited here is now the document.
    pub(crate) fn replaced(&self) {
        self.external.fetch_add(1, Ordering::AcqRel);
    }

    pub fn terminal_defaults(&self) -> Res<TerminalDefaults> {
        // Before the store lock: the order is `open`, then `path`.
        let file = self.file_tag();
        self.with_open(|o| {
            let e = o
                .doc
                .effective(None, false)
                .ok_or(trs!("Host nie istnieje.", "The host does not exist."))?;
            Ok(TerminalDefaults {
                file,
                keys: o.doc.resolve_keymap(e.keymap.value),
                keymap: own_keymap(&o.doc, e.keymap.value),
                look: LookValues::from(&e.look),
                bell: e.bell.value,
                copy_on_select: e.copy_on_select.value,
                right_click_paste: e.right_click_paste.value,
            })
        })
    }

    pub fn connection(&self, id: Uuid) -> Res<Connection> {
        let quick = self.quick().get(&id).cloned();
        let file = self.file_tag();
        self.with_open(|o| {
            // A typed host connects as if it stood in the tree, with the defaults.
            let with_quick;
            let quick = Self::quick_node(quick, &o.doc, id)?;
            let typed = quick.is_some();
            let doc = match quick {
                Some(node) => {
                    let mut doc = o.doc.clone();
                    doc.add(None, node).map_err(tree_error)?;
                    with_quick = doc;
                    &with_quick
                }
                None => &o.doc,
            };
            let mut conn = connection_in(doc, id, &file)?;
            conn.rdp_folders = crate::file::Config::load(&self.data).folders(id);
            if let Some(target) = conn.hops.last_mut().filter(|_| typed) {
                target.key_tag = QUICK_TAG.into();
            }
            Ok(conn)
        })
    }
}

fn own_keymap(doc: &Document, map: KeyMap) -> Option<model::KeyMapDef> {
    match map {
        KeyMap::Custom(id) => doc.keymaps.iter().find(|m| m.id == id).cloned(),
        _ => None,
    }
}

/// How `doc` says to connect to its host `id`.
pub fn connection_in(doc: &Document, id: Uuid, file: &str) -> Res<Connection> {
    let mut ids = doc.jump_chain(id).map_err(tree_error)?;
    ids.push(id);
    let hops = ids.iter().map(|&h| hop(doc, h)).collect::<Res<Vec<_>>>()?;
    let e = doc
        .effective(Some(id), false)
        .ok_or(trs!("Host nie istnieje.", "The host does not exist."))?;
    Ok(Connection {
        ids,
        hops,
        encoding: crate::codec::Charset::for_label(e.encoding.value)
            .unwrap_or(crate::codec::Charset::UTF8),
        keys: doc.resolve_keymap(e.keymap.value),
        keymap: own_keymap(doc, e.keymap.value),
        defaults: crate::approvals::default_needs(doc, file),
        file: file.into(),
        look: LookValues::from(&e.look),
        udk: e.udk.value,
        nrcs: e.nrcs.map(|n| n.value),
        answerback: e.answerback.map(|a| a.value.to_string()),
        rdp_backend: e.rdp_backend.value,
        // VNC (nothing checked or encrypted): only a host's own switch turns it on.
        rdp_clipboard: e.rdp_clipboard.value
            && (e.protocol.value != Protocol::Vnc || e.rdp_clipboard.from == model::Source::Own),
        keepalive: e.keepalive.value,
        auto_reconnect: e.auto_reconnect.value,
        connect_timeout: e.connect_timeout.value,
        ssh_compression: e.ssh_compression.value,
        login_commands: e.login_commands.map(|c| c.value.to_string()),
        ssh_forwards: e.ssh_forwards.map(|c| c.value.to_string()),
        bell: e.bell.value,
        copy_on_select: e.copy_on_select.value,
        right_click_paste: e.right_click_paste.value,
        auto_log: e.auto_log.value,
        rdp_sound: e.rdp_sound.value,
        rdp_drives: e.rdp_drives.value,
        rdp_printers: e.rdp_printers.value,
        rdp_smart_cards: e.rdp_smart_cards.value,
        rdp_folders: Vec::new(),
        rdp_security_keys: e.rdp_security_keys.value,
        rdp_without_nla: e.rdp_without_nla.value,
        rdp_colors: e.rdp_colors.value,
        rdp_speed: e.rdp_speed.value,
        terminal_type: e
            .terminal_type
            .map(|t| t.value)
            .filter(|t| model::check_terminal_type(t))
            .map(str::to_string),
        screen: e.screen.value.clamped(),
        column_switch: e.column_switch.value,
    })
}

fn hop(doc: &Document, id: Uuid) -> Res<Hop> {
    let node = doc
        .find(id)
        .ok_or(trs!("Host nie istnieje.", "The host does not exist."))?;
    let Kind::Host { address } = &node.kind else {
        return Err(trs!(
            "Połączyć można się tylko z hostem.",
            "You can only connect to a host."
        )
        .into());
    };
    let e = doc
        .effective(Some(id), false)
        .ok_or(trs!("Host nie istnieje.", "The host does not exist."))?;
    Ok(Hop {
        name: node.name.clone(),
        protocol: e.protocol.value,
        address: address.clone(),
        port: e.port.value,
        user: e.username.map(|u| u.value.to_string()),
        password: e
            .password
            .map(|p| Zeroizing::new(p.value.expose().to_string())),
        legacy_ssh: e.legacy_ssh.value,
        user_known_hosts: e.user_known_hosts.value,
        ssh_key: e.ssh_key.map(|k| k.value.to_string()),
        ssh_cert: e.ssh_cert.map(|k| k.value.to_string()),
        no_cert: false,
        kerberos: (e.kerberos.value
            && !matches!(e.protocol.value, Protocol::Telnet | Protocol::Vnc))
        .then(|| Kerberos {
            realm: e.kerberos_realm.map(|v| v.value.to_string()),
            kdc: e.kerberos_kdc.map(|v| v.value.to_string()),
            name: e.kerberos_name.map(|v| v.value.to_string()),
            delegate: e.kerberos_delegate.value,
            fallback: e.kerberos_fallback.value,
        }),
        no_default_keys: false,
        key_tag: id.to_string(),
    })
}

// ---- tree ----

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeNode {
    id: Uuid,
    name: String,
    folder: bool,
    address: Option<String>,
    /// Effective protocol (hosts only).
    protocol: Option<Protocol>,
    /// The host's colour (own, else the defaults'); `None`: no colour.
    tab_color: Option<model::TabColor>,
    /// SSH host with old algorithms on (own, else the defaults'): the weak-crypto mark.
    legacy_ssh: bool,
    has_notes: bool,
    /// Has a Proxmox API address: its machines can be listed.
    proxmox: bool,
    /// Linked to a machine on a Proxmox server.
    proxmox_linked: bool,
    children: Vec<TreeNode>,
}

/// The tree in the document's own order: the user's (moved by hand or sorted on request).
fn tree_nodes(nodes: &[Node], doc: &Document, above: Option<model::TabColor>) -> Vec<TreeNode> {
    nodes
        .iter()
        .map(|n| match &n.kind {
            Kind::Folder { children } => {
                // The folder's own colour (its bar); its hosts get it, or the nearest above.
                let own = n.color.filter(|c| *c != model::TabColor::None);
                TreeNode {
                    id: n.id,
                    name: n.name.clone(),
                    folder: true,
                    address: None,
                    protocol: None,
                    tab_color: own,
                    legacy_ssh: false,
                    has_notes: !n.notes.is_empty(),
                    proxmox: false,
                    proxmox_linked: false,
                    children: tree_nodes(children, doc, own.or(above)),
                }
            }
            Kind::Host { address } => {
                let protocol = n.settings.protocol.unwrap_or(Protocol::Ssh);
                let tab_color = n
                    .settings
                    .appearance
                    .tab_color
                    .or(above)
                    .filter(|c| *c != model::TabColor::None);
                let legacy_ssh = protocol == Protocol::Ssh
                    && n.settings
                        .legacy_ssh
                        .or(doc.defaults_of(protocol.group()).legacy_ssh)
                        .unwrap_or(false);
                TreeNode {
                    id: n.id,
                    name: n.name.clone(),
                    folder: false,
                    address: Some(address.clone()),
                    protocol: Some(protocol),
                    tab_color,
                    legacy_ssh,
                    has_notes: !n.notes.is_empty(),
                    proxmox: n.settings.proxmox_url.is_some(),
                    proxmox_linked: n.settings.proxmox_host.is_some()
                        && n.settings.proxmox_vm.is_some(),
                    children: vec![],
                }
            }
        })
        .collect()
}

#[tauri::command]
pub fn tree(
    store: State<'_, Store>,
    sessions: State<'_, crate::sessions::Sessions>,
) -> Res<Vec<TreeNode>> {
    let file = store.file_tag();
    store.with_open(|o| {
        // The UI reads the tree after every change and reload: approvals of what another
        // device (or a conflict pick) removed go here. A failure is caught by the connect.
        let _ = sessions.approved().sweep(&o.doc, &file, cfg!(windows));
        Ok(tree_nodes(&o.doc.nodes, &o.doc, None))
    })
}

/// An inherited value. Only one origin matters to the editor, a separate field of
/// `EffectiveView` (`port_builtin`).
#[derive(Serialize)]
pub struct Val<T> {
    value: T,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveView {
    protocol: Val<Protocol>,
    port: Val<u16>,
    /// The port is the protocol's own (22, 23, 3389), not set anywhere.
    port_builtin: bool,
    username: Option<Val<String>>,
    encoding: Val<String>,
    keymap: Val<KeyMap>,
    legacy_ssh: Val<bool>,
    user_known_hosts: Val<bool>,
    ssh_key: Option<Val<String>>,
    ssh_cert: Option<Val<String>>,
    kerberos: Val<bool>,
    kerberos_realm: Option<Val<String>>,
    kerberos_kdc: Option<Val<String>>,
    kerberos_name: Option<Val<String>>,
    kerberos_delegate: Val<bool>,
    kerberos_fallback: Val<bool>,
    jump: Option<Val<JumpView>>,
    rdp_backend: Val<RdpBackend>,
    rdp_clipboard: Val<bool>,
    keepalive: Val<u32>,
    auto_reconnect: Val<bool>,
    connect_timeout: Val<u32>,
    ssh_compression: Val<bool>,
    login_commands: Option<Val<String>>,
    ssh_forwards: Option<Val<String>>,
    bell: Val<model::Bell>,
    copy_on_select: Val<bool>,
    right_click_paste: Val<bool>,
    auto_log: Val<bool>,
    rdp_sound: Val<model::RdpSound>,
    rdp_drives: Val<bool>,
    rdp_printers: Val<bool>,
    rdp_smart_cards: Val<bool>,
    rdp_security_keys: Val<bool>,
    rdp_without_nla: Val<bool>,
    rdp_colors: Val<u8>,
    rdp_speed: Val<model::RdpSpeed>,
    /// `None`: the protocol's default (SSH xterm-256color, Telnet XTERM).
    terminal_type: Option<Val<String>>,
    screen: Val<Screen>,
    column_switch: Val<bool>,
    look: LookView,
    udk: Val<bool>,
    nrcs: Option<Val<model::Nrcs>>,
    answerback: Option<Val<String>>,
}

/// Effective appearance for the editor: each value and where it comes from.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LookView {
    font_family: Option<Val<String>>,
    font_size: Val<u8>,
    colors: Val<model::Colors>,
    cursor_style: Val<model::CursorStyle>,
    cursor_blink: Val<bool>,
    scrollback: Val<u32>,
    line_height: Val<u8>,
    bold_bright: Val<bool>,
    tab_color: Option<Val<model::TabColor>>,
}

/// Effective appearance for a session (values only).
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LookValues {
    pub font_family: Option<String>,
    pub font_size: u8,
    pub colors: model::Colors,
    pub cursor_style: model::CursorStyle,
    pub cursor_blink: bool,
    pub scrollback: u32,
    pub line_height: u8,
    pub bold_bright: bool,
    pub tab_color: Option<model::TabColor>,
}

impl std::convert::From<&model::Look<'_>> for LookValues {
    fn from(l: &model::Look<'_>) -> Self {
        LookValues {
            font_family: l.font_family.as_ref().map(|f| f.value.to_string()),
            font_size: l.font_size.value,
            colors: l.colors.value.clone(),
            cursor_style: l.cursor_style.value,
            cursor_blink: l.cursor_blink.value,
            scrollback: l.scrollback.value,
            line_height: l.line_height.value,
            bold_bright: l.bold_bright.value,
            // "No colour" set on its own (over a colour in the defaults) is just none.
            tab_color: l
                .tab_color
                .as_ref()
                .map(|t| t.value)
                .filter(|t| *t != model::TabColor::None),
        }
    }
}

#[derive(Serialize)]
pub struct JumpView {
    id: Uuid,
    name: String,
}

fn view(doc: &Document, e: Effective<'_>) -> EffectiveView {
    fn val<T>(i: Inherited<T>) -> Val<T> {
        Val { value: i.value }
    }
    fn text(i: Inherited<&str>) -> Val<String> {
        Val {
            value: i.value.to_string(),
        }
    }
    EffectiveView {
        protocol: val(e.protocol),
        port_builtin: matches!(e.port.from, Source::BuiltIn),
        port: val(e.port),
        username: e.username.map(|u| Val {
            value: u.value.to_string(),
        }),
        encoding: Val {
            value: e.encoding.value.to_string(),
        },
        keymap: val(e.keymap),
        legacy_ssh: val(e.legacy_ssh),
        user_known_hosts: val(e.user_known_hosts),
        ssh_key: e.ssh_key.map(|k| Val {
            value: k.value.to_string(),
        }),
        ssh_cert: e.ssh_cert.map(text),
        kerberos: val(e.kerberos),
        kerberos_realm: e.kerberos_realm.map(text),
        kerberos_kdc: e.kerberos_kdc.map(text),
        kerberos_name: e.kerberos_name.map(text),
        kerberos_delegate: val(e.kerberos_delegate),
        kerberos_fallback: val(e.kerberos_fallback),
        rdp_backend: val(e.rdp_backend),
        rdp_clipboard: val(e.rdp_clipboard),
        keepalive: val(e.keepalive),
        auto_reconnect: val(e.auto_reconnect),
        connect_timeout: val(e.connect_timeout),
        ssh_compression: val(e.ssh_compression),
        login_commands: e.login_commands.map(|c| Val {
            value: c.value.to_string(),
        }),
        ssh_forwards: e.ssh_forwards.map(|c| Val {
            value: c.value.to_string(),
        }),
        bell: val(e.bell),
        copy_on_select: val(e.copy_on_select),
        right_click_paste: val(e.right_click_paste),
        auto_log: val(e.auto_log),
        rdp_sound: val(e.rdp_sound),
        rdp_drives: val(e.rdp_drives),
        rdp_printers: val(e.rdp_printers),
        rdp_smart_cards: val(e.rdp_smart_cards),
        rdp_security_keys: val(e.rdp_security_keys),
        rdp_without_nla: val(e.rdp_without_nla),
        rdp_colors: val(e.rdp_colors),
        rdp_speed: val(e.rdp_speed),
        terminal_type: e.terminal_type.map(|t| Val {
            value: t.value.to_string(),
        }),
        screen: val(e.screen),
        column_switch: val(e.column_switch),
        look: LookView {
            font_family: e.look.font_family.map(|f| Val {
                value: f.value.to_string(),
            }),
            font_size: val(e.look.font_size),
            colors: Val {
                value: e.look.colors.value.clone(),
            },
            cursor_style: val(e.look.cursor_style),
            cursor_blink: val(e.look.cursor_blink),
            scrollback: val(e.look.scrollback),
            line_height: val(e.look.line_height),
            bold_bright: val(e.look.bold_bright),
            tab_color: e.look.tab_color.map(val),
        },
        udk: val(e.udk),
        nrcs: e.nrcs.map(val),
        answerback: e.answerback.map(|a| Val {
            value: a.value.to_string(),
        }),
        jump: e.jump.map(|j| Val {
            value: JumpView {
                id: j.value,
                name: doc
                    .find(j.value)
                    .map(|n| n.name.clone())
                    .unwrap_or_default(),
            },
        }),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnSettings {
    protocol: Option<Protocol>,
    port: Option<u16>,
    username: Option<String>,
    has_password: bool,
    encoding: Option<String>,
    keymap: Option<KeyMap>,
    legacy_ssh: Option<bool>,
    user_known_hosts: Option<bool>,
    ssh_key: Option<String>,
    ssh_cert: Option<String>,
    kerberos: Option<bool>,
    kerberos_realm: Option<String>,
    kerberos_kdc: Option<String>,
    kerberos_name: Option<String>,
    kerberos_delegate: Option<bool>,
    kerberos_fallback: Option<bool>,
    jump: Option<Uuid>,
    rdp_backend: Option<RdpBackend>,
    rdp_clipboard: Option<bool>,
    keepalive: Option<u32>,
    auto_reconnect: Option<bool>,
    connect_timeout: Option<u32>,
    ssh_compression: Option<bool>,
    login_commands: Option<String>,
    ssh_forwards: Option<String>,
    bell: Option<model::Bell>,
    copy_on_select: Option<bool>,
    right_click_paste: Option<bool>,
    auto_log: Option<bool>,
    rdp_sound: Option<model::RdpSound>,
    rdp_drives: Option<bool>,
    rdp_printers: Option<bool>,
    rdp_smart_cards: Option<bool>,
    rdp_security_keys: Option<bool>,
    rdp_without_nla: Option<bool>,
    rdp_colors: Option<u8>,
    rdp_speed: Option<model::RdpSpeed>,
    terminal_type: Option<String>,
    screen: Option<Screen>,
    column_switch: Option<bool>,
    appearance: model::Appearance,
    udk: Option<bool>,
    nrcs: Option<model::Nrcs>,
    answerback: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Details {
    /// [`Store::version`], sent back by a save.
    version: u64,
    name: String,
    folder: bool,
    address: Option<String>,
    notes: String,
    own: OwnSettings,
    #[serde(flatten)]
    inherited: Inherits,
}

/// What applies when a field is left empty, for each protocol group (the editor switches
/// between them with the protocol).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inherits {
    inherited_terminal: EffectiveView,
    inherited_rdp: EffectiveView,
}

/// A host's (or a new host's) inherited values, or with `builtin_only` the built-in values
/// under the defaults themselves.
fn inherits(doc: &Document, builtin_only: bool) -> Inherits {
    Inherits {
        inherited_terminal: view(doc, doc.effective_defaults(Group::Terminal, builtin_only)),
        inherited_rdp: view(doc, doc.effective_defaults(Group::Rdp, builtin_only)),
    }
}

/// What a host inherits where it sits: the defaults, and the colour of the folders around it.
fn inherits_in(doc: &Document, color: Option<model::TabColor>) -> Inherits {
    let mut i = inherits(doc, false);
    if let Some(c) = color {
        for v in [&mut i.inherited_terminal, &mut i.inherited_rdp] {
            v.look.tab_color = Some(Val { value: c });
        }
    }
    i
}

#[tauri::command]
pub fn node_details(store: State<'_, Store>, id: Uuid) -> Res<Details> {
    store.with_open(|o| {
        let doc = &o.doc;
        let n = doc
            .find(id)
            .ok_or(trs!("Element nie istnieje.", "The item does not exist."))?;
        let address = match &n.kind {
            Kind::Host { address } => Some(address.clone()),
            Kind::Folder { .. } => None,
        };
        let folder = address.is_none();
        let version = store.version();
        Ok(Details {
            version,
            name: n.name.clone(),
            folder,
            address,
            notes: n.notes.clone(),
            own: {
                let mut own = own_settings(&n.settings);
                // A folder's only setting is its colour, kept beside the (empty) settings.
                if folder {
                    own.appearance.tab_color = n.color;
                }
                own
            },
            inherited: inherits_in(doc, doc.color_above(id)),
        })
    })
}

/// One group's defaults (`own`) and the built-in values under them.
#[tauri::command]
pub fn defaults_get(store: State<'_, Store>, group: Group) -> Res<Details> {
    store.with_open(|o| {
        Ok(Details {
            version: store.version(),
            name: String::new(),
            folder: true,
            address: None,
            notes: String::new(),
            own: own_settings(o.doc.defaults_of(group)),
            inherited: inherits(&o.doc, true),
        })
    })
}

fn own_settings(settings: &Settings) -> OwnSettings {
    OwnSettings {
        protocol: settings.protocol,
        port: settings.port,
        username: settings.username.clone(),
        has_password: settings.password.is_some(),
        encoding: settings.encoding.clone(),
        keymap: settings.keymap,
        legacy_ssh: settings.legacy_ssh,
        user_known_hosts: settings.user_known_hosts,
        ssh_key: settings.ssh_key.clone(),
        ssh_cert: settings.ssh_cert.clone(),
        kerberos: settings.kerberos,
        kerberos_realm: settings.kerberos_realm.clone(),
        kerberos_kdc: settings.kerberos_kdc.clone(),
        kerberos_name: settings.kerberos_name.clone(),
        kerberos_delegate: settings.kerberos_delegate,
        kerberos_fallback: settings.kerberos_fallback,
        jump: settings.jump,
        rdp_backend: settings.rdp_backend,
        rdp_clipboard: settings.rdp_clipboard,
        keepalive: settings.keepalive,
        auto_reconnect: settings.auto_reconnect,
        connect_timeout: settings.connect_timeout,
        ssh_compression: settings.ssh_compression,
        login_commands: settings.login_commands.clone(),
        ssh_forwards: settings.ssh_forwards.clone(),
        bell: settings.bell,
        copy_on_select: settings.copy_on_select,
        right_click_paste: settings.right_click_paste,
        auto_log: settings.auto_log,
        rdp_sound: settings.rdp_sound,
        rdp_drives: settings.rdp_drives,
        rdp_printers: settings.rdp_printers,
        rdp_smart_cards: settings.rdp_smart_cards,
        rdp_security_keys: settings.rdp_security_keys,
        rdp_without_nla: settings.rdp_without_nla,
        rdp_colors: settings.rdp_colors,
        rdp_speed: settings.rdp_speed,
        terminal_type: settings.terminal_type.clone(),
        screen: settings.screen,
        column_switch: settings.column_switch,
        appearance: settings.appearance.clone(),
        udk: settings.udk,
        nrcs: settings.nrcs,
        answerback: settings.answerback.clone(),
    }
}

/// What a new node created in `parent` would inherit (folders carry no settings: the
/// defaults of the protocol picked).
#[tauri::command]
pub fn inherited_for_new(store: State<'_, Store>, parent: Option<Uuid>) -> Res<Inherits> {
    store.with_open(|o| {
        if parent.is_some_and(|p| o.doc.find(p).is_none()) {
            return Err(trs!("Folder nie istnieje.", "The folder does not exist.").into());
        }
        Ok(inherits_in(&o.doc, o.doc.color_in(parent)))
    })
}

#[derive(Deserialize)]
#[serde(tag = "action", content = "value", rename_all = "lowercase")]
pub enum PasswordChange {
    Keep,
    Set(Secret),
    Clear,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsInput {
    protocol: Option<Protocol>,
    port: Option<u16>,
    username: Option<String>,
    password: PasswordChange,
    encoding: Option<String>,
    keymap: Option<KeyMap>,
    legacy_ssh: Option<bool>,
    #[serde(default)]
    user_known_hosts: Option<bool>,
    /// Key file path; empty or `None` inherits.
    #[serde(default)]
    ssh_key: Option<String>,
    #[serde(default)]
    ssh_cert: Option<String>,
    #[serde(default)]
    kerberos: Option<bool>,
    #[serde(default)]
    kerberos_realm: Option<String>,
    #[serde(default)]
    kerberos_kdc: Option<String>,
    #[serde(default)]
    kerberos_name: Option<String>,
    #[serde(default)]
    kerberos_delegate: Option<bool>,
    #[serde(default)]
    kerberos_fallback: Option<bool>,
    /// A host, or [`model::NO_JUMP`] for "directly, whatever the defaults say".
    jump: Option<Uuid>,
    rdp_backend: Option<RdpBackend>,
    #[serde(default)]
    rdp_clipboard: Option<bool>,
    /// Seconds between keepalives, 0: off; `None` inherits.
    #[serde(default)]
    keepalive: Option<u32>,
    #[serde(default)]
    auto_reconnect: Option<bool>,
    #[serde(default)]
    connect_timeout: Option<u32>,
    #[serde(default)]
    ssh_compression: Option<bool>,
    #[serde(default)]
    login_commands: Option<String>,
    #[serde(default)]
    ssh_forwards: Option<String>,
    #[serde(default)]
    bell: Option<model::Bell>,
    #[serde(default)]
    copy_on_select: Option<bool>,
    #[serde(default)]
    right_click_paste: Option<bool>,
    #[serde(default)]
    auto_log: Option<bool>,
    #[serde(default)]
    rdp_sound: Option<model::RdpSound>,
    #[serde(default)]
    rdp_drives: Option<bool>,
    #[serde(default)]
    rdp_printers: Option<bool>,
    #[serde(default)]
    rdp_smart_cards: Option<bool>,
    #[serde(default)]
    rdp_security_keys: Option<bool>,
    #[serde(default)]
    rdp_without_nla: Option<bool>,
    #[serde(default)]
    rdp_colors: Option<u8>,
    #[serde(default)]
    rdp_speed: Option<model::RdpSpeed>,
    terminal_type: Option<String>,
    screen: Option<Screen>,
    column_switch: Option<bool>,
    #[serde(default)]
    appearance: model::Appearance,
    udk: Option<bool>,
    nrcs: Option<model::Nrcs>,
    answerback: Option<String>,
}

/// Defaults from an export file, put through the checks and the tidying of a save here. Never
/// a protocol, port, user or password (`strip_host_only` took them on load).
pub(crate) fn saved_defaults(s: &Settings) -> Result<Settings, String> {
    let input = SettingsInput {
        protocol: s.protocol,
        port: s.port,
        username: s.username.clone(),
        password: PasswordChange::Keep,
        encoding: s.encoding.clone(),
        keymap: s.keymap,
        legacy_ssh: s.legacy_ssh,
        user_known_hosts: s.user_known_hosts,
        ssh_key: s.ssh_key.clone(),
        ssh_cert: s.ssh_cert.clone(),
        kerberos: s.kerberos,
        kerberos_realm: s.kerberos_realm.clone(),
        kerberos_kdc: s.kerberos_kdc.clone(),
        kerberos_name: s.kerberos_name.clone(),
        kerberos_delegate: s.kerberos_delegate,
        kerberos_fallback: s.kerberos_fallback,
        jump: s.jump,
        rdp_backend: s.rdp_backend,
        rdp_clipboard: s.rdp_clipboard,
        keepalive: s.keepalive,
        auto_reconnect: s.auto_reconnect,
        connect_timeout: s.connect_timeout,
        ssh_compression: s.ssh_compression,
        login_commands: s.login_commands.clone(),
        ssh_forwards: s.ssh_forwards.clone(),
        bell: s.bell,
        copy_on_select: s.copy_on_select,
        right_click_paste: s.right_click_paste,
        auto_log: s.auto_log,
        rdp_sound: s.rdp_sound,
        rdp_drives: s.rdp_drives,
        rdp_printers: s.rdp_printers,
        rdp_smart_cards: s.rdp_smart_cards,
        rdp_security_keys: s.rdp_security_keys,
        rdp_without_nla: s.rdp_without_nla,
        rdp_colors: s.rdp_colors,
        rdp_speed: s.rdp_speed,
        terminal_type: s.terminal_type.clone(),
        screen: s.screen,
        column_switch: s.column_switch,
        appearance: s.appearance.clone(),
        udk: s.udk,
        nrcs: s.nrcs,
        answerback: s.answerback.clone(),
    };
    check(&input)
        .and_then(|()| check_defaults(&input))
        .map_err(|e| e.message)?;
    let mut out = Settings::default();
    apply(&mut out, input);
    out.appearance.tab_color = None;
    Ok(out)
}

/// Terminal type as stored: trimmed, lower case, `None` when empty.
fn terminal_type(input: Option<&str>) -> Option<String> {
    input
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
}

/// Canonical name of an encoding a terminal can use (not UTF-16 or "replacement").
fn terminal_encoding(label: &str) -> Option<&'static str> {
    crate::codec::Charset::for_label(label).map(crate::codec::Charset::name)
}

/// The bastion must be an existing host other than the node itself (or "no bastion").
fn check_jump(doc: &Document, node: Option<Uuid>, input: &SettingsInput) -> Result<(), TreeError> {
    match input.jump {
        Some(model::NO_JUMP) => Ok(()),
        Some(j) if Some(j) == node => Err(TreeError::BadJump),
        Some(j) if !matches!(doc.find(j).map(|n| &n.kind), Some(Kind::Host { .. })) => {
            Err(TreeError::BadJump)
        }
        // A bastion is an SSH host (its own protocol, or the one it inherits).
        Some(j) if !ssh_host(doc, j) => Err(TreeError::BadJump),
        _ => Ok(()),
    }
}

fn ssh_host(doc: &Document, id: Uuid) -> bool {
    doc.effective(Some(id), false)
        .is_some_and(|e| e.protocol.value == Protocol::Ssh)
}

/// The host's bastion chain, each bastion an SSH host.
fn chain(doc: &Document, host: Uuid) -> Result<Vec<Uuid>, TreeError> {
    let chain = doc.jump_chain(host)?;
    match chain.iter().all(|b| ssh_host(doc, *b)) {
        true => Ok(chain),
        false => Err(TreeError::BadJump),
    }
}

/// Hosts whose bastion chain does not work (a loop, too long, a bastion gone or not SSH).
fn broken_chains(doc: &Document) -> std::collections::HashSet<Uuid> {
    doc.host_names()
        .into_iter()
        .filter(|(id, _)| chain(doc, *id).is_err())
        .map(|(id, _)| id)
        .collect()
}

/// Refuses an edit that breaks a host's bastion chain (also of hosts going through the one
/// edited): it would fail only when connecting. Chains broken before the edit (another
/// device, an older file) do not stop other edits.
fn check_chains(doc: &Document, broken: &std::collections::HashSet<Uuid>) -> Result<(), TreeError> {
    for (id, _) in doc.host_names() {
        if let Err(e) = chain(doc, id)
            && !broken.contains(&id)
        {
            return Err(e);
        }
    }
    Ok(())
}

/// A save that failed and, when it is about one form field, that field's id (the editor puts
/// the cursor there; no guessing from the wording of the message).
#[derive(Serialize, Debug, PartialEq)]
pub struct SaveError {
    message: String,
    field: Option<&'static str>,
}

impl SaveError {
    fn at(field: &'static str, message: impl Into<String>) -> Self {
        SaveError {
            message: message.into(),
            field: Some(field),
        }
    }
}

impl std::convert::From<String> for SaveError {
    fn from(message: String) -> Self {
        SaveError {
            message,
            field: None,
        }
    }
}

fn check_login(username: Option<&str>, password: &PasswordChange) -> Result<(), SaveError> {
    if username.is_some_and(|u| u.chars().count() > MAX_USERNAME_CHARS) {
        return Err(SaveError::at(
            "f-user",
            tr!(
                "Nazwa użytkownika może mieć najwyżej {MAX_USERNAME_CHARS} znaków.",
                "The user name can have at most {MAX_USERNAME_CHARS} characters."
            ),
        ));
    }
    if username.is_some_and(|u| u.chars().any(model::invisible_char)) {
        return Err(SaveError::at(
            "f-user",
            trs!(
                "Nazwa użytkownika nie może zawierać znaków sterujących ani niewidocznych.",
                "The user name cannot contain control or invisible characters."
            ),
        ));
    }
    if let PasswordChange::Set(p) = password
        && p.expose().chars().count() > MAX_HOST_PASSWORD_CHARS
    {
        return Err(SaveError::at(
            "f-password",
            tr!(
                "Hasło może mieć najwyżej {MAX_HOST_PASSWORD_CHARS} znaków.",
                "The password can have at most {MAX_HOST_PASSWORD_CHARS} characters."
            ),
        ));
    }
    Ok(())
}

/// Length limits, so a pasted blob cannot make the file too large to open again.
fn check(input: &SettingsInput) -> Result<(), SaveError> {
    if input
        .connect_timeout
        .is_some_and(|t| !model::check_connect_timeout(t))
    {
        return Err(SaveError::at(
            "f-connect-timeout",
            trs!(
                "Czas oczekiwania na połączenie: od 5 do 300 sekund.",
                "Connection timeout: 5 to 300 seconds."
            ),
        ));
    }
    if input
        .login_commands
        .as_deref()
        .is_some_and(|c| !model::check_login_commands(&model::clean_text(c)))
    {
        return Err(SaveError::at(
            "f-login-commands",
            tr!(
                "Polecenia po zalogowaniu: najwyżej {} bajtów, bez znaków sterujących i niewidocznych.",
                "Commands after login: at most {} bytes, no control or invisible characters.",
                model::MAX_LOGIN_COMMANDS
            ),
        ));
    }
    if let Some(Err(line)) = input
        .ssh_forwards
        .as_deref()
        .map(|f| model::parse_forwards(&model::clean_text(f)))
    {
        return Err(SaveError::at(
            "f-forwards",
            tr!(
                "Przekierowanie portów, wiersz {}: zapisz jako -L [adres:]port:host:port, -R [adres:]port:host:port albo -D [adres:]port (-D tylko na tym komputerze; najwyżej {} reguł).",
                "Port forwarding, line {}: write it as -L [address:]port:host:port, -R [address:]port:host:port or -D [address:]port (-D on this computer only; at most {} rules).",
                line,
                model::MAX_FORWARDS
            ),
        ));
    }
    if input
        .rdp_colors
        .is_some_and(|c| !model::check_rdp_colors(c))
    {
        return Err(SaveError::at(
            "f-rdp-colors",
            trs!(
                "Głębia kolorów: 16, 24 albo 32 bity.",
                "Colour depth: 16, 24 or 32 bits."
            ),
        ));
    }
    if input.keepalive.is_some_and(|k| !model::check_keepalive(k)) {
        return Err(SaveError::at(
            "f-keepalive",
            trs!(
                "Podtrzymanie połączenia: 0 (wyłączone) albo od 5 do 3600 sekund.",
                "Keepalive: 0 (off) or 5 to 3600 seconds."
            ),
        ));
    }
    check_login(input.username.as_deref(), &input.password)?;
    if let Some(label) = &input.encoding
        && terminal_encoding(label).is_none()
    {
        return Err(SaveError::at(
            "f-encoding",
            tr!(
                "Nieznane albo nieobsługiwane kodowanie: {label}",
                "Unknown or unsupported encoding: {label}"
            ),
        ));
    }
    if let Some(k) = input.ssh_key.as_deref().map(str::trim)
        && !k.is_empty()
        && !model::check_ssh_key_path(k)
    {
        return Err(SaveError::at(
            "f-ssh-key",
            tr!(
                "Ścieżka do klucza SSH: najwyżej {} znaków, bez znaków sterujących.",
                "SSH key path: at most {} characters, no control characters.",
                model::MAX_SSH_KEY_PATH
            ),
        ));
    }
    fn filled(v: &Option<String>) -> Option<&str> {
        v.as_deref().map(str::trim).filter(|v| !v.is_empty())
    }
    if filled(&input.ssh_cert).is_some_and(|k| !model::check_ssh_key_path(k)) {
        return Err(SaveError::at(
            "f-ssh-cert",
            tr!(
                "Ścieżka do certyfikatu SSH: najwyżej {} znaków, bez znaków sterujących.",
                "SSH certificate path: at most {} characters, no control characters.",
                model::MAX_SSH_KEY_PATH
            ),
        ));
    }
    if filled(&input.kerberos_realm).is_some_and(|r| !model::check_realm(r)) {
        return Err(SaveError::at(
            "f-krb-realm",
            trs!(
                "Domena Kerberos: litery, cyfry i . - _, najwyżej 255 znaków.",
                "Kerberos realm: letters, digits and . - _, at most 255 characters."
            ),
        ));
    }
    if filled(&input.kerberos_kdc).is_some_and(|k| !model::check_kdc(k)) {
        return Err(SaveError::at(
            "f-krb-kdc",
            trs!(
                "Adres KDC: host albo host:port.",
                "KDC address: host or host:port."
            ),
        ));
    }
    if filled(&input.kerberos_name).is_some_and(|n| !model::check_server_name(n)) {
        return Err(SaveError::at(
            "f-krb-name",
            trs!(
                "Nazwa serwera Kerberos: nazwa hosta albo adres.",
                "Kerberos server name: a host name or an address."
            ),
        ));
    }
    if let Some(t) = terminal_type(input.terminal_type.as_deref())
        && !model::check_terminal_type(&t)
    {
        return Err(SaveError::at(
            "f-term-type",
            tr!(
                "Typ terminala może mieć najwyżej {} znaków: litery a–z, cyfry i - + . _",
                "The terminal type can have at most {} characters: letters a–z, digits and - + . _",
                model::MAX_TERMINAL_TYPE
            ),
        ));
    }
    if let Err(e) = input.appearance.check() {
        return Err(match e {
            model::LookError::FontFamily => SaveError::at(
                "f-font",
                trs!(
                    "Nazwa czcionki: litery, cyfry, spacje i -, najwyżej 64 znaki.",
                    "Font name: letters, digits, spaces and -, at most 64 characters."
                ),
            ),
            model::LookError::FontSize => SaveError::at(
                "f-font-size",
                tr!(
                    "Rozmiar czcionki: {}–{}.",
                    "Font size: {}–{}.",
                    model::FONT_SIZES.start(),
                    model::FONT_SIZES.end()
                ),
            ),
            model::LookError::Colors => SaveError::at(
                "f-scheme",
                trs!(
                    "Kolory w postaci #rrggbb, 16 kolorów ANSI.",
                    "Colours as #rrggbb, 16 ANSI colours."
                ),
            ),
            model::LookError::Scrollback => SaveError::at(
                "f-scrollback",
                tr!(
                    "Historia: najwyżej {} wierszy.",
                    "History: at most {} lines.",
                    model::MAX_SCROLLBACK
                ),
            ),
            model::LookError::LineHeight => SaveError::at(
                "f-line-height",
                tr!(
                    "Wysokość wiersza: {}–{}%.",
                    "Line height: {}–{}%.",
                    model::LINE_HEIGHTS.start(),
                    model::LINE_HEIGHTS.end()
                ),
            ),
        });
    }
    if input
        .answerback
        .as_deref()
        .is_some_and(|a| !model::check_answerback(a))
    {
        return Err(SaveError::at(
            "f-answerback",
            tr!(
                "Answerback: najwyżej {} znaków ASCII, bez znaków sterujących.",
                "Answerback: at most {} ASCII characters, no control characters.",
                model::MAX_ANSWERBACK
            ),
        ));
    }
    if input.screen.is_some_and(|s| !s.is_valid()) {
        return Err(SaveError::at(
            "f-cols",
            tr!(
                "Rozmiar ekranu: kolumny {}–{}, wiersze {}–{}.",
                "Screen size: columns {}–{}, rows {}–{}.",
                model::SCREEN_COLS.start(),
                model::SCREEN_COLS.end(),
                model::SCREEN_ROWS.start(),
                model::SCREEN_ROWS.end()
            ),
        ));
    }
    Ok(())
}

fn apply(s: &mut Settings, input: SettingsInput) {
    s.protocol = input.protocol;
    s.port = input.port.filter(|p| *p != 0);
    s.username = input
        .username
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty());
    match input.password {
        PasswordChange::Keep => {}
        PasswordChange::Set(p) => s.password = Some(p),
        PasswordChange::Clear => s.password = None,
    }
    s.encoding = input
        .encoding
        .as_deref()
        .and_then(terminal_encoding)
        .map(str::to_string);
    s.keymap = input.keymap;
    s.legacy_ssh = input.legacy_ssh;
    s.user_known_hosts = input.user_known_hosts;
    let filled = |v: Option<String>| v.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    s.ssh_key = filled(input.ssh_key);
    s.ssh_cert = filled(input.ssh_cert);
    s.kerberos = input.kerberos;
    s.kerberos_realm = filled(input.kerberos_realm);
    s.kerberos_kdc = filled(input.kerberos_kdc);
    s.kerberos_name = filled(input.kerberos_name);
    s.kerberos_delegate = input.kerberos_delegate;
    s.kerberos_fallback = input.kerberos_fallback;
    // The Proxmox fields have no form yet (0.7.1): a save keeps them.
    s.jump = input.jump;
    s.rdp_backend = input.rdp_backend;
    s.rdp_clipboard = input.rdp_clipboard;
    s.keepalive = input.keepalive;
    s.auto_reconnect = input.auto_reconnect;
    s.connect_timeout = input.connect_timeout;
    s.ssh_compression = input.ssh_compression;
    s.login_commands = input
        .login_commands
        .map(|t| model::clean_text(&t))
        .filter(|t| !t.trim().is_empty());
    s.ssh_forwards = input
        .ssh_forwards
        .map(|t| model::clean_text(&t))
        .filter(|t| !t.trim().is_empty());
    s.bell = input.bell;
    s.copy_on_select = input.copy_on_select;
    s.right_click_paste = input.right_click_paste;
    s.auto_log = input.auto_log;
    s.rdp_sound = input.rdp_sound;
    s.rdp_drives = input.rdp_drives;
    s.rdp_printers = input.rdp_printers;
    s.rdp_smart_cards = input.rdp_smart_cards;
    s.rdp_security_keys = input.rdp_security_keys;
    s.rdp_without_nla = input.rdp_without_nla;
    s.rdp_colors = input.rdp_colors;
    s.rdp_speed = input.rdp_speed;
    s.terminal_type = terminal_type(input.terminal_type.as_deref());
    s.screen = input.screen;
    s.column_switch = input.column_switch;
    let mut look = input.appearance;
    look.font_family = look
        .font_family
        .map(|f| f.trim().to_string())
        .filter(|f| !f.is_empty());
    s.appearance = look;
    s.udk = input.udk;
    s.nrcs = input.nrcs;
    s.answerback = input.answerback.filter(|a| !a.is_empty());
}

/// An own key map chosen for a node must exist.
fn check_keymap(doc: &Document, input: &SettingsInput) -> Res<()> {
    match input.keymap {
        Some(KeyMap::Custom(id)) if !doc.keymaps.iter().any(|m| m.id == id) => Err(trs!(
            "Wybrana mapa klawiszy już nie istnieje.",
            "The chosen key map no longer exists."
        )
        .into()),
        _ => Ok(()),
    }
}

// ---- key maps ----

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateView {
    template: model::Template,
    bindings: Vec<model::Binding>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeymapsView {
    maps: Vec<model::KeyMapDef>,
    templates: Vec<TemplateView>,
    vt_keys: &'static [&'static str],
}

#[tauri::command]
pub fn keymaps_get(store: State<'_, Store>) -> Res<KeymapsView> {
    store.with_open(|o| {
        Ok(KeymapsView {
            maps: o.doc.keymaps.clone(),
            templates: model::Template::ALL
                .into_iter()
                .map(|template| TemplateView {
                    template,
                    bindings: model::template_bindings(template),
                })
                .collect(),
            vt_keys: model::VT_KEYS,
        })
    })
}

#[derive(Deserialize)]
pub struct KeymapInput {
    /// `None` creates a new map.
    id: Option<Uuid>,
    name: String,
    template: model::Template,
    #[serde(default)]
    bindings: Vec<model::Binding>,
    #[serde(default)]
    buttons: Vec<model::Button>,
    #[serde(default)]
    rdp: Vec<model::RdpRemap>,
}

fn keymap_error(e: model::KeyMapError) -> String {
    use model::KeyMapError as E;
    match e {
        E::TooMany => tr!(
            "Można mieć najwyżej {} map klawiszy.",
            "You can have at most {} key maps.",
            model::MAX_KEYMAPS
        ),
        E::BadName => tr!(
            "Nazwa mapy jest pusta albo dłuższa niż {} znaków.",
            "The key map name is empty or longer than {} characters.",
            model::MAX_KEYMAP_NAME
        ),
        E::TooManyBindings => tr!(
            "Najwyżej {} przypisań w mapie.",
            "At most {} bindings in a key map.",
            model::MAX_BINDINGS
        ),
        E::BadKey(k) => tr!("Nieznany klawisz: {k}", "Unknown key: {k}"),
        E::UnknownTerminalKey(k) => tr!(
            "Nieznany klawisz terminala: {k}",
            "Unknown terminal key: {k}"
        ),
        E::TextTooLong => tr!(
            "Ciąg może mieć najwyżej {} bajtów.",
            "The text can have at most {} bytes.",
            model::MAX_SEND_BYTES
        ),
        E::TooManyButtons => tr!(
            "Najwyżej {} przycisków.",
            "At most {} buttons.",
            model::MAX_BUTTONS
        ),
        E::BadLabel => tr!(
            "Etykieta przycisku jest pusta albo dłuższa niż {} znaków.",
            "The button label is empty or longer than {} characters.",
            model::MAX_BUTTON_LABEL
        ),
        E::TooManyRemaps => tr!(
            "Najwyżej {} zamian klawiszy RDP.",
            "At most {} RDP key remaps.",
            model::MAX_RDP_REMAPS
        ),
        E::Duplicate(k) => {
            tr!(
                "Klawisz {k} (z tymi samymi modyfikatorami) jest przypisany dwa razy.",
                "The key {k} (with the same modifiers) is bound twice."
            )
        }
    }
}

#[tauri::command(async)]
pub fn keymap_save(
    store: State<'_, Store>,
    sessions: State<'_, crate::sessions::Sessions>,
    map: KeymapInput,
) -> Res<Uuid> {
    let def = model::KeyMapDef {
        id: map.id.unwrap_or_else(Uuid::new_v4),
        name: map.name.trim().to_string(),
        template: map.template,
        bindings: map.bindings,
        buttons: map.buttons,
        rdp: map.rdp,
    };
    def.check().map_err(keymap_error)?;
    let id = def.id;
    store.change_here(sessions.approved(), None, |doc| {
        if map.id.is_some() && !doc.keymaps.iter().any(|m| m.id == id) {
            return Err(trs!(
                "Ta mapa klawiszy już nie istnieje.",
                "This key map no longer exists."
            )
            .into());
        }
        doc.save_keymap(def).map_err(keymap_error)
    })?;
    Ok(id)
}

/// Removes an own key map; hosts that used it inherit again.
#[tauri::command(async)]
pub fn keymap_delete(
    store: State<'_, Store>,
    sessions: State<'_, crate::sessions::Sessions>,
    id: Uuid,
) -> Res<()> {
    store.change_here(sessions.approved(), None, |doc| {
        doc.remove_keymap(id).then_some(()).ok_or_else(|| {
            trs!(
                "Ta mapa klawiszy już nie istnieje.",
                "This key map no longer exists."
            )
            .into()
        })
    })
}

// ---- saved commands ----

#[derive(Serialize)]
pub struct ShownSnippet {
    #[serde(flatten)]
    snippet: model::Snippet,
    /// Approved on this computer as it is: only then may a click send it.
    approved: bool,
    /// For `snippet_approve`.
    digest: String,
    /// [`Store::version`] it was read at: the edit form sends it back to `snippet_save`.
    version: u64,
}

#[tauri::command(async)]
pub fn snippets_get(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
) -> Res<Vec<ShownSnippet>> {
    let file = store.file_tag();
    store.with_open(|o| {
        Ok(o.doc
            .snippets
            .iter()
            .map(|s| {
                let need = snippet_need(s, &file);
                ShownSnippet {
                    snippet: s.clone(),
                    // Unreadable approvals: asked again.
                    approved: sessions.approved().has(&need).unwrap_or(false),
                    digest: need.digest().into(),
                    version: store.version(),
                }
            })
            .collect())
    })
}

fn not_approved(e: std::io::Error) -> String {
    tr!(
        "Nie można zapisać zgody na tym komputerze: {e}",
        "Cannot save the approval on this computer: {e}"
    )
}

/// The user read the command and said yes. `digest`: of what was shown (`snippets_get`).
#[tauri::command(async)]
pub fn snippet_approve(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    id: Uuid,
    digest: String,
) -> Res<()> {
    let file = store.file_tag();
    let need = store.with_open(|o| {
        let s = o.doc.snippets.iter().find(|s| s.id == id).ok_or(trs!(
            "To polecenie już nie istnieje.",
            "This command no longer exists."
        ))?;
        Ok(snippet_need(s, &file))
    })?;
    if need.digest() != digest {
        return Err(trs!(
            "Polecenie zmieniło się. Sprawdź je jeszcze raz.",
            "The command changed. Check it again."
        )
        .into());
    }
    sessions.approved().approve(&[need]).map_err(not_approved)
}

#[derive(Deserialize)]
pub struct SnippetInput {
    /// `None` adds a new one.
    id: Option<Uuid>,
    name: String,
    text: String,
    enter: bool,
    target: Option<Uuid>,
    /// [`ShownSnippet::version`] the form was loaded from.
    #[serde(default)]
    version: Option<u64>,
}

#[tauri::command(async)]
pub fn snippet_save(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    snippet: SnippetInput,
) -> Res<Uuid> {
    let s = model::Snippet {
        id: snippet.id.unwrap_or_else(Uuid::new_v4),
        name: snippet.name.trim().to_string(),
        // Line separators are new lines, as `clean_text` reads them.
        text: snippet
            .text
            .replace("\r\n", "\n")
            .replace(['\u{2028}', '\u{2029}'], "\n"),
        enter: snippet.enter,
        target: snippet.target,
    };
    s.check().map_err(|e| match e {
        model::SnippetError::Name => tr!(
            "Nazwa: 1–{} znaków, bez znaków niewidocznych.",
            "Name: 1–{} characters, no invisible characters.",
            model::MAX_SNIPPET_NAME
        ),
        model::SnippetError::Text => tr!(
            "Polecenie: 1–{} bajtów, bez znaków sterujących (poza nową linią i tabulatorem).",
            "Command: 1–{} bytes, no control characters (except new line and tab).",
            model::MAX_SNIPPET_TEXT
        ),
    })?;
    let id = s.id;
    let file = store.file_tag();
    let need = snippet_need(&s, &file);
    // Saving approves what was written here. A form sends every field back, so one that
    // changes nothing of an unapproved command (a new name only) approves nothing; neither
    // does one loaded before another version arrived, which sends old text back.
    let mut approve = true;
    store.change_with(|doc| {
        if let Some(x) = doc.snippets.iter().find(|x| x.id == id) {
            let old = snippet_need(x, &file);
            approve = if (&x.text, x.enter, x.target) == (&s.text, s.enter, s.target) {
                sessions.approved().has(&old).unwrap_or(false)
            } else {
                // Read in here: a newer version from another device has just been taken.
                snippet.version == Some(store.version())
            };
        }
        if s.target.is_some_and(|t| doc.find(t).is_none()) {
            return Err(trs!(
                "Wybrany host albo folder już nie istnieje.",
                "The chosen host or folder no longer exists."
            )
            .into());
        }
        let count = doc.snippets.len();
        match doc.snippets.iter_mut().find(|x| x.id == id) {
            Some(old) => *old = s,
            None if snippet.id.is_some() => {
                return Err(trs!(
                    "To polecenie już nie istnieje.",
                    "This command no longer exists."
                )
                .into());
            }
            None if count >= model::MAX_SNIPPETS => {
                return Err(tr!(
                    "Najwyżej {} poleceń.",
                    "At most {} commands.",
                    model::MAX_SNIPPETS
                ));
            }
            None => doc.snippets.push(s),
        }
        Ok(())
    })?;
    if approve {
        // The command is saved: failing here would add it again on a retry. Unrecorded, it asks.
        let _ = sessions.approved().approve(&[need]);
    }
    Ok(id)
}

#[tauri::command(async)]
pub fn snippet_delete(store: State<'_, Store>, id: Uuid) -> Res<()> {
    store.change_with(|doc| {
        let before = doc.snippets.len();
        doc.snippets.retain(|s| s.id != id);
        (doc.snippets.len() < before).then_some(()).ok_or_else(|| {
            trs!(
                "To polecenie już nie istnieje.",
                "This command no longer exists."
            )
            .into()
        })
    })
}

// ---- notes about connections ----

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionNoteView {
    id: Uuid,
    text: String,
    at: u64,
    connected_at: Option<u64>,
}

impl Store {
    /// A host's notes, newest first.
    fn connection_notes(&self, host: Uuid) -> Res<Vec<ConnectionNoteView>> {
        self.with_open(|o| {
            let n = o
                .doc
                .find(host)
                .ok_or(trs!("Host nie istnieje.", "The host does not exist."))?;
            let mut notes: Vec<_> = n
                .connection_notes
                .iter()
                .rev()
                .map(|c| ConnectionNoteView {
                    id: c.id,
                    text: c.text.clone(),
                    at: c.at,
                    connected_at: c.connected_at,
                })
                .collect();
            notes.sort_by_key(|n| std::cmp::Reverse(n.at));
            Ok(notes)
        })
    }

    fn add_connection_note(&self, host: Uuid, text: &str, connected_at: Option<u64>) -> Res<Uuid> {
        if self.quick().contains_key(&host) {
            return Err(trs!("Najpierw zapisz hosta.", "Save the host first.").into());
        }
        let at = crate::file::now();
        if connected_at.is_some_and(|t| t > at) {
            return Err(trs!(
                "Czas połączenia jest z przyszłości.",
                "The connection time is in the future."
            )
            .into());
        }
        self.change_with(|doc| {
            doc.add_connection_note(host, text, at, connected_at)
                .map_err(|e| match e {
                    model::NoteError::NotAHost => {
                        trs!("Host nie istnieje.", "The host does not exist.").into()
                    }
                    model::NoteError::Empty => {
                        trs!("Notatka jest pusta.", "The note is empty.").into()
                    }
                    model::NoteError::TooLong => tr!(
                        "Notatka jest za długa (najwyżej {} KB).",
                        "The note is too long (at most {} KB).",
                        model::MAX_CONNECTION_NOTE / 1024
                    ),
                    model::NoteError::Full => tr!(
                        "Host ma już {} notatek: usuń którąś.",
                        "The host has {} notes already: delete some.",
                        model::MAX_CONNECTION_NOTES
                    ),
                    model::NoteError::FileFull => trs!(
                        "Notatki w pliku hostów zajmują już cały limit: usuń któreś.",
                        "Notes have reached the limit of the hosts file: delete some."
                    )
                    .into(),
                })
        })
    }

    fn delete_connection_note(&self, host: Uuid, id: Uuid) -> Res<()> {
        self.change_with(|doc| {
            let node = doc.node_mut(host).map_err(tree_error)?;
            let before = node.connection_notes.len();
            node.connection_notes.retain(|c| c.id != id);
            (node.connection_notes.len() < before)
                .then_some(())
                .ok_or_else(|| {
                    trs!(
                        "Ta notatka już nie istnieje.",
                        "This note no longer exists."
                    )
                    .into()
                })
        })
    }
}

#[tauri::command]
pub fn connection_notes_get(store: State<'_, Store>, host: Uuid) -> Res<Vec<ConnectionNoteView>> {
    store.connection_notes(host)
}

#[tauri::command(async)]
pub fn connection_note_add(
    store: State<'_, Store>,
    host: Uuid,
    text: String,
    connected_at: Option<u64>,
) -> Res<Uuid> {
    store.add_connection_note(host, &text, connected_at)
}

#[tauri::command(async)]
pub fn connection_note_delete(store: State<'_, Store>, host: Uuid, id: Uuid) -> Res<()> {
    store.delete_connection_note(host, id)
}

/// Current appearance of a host, for open sessions after its settings change.
#[tauri::command]
pub fn session_look(store: State<'_, Store>, host: Uuid) -> Res<LookValues> {
    let quick = store.quick().get(&host).cloned();
    store.with_open(|o| {
        // A typed host is not in the tree: it has the defaults.
        let id = Store::quick_node(quick, &o.doc, host)?
            .is_none()
            .then_some(host);
        let e = o
            .doc
            .effective(id, false)
            .ok_or(trs!("Host nie istnieje.", "The host does not exist."))?;
        Ok(LookValues::from(&e.look))
    })
}

#[derive(Deserialize)]
pub struct NodeInput {
    /// `Details::version` the form was loaded with.
    #[serde(default)]
    version: Option<u64>,
    /// `None` creates a new node.
    id: Option<Uuid>,
    /// Folder for a new node (`None` = top level). Ignored when editing.
    parent: Option<Uuid>,
    folder: bool,
    name: String,
    address: Option<String>,
    /// Missing from older callers: keeps nothing (empty notes).
    #[serde(default)]
    notes: String,
    settings: SettingsInput,
}

// Saving commands are async so encryption and fsync run off the UI thread.
#[tauri::command(async)]
pub fn node_save(
    store: State<'_, Store>,
    sessions: State<'_, crate::sessions::Sessions>,
    input: NodeInput,
) -> Result<Uuid, SaveError> {
    let name = model::check_name(&input.name)
        .map_err(|e| SaveError::at("f-name", tree_error(e)))?
        .to_string();
    let address = match input.folder {
        true => None,
        false => Some(
            model::check_address(input.address.as_deref().unwrap_or(""))
                .map_err(|e| SaveError::at("f-address", tree_error(e)))?
                .to_string(),
        ),
    };
    let notes = model::clean_text(&input.notes);
    if notes.len() > model::MAX_NOTES {
        return Err(SaveError::at(
            "f-notes",
            tr!(
                "Opis jest za długi (najwyżej {} KB).",
                "The description is too long (at most {} KB).",
                model::MAX_NOTES / 1024
            ),
        ));
    }
    check(&input.settings)?;
    check_refs(&store, input.id, &input.settings)?;
    // A new node's form holds only what was just typed.
    let from = input.id.map(|_| input.version.unwrap_or(0));
    Ok(store.change_here(sessions.approved(), from, |doc| {
        // Again under the lock: the tree may have changed since (a newer version was taken).
        check_keymap(doc, &input.settings)?;
        check_jump(doc, input.id, &input.settings).map_err(tree_error)?;
        let broken = broken_chains(doc);
        let id = match input.id {
            None => {
                let mut node = match &address {
                    None => Node::folder(&name),
                    Some(a) => Node::host(&name, a),
                };
                node.notes = notes;
                if input.folder {
                    // Folders only group hosts; they carry no settings, only a colour.
                    node.color = folder_color(&input.settings);
                    node.settings = Settings::default();
                } else {
                    apply(&mut node.settings, input.settings);
                    node.settings.protocol.get_or_insert(Protocol::Ssh);
                }
                let id = node.id;
                doc.add(input.parent, node).map_err(tree_error)?;
                id
            }
            Some(id) => {
                let node = doc.node_mut(id).map_err(tree_error)?;
                node.name = name;
                node.notes = notes;
                if let (Kind::Host { address: a }, Some(new)) = (&mut node.kind, address) {
                    *a = new;
                }
                if matches!(node.kind, Kind::Folder { .. }) {
                    node.color = folder_color(&input.settings);
                    node.settings = Settings::default();
                } else {
                    apply(&mut node.settings, input.settings);
                    // Every host has its protocol (schema 7); a new one is SSH.
                    node.settings.protocol.get_or_insert(Protocol::Ssh);
                }
                id
            }
        };
        check_chains(doc, &broken).map_err(tree_error)?;
        Ok(id)
    })?)
}

/// A folder's colour from the form ("none" is no colour).
fn folder_color(input: &SettingsInput) -> Option<model::TabColor> {
    input
        .appearance
        .tab_color
        .filter(|c| *c != model::TabColor::None)
}

/// The key map and the bastion a node points at exist (checked again when saving).
fn check_refs(store: &Store, node: Option<Uuid>, input: &SettingsInput) -> Result<(), SaveError> {
    let (keymap, jump) =
        store.with_open(|o| Ok((check_keymap(&o.doc, input), check_jump(&o.doc, node, input))))?;
    keymap.map_err(|m| SaveError::at("f-keymap", m))?;
    jump.map_err(|e| SaveError::at("f-jump", tree_error(e)))
}

/// Only a host has a protocol, port, user name and password (schema 7): the defaults refuse
/// them instead of dropping what the user typed.
fn check_defaults(input: &SettingsInput) -> Result<(), SaveError> {
    let set = [
        ("f-protocol", input.protocol.is_some()),
        ("f-port", input.port.is_some_and(|p| p != 0)),
        (
            "f-user",
            input
                .username
                .as_deref()
                .is_some_and(|u| !u.trim().is_empty()),
        ),
        (
            "f-password",
            matches!(input.password, PasswordChange::Set(_)),
        ),
    ];
    match set.into_iter().find(|(_, set)| *set) {
        Some((field, _)) => Err(SaveError::at(
            field,
            trs!(
                "Protokół, port, użytkownika i hasło ustawia się przy hoście, nie w ustawieniach domyślnych.",
                "Protocol, port, user and password are set on the host, not in the default settings."
            ),
        )),
        None if input
            .ssh_forwards
            .as_deref()
            .is_some_and(|f| !f.trim().is_empty()) =>
        {
            Err(SaveError::at(
                "f-forwards",
                trs!(
                    "Przekierowanie portów ustawia się przy hoście: w ustawieniach domyślnych otworzyłoby tunel na każdym serwerze.",
                    "Port forwarding is set on the host: in the default settings it would open a tunnel on every server."
                ),
            ))
        }
        None => Ok(()),
    }
}

#[tauri::command(async)]
pub fn defaults_save(
    store: State<'_, Store>,
    sessions: State<'_, crate::sessions::Sessions>,
    group: Group,
    settings: SettingsInput,
    version: Option<u64>,
) -> Result<(), SaveError> {
    check(&settings)?;
    check_defaults(&settings)?;
    check_refs(&store, None, &settings)?;
    Ok(
        store.change_here(sessions.approved(), Some(version.unwrap_or(0)), |doc| {
            check_keymap(doc, &settings)?;
            check_jump(doc, None, &settings).map_err(tree_error)?;
            let broken = broken_chains(doc);
            let d = doc.defaults_of_mut(group);
            apply(d, settings);
            // A host's or a folder's (schema 8); the defaults have no field for it.
            d.appearance.tab_color = None;
            check_chains(doc, &broken).map_err(tree_error)
        })?,
    )
}

/// The RDP client the RDP defaults use, and nothing else: the answer to the question Windows
/// users get once, when a hosts file has none (ui/src/lib/RdpClientDialog.svelte).
#[tauri::command(async)]
pub fn defaults_set_rdp_backend(
    store: State<'_, Store>,
    sessions: State<'_, crate::sessions::Sessions>,
    backend: RdpBackend,
) -> Result<(), SaveError> {
    Ok(store.change_here(sessions.approved(), None, |doc| {
        doc.defaults_of_mut(Group::Rdp).rdp_backend = Some(backend);
        Ok(())
    })?)
}

/// "Zapisz w hoście" after a login that worked: the user name and/or password typed for this
/// host, nothing else; `{ "action": "set", "value": … }` sets the password (no "clear"
/// here). Nothing comes back.
#[tauri::command(async)]
pub fn node_save_login(
    store: State<'_, Store>,
    sessions: State<'_, crate::sessions::Sessions>,
    id: Uuid,
    username: Option<String>,
    password: Option<PasswordChange>,
) -> Result<(), SaveError> {
    let username = username
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty());
    let password = password.unwrap_or(PasswordChange::Keep);
    if matches!(password, PasswordChange::Clear) {
        return Err(SaveError::at(
            "f-password",
            trs!(
                "Tu hasło można tylko zapisać, nie usunąć.",
                "Here the password can only be saved, not removed."
            ),
        ));
    }
    // The same limits as a host's form.
    check_login(username.as_deref(), &password)?;
    Ok(store.change_here(sessions.approved(), None, |doc| {
        let node = doc.node_mut(id).map_err(tree_error)?;
        if !matches!(node.kind, Kind::Host { .. }) {
            return Err(trs!(
                "Dane logowania zapisuje się tylko w hoście.",
                "Login details are saved only on a host."
            )
            .into());
        }
        if username.is_some() {
            node.settings.username = username;
        }
        if let PasswordChange::Set(p) = password {
            node.settings.password = Some(p);
        }
        Ok(())
    })?)
}

#[tauri::command(async)]
pub fn node_delete(
    store: State<'_, Store>,
    sessions: State<'_, crate::sessions::Sessions>,
    id: Uuid,
) -> Res<()> {
    store.change_here(sessions.approved(), None, |doc| {
        doc.remove(id).map(drop).map_err(tree_error)
    })
}

#[tauri::command(async)]
pub fn node_move(
    store: State<'_, Store>,
    id: Uuid,
    parent: Option<Uuid>,
    before: Option<Uuid>,
) -> Res<()> {
    store.change(|doc| doc.move_node(id, parent, before))
}

/// Copies a host or a folder (with everything in it) right after the original; returns the
/// copy's id. Passwords are copied inside the document and never pass through the UI.
#[tauri::command(async)]
pub fn node_duplicate(store: State<'_, Store>, id: Uuid) -> Res<Uuid> {
    store.change(|doc| doc.duplicate(id))
}

/// Sorts a folder's contents (`parent: None` = the whole top level), with subfolders when `recursive`.
#[tauri::command(async)]
pub fn node_sort(
    store: State<'_, Store>,
    parent: Option<Uuid>,
    by: model::SortBy,
    recursive: bool,
) -> Res<()> {
    store.change(|doc| doc.sort(parent, by, recursive))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_name_with_control_characters_is_refused() {
        let err = super::check_login(Some("root\nx"), &PasswordChange::Keep).unwrap_err();
        assert_eq!(err.field, Some("f-user"));
        assert!(super::check_login(Some("ro\u{202e}ot"), &PasswordChange::Keep).is_err());
        assert!(crate::import::clean_user("ro\u{202e}ot").is_err());
        assert!(super::check_login(Some("root"), &PasswordChange::Keep).is_ok());
    }

    const PW: &[u8] = b"master password 123";

    fn on_disk(path: &std::path::Path) -> Document {
        let (_, plain) = vault::open(&vault::read(path).unwrap(), PW).unwrap();
        Document::from_json(&plain).unwrap()
    }

    #[test]
    fn edits_are_saved_and_failed_edits_change_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let path = store.path();
        *store.lock() = Some(Open {
            key: vault::Key::new(PW).unwrap(),
            doc: Document::new(),
            disk: Default::default(),
            conflict: None,
            pending: None,
        });

        store.change(|d| d.add(None, Node::folder("A"))).unwrap();
        assert_eq!(on_disk(&path).nodes.len(), 1);

        let failed = store.change(|d| {
            d.add(None, Node::folder("B"))?;
            Err::<(), _>(TreeError::NotFound)
        });
        assert!(failed.is_err());
        assert_eq!(on_disk(&path).nodes.len(), 1);
        store
            .with_open(|o| Ok(o.doc.nodes.len()))
            .map(|n| assert_eq!(n, 1))
            .unwrap();

        vault_lock_inner(&store);
        assert!(
            store.with_open(|_| Ok(())).is_err(),
            "locked store must refuse access"
        );
    }

    #[test]
    fn oversized_inputs_are_refused() {
        let input = |username: String, password| SettingsInput {
            protocol: None,
            port: None,
            username: Some(username),
            password,
            encoding: None,
            keymap: None,
            legacy_ssh: None,
            user_known_hosts: None,
            jump: None,
            rdp_backend: None,
            rdp_clipboard: None,
            keepalive: None,
            auto_reconnect: None,
            connect_timeout: None,
            ssh_compression: None,
            login_commands: None,
            ssh_forwards: None,
            bell: None,
            copy_on_select: None,
            right_click_paste: None,
            auto_log: None,
            rdp_sound: None,
            rdp_drives: None,
            rdp_printers: None,
            rdp_smart_cards: None,
            rdp_security_keys: None,
            rdp_without_nla: None,
            rdp_colors: None,
            rdp_speed: None,
            terminal_type: None,
            ssh_key: None,
            ssh_cert: None,
            kerberos: None,
            kerberos_realm: None,
            kerberos_kdc: None,
            kerberos_name: None,
            kerberos_delegate: None,
            kerberos_fallback: None,
            screen: None,
            column_switch: None,
            appearance: Default::default(),
            udk: None,
            nrcs: None,
            answerback: None,
        };
        assert!(check(&input("u".repeat(257), PasswordChange::Keep)).is_err());
        assert!(
            check(&input(
                "u".into(),
                PasswordChange::Set(Secret::new("p".repeat(1025)))
            ))
            .is_err()
        );
        assert!(
            check(&input(
                "u".repeat(256),
                PasswordChange::Set(Secret::new("p".repeat(1024)))
            ))
            .is_ok()
        );
    }

    #[test]
    fn password_changes_keep_set_clear() {
        let input = |password| SettingsInput {
            protocol: None,
            port: Some(0),
            username: Some("  ".into()),
            password,
            encoding: None,
            keymap: None,
            legacy_ssh: None,
            user_known_hosts: None,
            jump: None,
            rdp_backend: None,
            rdp_clipboard: None,
            keepalive: None,
            auto_reconnect: None,
            connect_timeout: None,
            ssh_compression: None,
            login_commands: None,
            ssh_forwards: None,
            bell: None,
            copy_on_select: None,
            right_click_paste: None,
            auto_log: None,
            rdp_sound: None,
            rdp_drives: None,
            rdp_printers: None,
            rdp_smart_cards: None,
            rdp_security_keys: None,
            rdp_without_nla: None,
            rdp_colors: None,
            rdp_speed: None,
            terminal_type: None,
            ssh_key: None,
            ssh_cert: None,
            kerberos: None,
            kerberos_realm: None,
            kerberos_kdc: None,
            kerberos_name: None,
            kerberos_delegate: None,
            kerberos_fallback: None,
            screen: None,
            column_switch: None,
            appearance: Default::default(),
            udk: None,
            nrcs: None,
            answerback: None,
        };
        let mut s = Settings::default();
        apply(&mut s, input(PasswordChange::Set(Secret::new("pw".into()))));
        assert_eq!(s.password.as_ref().map(Secret::expose), Some("pw"));
        assert_eq!(
            (s.port, s.username.as_deref()),
            (None, None),
            "0 and blank mean inherit"
        );
        apply(&mut s, input(PasswordChange::Keep));
        assert!(s.password.is_some());
        apply(&mut s, input(PasswordChange::Clear));
        assert!(s.password.is_none());
    }

    /// A file from before schema 7 (one set of defaults with protocol, port, user, password and
    /// a bastion): every host, the bastion too, connects as it did; RDP now directly (it no
    /// longer goes through a bastion).
    #[test]
    fn a_schema_6_file_connects_every_host_as_before() {
        let mut doc = Document::new();
        let mut bastion = Node::host("bastion", "b.example");
        bastion.settings.protocol = Some(Protocol::Ssh);
        let aix = Node::host("aix", "10.0.0.1");
        let mut win = Node::host("win", "10.0.0.2");
        win.settings.protocol = Some(Protocol::Rdp);
        win.settings.username = Some("CORP\\admin".into());
        let ids = [bastion.id, aix.id, win.id];
        for n in [bastion, aix, win] {
            doc.add(None, n).unwrap();
        }
        let d = &mut doc.defaults;
        d.protocol = Some(Protocol::Telnet);
        d.port = Some(2323);
        d.username = Some("root".into());
        d.password = Some(Secret::new("pw-defaults".into()));
        d.jump = Some(ids[0]);
        d.encoding = Some("ISO-8859-2".into());
        d.rdp_colors = Some(16);
        doc.schema = 6;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        *store.lock() = Some(Open {
            key: vault::Key::new(PW).unwrap(),
            doc: parse(&doc.to_json()).unwrap(),
            disk: Default::default(),
            conflict: None,
            pending: None,
        });
        let hops = |id: Uuid| {
            let c = store.connection(id).unwrap();
            // Each hop's keys stay tied to its own node of the file.
            let tags = c.hops.iter().map(|h| h.key_tag.clone()).collect::<Vec<_>>();
            assert_eq!(tags, c.ids.iter().map(Uuid::to_string).collect::<Vec<_>>());
            let hops = c
                .hops
                .iter()
                .map(|h| {
                    let pw = h.password.as_ref().map(|p| p.to_string());
                    (h.name.clone(), h.protocol, h.port, h.user.clone(), pw)
                })
                .collect::<Vec<_>>();
            (hops, c.encoding.name(), c.rdp_colors)
        };
        let hop = |name: &str, protocol, user: &str| {
            let pw = Some("pw-defaults".to_string());
            (name.to_string(), protocol, 2323, Some(user.to_string()), pw)
        };
        let bastion = hop("bastion", Protocol::Ssh, "root");
        assert_eq!(hops(ids[0]), (vec![bastion.clone()], "ISO-8859-2", 16));
        assert_eq!(
            hops(ids[1]),
            (
                vec![bastion, hop("aix", Protocol::Telnet, "root")],
                "ISO-8859-2",
                16
            )
        );
        assert_eq!(
            hops(ids[2]),
            (
                vec![hop("win", Protocol::Rdp, "CORP\\admin")],
                "ISO-8859-2",
                16
            )
        );
    }

    #[test]
    fn a_save_keeps_the_proxmox_token_and_never_shows_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        create_for_test(&store, "Master haslo 1!");
        let mut host = Node::host("pve", "10.0.0.1");
        host.settings.proxmox_token = Some(Secret::new("root@pam!m=sekret-pve".into()));
        host.settings.proxmox_url = Some("https://pve:8006".into());
        let id = host.id;
        store.change(|d| d.add(None, host)).unwrap();
        let form = serde_json::json!({
            "password": { "action": "keep" },
            "sshCert": " ~/c-cert.pub ",
            "kerberos": true,
            "kerberosRealm": "FIRMA.LAN",
            "kerberosKdc": "kdc:88",
            "kerberosName": "srv.firma.lan",
            "kerberosDelegate": true,
            "kerberosFallback": false,
        });
        let input =
            |v: &serde_json::Value| serde_json::from_value::<SettingsInput>(v.clone()).unwrap();
        check(&input(&form)).unwrap();
        store
            .change(|d| {
                apply(&mut d.node_mut(id)?.settings, input(&form));
                Ok::<_, TreeError>(())
            })
            .unwrap();
        let c = store.connection(id).unwrap();
        let k = c.hops[0].kerberos.as_ref().unwrap();
        assert_eq!(c.hops[0].ssh_cert.as_deref(), Some("~/c-cert.pub"));
        assert_eq!((k.delegate, k.fallback), (true, false));
        store
            .with_open(|o| {
                let s = &o.doc.find(id).unwrap().settings;
                assert!(s.proxmox_token.is_some() && s.proxmox_url.is_some());
                let shown = serde_json::to_string(&own_settings(s)).unwrap();
                assert!(!shown.contains("sekret-pve") && !shown.contains("proxmox"));
                Ok(())
            })
            .unwrap();
        // The defaults take none, from whatever an export file held.
        let d = Settings {
            proxmox_token: Some(Secret::new("obcy".into())),
            proxmox_url: Some("https://evil".into()),
            ..Settings::default()
        };
        assert!(saved_defaults(&d).unwrap().is_empty());
        for (field, bad) in [
            (
                "f-ssh-cert",
                serde_json::json!({ "sshCert": "\\\\host\\x" }),
            ),
            ("f-krb-realm", serde_json::json!({ "kerberosRealm": "a b" })),
            ("f-krb-kdc", serde_json::json!({ "kerberosKdc": "kdc:0" })),
            ("f-krb-name", serde_json::json!({ "kerberosName": "a b" })),
        ] {
            let mut v = bad;
            v["password"] = serde_json::json!({ "action": "keep" });
            assert_eq!(check(&input(&v)).unwrap_err().field, Some(field));
        }
    }

    #[test]
    fn connection_notes_are_added_listed_newest_first_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        create_for_test(&store, "Master haslo 1!");
        let host = Node::host("h", "10.0.0.1");
        let id = host.id;
        store.change(|d| d.add(None, host)).unwrap();
        let first = store.add_connection_note(id, "raz", Some(1)).unwrap();
        store.add_connection_note(id, "dwa", None).unwrap();
        assert!(store.add_connection_note(id, "x", Some(u64::MAX)).is_err());
        let notes = store.connection_notes(id).unwrap();
        assert_eq!(
            notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(),
            ["dwa", "raz"]
        );
        store.delete_connection_note(id, first).unwrap();
        assert!(store.delete_connection_note(id, first).is_err());
        assert_eq!(store.connection_notes(id).unwrap().len(), 1);
        // A typed host is not in the file.
        let quick = Node::host("q", "10.0.0.2");
        let quick_id = quick.id;
        store.quick().insert(quick_id, quick);
        assert!(store.add_connection_note(quick_id, "x", None).is_err());
    }

    fn vault_lock_inner(store: &Store) {
        drop(store.lock().take());
    }
}
