//! Encrypted host/password file: Argon2id + XChaCha20-Poly1305, atomic writes with `.bak` copies.
//!
//! File layout (integers little-endian). The whole header is AEAD associated data, so any
//! change to it (KDF parameters, salt, nonce) fails authentication:
//!
//! ```text
//! "MRMV" | version u8 | m_cost u32 | t_cost u32 | p_cost u32 | salt [16] | nonce [24] | ciphertext + tag [16]
//! ```

#[macro_use]
extern crate lang;

use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use argon2::{Algorithm, Argon2, Block, Params, Version};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use zeroize::Zeroizing;

const MAGIC: &[u8; 4] = b"MRMV";
const FORMAT_VERSION: u8 = 1;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const HEADER_LEN: usize = 4 + 1 + 3 * 4 + SALT_LEN + NONCE_LEN;
const TAG_LEN: usize = 16;
const BACKUPS: usize = 3;

/// Files larger than this are refused before parsing (the file may come from a sync folder).
pub const MAX_FILE_LEN: u64 = 32 * 1024 * 1024;

/// Argon2id cost parameters, stored in the file header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KdfParams {
    /// Memory in KiB.
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl KdfParams {
    /// New files: 64 MiB, 3 passes, 1 lane.
    pub const DEFAULT: Self = Self {
        m_cost: 64 * 1024,
        t_cost: 3,
        p_cost: 1,
    };
    /// Floor accepted on open (OWASP minimum for Argon2id).
    const MIN: Self = Self {
        m_cost: 19 * 1024,
        t_cost: 2,
        p_cost: 1,
    };
    /// Ceiling accepted on open, so a hostile file (e.g. dropped into the sync folder) cannot
    /// exhaust memory or stall unlock: 256 MiB, and see [`Self::MAX_WORK`]. New keys use
    /// [`Self::DEFAULT`]; a key opened from a file keeps that file's cost (a re-seal cannot
    /// change it without the password).
    const MAX: Self = Self {
        m_cost: 256 * 1024,
        t_cost: 8,
        p_cost: 8,
    };
    /// Memory times passes, in KiB: at most 1 GiB worth of passes (a few seconds), against
    /// 192 MiB for the default.
    const MAX_WORK: u64 = 1024 * 1024;

    fn checked(self) -> Result<Self, Error> {
        let ok = |v: u32, min: u32, max: u32| (min..=max).contains(&v);
        if ok(self.m_cost, Self::MIN.m_cost, Self::MAX.m_cost)
            && ok(self.t_cost, Self::MIN.t_cost, Self::MAX.t_cost)
            && ok(self.p_cost, Self::MIN.p_cost, Self::MAX.p_cost)
            && u64::from(self.m_cost) * u64::from(self.t_cost) <= Self::MAX_WORK
        {
            Ok(self)
        } else {
            Err(Error::KdfOutOfRange)
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    TooLarge,
    NotAVaultFile,
    UnsupportedVersion(u8),
    KdfOutOfRange,
    WrongPasswordOrCorrupt,
    /// Sealed with another key (another salt: a password change, or a different file).
    OtherKey,
    Crypto,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::TooLarge => write!(f, "file is larger than {MAX_FILE_LEN} bytes"),
            Error::NotAVaultFile => write!(f, "not a vault file"),
            Error::UnsupportedVersion(v) => write!(f, "unsupported vault format version {v}"),
            Error::KdfOutOfRange => {
                write!(f, "key derivation parameters out of the accepted range")
            }
            Error::WrongPasswordOrCorrupt => write!(f, "wrong password or corrupted file"),
            Error::OtherKey => write!(f, "sealed with another key"),
            Error::Crypto => write!(f, "cryptographic operation failed"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

/// The unlocked file key. Dropping it wipes the key from memory.
/// Deliberately not `Debug` or `Clone`. The key sits on the heap so moving
/// `Key` around does not leave copies of it on the stack.
pub struct Key {
    key: Box<Zeroizing<[u8; 32]>>,
    kdf: KdfParams,
    salt: [u8; SALT_LEN],
}

impl Key {
    /// Derives a key for a new file (fresh random salt, default KDF cost).
    pub fn new(password: &[u8]) -> Result<Self, Error> {
        Self::new_with(password, KdfParams::DEFAULT)
    }

    fn new_with(password: &[u8], kdf: KdfParams) -> Result<Self, Error> {
        let mut salt = [0u8; SALT_LEN];
        random(&mut salt)?;
        derive(password, kdf, salt)
    }

    /// Encrypts `plaintext` into complete file contents, with a fresh nonce.
    /// Refuses output that [`read`] would later reject as too large.
    pub fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        if (HEADER_LEN + plaintext.len() + TAG_LEN) as u64 > MAX_FILE_LEN {
            return Err(Error::TooLarge);
        }
        let mut nonce = [0u8; NONCE_LEN];
        random(&mut nonce)?;
        let mut out = header(self.kdf, &self.salt, &nonce);
        let ciphertext = cipher(&self.key)?
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: plaintext,
                    aad: &out,
                },
            )
            .map_err(|_| Error::Crypto)?;
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }
}

/// A checked header and the ciphertext after it.
struct Sealed<'a> {
    kdf: KdfParams,
    salt: [u8; SALT_LEN],
    nonce: [u8; NONCE_LEN],
    head: &'a [u8],
    ciphertext: &'a [u8],
}

