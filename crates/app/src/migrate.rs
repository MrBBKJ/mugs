//! The program was renamed (multiremotemanager → Mugs) and its identifier with it, so its data
//! folder is new (`dev.mugs.app`). On the first start under the new name the old folder
//! (`dev.multiremotemanager.app` next to it) is copied over: the hosts file and its copies,
//! known server keys, YubiKeys, settings of this computer, and the page's own storage (theme,
//! shortcuts, recent hosts). The old folder is never changed: an older version may still run.

use std::path::{Path, PathBuf};

/// The identifier (and so the data folder name) of the program's earlier name.
pub const OLD_ID: &str = "dev.multiremotemanager.app";

/// The web views' caches (WebKitGTK; WebView2 on Windows): rebuilt on their own, not worth
/// copying. Skipped at any depth.
const SKIP: &[&str] = &[
    "WebKitCache",
    "Cache",
    "Code Cache",
    "GPUCache",
    "GrShaderCache",
    "ShaderCache",
];

/// Copies the old folder next to `new` into `new`, when `new` is missing or empty (the program
/// and its web view fill it at once, so normally once; but a `new` emptied by hand while the
/// old folder is still there gets the old data again). Done in a temporary folder renamed at
/// the end, so a copy cut short is never taken for data. Returns whether it copied.
pub fn from_old_folder(new: &Path) -> std::io::Result<bool> {
    let Some(parent) = new.parent() else {
        return Ok(false);
    };
    let name = new
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    remove_leftovers(parent, &name);
    let old = parent.join(OLD_ID);
    if old == new || !old.is_dir() || !is_empty(new) {
        return Ok(false);
    }
    let tmp = parent.join(format!(".{name}.copy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    if let Err(e) = copy_dir(&old, &tmp) {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    let placed = (|| {
        // Folders the web view made before us hold nothing (it starts with the window, later).
        if new.exists() {
            std::fs::remove_dir(new)?;
        }
        std::fs::rename(&tmp, new)
    })();
    if let Err(e) = placed {
        let _ = std::fs::remove_dir_all(&tmp);
        // Only putting the copy in place: a second start at the same moment got there first,
        // and the data is in place. A failed copy above is always an error.
        return if is_empty(new) { Err(e) } else { Ok(false) };
    }
    repoint(&old, new);
    Ok(true)
}

