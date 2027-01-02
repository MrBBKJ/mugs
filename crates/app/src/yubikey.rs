//! Unlocking with a YubiKey instead of the master password, on this device (M9).
//!
//! Adding a key (file unlocked): a random 64-byte challenge, the key's HMAC-SHA1 answer
//! (touch), a KEK = HKDF-SHA256(answer, salt = challenge), and the file key wrapped with it
//! ([`vault::Key::wrap`]). Stored in `<data>/yubikey-<path id>.json` (0600, at most 4 keys),
//! never in the sync folder. Unlocking: the connected key's serial picks the entry, the
//! answer to the same challenge unwraps the file key, then the same checks as with the
//! password ([`Store::unlocked`]). The master password keeps working; a password change
//! drops the entries (new salt).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::State;
use zeroize::Zeroizing;

use crate::sessions::Sessions;
use crate::store::{Store, parse, vault_error};

type Res<T> = Result<T, String>;

/// Keys per vault file (e.g. one in use and a spare).
pub const MAX_KEYS: usize = 4;
/// Larger registration files are refused.
const MAX_FILE: u64 = 16 * 1024;
// From the program's earlier name; changing it would make every added YubiKey stop working.
const INFO: &[u8] = b"multiremotemanager yubikey unlock v1";

#[derive(Serialize, Deserialize, Default)]
struct Registry {
    entries: Vec<Entry>,
}

/// Nothing here is secret on its own: without the YubiKey the wrapped key stays closed.
#[derive(Serialize, Deserialize, Clone)]
struct Entry {
    serial: u32,
    /// 64 bytes, hex.
    challenge: String,
    /// [`vault::Key::wrap`], hex.
    wrapped: String,
    /// Salt of the file key it holds (hex): another salt means the password was changed.
    salt: String,
    /// Unix seconds.
    added: u64,
}

impl Entry {
    fn valid(&self) -> bool {
        unhex(&self.challenge).is_some_and(|c| c.len() == 64)
            && unhex(&self.wrapped).is_some_and(|w| w.len() == vault::WRAPPED_LEN)
            && unhex(&self.salt).is_some_and(|s| s.len() == 16)
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || s.len() > 4096 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn registry_path(store: &Store) -> PathBuf {
    registry_for(store, &store.path())
}

fn registry_for(store: &Store, vault: &Path) -> PathBuf {
    store
        .data
        .join(format!("yubikey-{:016x}.json", crate::file::path_id(vault)))
}

/// One read-change-write of a registry at a time.
static REGISTRY: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn registry_lock() -> std::sync::MutexGuard<'static, ()> {
    REGISTRY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The file moved (same key): its registry goes with it. Whatever lay at the new path's name
/// (left from before) is dropped, so it cannot come back to life.
pub(crate) fn moved(store: &Store, old: &Path, new: &Path) {
    let _registry = registry_lock();
    let (from, to) = (registry_for(store, old), registry_for(store, new));
    let _ = std::fs::remove_file(&to);
    let _ = std::fs::rename(from, to);
}

fn load(path: &Path) -> Res<Registry> {
    use std::io::Read as _;
    let cannot = |e: std::io::Error| {
        tr!(
            "Nie można odczytać listy kluczy YubiKey: {e}",
            "Cannot read the YubiKey list: {e}"
        )
    };
    // As the other private files: checked on the open file, never more than the limit read.
    let file = match vault::open_file(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Registry::default()),
        Err(e) => return Err(cannot(e)),
    };
    let mut text = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut text)
        .map_err(cannot)?;
    if text.len() as u64 > MAX_FILE {
        return Err(trs!(
            "Lista kluczy YubiKey jest uszkodzona.",
            "The YubiKey list is damaged."
        )
        .into());
    }
    let mut r: Registry = serde_json::from_slice(&text).map_err(|_| {
        trs!(
            "Lista kluczy YubiKey jest uszkodzona.",
            "The YubiKey list is damaged."
        )
        .to_string()
    })?;
    r.entries.retain(Entry::valid);
    r.entries.truncate(MAX_KEYS);
    Ok(r)
}