fn parse(file: &[u8]) -> Result<Sealed<'_>, Error> {
    if file.len() < HEADER_LEN + TAG_LEN || &file[..4] != MAGIC {
        return Err(Error::NotAVaultFile);
    }
    if file[4] != FORMAT_VERSION {
        return Err(Error::UnsupportedVersion(file[4]));
    }
    let (head, ciphertext) = file.split_at(HEADER_LEN);
    let u32_at = |i: usize| u32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
    let kdf = KdfParams {
        m_cost: u32_at(5),
        t_cost: u32_at(9),
        p_cost: u32_at(13),
    }
    .checked()?;
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&head[17..17 + SALT_LEN]);
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&head[17 + SALT_LEN..]);
    Ok(Sealed {
        kdf,
        salt,
        nonce,
        head,
        ciphertext,
    })
}

fn decrypt(key: &Key, s: &Sealed<'_>) -> Result<Zeroizing<Vec<u8>>, Error> {
    cipher(&key.key)?
        .decrypt(
            &XNonce::from(s.nonce),
            Payload {
                msg: s.ciphertext,
                aad: s.head,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| Error::WrongPasswordOrCorrupt)
}

/// Decrypts file contents. Returns the key (for later [`Key::seal`]) and the plaintext.
pub fn open(file: &[u8], password: &[u8]) -> Result<(Key, Zeroizing<Vec<u8>>), Error> {
    let sealed = parse(file)?;
    let key = derive(password, sealed.kdf, sealed.salt)?;
    let plaintext = decrypt(&key, &sealed)?;
    Ok((key, plaintext))
}

impl Key {
    /// Decrypts another version of the same file with the key already held (no key
    /// derivation, so it is cheap enough to run on every change in a sync folder).
    /// A file with another salt or KDF cost is [`Error::OtherKey`], never tried.
    pub fn open(&self, file: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        let sealed = parse(file)?;
        if sealed.kdf != self.kdf || sealed.salt != self.salt {
            return Err(Error::OtherKey);
        }
        decrypt(self, &sealed)
    }

    /// Re-encrypts the vault file at `path` (a backup or a kept copy) from `self` to `new`,
    /// in place. A copy of this file that cannot be re-encrypted (damaged, or `foreign`: from
    /// an older password) is deleted with [`Leftover::Remove`], so no copy still opens with
    /// an old password; otherwise (it may belong to another vault file, or be the damaged main
    /// file `vault_restore` keeps in `conflicts/`) it is left alone. With `Remove`, an entry
    /// that is not a readable regular file at all (too large, a link, a directory) is an error
    /// left for the caller.
    pub fn rekey_file(&self, path: &Path, new: &Key, leftover: Leftover) -> Result<Rekeyed, Error> {
        let bytes = match read(path) {
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Rekeyed::Missing);
            }
            // Not readable as a vault at all (too large, not a regular file): nothing opens it.
            Err(Error::TooLarge | Error::NotAVaultFile) if leftover != Leftover::Remove => {
                return Ok(Rekeyed::Kept);
            }
            other => other?,
        };
        match self.open(&bytes) {
            Ok(plain) => {
                let tmp = temp_name(path)?;
                write_new(&tmp, &new.seal(&plain)?)?;
                fs::rename(&tmp, path).inspect_err(|_| {
                    let _ = fs::remove_file(&tmp);
                })?;
                Ok(Rekeyed::Done)
            }
            Err(Error::OtherKey) if leftover != Leftover::Remove => Ok(Rekeyed::Kept),
            // Damaged under this key: kept only where `vault_restore` puts the damaged main
            // file; a damaged last-seen copy is worth nothing and old-password bytes go.
            Err(_) if leftover == Leftover::KeepAll => Ok(Rekeyed::Kept),
            Err(_) => {
                remove_if_exists(path)?;
                Ok(Rekeyed::Removed)
            }
        }
    }

    /// The salt identifies one password (each password change makes a new one).
    pub fn salt(&self) -> [u8; SALT_LEN] {
        self.salt
    }

    /// Whether a file starting with `head` (at least the header) is sealed with this key's
    /// salt and cost: a cheap check before reading or decrypting the rest.
    pub fn owns(&self, head: &[u8]) -> bool {
        salt_of(head).is_some_and(|(salt, kdf)| salt == self.salt && kdf == self.kdf)
    }
}

/// A file key wrapped for another unlock method (a hardware key's answer):
/// `"MRMW" | version | m t p | salt [16] | nonce [24] | key [32] + tag [16]`, all before the
/// key being associated data, so the cost and salt cannot be swapped.
const WRAP_MAGIC: &[u8; 4] = b"MRMW";
pub const WRAPPED_LEN: usize = HEADER_LEN + 32 + TAG_LEN;

impl Key {
    /// Encrypts this key with `kek` (32 bytes from a KDF over the unlock secret).
    pub fn wrap(&self, kek: &Zeroizing<[u8; 32]>) -> Result<Vec<u8>, Error> {
        let mut nonce = [0u8; NONCE_LEN];
        random(&mut nonce)?;
        let mut out = header(self.kdf, &self.salt, &nonce);
        out[..4].copy_from_slice(WRAP_MAGIC);
        let sealed = cipher(kek)?
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: &self.key[..],
                    aad: &out,
                },
            )
            .map_err(|_| Error::Crypto)?;
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    /// The key [`Key::wrap`] put in `blob`. A wrong `kek` or any changed byte is
    /// [`Error::WrongPasswordOrCorrupt`]. Whether the key fits a file is checked when it is
    /// used ([`Key::open`] refuses another salt).
    pub fn unwrap(blob: &[u8], kek: &Zeroizing<[u8; 32]>) -> Result<Key, Error> {
        if blob.len() != WRAPPED_LEN || &blob[..4] != WRAP_MAGIC {
            return Err(Error::NotAVaultFile);
        }
        let mut as_file = blob.to_vec();
        as_file[..4].copy_from_slice(MAGIC);
        let sealed = parse(&as_file)?;
        let plain = cipher(kek)?
            .decrypt(
                &XNonce::from(sealed.nonce),
                Payload {
                    msg: sealed.ciphertext,
                    aad: &blob[..HEADER_LEN],
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| Error::WrongPasswordOrCorrupt)?;
        let mut key = Box::new(Zeroizing::new([0u8; 32]));
        if plain.len() != 32 {
            return Err(Error::WrongPasswordOrCorrupt);
        }
        key.copy_from_slice(&plain);
        Ok(Key {
            key,
            kdf: sealed.kdf,
            salt: sealed.salt,
        })
    }
}

