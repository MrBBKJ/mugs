//! Folders of this computer the server sees as drives in the built-in RDP client. Picked here,
//! per host, and kept in this computer's settings: never in the hosts file, never synced, and a
//! path never comes from the page. What is shared is approved like other things a connect does
//! (see [`crate::approvals`]).

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Runtime, State};
use uuid::Uuid;

use crate::file::Config;
use crate::sessions::Sessions;
use crate::store::Store;

type Res<T> = Result<T, String>;

/// Folders one host may have.
const MAX_FOLDERS: usize = 8;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub path: String,
    /// The server may change what is in it.
    #[serde(default)]
    pub write: bool,
}

/// What the page shows of a folder; it names one by its place in the list.
#[derive(Serialize, Debug)]
pub struct FolderView {
    name: String,
    path: String,
    write: bool,
}

/// The folders under the names the server gets: the folder's own, made unique.
pub fn named(folders: &[Folder]) -> Vec<rdp_proto::SharedFolder> {
    let mut out: Vec<rdp_proto::SharedFolder> = Vec::new();
    for folder in folders {
        let own = Path::new(&folder.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let clean: String = own
            .chars()
            .filter(|c| !c.is_control() && !r#"\/:*?"<>|"#.contains(*c))
            .take(32)
            .collect();
        let clean = clean.trim().trim_end_matches('.');
        let base = if clean.is_empty() { "folder" } else { clean };
        let mut name = base.to_string();
        let mut n = 1;
        while out.iter().any(|f| f.name.eq_ignore_ascii_case(&name)) {
            n += 1;
            name = format!("{base} {n}");
        }
        out.push(rdp_proto::SharedFolder {
            name,
            path: folder.path.clone(),
            write: folder.write,
        });
    }
    out
}

pub fn views(folders: &[Folder]) -> Vec<FolderView> {
    named(folders)
        .into_iter()
        .map(|f| FolderView {
            name: f.name,
            // Without the `\\?\` Windows puts before a resolved path.
            path: crate::approvals::shown(f.path.strip_prefix(r"\\?\").unwrap_or(&f.path)),
            write: f.write,
        })
        .collect()
}

/// The folder as it may be shared, with links followed. Checked when picked and again at each
/// connect: what a path leads to can change.
pub fn check(store: &Store, dir: &Path) -> Res<PathBuf> {
    let refused = |why: &str| {
        Err(tr!(
            "Nie można udostępnić „{}”: {why}",
            "“{}” cannot be shared: {why}",
            dir.display()
        ))
    };
    let real = match dir.canonicalize() {
        Ok(real) if real.is_dir() && real.to_str().is_some() => real,
        _ => {
            return refused(trs!(
                "nie ma takiego folderu (albo jego nazwa nie jest tekstem).",
                "there is no such folder (or its name is not text)."
            ));
        }
    };
    // A mapped letter resolves to its server too. The check of paths inside the folder does
    // not hold on a network one.
    #[cfg(windows)]
    if !matches!(
        real.components().next(),
        Some(Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::VerbatimDisk(_))
    ) {
        return refused(trs!(
            "foldery sieciowe nie są obsługiwane.",
            "network folders are not supported."
        ));
    }
    crate::rdp_files::check_save_folder(store, &real)?;
    let canonical = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    // A share goes all the way down: nothing of the program's may be anywhere under it.
    if [&store.data, &store.path()]
        .iter()
        .any(|p| canonical(p).starts_with(&real))
    {
        return refused(trs!(
            "są w nim pliki programu (dane albo plik z hostami).",
            "the program's files are in it (data or the hosts file)."
        ));
    }
    if std::env::home_dir().is_some_and(|h| canonical(&h).starts_with(&real)) {
        return refused(trs!(
            "to katalog domowy albo folder, który go zawiera.",
            "it is the home folder, or one holding it."
        ));
    }
    let program = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(canonical));
    if program.is_some_and(|p| p.starts_with(&real) || real.starts_with(p)) {
        return refused(trs!(
            "to folder programu.",
            "it is the program's own folder."
        ));
    }
    // The root of the system drive (of any drive on Windows: its letter may be the system's).
    if !real.components().any(|c| matches!(c, Component::Normal(_))) {
        return refused(trs!("to cały dysk.", "it is a whole drive."));
    }
    Ok(real)
}

/// Changes a host's folders. The approval goes first: were it left, folders put back as they
/// were would be shared without asking, and a failure here must change nothing.
fn change(
    store: &Store,
    sessions: &Sessions,
    host: Uuid,
    edit: impl FnOnce(&mut Vec<Folder>) -> Res<()>,
) -> Res<Vec<FolderView>> {
    store.require_unlocked()?;
    let mut config = Config::load(&store.data);
    let key = host.to_string();
    let mut folders = config.rdp_folders.remove(&key).unwrap_or_default();
    edit(&mut folders)?;
    sessions.approved().forget_folders(host).map_err(|e| {
        tr!(
            "Nie można zapisać zgód dla hostów: {e}",
            "Cannot save the host approvals: {e}"
        )
    })?;
    let now = views(&folders);
    if !folders.is_empty() {
        config.rdp_folders.insert(key, folders.clone());
    }
    config.save(&store.data)?;
    sessions.stop_sharing(host, &folders);
    Ok(now)
}

/// Adds a folder (again: only its mode changes). None may hold another: the server could
/// rename a folder of the outer one and put a link where the inner one is.
fn add(folders: &mut Vec<Folder>, path: String, write: bool) -> Res<()> {
    folders.retain(|f| f.path != path);
    let new = Path::new(&path);
    if folders
        .iter()
        .any(|f| new.starts_with(&f.path) || Path::new(&f.path).starts_with(new))
    {
        return Err(trs!(
            "Ten folder zawiera już udostępniony folder albo jest w nim.",
            "This folder holds a shared one, or is inside it."
        )
        .into());
    }
    if folders.len() >= MAX_FOLDERS {
        return Err(tr!(
            "Najwyżej {MAX_FOLDERS} folderów na host.",
            "At most {MAX_FOLDERS} folders per host."
        ));
    }
    folders.push(Folder { path, write });
    Ok(())
}

fn at(folders: &[Folder], index: usize) -> Res<()> {
    if index < folders.len() {
        Ok(())
    } else {
        Err(trs!("Nie ma takiego folderu.", "There is no such folder.").into())
    }
}

#[tauri::command]
pub fn rdp_folders(store: State<'_, Store>, host: Uuid) -> Res<Vec<FolderView>> {
    store.require_unlocked()?;
    Ok(views(&Config::load(&store.data).folders(host)))
}

/// Asks for a folder with the system's dialog and adds it; cancelled: the list as it is.
#[tauri::command]
pub async fn rdp_folder_add<R: Runtime>(
    app: AppHandle<R>,
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    host: Uuid,
    write: bool,
) -> Res<Vec<FolderView>> {
    store.require_unlocked()?;
    let Some(dir) = crate::file::pick(&app, true).await else {
        return rdp_folders(store, host);
    };
    let real = check(&store, &dir)?;
    let path = real.to_string_lossy().into_owned();
    // Unlocked again in there: the lock may have come while the dialog was open.
    change(&store, &sessions, host, |folders| add(folders, path, write))
}

#[tauri::command]
pub fn rdp_folder_set(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    host: Uuid,
    index: usize,
    write: bool,
) -> Res<Vec<FolderView>> {
    change(&store, &sessions, host, |folders| {
        at(folders, index)?;
        folders[index].write = write;
        Ok(())
    })
}

#[tauri::command]
pub fn rdp_folder_remove(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    host: Uuid,
    index: usize,
) -> Res<Vec<FolderView>> {
    change(&store, &sessions, host, |folders| {
        at(folders, index)?;
        folders.remove(index);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(path: &str, write: bool) -> Folder {
        Folder {
            path: path.into(),
            write,
        }
    }

    #[test]
    fn drive_names_are_clean_and_unique() {
        let named = named(&[
            folder("/a/Docs", false),
            folder("/b/docs", true),
            folder("/b/x:y?", false),
            folder("/", false),
        ]);
        let names: Vec<&str> = named.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Docs", "docs 2", "xy", "folder"]);
    }

    #[test]
    fn no_shared_folder_holds_another() {
        let mut folders = vec![folder("/a/b", false)];
        for path in ["/a", "/a/b/c"] {
            assert!(add(&mut folders, path.into(), true).is_err(), "{path}");
        }
        add(&mut folders, "/a/bc".into(), true).unwrap();
        add(&mut folders, "/a/b".into(), true).unwrap();
        assert_eq!(folders.len(), 2);
        assert!(folders.iter().all(|f| f.write));
    }

    #[test]
    fn home_the_drive_and_the_programs_folders_are_not_shared() {
        // Not `tempdir()`: its folders are hidden by name, and on Windows the temp folder is in
        // AppData. Above the test program's own folder, which is refused.
        let exe = std::env::current_exe().unwrap();
        let dir = tempfile::Builder::new()
            .prefix("share-test")
            .tempdir_in(exe.parent().unwrap().parent().unwrap())
            .unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("sub")).unwrap();
        let ok = dir.path().join("ok");
        std::fs::create_dir(&ok).unwrap();
        let store = Store::new(data.clone());
        assert_eq!(check(&store, &ok).unwrap(), ok.canonicalize().unwrap());
        let program = std::env::current_exe().unwrap();
        let home = std::env::home_dir().unwrap();
        let mut refused = vec![
            dir.path().to_path_buf(),
            data.clone(),
            data.join("sub"),
            dir.path().join("missing"),
            program.parent().unwrap().to_path_buf(),
            home.clone(),
            home.parent().unwrap().to_path_buf(),
        ];
        refused.push(home.ancestors().last().unwrap().to_path_buf());
        for path in refused {
            assert!(check(&store, &path).is_err(), "{}", path.display());
        }
    }
}