fn save(path: &Path, r: &Registry) -> Res<()> {
    if r.entries.is_empty() {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(tr!(
                "Nie udało się usunąć listy kluczy: {e}",
                "Could not remove the key list: {e}"
            )),
            _ => Ok(()),
        };
    }
    let json = serde_json::to_vec_pretty(r).map_err(|e| e.to_string())?;
    // Atomic, created 0600.
    vault::write_file(path, &json).map_err(|e| {
        tr!(
            "Nie udało się zapisać listy kluczy: {e}",
            "Could not save the key list: {e}"
        )
    })
}

/// The KEK from the key's answer; both wiped when dropped.
fn kek(answer: &[u8; 20], challenge: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut out = Zeroizing::new([0u8; 32]);
    hkdf::Hkdf::<sha2::Sha256>::new(Some(challenge), answer)
        .expand(INFO, &mut out[..])
        .expect("32 bytes is a valid HKDF-SHA256 length");
    out
}

/// The salt in the vault file's header now (`None`: missing or not a vault file).
fn file_salt(store: &Store) -> Option<[u8; 16]> {
    vault::read_head(&store.path(), vault::HEADER_BYTES)
        .ok()
        .and_then(|h| vault::file_salt(&h))
}

fn yk_error(e: yubikey::Error) -> String {
    format!("YubiKey: {e}")
}

/// A connected key, ready to be asked.
type Dev = Box<dyn yubikey::Transport + Send>;