/// What [`Key::rekey_file`] does with a file it cannot re-encrypt.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Leftover {
    /// Deleted (backups: no copy may still open with an old password); an entry that is not
    /// a readable regular file is an error instead.
    Remove,
    /// Sealed with another key (another vault's file) kept; damaged ones deleted.
    KeepForeign,
    /// Kept whatever it is (`conflicts/`: the damaged main file `vault_restore` keeps).
    KeepAll,
}

/// What [`Key::rekey_file`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Rekeyed {
    Done,
    Removed,
    /// Sealed with another key, left alone.
    Kept,
    Missing,
}

/// Bytes of the header (enough for [`salt_of`] and [`Key::owns`]).
pub const HEADER_BYTES: usize = HEADER_LEN;

/// The salt and KDF cost in a vault file's header (`None` if it is not one).
fn salt_of(head: &[u8]) -> Option<([u8; SALT_LEN], KdfParams)> {
    if head.len() < HEADER_LEN || &head[..4] != MAGIC || head[4] != FORMAT_VERSION {
        return None;
    }
    let u32_at = |i: usize| u32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
    let kdf = KdfParams {
        m_cost: u32_at(5),
        t_cost: u32_at(9),
        p_cost: u32_at(13),
    };
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&head[17..17 + SALT_LEN]);
    Some((salt, kdf))
}

/// The salt of a vault file's contents (to tell which password sealed it).
pub fn file_salt(file: &[u8]) -> Option<[u8; SALT_LEN]> {
    salt_of(file).map(|(salt, _)| salt)
}

/// Reads the first `n` bytes of a regular file (e.g. a header), never following a symlink.
pub fn read_head(path: &Path, n: usize) -> Result<Vec<u8>, Error> {
    let mut buf = Vec::new();
    open_regular(path)?.take(n as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Opens `path` only if it is a regular file itself: no symlink (to `/dev/zero`, another
/// user's file…), FIFO (open would block) or device. Files in a sync folder are untrusted.
/// The type is checked on the opened descriptor, so a swap after a check cannot slip through.
fn open_regular(path: &Path) -> Result<fs::File, Error> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    // No symlink in the last component; a FIFO without a writer opens at once (fstat refuses it).
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(not(unix))]
    if !fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(Error::NotAVaultFile);
    }
    // On Windows the path is first held by a handle that does not follow a link and, not
    // sharing delete access, keeps it from being swapped; the read is a usual open beside it
    // (a cloud placeholder is filled in as always), of the same file.
    // shortcut: not tried on OneDrive Files On-Demand.
    #[cfg(windows)]
    let guard = {
        use std::os::windows::fs::OpenOptionsExt as _;
        // FILE_SHARE_READ | FILE_SHARE_WRITE.
        let guard = fs::OpenOptions::new()
            .read(true)
            .share_mode(1 | 2)
            .custom_flags(OPEN_REPARSE_POINT)
            .open(path)?;
        if !guard.metadata()?.is_file() {
            return Err(Error::NotAVaultFile);
        }
        guard
    };
    let file = match opts.open(path) {
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => return Err(Error::NotAVaultFile),
        r => r?,
    };
    #[cfg(windows)]
    if file_id(&file) != file_id(&guard) {
        return Err(Error::NotAVaultFile);
    }
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(Error::NotAVaultFile);
    }
    if meta.len() > MAX_FILE_LEN {
        return Err(Error::TooLarge);
    }
    Ok(file)
}

/// Reads a vault file, refusing anything over [`MAX_FILE_LEN`].
pub fn read(path: &Path) -> Result<Vec<u8>, Error> {
    let mut buf = Vec::new();
    open_regular(path)?
        .take(MAX_FILE_LEN + 1)
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_FILE_LEN {
        return Err(Error::TooLarge);
    }
    Ok(buf)
}

