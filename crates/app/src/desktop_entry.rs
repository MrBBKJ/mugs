//! AppImage on Linux: Wayland compositors (KDE, GNOME) take a window's icon from the desktop
//! entry named after its app id (`mugs`, the program's name). An AppImage installs
//! none, so the title bar showed the generic Wayland icon. The first run from an AppImage adds
//! the entry and the icon under `~/.local/share` (also a menu entry); the deb and Arch packages
//! install their own, which then wins. The entry an AppImage of the program's earlier name
//! (`multiremotemanager`) added is removed, so the menu does not show the program twice.
//! With the package installed, the AppImage entries are removed too: an AppImage entry under
//! `~/.local` shadows the package's and would start the old AppImage from the menu.
//!
//! `Icon=` is a full path, not a theme name: Plasma's task bar keeps a name it once failed to
//! find (e.g. looked up before the icon was installed) and then shows an empty tile until the
//! next login; with a path KWin sends the picture itself (checked 2026-12-05, Plasma 6).

use std::path::{Path, PathBuf};

const APP_ID: &str = "mugs";
/// The program's earlier name: its AppImage entry (ours, marked) is removed.
const OLD_ID: &str = "multiremotemanager";
/// Marks an entry this code wrote: only such an entry is ever rewritten.
const MARK: &str = "X-Menedzer-Sesji-AppImage=true";
const SCHEMES: &str = "x-scheme-handler/ssh;x-scheme-handler/rdp;";
const ICON: &[u8] = include_bytes!("../icons/128x128.png");

/// Writes (or updates) the entry for the running AppImage; does nothing outside an AppImage,
/// with the package installed, over an entry someone else made, for a path that cannot be
/// written into the entry plainly, or for an AppImage someone else could replace (the menu
/// would start whatever they put there; then our entry for it goes too).
pub fn integrate_appimage() {
    let Some(data) = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .filter(|p| p.is_absolute())
    else {
        return;
    };
    if Path::new("/usr/share/applications")
        .join(format!("{APP_ID}.desktop"))
        .exists()
    {
        remove_ours(&data, APP_ID);
        remove_ours(&data, OLD_ID);
        return;
    }
    let Some(image) = std::env::var_os("APPIMAGE").map(PathBuf::from) else {
        return;
    };
    #[cfg(unix)]
    let Some(image) = me().and_then(|me| trusted(&image, me, Path::new("/"))) else {
        forget(&data, &image);
        return;
    };
    if write(&data, &image).is_ok_and(|changed| changed) {
        // GNOME finds a scheme's programs through the folder's cache; without the tool, none.
        let _ = std::process::Command::new("update-desktop-database")
            .arg(data.join("applications"))
            .spawn();
    }
}

/// This process's user (`/proc/self` belongs to it, on Linux) and its group, if only that user
/// is in it.
#[cfg(unix)]
fn me() -> Option<(u32, Option<u32>)> {
    use std::os::unix::fs::MetadataExt as _;
    let m = std::fs::metadata("/proc/self").ok()?;
    // An old full name need not be UTF-8.
    let read = |p| String::from_utf8_lossy(&std::fs::read(p).unwrap_or_default()).into_owned();
    let private = private_group(m.uid(), m.gid(), &read("/etc/passwd"), &read("/etc/group"));
    Some((m.uid(), private.then_some(m.gid())))
}

/// Whether nobody but `uid` is in the group `gid`, by the texts of `/etc/passwd` and
/// `/etc/group`. An account or group that is not in them (a domain's) is not taken as private.
#[cfg(unix)]
fn private_group(uid: u32, gid: u32, passwd: &str, group: &str) -> bool {
    let (uid, gid) = (uid.to_string(), gid.to_string());
    let (mut mine, mut others) = (Vec::new(), false);
    for line in passwd.lines() {
        let f: Vec<&str> = line.split(':').collect();
        if f.len() > 3 && f[2] == uid {
            mine.push(f[0]);
        } else if f.len() > 3 && f[3] == gid {
            others = true;
        }
    }
    let mut found = false;
    for line in group.lines() {
        let f: Vec<&str> = line.split(':').collect();
        if f.len() > 3 && f[2] == gid {
            found = true;
            others |= f[3].split(',').any(|m| !m.is_empty() && !mine.contains(&m));
        }
    }
    found && !mine.is_empty() && !others
}