/// The connected YubiKeys, at least one (tests: a simulated one, see [`set_test_key`]).
fn devices() -> Res<Vec<Dev>> {
    #[cfg(test)]
    if let Some(make) = *TEST_KEY.lock().unwrap() {
        return Ok(vec![make()]);
    }
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    {
        let all = yubikey::Device::open_all().map_err(yk_error)?;
        Ok(all.into_iter().map(|d| Box::new(d) as Dev).collect())
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    Err(trs!(
        "YubiKey nie jest obsługiwany w tym systemie.",
        "YubiKey is not supported on this system."
    )
    .into())
}

/// The connected key with its serial number: of several, the first that `wanted` takes, or
/// else the first one (whose serial the caller's error names).
fn device(wanted: impl Fn(u32) -> bool) -> Res<(Dev, u32)> {
    let mut first = None;
    // A key that does not answer (busy in another program) does not hide the others.
    let mut failed = None;
    for mut dev in devices()? {
        let serial = match yubikey::serial(&mut dev) {
            Ok(s) => s,
            Err(e) => {
                failed.get_or_insert(e);
                continue;
            }
        };
        if wanted(serial) {
            return Ok((dev, serial));
        }
        first.get_or_insert((dev, serial));
    }
    first.ok_or_else(|| yk_error(failed.unwrap_or(yubikey::Error::NotFound)))
}

#[cfg(test)]
static TEST_KEY: std::sync::Mutex<Option<fn() -> Dev>> = std::sync::Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_test_key(make: Option<fn() -> Dev>) {
    *TEST_KEY.lock().unwrap() = make;
}

/// Adds the connected key for the open file, after the master password (an unlocked window
/// alone must not get a way to set a new password). The touch happens without the store lock.
pub(crate) fn add(store: &Store, password: &Zeroizing<String>) -> Res<u32> {
    let checked = crate::file::check_current(store, password)?;
    let path = registry_path(store);
    let reg = load(&path)?;
    // Which key is meant must be clear: the one connected alone.
    let mut keys = Vec::new();
    for mut dev in devices()? {
        let serial = yubikey::serial(&mut dev).map_err(yk_error)?;
        if !keys.iter().any(|(_, s)| *s == serial) {
            keys.push((dev, serial));
        }
    }
    if keys.len() > 1 {
        return Err(trs!(
            "Podłączono kilka YubiKeyów. Zostaw podłączony tylko ten, który chcesz dodać.",
            "Several YubiKeys are connected. Leave only the one you want to add connected."
        )
        .into());
    }
    let (mut dev, serial) = keys
        .pop()
        .ok_or_else(|| yk_error(yubikey::Error::NotFound))?;
    // Whether it can be added at all, before asking for a touch; checked again after it.
    let current = file_salt(store).map(|s| hex(&s));
    let room = |mut reg: Registry| -> Res<Registry> {
        reg.entries
            .retain(|e| !(e.serial == serial && Some(&e.salt) != current.as_ref()));
        if reg.entries.iter().any(|e| e.serial == serial) {
            return Err(tr!(
                "YubiKey {serial} jest już dodany.",
                "YubiKey {serial} is already added."
            ));
        }
        if reg.entries.len() >= MAX_KEYS {
            return Err(tr!(
                "Można dodać najwyżej {MAX_KEYS} klucze. Usuń któryś.",
                "You can add at most {MAX_KEYS} keys. Remove one."
            ));
        }
        Ok(reg)
    };
    room(reg)?;
    let mut challenge = [0u8; 64];
    getrandom::fill(&mut challenge).map_err(|e| e.to_string())?;
    let answer = touched_answer(&mut dev, &challenge)?;
    let kek = kek(&answer, &challenge);
    // A password change, another file or a removed key during the touch: nothing stale is
    // wrapped or written back.
    let _writing = store.writer();
    let _registry = registry_lock();
    let (wrapped, salt) =
        store.with_open(|o| Ok((o.key.wrap(&kek).map_err(vault_error)?, o.key.salt())))?;
    if salt != checked || registry_path(store) != path {
        return Err(trs!(
            "Plik z hostami zmienił się w międzyczasie. Spróbuj ponownie.",
            "The hosts file changed in the meantime. Try again."
        )
        .into());
    }
    let mut reg = room(load(&path)?)?;
    reg.entries.push(Entry {
        serial,
        challenge: hex(&challenge),
        wrapped: hex(&wrapped),
        salt: hex(&salt),
        added: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    });
    save(&path, &reg)?;
    Ok(serial)
}

pub(crate) fn remove(store: &Store, serial: u32) -> Res<()> {
    let _registry = registry_lock();
    let path = registry_path(store);
    let mut reg = load(&path)?;
    reg.entries.retain(|e| e.serial != serial);
    save(&path, &reg)
}

/// After a password change: the entries hold the old key, which opens nothing any more. Those
/// for the same file under earlier paths (before a move) hold it too; other files' stay.
pub(crate) fn forget_all(store: &Store, old_salt: [u8; 16]) {
    let _registry = registry_lock();
    let _ = std::fs::remove_file(registry_path(store));
    let Ok(entries) = std::fs::read_dir(&store.data) else {
        return;
    };
    let old_salt = hex(&old_salt);
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("yubikey-") && name.ends_with(".json")) {
            continue;
        }
        let path = e.path();
        if let Ok(mut reg) = load(&path) {
            let before = reg.entries.len();
            reg.entries.retain(|e| e.salt != old_salt);
            if reg.entries.len() != before {
                let _ = save(&path, &reg);
            }
        }
    }
}