/// Replaces `path` with `bytes` atomically (temp file, fsync, rename). `previous`, the last
/// version known to be good (what this device last read or wrote), becomes `<backups>.bak1`
/// and older ones move to `.bak2`, `.bak3`. Whatever currently lies at `path` is never
/// copied: in a sync folder it may be anything (a huge file, a symlink, garbage).
/// `backups` may be in another directory than `path` (a sync folder must not carry this
/// device's backups).
pub fn write_atomic(
    path: &Path,
    bytes: &[u8],
    backups: &Path,
    previous: Option<&[u8]>,
) -> io::Result<()> {
    let tmp = temp_name(path)?;
    write_new(&tmp, bytes)?;
    let result = replace(path, &tmp, backups, previous);
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn replace(path: &Path, tmp: &Path, backups: &Path, previous: Option<&[u8]>) -> io::Result<()> {
    if let Some(previous) = previous {
        // Write first, rotate after: a failed write must not push good backups out.
        if let Some(dir) = backups.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        let fresh = with_suffix(backups, ".bak.tmp");
        write_new(&fresh, previous)?;
        for i in (1..BACKUPS).rev() {
            let older = with_suffix(backups, &format!(".bak{i}"));
            if older.exists() {
                fs::rename(&older, with_suffix(backups, &format!(".bak{}", i + 1)))?;
            }
        }
        fs::rename(&fresh, with_suffix(backups, ".bak1"))?;
    }
    // Only the final rename is retried: a sync client may hold the file open for a moment
    // (Windows then refuses the rename), and backups must rotate once per save, not per try.
    let mut tries = 0;
    while let Err(e) = fs::rename(tmp, path) {
        if tries == 3 {
            return Err(e);
        }
        tries += 1;
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    // The new contents are in place now. A failed directory sync only weakens
    // durability after a power cut, so it must not be reported as a failed save.
    #[cfg(unix)]
    {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let _ = fs::File::open(dir).and_then(|d| d.sync_all());
    }
    Ok(())
}

/// Creates `path` with `bytes`, refusing ([`io::ErrorKind::AlreadyExists`]) when something is
/// there: the first save of a new vault must never replace a file a sync client delivered
/// meanwhile. A complete temp file is hard-linked into place (atomic and exclusive); where the
/// file system has no hard links, the file is created exclusively and written in place.
pub fn write_first(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = temp_name(path)?;
    write_new(&tmp, bytes)?;
    let linked = fs::hard_link(&tmp, path);
    let _ = fs::remove_file(&tmp);
    match linked {
        Ok(()) => {
            sync_dir(path);
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
        Err(_) => {
            use io::Write as _;
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut f = options.open(path)?;
            if let Err(e) = f.write_all(bytes).and_then(|()| f.sync_all()) {
                // Created by us a moment ago (create_new): a cut copy must not pose as a vault
                // (and turn the next try into "a file appeared"), but a file a sync client put
                // there since is left alone.
                if is_this_file(&f, path) {
                    let _ = fs::remove_file(path);
                }
                return Err(e);
            }
            sync_dir(path);
            Ok(())
        }
    }
}

/// `path` still names the file `f` has open.
fn is_this_file(f: &fs::File, path: &Path) -> bool {
    let (Ok(open), Ok(named)) = (f.metadata(), fs::symlink_metadata(path)) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        open.dev() == named.dev() && open.ino() == named.ino()
    }
    #[cfg(not(unix))]
    {
        named.is_file()
            && open.len() == named.len()
            && open.modified().ok() == named.modified().ok()
    }
}

/// The new name in `path`'s directory survives a power cut. A failure only weakens that, so it
/// is not an error of the write.
fn sync_dir(path: &Path) {
    #[cfg(unix)]
    {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let _ = fs::File::open(dir).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Replaces `path` with `bytes` atomically, without backups (state kept beside the vault).
pub fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let tmp = temp_name(path)?;
    write_new(&tmp, bytes)?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// `.<name>.<random>.tmp` next to `path`: unpredictable, so neither another program nor a
/// sync client working on the same folder can prepare or collide with it.
fn temp_name(path: &Path) -> io::Result<PathBuf> {
    let mut r = [0u8; 8];
    random(&mut r).map_err(|_| io::Error::other("no randomness"))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let hex: String = r.iter().map(|b| format!("{b:02x}")).collect();
    Ok(path.with_file_name(format!(".{name}.{hex}.tmp")))
}

/// The backups of `backups` (as given to [`write_atomic`]), newest first.
pub fn backup_paths(backups: &Path) -> Vec<PathBuf> {
    (1..=BACKUPS)
        .map(|i| with_suffix(backups, &format!(".bak{i}")))
        .collect()
}

/// True if `<path>.bak1`..`.bak3` holds anything (e.g. the main file was deleted).
pub fn has_backups(path: &Path) -> bool {
    (1..=BACKUPS).any(|i| with_suffix(path, &format!(".bak{i}")).exists())
}

/// Writes a fresh 0600 file. A leftover file of that name (maybe a symlink, maybe with
/// wider permissions) is deleted, never reused.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    remove_if_exists(path)?;
    // No Windows ACL here: these are the (encrypted) hosts files, which may be shared between
    // accounts or synced; the program's own files get theirs from the narrowed data folder.
    let mut f = open_owner_mode(fs::OpenOptions::new().write(true).create_new(true), path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Opens `path` with `opts` as a file only this user can read (0600 on Unix): created so,
/// and an existing one (older, made by hand, picked in a dialog) narrowed to it.
pub fn open_private(opts: &mut fs::OpenOptions, path: &Path) -> io::Result<fs::File> {
    let file = open_owner_mode(opts, path)?;
    #[cfg(windows)]
    mstsc::files::only_this_user(&file);
    Ok(file)
}

/// The Unix half of [`open_private`].
fn open_owner_mode(opts: &mut fs::OpenOptions, path: &Path) -> io::Result<fs::File> {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(opts, 0o600);
    let file = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// Narrows a folder of this user's own to this user (Windows: what is made in it inherits
/// that). Unix callers create it 0700 themselves. Best effort.
pub fn narrow_dir(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        // READ_CONTROL | WRITE_DAC: what changing the folder's permissions takes.
        let dir = fs::OpenOptions::new()
            .access_mode(0x0002_0000 | 0x0004_0000)
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(path);
        if let Ok(dir) = dir
            && dir.metadata().is_ok_and(|m| m.is_dir())
        {
            mstsc::files::only_this_user(&dir);
        }
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// Opens a file or folder only to ask about it: no access to its contents, nothing fetched
/// from a cloud, not held against other programs.
#[cfg(windows)]
fn open_for_query(path: &Path, follow: bool) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    let link = if follow { 0 } else { OPEN_REPARSE_POINT };
    fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(BACKUP_SEMANTICS | link)
        .open(path)
}

#[cfg(windows)]
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
/// Opens a link itself, not what it points to.
#[cfg(windows)]
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Which file is open: device and inode (Unix), volume and file index (Windows). `None`
/// where the system cannot say.
pub fn file_id(file: &fs::File) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        file.metadata().ok().map(|m| (m.dev(), m.ino()))
    }
    #[cfg(windows)]
    {
        let i = mstsc::files::info(file).ok()?;
        Some((i.volume.into(), i.index))
    }
}

/// [`file_id`] of what is at `path`, of which `meta` was just read; `follow`: as
/// `fs::metadata` reads it, not `fs::symlink_metadata`. Unix takes it from `meta`, without
/// opening anything.
pub fn path_id(path: &Path, meta: &fs::Metadata, follow: bool) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let _ = (path, follow);
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        let _ = meta;
        file_id(&open_for_query(path, follow).ok()?)
    }
}

/// Opens `path` for reading if it is a regular file, checked on the opened descriptor (a
/// path swapped after a check cannot slip through); a FIFO does not block the open. Links are
/// followed (a file picked or copied by the user may be one).
pub fn open_file(path: &Path) -> io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, libc::O_NONBLOCK);
    let not_regular = || io::Error::other(trs!("to nie jest zwykły plik", "not a regular file"));
    // Windows refuses to open a folder, with an error that does not say why.
    let file = opts
        .open(path)
        .map_err(|e| if path.is_dir() { not_regular() } else { e })?;
    if !file.metadata()?.is_file() {
        return Err(not_regular());
    }
    Ok(file)
}