/// The AppImage at `image` as the menu may start it at every login: its real path (links
/// resolved, so a link changed later does not redirect the menu), if that is a regular file
/// only `me` or root can replace. The file and every folder above it (up to `top`) must be
/// owned by root or `me`, not writable by others, and writable by the group only when it is
/// `me`'s private group. A file that is gone is refused (anyone allowed to make it again could).
#[cfg(unix)]
fn trusted(image: &Path, me: (u32, Option<u32>), top: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt as _;
    let real = std::fs::canonicalize(image).ok()?;
    if !std::fs::metadata(&real).ok()?.is_file() {
        return None;
    }
    for p in real.ancestors() {
        let m = std::fs::metadata(p).ok()?;
        let mode = m.mode();
        if !(m.uid() == 0 || m.uid() == me.0)
            || mode & 0o002 != 0
            || (mode & 0o020 != 0 && Some(m.gid()) != me.1)
        {
            return None;
        }
        if p == top {
            break;
        }
    }
    Some(real)
}

/// Our entry that starts `image`, which is no longer trusted (its folder became shared).
/// The entry holds the real path, so `image` is compared resolved too (when it still is).
#[cfg(unix)]
fn forget(data: &Path, image: &Path) {
    let entry = data.join("applications").join(format!("{APP_ID}.desktop"));
    let Ok(text) = std::fs::read(&entry) else {
        return;
    };
    let real = std::fs::canonicalize(image).ok();
    let starts = [Some(image), real.as_deref()]
        .into_iter()
        .flatten()
        .any(|p| {
            plain(p).is_some_and(|p| {
                // Now with `%u`, before links without it.
                [" %u", ""].iter().any(|args| {
                    let exec = format!("\nExec=\"{p}\"{args}\n");
                    text.windows(exec.len()).any(|w| w == exec.as_bytes())
                })
            })
        });
    if starts {
        remove_ours(data, APP_ID);
    }
}

/// Whether the entry was (re)written.
fn write(data: &Path, image: &Path) -> std::io::Result<bool> {
    let icon = data.join(format!("icons/hicolor/128x128/apps/{APP_ID}.png"));
    let Some(wanted) = contents(image, &icon) else {
        return Ok(false);
    };
    let entry = data.join("applications").join(format!("{APP_ID}.desktop"));
    // Read as bytes: an entry that is not UTF-8 is someone else's too. Only a missing entry or
    // one of ours that differs is (re)written; anything unreadable is left alone.
    let write = match std::fs::read(&entry) {
        Ok(old) => {
            old != wanted.as_bytes() && old.windows(MARK.len()).any(|w| w == MARK.as_bytes())
        }
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    };
    if write {
        std::fs::create_dir_all(entry.parent().unwrap_or(data))?;
        std::fs::write(&entry, wanted)?;
    }
    if !icon.exists() {
        std::fs::create_dir_all(icon.parent().unwrap_or(data))?;
        std::fs::write(&icon, ICON)?;
    }
    remove_ours(data, OLD_ID);
    Ok(write)
}

/// The entry `id` (and its icon) an AppImage wrote; only one with our mark.
fn remove_ours(data: &Path, id: &str) {
    let entry = data.join("applications").join(format!("{id}.desktop"));
    let ours =
        std::fs::read(&entry).is_ok_and(|t| t.windows(MARK.len()).any(|w| w == MARK.as_bytes()));
    if ours && std::fs::remove_file(&entry).is_ok() {
        let _ = std::fs::remove_file(data.join(format!("icons/hicolor/128x128/apps/{id}.png")));
    }
}