/// Opens the file with the connected key; the same checks as an unlock with the password.
pub(crate) fn unlock(store: &Store, sessions: &Sessions, accept_old: bool) -> Res<()> {
    let reg = load(&registry_path(store))?;
    if reg.entries.is_empty() {
        return Err(trs!(
            "Do tego pliku nie dodano YubiKeya. Odblokuj hasłem.",
            "No YubiKey was added to this file. Unlock it with the password."
        )
        .into());
    }
    let (mut dev, serial) = device(|s| reg.entries.iter().any(|e| e.serial == s))?;
    let entry = reg.entries.iter().find(|e| e.serial == serial).ok_or(tr!(
        "YubiKey {serial} nie jest dodany do tego pliku. Odblokuj hasłem.",
        "YubiKey {serial} is not added to this file. Unlock it with the password."
    ))?;
    let bytes = vault::read(&store.path()).map_err(vault_error)?;
    if vault::file_salt(&bytes).map(|s| hex(&s)).as_ref() != Some(&entry.salt) {
        return Err(trs!("Hasło pliku zmieniono po dodaniu klucza (np. na innym komputerze) albo to inna kopia pliku. Odblokuj hasłem i dodaj klucz ponownie.", "The file's password changed after the key was added (e.g. on another computer), or this is another copy of the file. Unlock it with the password and add the key again.").into());
    }
    let key = answer_key(
        &mut dev,
        entry,
        trs!(" Odblokuj hasłem.", " Unlock it with the password."),
    )?;
    let plain = key.open(&bytes).map_err(vault_error)?;
    let doc = parse(&plain)?;
    // No password typed: nothing to compare with replaced passwords (the salt check above
    // and the retired-salt list in `unlocked` still apply).
    let retired = store.retired_salts();
    let open = store.unlocked(key, doc, &bytes, accept_old, || false)?;
    store.install(open, sessions);
    store.warn_old_copies(&retired);
    store.scan_copies(Some(crate::file::MAX_COPIES));
    Ok(())
}

/// The key's answer to `challenge`, only if it waited for a touch: a slot set up without one
/// answers to any program, with nobody there.
fn touched_answer(dev: &mut Dev, challenge: &[u8; 64]) -> Res<Zeroizing<[u8; 20]>> {
    let mut touched = false;
    let answer =
        yubikey::challenge_response(dev, challenge, &mut || touched = true).map_err(yk_error)?;
    if !touched {
        return Err(trs!(
            "Ten YubiKey odpowiada bez dotknięcia. Ustaw slot 2 z dotykiem (ykman otp chalresp --touch --generate 2) i dodaj klucz ponownie. To polecenie zastępuje sekret w slocie 2: to, co go używało, przestanie działać.",
            "This YubiKey answers without a touch. Set slot 2 up to need one (ykman otp chalresp --touch --generate 2) and add the key again. This command replaces the secret in slot 2: whatever used it stops working."
        )
        .into());
    }
    Ok(answer)
}

/// The file key `entry` holds, unwrapped with the key's answer to its challenge (touch).
fn answer_key(dev: &mut Dev, entry: &Entry, then: &str) -> Res<vault::Key> {
    let challenge = unhex(&entry.challenge).ok_or(trs!(
        "Lista kluczy YubiKey jest uszkodzona.",
        "The YubiKey list is damaged."
    ))?;
    let wrapped = unhex(&entry.wrapped).ok_or(trs!(
        "Lista kluczy YubiKey jest uszkodzona.",
        "The YubiKey list is damaged."
    ))?;
    let mut ch = [0u8; 64];
    ch.copy_from_slice(&challenge);
    let answer = touched_answer(dev, &ch)?;
    vault::Key::unwrap(&wrapped, &kek(&answer, &ch)).map_err(|_| {
        tr!(
            "Klucz dał inną odpowiedź niż przy dodaniu (inny sekret w slocie 2?).{then}",
            "The key gave another answer than when it was added (another secret in slot 2?).{then}"
        )
    })
}