/// A file only this user can read at `path`, created or emptied, for one picked in a dialog
/// (a session log). Never through a link in the last component, never a FIFO or device and
/// never a file with another name too (a hard link to the vault): all checked on the opened
/// descriptor before anything is cut, so a path swapped after the caller's checks is refused.
pub fn replace_private(path: &Path) -> io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut opts, OPEN_REPARSE_POINT);
    #[cfg_attr(unix, allow(unused_mut))]
    let mut file = opts.open(path)?;
    let meta = file.metadata()?;
    #[cfg(unix)]
    let other_names = std::os::unix::fs::MetadataExt::nlink(&meta) > 1;
    #[cfg(windows)]
    let (other_names, reparse) = {
        let i = mstsc::files::info(&file);
        // A volume that cannot say has no hard links to speak of.
        i.map_or((false, false), |i| (i.links > 1, i.attributes & 0x400 != 0))
    };
    if !meta.is_file() || other_names {
        return Err(not_own_file());
    }
    // A reparse point that is a file itself (a cloud placeholder, a deduplicated file) is
    // written the usual way, so its filter does its work; a link is not a file here.
    #[cfg(windows)]
    if reparse {
        let plain = fs::OpenOptions::new().write(true).open(path)?;
        if file_id(&plain) != file_id(&file) {
            return Err(not_own_file());
        }
        file = plain;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(windows)]
    mstsc::files::only_this_user(&file);
    file.set_len(0)?;
    Ok(file)
}