/// Missing, or a folder with nothing in it (an unreadable one counts as not empty: left alone).
fn is_empty(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(mut entries) => entries.next().is_none(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Temporary copies a crash left (another process id), after an hour: a start running now
/// may still be copying.
fn remove_leftovers(parent: &Path, name: &str) {
    let prefix = format!(".{name}.copy-");
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for e in entries.flatten() {
        let ours = e.file_name().to_string_lossy().starts_with(&prefix);
        let old = e
            .metadata()
            .ok()
            .filter(|m| m.is_dir())
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > std::time::Duration::from_secs(3600));
        // `file_type` does not follow links: a link with this name is not ours to follow.
        if ours && old && e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Why the copy failed, for the unlock screen (the next start tries again while the new
/// folder is empty).
/// Folder and error only: the text is made when asked, after the UI has set the language.
static FAILED: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();

pub fn remember_failure(new: &Path, e: &std::io::Error) {
    let old = new.parent().map(|p| p.join(OLD_ID)).unwrap_or_default();
    let _ = FAILED.set((old.display().to_string(), e.to_string()));
}

pub fn failure() -> Option<String> {
    FAILED.get().map(|(old, e)| {
        tr!(
            "Nie udało się skopiować danych poprzedniej wersji ({old}): {e}. Zamknij starą wersję programu, jeśli działa, i uruchom Mugs ponownie. Nie twórz nowego pliku, dopóki dane się nie przeniosą.",
            "Could not copy the previous version's data ({old}): {e}. Close the old version of the program if it is running, and start Mugs again. Do not create a new file until the data has moved."
        )
    })
}

/// The previous version's data folder next to `data`, if it is there (a real folder, not a
/// link). It still opens with the password it had when copied.
pub fn old_folder(data: &Path) -> Option<PathBuf> {
    let old = data.parent()?.join(OLD_ID);
    std::fs::symlink_metadata(&old)
        .ok()
        .filter(|m| m.is_dir())
        .map(|_| old)
}

/// Regular files and folders only (no links), with their permissions (0600 files and 0700
/// folders stay so).
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    // Private while it fills (files wider than 0600 were guarded only by the old 0700 folder);
    // the old folder's mode comes at the end.
    let mut dir = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
    dir.recursive(true).create(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name();
        if SKIP.iter().any(|s| name == *s) {
            continue;
        }
        let (src, dst) = (entry.path(), to.join(&name));
        if kind.is_dir() {
            copy_dir(&src, &dst)?;
        } else if kind.is_file() {
            std::fs::copy(&src, &dst)?;
        }
    }
    // After its contents: a read-only folder would refuse them.
    std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())
}

/// Paths into the old folder now point into the new one: the hosts file in `config.json`, and
/// the files named after the hosts file's path (its last seen version, its YubiKeys).
fn repoint(old: &Path, new: &Path) {
    let moved = |p: &Path| p.strip_prefix(old).ok().map(|rest| new.join(rest));
    let mut config = crate::file::Config::load(new);
    let vault = config.vault.clone();
    if let Some(to) = vault.as_deref().and_then(moved) {
        config.vault = Some(to);
        let _ = config.save(new);
    }
    // Hosts files that lived in the old folder (the default one, or a new one after a
    // forgotten password); a hosts file elsewhere keeps its path and so its names.
    let files: Vec<PathBuf> = std::fs::read_dir(new)
        .map(|d| {
            d.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("hosts") && n.ends_with(".mrmv"))
                .map(|n| old.join(n))
                .collect()
        })
        .unwrap_or_default();
    for file in files.iter().map(PathBuf::as_path).chain(vault.as_deref()) {
        let Some(to) = moved(file) else { continue };
        let (a, b) = (crate::file::path_id(file), crate::file::path_id(&to));
        for (prefix, ext) in [("last-seen-", "mrmv"), ("yubikey-", "json")] {
            let from = new.join(format!("{prefix}{a:016x}.{ext}"));
            if from.exists() {
                let _ = std::fs::rename(&from, new.join(format!("{prefix}{b:016x}.{ext}")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The old folder as a previous version left it.
    fn old_folder(root: &Path) -> PathBuf {
        let old = root.join(OLD_ID);
        std::fs::create_dir_all(old.join("conflicts")).unwrap();
        std::fs::create_dir_all(old.join("storage")).unwrap();
        std::fs::create_dir_all(old.join("WebKitCache/Version 17")).unwrap();
        for (name, body) in [
            ("hosts.mrmv", "vault"),
            ("hosts.mrmv.bak1", "copy"),
            ("known_hosts", "srv ssh-ed25519 AAAA"),
            ("conflicts/1-x.mrmv", "old version"),
            ("storage/salt", "webkit"),
            ("WebKitCache/Version 17/blob", "cache"),
        ] {
            std::fs::write(old.join(name), body).unwrap();
        }
        let id = crate::file::path_id(&old.join("hosts.mrmv"));
        std::fs::write(old.join(format!("last-seen-{id:016x}.mrmv")), "seen").unwrap();
        std::fs::write(old.join(format!("yubikey-{id:016x}.json")), "keys").unwrap();
        old
    }

    #[test]
    fn the_old_folder_is_copied_once_and_left_as_it_was() {
        let root = tempfile::tempdir().unwrap();
        let old = old_folder(root.path());
        let new = root.path().join("dev.mugs.app");
        // The web view may have made the folder (empty) already.
        std::fs::create_dir_all(&new).unwrap();
        assert!(from_old_folder(&new).unwrap());
        for name in [
            "hosts.mrmv",
            "hosts.mrmv.bak1",
            "known_hosts",
            "conflicts/1-x.mrmv",
            "storage/salt",
        ] {
            assert_eq!(
                std::fs::read(new.join(name)).unwrap(),
                std::fs::read(old.join(name)).unwrap(),
                "{name}"
            );
        }
        assert!(!new.join("WebKitCache").exists(), "the cache is not copied");
        // Named after the hosts file's path: renamed for the new one.
        let id = crate::file::path_id(&new.join("hosts.mrmv"));
        assert_eq!(
            std::fs::read_to_string(new.join(format!("last-seen-{id:016x}.mrmv"))).unwrap(),
            "seen"
        );
        assert_eq!(
            std::fs::read_to_string(new.join(format!("yubikey-{id:016x}.json"))).unwrap(),
            "keys"
        );
        // The old folder is untouched; a second start copies nothing.
        assert_eq!(
            std::fs::read_to_string(old.join("hosts.mrmv")).unwrap(),
            "vault"
        );
        std::fs::write(new.join("hosts.mrmv"), "changed here").unwrap();
        assert!(!from_old_folder(&new).unwrap());
        assert_eq!(
            std::fs::read_to_string(new.join("hosts.mrmv")).unwrap(),
            "changed here"
        );
        assert!(
            std::fs::read_dir(root.path())
                .unwrap()
                .all(|e| { !e.unwrap().file_name().to_string_lossy().contains(".copy-") })
        );
    }

    #[test]
    fn a_hosts_file_in_the_old_folder_named_in_config_follows() {
        let root = tempfile::tempdir().unwrap();
        let old = old_folder(root.path());
        let other = old.join("hosts-1-1.mrmv");
        std::fs::write(&other, "after a forgotten password").unwrap();
        let sync = root.path().join("Sync/hosts.mrmv");
        // A file elsewhere (a sync folder) keeps its path; one in the old folder follows.
        for (vault, expected) in [
            (&sync, sync.clone()),
            (&other, root.path().join("dev.mugs.app/hosts-1-1.mrmv")),
        ] {
            let new = root.path().join("dev.mugs.app");
            let _ = std::fs::remove_dir_all(&new);
            std::fs::write(
                old.join("config.json"),
                serde_json::to_vec(&serde_json::json!({ "vault": vault })).unwrap(),
            )
            .unwrap();
            assert!(from_old_folder(&new).unwrap());
            assert_eq!(crate::file::Config::load(&new).vault, Some(expected));
        }
    }

    #[test]
    fn nothing_happens_without_an_old_folder_or_with_data_already_here() {
        let root = tempfile::tempdir().unwrap();
        let new = root.path().join("dev.mugs.app");
        assert!(!from_old_folder(&new).unwrap());
        assert!(!new.exists());
        old_folder(root.path());
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("config.json"), "{}").unwrap();
        assert!(!from_old_folder(&new).unwrap());
        assert!(!new.join("hosts.mrmv").exists());
    }

    #[test]
    fn a_folder_without_our_files_is_copied_once_too() {
        // As WebView2's local folder on Windows: no hosts file, no settings, only the page's data.
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join(OLD_ID);
        std::fs::create_dir_all(old.join("EBWebView/Default")).unwrap();
        std::fs::write(old.join("EBWebView/Default/Preferences"), "{}").unwrap();
        let new = root.path().join("dev.mugs.app");
        assert!(from_old_folder(&new).unwrap());
        assert!(
            !from_old_folder(&new).unwrap(),
            "the second start copies nothing"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_folder_is_copied_and_old_leftovers_go() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let old = old_folder(root.path());
        std::fs::set_permissions(
            old.join("conflicts"),
            std::fs::Permissions::from_mode(0o500),
        )
        .unwrap();
        // A copy a crash left two hours ago, and one a start running now is making.
        let stale = root.path().join(".dev.mugs.app.copy-1");
        let fresh = root.path().join(".dev.mugs.app.copy-2");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::create_dir_all(&fresh).unwrap();
        let two_hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
        std::fs::File::open(&stale)
            .unwrap()
            .set_modified(two_hours_ago)
            .unwrap();
        let new = root.path().join("dev.mugs.app");
        assert!(from_old_folder(&new).unwrap());
        assert!(new.join("conflicts/1-x.mrmv").exists());
        assert_eq!(
            std::fs::metadata(new.join("conflicts"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o500
        );
        assert!(!stale.exists() && fresh.exists());
        std::fs::set_permissions(
            old.join("conflicts"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(
            new.join("conflicts"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }
}