/// Proof for a new master password without the old one: the connected key, added for the
/// file's current password, answers its challenge again (touch, without the store locked)
/// and unwraps the very key in memory. Returns that key's salt.
pub(crate) fn prove(store: &Store) -> Res<[u8; 16]> {
    let (salt, probe) =
        store.with_open(|o| Ok((o.key.salt(), o.key.seal(b"probe").map_err(vault_error)?)))?;
    let reg = load(&registry_path(store))?;
    let fits = |serial: u32, e: &Entry| e.serial == serial && e.salt == hex(&salt);
    let (mut dev, serial) = device(|s| reg.entries.iter().any(|e| fits(s, e)))?;
    let entry = reg.entries.iter().find(|e| fits(serial, e)).ok_or(tr!(
        "YubiKey {serial} nie jest dodany do tego pliku przy obecnym haśle.",
        "YubiKey {serial} is not added to this file with the current password."
    ))?;
    let key = answer_key(&mut dev, entry, "")?;
    key.open(&probe).map_err(|_| {
        trs!(
            "Ten YubiKey nie otwiera otwartego pliku.",
            "This YubiKey does not open the open file."
        )
        .to_string()
    })?;
    Ok(salt)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyView {
    serial: u32,
    added: u64,
    /// Made for the file's current password (otherwise it no longer opens it).
    current: bool,
}

/// The keys added for the current file (also while locked: the unlock screen asks).
#[tauri::command(async)]
pub fn yubikey_list(store: State<'_, Store>) -> Res<Vec<KeyView>> {
    let reg = load(&registry_path(&store))?;
    let salt = file_salt(&store).map(|s| hex(&s));
    Ok(reg
        .entries
        .iter()
        .map(|e| KeyView {
            serial: e.serial,
            added: e.added,
            current: Some(&e.salt) == salt.as_ref(),
        })
        .collect())
}

#[tauri::command]
pub async fn yubikey_add<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    password: String,
) -> Res<u32> {
    let password = Zeroizing::new(password);
    crate::file::blocking(app, move |store| add(store, &password)).await
}

#[tauri::command(async)]
pub fn yubikey_remove(store: State<'_, Store>, serial: u32) -> Res<()> {
    store.require_unlocked()?;
    remove(&store, serial)
}