fn not_own_file() -> io::Error {
    io::Error::other(trs!(
        "to nie jest zwykły plik albo ma też inną nazwę",
        "not a regular file, or it also has another name"
    ))
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn header(kdf: KdfParams, salt: &[u8; SALT_LEN], nonce: &[u8; NONCE_LEN]) -> Vec<u8> {
    let mut h = Vec::with_capacity(HEADER_LEN);
    h.extend_from_slice(MAGIC);
    h.push(FORMAT_VERSION);
    for v in [kdf.m_cost, kdf.t_cost, kdf.p_cost] {
        h.extend_from_slice(&v.to_le_bytes());
    }
    h.extend_from_slice(salt);
    h.extend_from_slice(nonce);
    h
}

fn derive(password: &[u8], kdf: KdfParams, salt: [u8; SALT_LEN]) -> Result<Key, Error> {
    let params = Params::new(kdf.m_cost, kdf.t_cost, kdf.p_cost, Some(32))
        .map_err(|_| Error::KdfOutOfRange)?;
    let mut key = Box::new(Zeroizing::new([0u8; 32]));
    // Own the working memory so it is wiped afterwards; argon2 frees its own unwiped.
    let mut memory = Zeroizing::new(vec![Block::default(); params.block_count()]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into_with_memory(password, &salt, &mut key[..], &mut memory[..])
        .map_err(|_| Error::Crypto)?;
    Ok(Key { key, kdf, salt })
}

fn cipher(key: &[u8; 32]) -> Result<XChaCha20Poly1305, Error> {
    XChaCha20Poly1305::new_from_slice(key).map_err(|_| Error::Crypto)
}

fn random(buf: &mut [u8]) -> Result<(), Error> {
    getrandom::fill(buf).map_err(|_| Error::Crypto)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_first_write_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts.mrmv");
        write_first(&path, b"first").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"first");
        // Something (a sync client) put a file there: refused, left as it was, no temp left.
        let e = write_first(&path, b"second").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"first");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    use super::*;

    const PW: &[u8] = b"correct horse battery staple";

    #[test]
    fn the_held_key_refuses_its_salt_under_another_cost() {
        let key = Key::new_with(PW, KdfParams::MIN).unwrap();
        let mut file = key.seal(b"x").unwrap();
        // t_cost 2 -> 3: same salt, another (still accepted) cost.
        file[9..13].copy_from_slice(&3u32.to_le_bytes());
        assert!(matches!(key.open(&file), Err(Error::OtherKey)));
        assert!(!key.owns(&file));
    }

    fn sealed(plaintext: &[u8]) -> Vec<u8> {
        Key::new_with(PW, KdfParams::MIN)
            .unwrap()
            .seal(plaintext)
            .unwrap()
    }

    #[test]
    fn roundtrip_and_reseal_with_same_key() {
        let file = sealed(b"hosts");
        let (key, plain) = open(&file, PW).unwrap();
        assert_eq!(&plain[..], b"hosts");
        let again = key.seal(b"changed").unwrap();
        assert_ne!(
            file[33..57],
            again[33..57],
            "every seal needs a fresh nonce"
        );
        assert_eq!(&open(&again, PW).unwrap().1[..], b"changed");
    }

    #[test]
    fn wrong_password_fails() {
        assert!(matches!(
            open(&sealed(b"x"), b"nope"),
            Err(Error::WrongPasswordOrCorrupt)
        ));
    }

    #[test]
    fn a_wrapped_key_opens_the_file_only_with_the_same_kek() {
        let key = Key::new_with(PW, KdfParams::MIN).unwrap();
        let file = key.seal(b"hosts").unwrap();
        let kek = Zeroizing::new([7u8; 32]);
        let blob = key.wrap(&kek).unwrap();
        assert_eq!(blob.len(), WRAPPED_LEN);
        let back = Key::unwrap(&blob, &kek).unwrap();
        assert_eq!(&back.open(&file).unwrap()[..], b"hosts");
        assert!(matches!(
            Key::unwrap(&blob, &Zeroizing::new([8u8; 32])),
            Err(Error::WrongPasswordOrCorrupt)
        ));
        for i in [0, 5, 20, 40, WRAPPED_LEN - 1] {
            let mut bad = blob.clone();
            bad[i] ^= 1;
            assert!(Key::unwrap(&bad, &kek).is_err(), "byte {i}");
        }
        // Another password (new salt): the old wrapped key does not open the new file.
        let other = Key::new_with(PW, KdfParams::MIN)
            .unwrap()
            .seal(b"x")
            .unwrap();
        assert!(matches!(back.open(&other), Err(Error::OtherKey)));
        let long = key.seal(&[0u8; 32]).unwrap();
        assert_eq!(long.len(), WRAPPED_LEN);
        assert!(
            Key::unwrap(&long, &kek).is_err(),
            "a vault file is no wrapped key"
        );
    }

    #[test]
    fn any_flipped_byte_fails() {
        let file = sealed(b"secret");
        // magic, version, kdf, salt, nonce, ciphertext, tag
        for i in [0, 4, 5, 20, 40, HEADER_LEN, file.len() - 1] {
            let mut bad = file.clone();
            bad[i] ^= 1;
            assert!(open(&bad, PW).is_err(), "byte {i} flipped but file opened");
        }
    }

    #[test]
    fn kdf_parameters_outside_limits_are_refused_before_derivation() {
        let file = sealed(b"x");
        for (offset, value) in [
            (9, 1u32),
            (5, u32::MAX),
            (13, 0),
            (13, 1000),
            (5, 512 * 1024),
            (9, 9),
        ] {
            let mut bad = file.clone();
            bad[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(matches!(open(&bad, PW), Err(Error::KdfOutOfRange)));
        }
        // Each within its own limit, but together too much work.
        let too_much = KdfParams {
            m_cost: 256 * 1024,
            t_cost: 8,
            p_cost: 1,
        };
        assert!(matches!(too_much.checked(), Err(Error::KdfOutOfRange)));
        let most = KdfParams {
            m_cost: 256 * 1024,
            t_cost: 4,
            p_cost: 1,
        };
        assert!(most.checked().is_ok());
        assert!(KdfParams::DEFAULT.checked().is_ok());
    }

    #[test]
    fn short_or_foreign_input_is_not_a_vault() {
        assert!(matches!(open(b"", PW), Err(Error::NotAVaultFile)));
        assert!(matches!(open(&[0u8; 200], PW), Err(Error::NotAVaultFile)));
        let mut v2 = sealed(b"x");
        v2[4] = 2;
        assert!(matches!(open(&v2, PW), Err(Error::UnsupportedVersion(2))));
    }

    #[test]
    fn atomic_write_keeps_three_backups_where_asked() {
        let dir = tempfile::tempdir().unwrap();
        let sync = dir.path().join("sync");
        fs::create_dir(&sync).unwrap();
        let path = sync.join("hosts.mrmv");
        let local = dir.path().join("local").join("hosts.mrmv");
        let mut previous: Option<Vec<u8>> = None;
        for i in 1..=5u8 {
            write_atomic(&path, &[i], &local, previous.as_deref()).unwrap();
            previous = Some(vec![i]);
        }
        assert_eq!(fs::read(&path).unwrap(), [5]);
        assert_eq!(fs::read(with_suffix(&local, ".bak1")).unwrap(), [4]);
        assert_eq!(fs::read(with_suffix(&local, ".bak3")).unwrap(), [2]);
        assert!(!with_suffix(&local, ".bak4").exists());
        let left: Vec<_> = fs::read_dir(&sync)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(
            left,
            ["hosts.mrmv"],
            "no backups or temp files in the sync folder"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn the_held_key_opens_only_versions_with_its_own_salt() {
        let key = Key::new_with(PW, KdfParams::MIN).unwrap();
        let v2 = key.seal(b"v2").unwrap();
        assert_eq!(&key.open(&v2).unwrap()[..], b"v2");
        let other = Key::new_with(PW, KdfParams::MIN)
            .unwrap()
            .seal(b"x")
            .unwrap();
        assert!(
            matches!(key.open(&other), Err(Error::OtherKey)),
            "same password, other salt"
        );
        let mut bad = v2.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(matches!(key.open(&bad), Err(Error::WrongPasswordOrCorrupt)));
    }

    #[test]
    fn rekey_rewrites_what_it_can_and_removes_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let old = Key::new_with(PW, KdfParams::MIN).unwrap();
        let new = Key::new_with(b"another password!", KdfParams::MIN).unwrap();
        let mine = dir.path().join("a.bak1");
        let older = dir.path().join("a.bak2");
        fs::write(&mine, old.seal(b"mine").unwrap()).unwrap();
        let ancient = Key::new_with(PW, KdfParams::MIN).unwrap();
        fs::write(&older, ancient.seal(b"older password").unwrap()).unwrap();
        assert_eq!(
            old.rekey_file(&mine, &new, Leftover::Remove).unwrap(),
            Rekeyed::Done
        );
        let kept = dir.path().join("other-vault");
        fs::copy(&older, &kept).unwrap();
        assert_eq!(
            old.rekey_file(&kept, &new, Leftover::KeepForeign).unwrap(),
            Rekeyed::Kept
        );
        assert_eq!(
            old.rekey_file(&older, &new, Leftover::Remove).unwrap(),
            Rekeyed::Removed
        );
        assert_eq!(
            old.rekey_file(&dir.path().join("missing"), &new, Leftover::Remove)
                .unwrap(),
            Rekeyed::Missing
        );
        assert_eq!(&new.open(&fs::read(&mine).unwrap()).unwrap()[..], b"mine");
        assert!(
            old.open(&fs::read(&mine).unwrap()).is_err(),
            "old key no longer opens it"
        );
        assert!(
            !older.exists(),
            "a copy only an old password opens is removed"
        );
    }

    #[test]
    fn rekey_keeps_what_it_cannot_open_where_copies_of_other_files_live() {
        // `conflicts/`: the damaged main file `vault_restore` promises to keep (audit run-2).
        let dir = tempfile::tempdir().unwrap();
        let old = Key::new_with(PW, KdfParams::MIN).unwrap();
        let new = Key::new_with(b"another password!", KdfParams::MIN).unwrap();
        let damaged = dir.path().join("2026-12-06-uszkodzony-hosts.mrmv");
        let mut bytes = old.seal(b"hosts").unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&damaged, &bytes).unwrap();
        let junk = dir.path().join("junk");
        fs::write(&junk, b"not a vault").unwrap();
        let big = dir.path().join("big");
        fs::File::create(&big)
            .unwrap()
            .set_len(MAX_FILE_LEN + 1)
            .unwrap();
        for p in [&damaged, &junk, &big] {
            assert_eq!(
                old.rekey_file(p, &new, Leftover::KeepAll).unwrap(),
                Rekeyed::Kept
            );
            assert!(p.exists(), "{p:?}");
        }
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&junk, &link).unwrap();
            assert_eq!(
                old.rekey_file(&link, &new, Leftover::KeepAll).unwrap(),
                Rekeyed::Kept
            );
        }
        assert_eq!(fs::read(&damaged).unwrap(), bytes, "left as it was");
        // Last seen copies: a damaged one goes, another vault's stays; backups: both go.
        let theirs = dir.path().join("theirs");
        fs::write(
            &theirs,
            Key::new_with(PW, KdfParams::MIN)
                .unwrap()
                .seal(b"x")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            old.rekey_file(&theirs, &new, Leftover::KeepForeign)
                .unwrap(),
            Rekeyed::Kept
        );
        let again = dir.path().join("damaged-last-seen");
        fs::write(&again, &bytes).unwrap();
        assert_eq!(
            old.rekey_file(&again, &new, Leftover::KeepForeign).unwrap(),
            Rekeyed::Removed
        );
        assert_eq!(
            old.rekey_file(&damaged, &new, Leftover::Remove).unwrap(),
            Rekeyed::Removed
        );
    }

    #[test]
    fn a_picked_file_is_replaced_only_when_it_is_a_plain_file_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("s.log");
        fs::write(&log, b"old").unwrap();
        let mut f = replace_private(&log).unwrap();
        f.write_all(b"new").unwrap();
        drop(f);
        assert_eq!(fs::read(&log).unwrap(), b"new");
        assert!(replace_private(&dir.path().join("fresh.log")).is_ok());
        assert!(open_file(&log).is_ok());
        assert!(open_file(dir.path()).is_err(), "a folder");
        // Narrowed to this user, and still this user's to read, add to and find again.
        let added = dir.path().join("known_hosts");
        for line in [b"a", b"b"] {
            open_private(fs::OpenOptions::new().create(true).append(true), &added)
                .unwrap()
                .write_all(line)
                .unwrap();
        }
        assert_eq!(fs::read(&added).unwrap(), b"ab");
        narrow_dir(dir.path());
        narrow_dir(dir.path());
        fs::write(dir.path().join("in-narrowed"), b"x").unwrap();
        let meta = fs::metadata(&added).unwrap();
        let id = file_id(&open_file(&added).unwrap());
        assert!(id.is_some() && id == path_id(&added, &meta, true));
        assert_ne!(id, file_id(&open_file(&log).unwrap()));
        #[cfg(windows)]
        {
            let vault = dir.path().join("hosts.mrmv");
            fs::write(&vault, b"vault").unwrap();
            let hard = dir.path().join("hard.log");
            fs::hard_link(&vault, &hard).unwrap();
            assert!(replace_private(&hard).is_err(), "a hard link");
            // Needs a right that not every account has.
            let link = dir.path().join("link.log");
            if std::os::windows::fs::symlink_file(&vault, &link).is_ok() {
                assert!(replace_private(&link).is_err(), "a symlink");
            }
            assert_eq!(fs::read(&vault).unwrap(), b"vault", "never cut");
        }
        #[cfg(unix)]
        {
            let vault = dir.path().join("hosts.mrmv");
            fs::write(&vault, b"vault").unwrap();
            let link = dir.path().join("link.log");
            std::os::unix::fs::symlink(&vault, &link).unwrap();
            assert!(replace_private(&link).is_err(), "a symlink");
            let hard = dir.path().join("hard.log");
            fs::hard_link(&vault, &hard).unwrap();
            assert!(replace_private(&hard).is_err(), "a hard link");
            assert_eq!(fs::read(&vault).unwrap(), b"vault", "never cut");
            let fifo = dir.path().join("fifo");
            assert!(
                std::process::Command::new("mkfifo")
                    .arg(&fifo)
                    .status()
                    .unwrap()
                    .success()
            );
            // Neither blocks: no other end is open.
            assert!(replace_private(&fifo).is_err());
            assert!(open_file(&fifo).is_err());
            assert!(open_file(&link).is_ok(), "reading follows links");
        }
    }

    #[test]
    fn seal_refuses_what_read_would_reject() {
        let key = Key::new_with(PW, KdfParams::MIN).unwrap();
        let too_big = vec![0u8; MAX_FILE_LEN as usize];
        assert!(matches!(key.seal(&too_big), Err(Error::TooLarge)));
    }

    #[test]
    fn whatever_lies_at_the_path_is_never_copied_into_backups() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts.mrmv");
        fs::write(&path, b"garbage planted in the sync folder").unwrap();
        write_atomic(&path, b"v2", &path, Some(b"v1")).unwrap();
        assert_eq!(fs::read(with_suffix(&path, ".bak1")).unwrap(), b"v1");
        write_atomic(&path, b"v3", &path, None).unwrap();
        assert_eq!(
            fs::read(with_suffix(&path, ".bak1")).unwrap(),
            b"v1",
            "no previous: no rotation"
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_regular_files_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("hosts.mrmv");
        std::os::unix::fs::symlink("/dev/zero", &link).unwrap();
        assert!(
            matches!(read(&link), Err(Error::NotAVaultFile)),
            "symlink refused"
        );
        assert!(matches!(read_head(&link, 8), Err(Error::NotAVaultFile)));
        assert!(
            matches!(read(dir.path()), Err(Error::NotAVaultFile)),
            "directory refused"
        );
        // The realistic swap: a link to a real vault file elsewhere is refused at the open.
        let real = dir.path().join("real.mrmv");
        fs::write(
            &real,
            Key::new_with(PW, KdfParams::MIN)
                .unwrap()
                .seal(b"x")
                .unwrap(),
        )
        .unwrap();
        let to_real = dir.path().join("to-real.mrmv");
        std::os::unix::fs::symlink(&real, &to_real).unwrap();
        assert!(matches!(read(&to_real), Err(Error::NotAVaultFile)));
        assert!(read(&real).is_ok());
        // Checked on the descriptor: a sparse file over the limit is refused before reading.
        let big = dir.path().join("big.mrmv");
        fs::File::create(&big)
            .unwrap()
            .set_len(MAX_FILE_LEN + 1)
            .unwrap();
        assert!(matches!(read_head(&big, 8), Err(Error::TooLarge)));
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_without_a_writer_is_refused_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("hosts.mrmv");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let full = matches!(read(&fifo), Err(Error::NotAVaultFile));
            let head = matches!(read_head(&fifo, HEADER_BYTES), Err(Error::NotAVaultFile));
            let _ = tx.send(full && head);
        });
        // A blocking open would never return: the test fails instead of hanging the suite.
        let refused = rx.recv_timeout(std::time::Duration::from_secs(5));
        assert_eq!(refused, Ok(true), "FIFO refused at once");
    }

    #[test]
    fn the_header_tells_the_salt_without_decrypting() {
        let key = Key::new_with(PW, KdfParams::MIN).unwrap();
        let file = key.seal(b"x").unwrap();
        assert!(key.owns(&file[..HEADER_BYTES]));
        assert_eq!(file_salt(&file), Some(key.salt()));
        let other = Key::new_with(PW, KdfParams::MIN).unwrap();
        assert!(!other.owns(&file));
        assert!(!key.owns(b"MRMV"), "too short");
    }

    #[test]
    fn temp_names_are_unpredictable_and_hidden() {
        let path = Path::new("/sync/hosts.mrmv");
        let (a, b) = (temp_name(path).unwrap(), temp_name(path).unwrap());
        assert_ne!(a, b);
        let name = a.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with(".hosts.mrmv.") && name.ends_with(".tmp"),
            "{name}"
        );
        assert_eq!(
            a.parent(),
            path.parent(),
            "same directory, so the rename is atomic"
        );
    }

    #[test]
    fn backups_are_detected_without_the_main_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts.mrmv");
        assert!(!has_backups(&path));
        fs::write(with_suffix(&path, ".bak2"), b"old").unwrap();
        assert!(has_backups(&path));
    }

    #[test]
    fn read_refuses_oversized_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big");
        fs::File::create(&path)
            .unwrap()
            .set_len(MAX_FILE_LEN + 1)
            .unwrap();
        assert!(matches!(read(&path), Err(Error::TooLarge)));
    }
}