/// The entry for an AppImage at `image` with its icon at `icon`, or `None` when a path cannot
/// go into the entry as it is: not absolute, not UTF-8, a control character (a new line would
/// add keys), or one of `"` `` ` `` `$` `\` `%` (quoting and field codes that launchers read
/// differently).
fn plain(p: &Path) -> Option<&str> {
    p.to_str().filter(|s| {
        p.is_absolute()
            && !s
                .chars()
                .any(|c| c.is_control() || matches!(c, '"' | '`' | '$' | '\\' | '%'))
    })
}

fn contents(image: &Path, icon: &Path) -> Option<String> {
    let (path, icon) = (plain(image)?, plain(icon)?);
    Some(format!(
        "[Desktop Entry]\nType=Application\nName=Mugs\nComment=Menedżer sesji SSH, Telnet i RDP\n\
         Exec=\"{path}\" %u\nMimeType={SCHEMES}\nIcon={icon}\nStartupWMClass={APP_ID}\nCategories=Network;RemoteAccess;\nTerminal=false\n{MARK}\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_points_at_the_appimage_and_never_replaces_someone_elses() {
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join("applications/mugs.desktop");
        write(
            dir.path(),
            Path::new("/home/a/Pobrane/Menedżer sesji.AppImage"),
        )
        .unwrap();
        let text = std::fs::read_to_string(&entry).unwrap();
        assert!(
            text.contains("Exec=\"/home/a/Pobrane/Menedżer sesji.AppImage\" %u\n"),
            "{text}"
        );
        assert!(text.contains(&format!("MimeType={SCHEMES}\n")), "{text}");
        let icon = dir.path().join("icons/hicolor/128x128/apps/mugs.png");
        assert!(
            text.contains(&format!("Icon={}\n", icon.display())),
            "{text}"
        );
        assert!(
            dir.path()
                .join("icons/hicolor/128x128/apps/mugs.png")
                .exists()
        );

        // Moved AppImage: our entry follows it.
        write(dir.path(), Path::new("/opt/m.AppImage")).unwrap();
        assert!(
            std::fs::read_to_string(&entry)
                .unwrap()
                .contains("Exec=\"/opt/m.AppImage\"")
        );

        // An entry the user (or another tool) wrote stays as it is, also one not in UTF-8.
        std::fs::write(&entry, "[Desktop Entry]\nExec=moje\n").unwrap();
        write(dir.path(), Path::new("/opt/m.AppImage")).unwrap();
        assert_eq!(
            std::fs::read_to_string(&entry).unwrap(),
            "[Desktop Entry]\nExec=moje\n"
        );
        std::fs::write(&entry, b"[Desktop Entry]\nName=Mened\xbfer\n").unwrap();
        write(dir.path(), Path::new("/opt/m.AppImage")).unwrap();
        assert_eq!(
            std::fs::read(&entry).unwrap(),
            b"[Desktop Entry]\nName=Mened\xbfer\n"
        );
    }

    #[test]
    fn the_earlier_names_entry_goes_only_when_it_is_ours() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("applications");
        let icon = dir
            .path()
            .join("icons/hicolor/128x128/apps/multiremotemanager.png");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::create_dir_all(icon.parent().unwrap()).unwrap();
        let old = apps.join("multiremotemanager.desktop");
        // Someone else's entry under the old name stays.
        std::fs::write(&old, "[Desktop Entry]\nExec=moje\n").unwrap();
        std::fs::write(&icon, b"png").unwrap();
        write(dir.path(), Path::new("/opt/m.AppImage")).unwrap();
        assert!(old.exists() && icon.exists());
        // Ours (marked) goes, with its icon.
        std::fs::write(&old, format!("[Desktop Entry]\n{MARK}\n")).unwrap();
        write(dir.path(), Path::new("/opt/m.AppImage")).unwrap();
        assert!(!old.exists() && !icon.exists());
        assert!(apps.join("mugs.desktop").exists());
    }

    #[cfg(unix)]
    #[test]
    fn only_an_appimage_nobody_else_can_replace_gets_a_menu_entry() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        let m = std::fs::metadata(top).unwrap();
        let me = (m.uid(), Some(m.gid()));
        let apps = top.join("Apps");
        std::fs::create_dir(&apps).unwrap();
        let image = apps.join("Mugs.AppImage");
        std::fs::write(&image, b"elf").unwrap();
        let mode = |p: &Path, m: u32| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
        };
        mode(top, 0o755);
        mode(&apps, 0o755);
        let real = std::fs::canonicalize(&image).unwrap();
        assert_eq!(trusted(&image, me, top), Some(real.clone()));
        // A link: the menu gets the file it points at.
        let link = top.join("mugs");
        std::os::unix::fs::symlink(&image, &link).unwrap();
        assert_eq!(trusted(&link, me, top), Some(real.clone()));
        // The user's private group may write (a common umask 002 setup), no other may.
        mode(&apps, 0o775);
        assert!(trusted(&image, me, top).is_some());
        assert_eq!(trusted(&image, (me.0, Some(m.gid() + 1)), top), None);
        assert_eq!(trusted(&image, (me.0, None), top), None, "a shared group");
        // Others may write: the folder, a folder further up, the file itself.
        mode(&apps, 0o777);
        assert_eq!(trusted(&image, me, top), None);
        mode(&apps, 0o755);
        mode(top, 0o1777);
        assert_eq!(
            trusted(&image, me, top),
            None,
            "a folder above, even sticky"
        );
        mode(top, 0o755);
        mode(&image, 0o666);
        assert_eq!(trusted(&image, me, top), None);
        mode(&image, 0o755);
        // Owned by someone else (root's own files are always accepted).
        if me.0 != 0 {
            assert_eq!(trusted(&image, (me.0 + 1, me.1), top), None);
        }
        // Gone.
        assert_eq!(trusted(&apps.join("gone.AppImage"), me, top), None);

        // No longer trusted: our entry for it goes, someone else's entry stays.
        let data = top.join("data");
        write(&data, &real).unwrap();
        let entry = data.join("applications/mugs.desktop");
        forget(&data, Path::new("/opt/other.AppImage"));
        assert!(entry.exists(), "an entry for another AppImage stays");
        forget(&data, &link);
        assert!(!entry.exists(), "also when started through a link");
        // An entry of an earlier version, without `%u`.
        let old = format!("[Desktop Entry]\nExec=\"{}\"\n{MARK}\n", real.display());
        std::fs::write(&entry, old).unwrap();
        forget(&data, &real);
        assert!(!entry.exists());
        std::fs::write(&entry, format!("Exec=\"{}\"\n", real.display())).unwrap();
        forget(&data, &real);
        assert!(entry.exists(), "not ours");
    }

    #[cfg(unix)]
    #[test]
    fn a_group_is_private_only_when_nobody_else_is_in_it() {
        let passwd = "root:x:0:0::/root:/bin/sh\nbob:x:1000:1000::/home/bob:/bin/sh\n";
        let private = |passwd: &str, group: &str| private_group(1000, 1000, passwd, group);
        assert!(private(passwd, "bob:x:1000:\n"));
        assert!(private(passwd, "bob:x:1000:bob\n"));
        assert!(!private(passwd, "bob:x:1000:eve\n"), "a member");
        let shared = format!("{passwd}eve:x:1001:1000::/home/eve:/bin/sh\n");
        assert!(!private(&shared, "users:x:1000:\n"), "a primary group");
        assert!(!private(passwd, ""), "a domain group");
        assert!(!private("", "bob:x:1000:\n"), "a domain account");
    }

    #[test]
    fn a_path_that_cannot_go_into_exec_plainly_is_not_integrated() {
        for bad in [
            "/home/a/x\nExec=sh -c evil.AppImage", // a new line would add keys
            "/home/a/%u.AppImage",                 // a field code
            "/home/a/$HOME.AppImage",
            "/home/a/\"q\".AppImage",
            "/home/a/back\\slash.AppImage",
            "relative/m.AppImage",
        ] {
            assert_eq!(
                contents(Path::new(bad), Path::new("/i.png")),
                None,
                "{bad:?}"
            );
            let dir = tempfile::tempdir().unwrap();
            write(dir.path(), Path::new(bad)).unwrap();
            assert!(!dir.path().join("applications").exists(), "{bad:?}");
        }
    }
}