#[tauri::command(async)]
pub fn vault_unlock_yubikey(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    accept_old: Option<bool>,
) -> Res<()> {
    unlock(&store, &sessions, accept_old.unwrap_or(false))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use yubikey::sim::SimKey;

    fn pw() -> Zeroizing<String> {
        Zeroizing::new("master password 123".into())
    }
    fn secret_a(data: &[u8]) -> [u8; 20] {
        use hmac::{Hmac, KeyInit, Mac};
        let mac =
            <Hmac<sha1::Sha1> as KeyInit>::new_from_slice(b"sekret slotu 2 klucza A").unwrap();
        mac.chain_update(data).finalize().into_bytes().into()
    }
    fn secret_b(data: &[u8]) -> [u8; 20] {
        use hmac::{Hmac, KeyInit, Mac};
        let mac = <Hmac<sha1::Sha1> as KeyInit>::new_from_slice(b"inny sekret").unwrap();
        mac.chain_update(data).finalize().into_bytes().into()
    }
    pub(crate) fn key_a() -> Dev {
        Box::new(SimKey::new(1111, secret_a))
    }
    fn key_b() -> Dev {
        Box::new(SimKey::new(2222, secret_b))
    }
    /// Same serial as A, another secret (slot reprogrammed).
    fn key_a_reprogrammed() -> Dev {
        Box::new(SimKey::new(1111, secret_b))
    }

    /// Tests here share the simulated key; one at a time.
    pub(crate) static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn the_registry_follows_a_moved_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let (a, b) = (dir.path().join("a.mrmv"), dir.path().join("b.mrmv"));
        std::fs::write(registry_for(&store, &a), "a").unwrap();
        std::fs::write(registry_for(&store, &b), "left over").unwrap();
        moved(&store, &a, &b);
        assert!(!registry_for(&store, &a).exists());
        assert_eq!(std::fs::read(registry_for(&store, &b)).unwrap(), b"a");
        moved(&store, &a, &b);
        assert!(!registry_for(&store, &b).exists(), "nothing comes back");
    }

    #[test]
    fn add_lock_unlock_and_what_is_refused() {
        let _one = ONE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let sessions = Sessions::new(dir.path().join("known_hosts"));
        crate::store::create_for_test(&store, "master password 123");
        store
            .change(|d| d.add(None, model::Node::folder("produkcja")).map(|_| ()))
            .unwrap();

        set_test_key(Some(key_a));
        assert_eq!(add(&store, &pw()).unwrap(), 1111);
        assert!(add(&store, &pw()).unwrap_err().contains("już dodany"));
        let text = std::fs::read_to_string(registry_path(&store)).unwrap();
        assert!(!text.contains("master password"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(registry_path(&store))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // Lock, then unlock with the key: the same document.
        store.lock().take();
        unlock(&store, &sessions, false).unwrap();
        assert!(store.with_open(|o| Ok(o.doc.nodes.len() == 1)).unwrap());

        // Another key that was not added; the same serial with another secret.
        store.lock().take();
        set_test_key(Some(key_b));
        assert!(
            unlock(&store, &sessions, false)
                .unwrap_err()
                .contains("nie jest dodany")
        );
        set_test_key(Some(key_a_reprogrammed));
        assert!(
            unlock(&store, &sessions, false)
                .unwrap_err()
                .contains("inną odpowiedź")
        );
        assert!(store.lock().is_none());

        // No key connected (the real device list is not used in tests): refused before reading.
        set_test_key(None);
        set_test_key(Some(key_a));
        unlock(&store, &sessions, false).unwrap();

        // A suspect salt is refused, unless the user opens it anyway.
        store.lock().take();
        let salt = hex(&file_salt(&store).unwrap());
        std::fs::write(store.data.join("suspect-salts"), salt).unwrap();
        assert_eq!(
            unlock(&store, &sessions, false).unwrap_err(),
            crate::file::old_password()
        );
        unlock(&store, &sessions, true).unwrap();

        // A password change drops the entries; the old wrapped key opens nothing.
        let old = std::fs::read_to_string(registry_path(&store)).unwrap();
        store
            .change_key(vault::Key::new(b"nowe haslo glowne 456").unwrap(), None)
            .unwrap();
        assert!(!registry_path(&store).exists());
        std::fs::write(registry_path(&store), &old).unwrap();
        store.lock().take();
        assert!(
            unlock(&store, &sessions, false)
                .unwrap_err()
                .contains("zmieniono"),
            "another salt: password needed"
        );

        // Remove.
        remove(&store, 1111).unwrap();
        assert!(!registry_path(&store).exists());
        set_test_key(None);
    }

    /// No key answers (unplugged).
    struct Unplugged;
    impl yubikey::Transport for Unplugged {
        fn get(&mut self) -> Result<Zeroizing<yubikey::Report>, yubikey::Error> {
            Err(yubikey::Error::NotFound)
        }
        fn set(&mut self, _: &yubikey::Report) -> Result<(), yubikey::Error> {
            Err(yubikey::Error::NotFound)
        }
    }
    pub(crate) fn unplugged() -> Dev {
        Box::new(Unplugged)
    }

    #[test]
    fn a_new_password_after_a_touch_of_the_added_key() {
        let _one = ONE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        crate::store::create_for_test(&store, "master password 123");
        let change = |new: &str| {
            crate::file::change_password_yubikey(&store, Zeroizing::new(new.to_string()))
        };
        set_test_key(Some(key_a));
        assert!(
            change("Nowe haslo 456!")
                .unwrap_err()
                .contains("nie jest dodany")
        );
        // Adding needs the master password, checked before the key is asked.
        set_test_key(Some(unplugged));
        let wrong = Zeroizing::new("zle haslo".to_string());
        assert!(add(&store, &wrong).unwrap_err().contains("Obecne hasło"));
        set_test_key(Some(key_a));
        add(&store, &pw()).unwrap();

        // Refused: a weak password (before any touch), no key, another key, a reprogrammed one.
        set_test_key(Some(unplugged));
        assert!(change("slabe").unwrap_err().contains("wielką literę"));
        assert!(
            change("Nowe haslo 456!")
                .unwrap_err()
                .starts_with("YubiKey:")
        );
        set_test_key(Some(key_b));
        assert!(
            change("Nowe haslo 456!")
                .unwrap_err()
                .contains("nie jest dodany")
        );
        set_test_key(Some(key_a_reprogrammed));
        assert!(
            change("Nowe haslo 456!")
                .unwrap_err()
                .contains("inną odpowiedź")
        );
        // Locked: nothing to prove against.
        set_test_key(Some(key_a));
        let open = store.lock().take();
        assert!(
            change("Nowe haslo 456!")
                .unwrap_err()
                .contains("zablokowany")
        );
        *store.lock() = open;
        let bytes = vault::read(&store.path()).unwrap();
        assert!(
            vault::open(&bytes, b"master password 123").is_ok(),
            "unchanged"
        );

        // Another key in memory than the one checked (locked and reopened meanwhile): refused
        // under the store lock.
        let other = vault::Key::new(b"Inne haslo 789!").unwrap();
        let e = store.change_key(other, Some([0; 16])).unwrap_err();
        assert!(e.contains("w międzyczasie"), "{e}");
        let bak = vault::backup_paths(&store.backups(&store.path())).swap_remove(0);
        std::fs::create_dir_all(bak.parent().unwrap()).unwrap();
        std::fs::write(&bak, b"not a vault").unwrap();
        let changed = change("Nowe haslo 456!").unwrap();
        // The save rotated it to the second place.
        assert_eq!(changed.stale.len(), 1);
        assert!(changed.stale[0].ends_with(".bak2"), "{:?}", changed.stale);
        assert!(changed.warning.unwrap().contains("spoza Mugs"));
        let bytes = vault::read(&store.path()).unwrap();
        assert!(vault::open(&bytes, b"master password 123").is_err());
        assert!(vault::open(&bytes, b"Nowe haslo 456!").is_ok());
        assert!(!registry_path(&store).exists(), "the keys are added again");
        set_test_key(None);
    }

    #[test]
    fn a_key_that_answers_without_a_touch_is_refused() {
        fn no_touch() -> Dev {
            let mut key = SimKey::new(1111, secret_a);
            key.touch_polls = 0;
            Box::new(key)
        }
        let _one = ONE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        crate::store::create_for_test(&store, "master password 123");
        set_test_key(Some(no_touch));
        assert!(add(&store, &pw()).unwrap_err().contains("bez dotknięcia"));
        // Added with a touch, reprogrammed (same secret) without one.
        set_test_key(Some(key_a));
        add(&store, &pw()).unwrap();
        set_test_key(Some(no_touch));
        assert!(prove(&store).unwrap_err().contains("bez dotknięcia"));
        store.lock().take();
        let e = unlock(&store, &Sessions::new(dir.path().join("kh")), false).unwrap_err();
        assert!(e.contains("bez dotknięcia"), "{e}");
        set_test_key(None);
    }

    #[test]
    fn a_damaged_or_hostile_registry_is_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("yubikey.json");
        std::fs::write(&path, b"{ nie json").unwrap();
        assert!(load(&path).is_err());
        std::fs::write(&path, vec![b' '; MAX_FILE as usize + 1]).unwrap();
        assert!(load(&path).is_err());
        let bad = Entry {
            serial: 1,
            challenge: "zz".into(),
            wrapped: String::new(),
            salt: String::new(),
            added: 0,
        };
        let many = Registry {
            entries: vec![bad; 10],
        };
        std::fs::write(&path, serde_json::to_vec(&many).unwrap()).unwrap();
        assert!(
            load(&path).unwrap().entries.is_empty(),
            "invalid entries dropped"
        );
        assert_eq!(unhex("0aff"), Some(vec![10, 255]));
        assert_eq!(unhex("0"), None);
    }
}
