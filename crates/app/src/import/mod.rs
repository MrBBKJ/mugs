//! Importing hosts from other programs: OpenSSH's `~/.ssh/config` and mRemoteNG's
//! `confCons.xml`. The file is picked and read here and parsed as untrusted input (size, count
//! and value limits; anything odd is skipped and listed with the reason). The preview gets
//! names, addresses, protocol, port, user, the jump host and "has a password / notes", never
//! a password or the notes themselves. Nothing is kept between the preview and the
//! import: the import reads the file again and refuses when it changed in between, so the
//! preview's row numbers (which hosts the user picked) mean the same hosts at the import.

mod mremoteng;
mod ssh_config;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use model::{Document, Kind, Node, Protocol, Secret, Settings};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Runtime, State};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::store::Store;

type Res<T> = Result<T, String>;

/// Hosts and folders taken from one file.
pub const MAX_ITEMS: usize = 5000;
/// Folder levels inside the import folder (the tree allows 24 in all).
pub(crate) const MAX_LEVELS: usize = 16;
/// Preview rows sent to the UI.
const MAX_ROWS: usize = 2000;

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    SshConfig,
    Mremoteng,
}

pub(crate) struct Item {
    pub name: String,
    pub notes: String,
    pub kind: ItemKind,
}

pub(crate) enum ItemKind {
    Folder(Vec<Item>),
    Host(Box<Host>),
}

#[derive(Default)]
pub(crate) struct Host {
    pub address: String,
    pub protocol: Option<Protocol>,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub password: Option<Zeroizing<String>>,
    pub ssh_key: Option<String>,
    pub jump: Option<Jump>,
}

/// A bastion named in the file (only hosts of the same file can be one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Jump {
    /// `ProxyJump none`: directly, even when the defaults name a bastion.
    Direct,
    /// Another host of this import, by its name.
    Via(String),
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub(crate) struct Skipped {
    pub name: String,
    pub why: String,
}

/// What became of the passwords in the file.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Passwords {
    /// The file has none (OpenSSH config).
    None,
    Read,
    /// Encrypted with a password other than mRemoteNG's default: ask for it.
    NeedPassword,
    WrongPassword,
    /// An encryption this program cannot read: hosts come without passwords.
    Unsupported,
}

pub(crate) struct Parsed {
    pub items: Vec<Item>,
    pub skipped: Vec<Skipped>,
    pub passwords: Passwords,
}

impl Parsed {
    pub fn skip(&mut self, name: &str, why: impl Into<String>) {
        skip_into(&mut self.skipped, name, why);
    }
}

/// Notes what was left out and why (the list for the UI is capped).
pub(crate) fn skip_into(list: &mut Vec<Skipped>, name: &str, why: impl Into<String>) {
    if list.len() < MAX_ROWS {
        // Reasons quote values from the file: cut like names, so they stay small.
        list.push(Skipped {
            name: shown(name),
            why: shown(&why.into()),
        });
    }
}

/// A name for the tree from the file: hidden characters out, trimmed, at most 200 characters.
pub(crate) fn clean_name(name: &str) -> Option<String> {
    let name: String = name
        .chars()
        .filter(|&c| !model::hidden_char(c))
        .take(200)
        .collect();
    let name = name.trim().to_string();
    model::check_name(&name).ok().map(str::to_string)
}

/// For lists in the UI: no hidden characters, short.
fn shown(s: &str) -> String {
    s.chars()
        .filter(|&c| !model::hidden_char(c))
        .take(120)
        .collect()
}

/// A user name from the file, or why it is left out.
pub(crate) fn clean_user(user: &str) -> Result<Option<String>, &'static str> {
    let user = user.trim();
    if user.is_empty() {
        return Ok(None);
    }
    if user.chars().count() > model::MAX_USERNAME_CHARS || user.chars().any(char::is_control) {
        return Err(trs!(
            "nazwa użytkownika za długa albo ze znakami sterującymi",
            "user name too long or with control characters"
        ));
    }
    Ok(Some(user.to_string()))
}

/// The file picked in [`import_pick`]: the page only says whether to use it, it never names
/// a path (a page could otherwise make the program read any file).
static PICKED: std::sync::Mutex<Option<(Source, PathBuf)>> = std::sync::Mutex::new(None);

/// Tests that pick a file share [`PICKED`]; one at a time.
#[cfg(test)]
pub(crate) static PICK_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn pick_for_test(source: Source, path: PathBuf) {
    *PICKED.lock().unwrap() = Some((source, path));
}

/// `picked`: the file from [`import_pick`]; otherwise OpenSSH's own `~/.ssh/config`.
fn read(source: Source, picked: bool) -> Res<(Vec<u8>, String)> {
    let chosen = PICKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .filter(|(s, _)| *s == source)
        .map(|(_, p)| p);
    let path = match (picked, chosen, source) {
        (true, Some(p), _) => p,
        (true, None, _) => {
            return Err(trs!("Wybierz plik jeszcze raz.", "Choose the file again.").into());
        }
        (false, _, Source::SshConfig) => std::env::home_dir()
            .ok_or(trs!(
                "Nie wiem, gdzie jest katalog domowy.",
                "The home folder is unknown."
            ))?
            .join(".ssh")
            .join("config"),
        (false, _, Source::Mremoteng) => {
            return Err(trs!("Wybierz plik mRemoteNG.", "Choose an mRemoteNG file.").into());
        }
    };
    // The user's own file (picked, or their ~/.ssh/config): a link to it is fine; the type is
    // checked on the opened descriptor (no FIFO or device), and no more than the limit is read.
    let cannot = |e: std::io::Error| {
        tr!(
            "Nie udało się odczytać pliku {}: {e}",
            "Could not read the file {}: {e}",
            path.display()
        )
    };
    let mut bytes = Vec::new();
    {
        use std::io::Read as _;
        vault::open_file(&path)
            .map_err(cannot)?
            .take(vault::MAX_FILE_LEN + 1)
            .read_to_end(&mut bytes)
            .map_err(cannot)?;
    }
    if bytes.len() as u64 > vault::MAX_FILE_LEN {
        return Err(trs!(
            "Plik jest za duży (najwyżej 32 MB).",
            "The file is too large (at most 32 MB)."
        )
        .into());
    }
    let hash = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((bytes, hash))
}

fn parse(source: Source, bytes: &[u8], password: Option<&str>) -> Res<Parsed> {
    match source {
        Source::SshConfig => {
            let text = std::str::from_utf8(bytes).map_err(|_| {
                trs!("Plik nie jest w UTF-8.", "The file is not in UTF-8.").to_string()
            })?;
            Ok(ssh_config::parse(text))
        }
        Source::Mremoteng => mremoteng::parse(bytes, password),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    depth: usize,
    name: String,
    folder: bool,
    address: Option<String>,
    protocol: Option<Protocol>,
    port: Option<u16>,
    user: Option<String>,
    has_password: bool,
    has_notes: bool,
    via: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// Of the file as read; the import refuses another one.
    hash: String,
    rows: Vec<Row>,
    /// More rows than shown.
    more: bool,
    hosts: usize,
    folders: usize,
    skipped: Vec<Skipped>,
    passwords: Passwords,
}

fn rows(items: &[Item], depth: usize, out: &mut Vec<Row>, more: &mut bool) {
    for i in items {
        if out.len() >= MAX_ROWS {
            *more = true;
            return;
        }
        match &i.kind {
            ItemKind::Folder(children) => {
                out.push(Row {
                    depth,
                    name: i.name.clone(),
                    folder: true,
                    address: None,
                    protocol: None,
                    port: None,
                    user: None,
                    has_password: false,
                    has_notes: !i.notes.is_empty(),
                    via: None,
                });
                rows(children, depth + 1, out, more);
            }
            ItemKind::Host(h) => out.push(Row {
                depth,
                name: i.name.clone(),
                folder: false,
                address: Some(h.address.clone()),
                protocol: h.protocol,
                port: h.port,
                user: h.user.clone(),
                has_password: h.password.is_some(),
                has_notes: !i.notes.is_empty(),
                via: match &h.jump {
                    Some(Jump::Via(v)) => Some(v.clone()),
                    Some(Jump::Direct) => Some(trs!("bezpośrednio", "direct").into()),
                    None => None,
                },
            }),
        }
    }
}

fn count(items: &[Item]) -> (usize, usize) {
    items.iter().fold((0, 0), |(h, f), i| match &i.kind {
        ItemKind::Folder(c) => {
            let (ch, cf) = count(c);
            (h + ch, f + 1 + cf)
        }
        ItemKind::Host(_) => (h + 1, f),
    })
}

/// What the file holds (no passwords; only whether a host has one).
#[tauri::command(async)]
pub fn import_preview(
    store: State<'_, Store>,
    source: Source,
    picked: bool,
    password: Option<String>,
) -> Res<Preview> {
    let password = password.map(Zeroizing::new);
    store.with_open(|_| Ok(()))?;
    let (bytes, hash) = read(source, picked)?;
    let parsed = parse(source, &bytes, password.as_deref().map(String::as_str))?;
    let (mut out, mut more) = (Vec::new(), false);
    rows(&parsed.items, 0, &mut out, &mut more);
    let (hosts, folders) = count(&parsed.items);
    Ok(Preview {
        hash,
        rows: out,
        more,
        hosts,
        folders,
        skipped: parsed.skipped,
        passwords: parsed.passwords,
    })
}

/// The imported items as tree nodes with new ids, bastions resolved by name.
pub(crate) fn to_nodes(items: Vec<Item>, with_passwords: bool) -> Vec<Node> {
    fn build(
        items: Vec<Item>,
        with_passwords: bool,
        names: &mut HashMap<String, Uuid>,
        jumps: &mut Vec<(Uuid, Jump)>,
    ) -> Vec<Node> {
        let mut out = Vec::with_capacity(items.len());
        for i in items {
            let mut node = match i.kind {
                ItemKind::Folder(children) => {
                    let mut f = Node::folder(&i.name);
                    if let Kind::Folder { children: c } = &mut f.kind {
                        *c = build(children, with_passwords, names, jumps);
                    }
                    f
                }
                ItemKind::Host(h) => {
                    let mut n = Node::host(&i.name, &h.address);
                    n.settings = Settings {
                        // Every host has its protocol (schema 7); the defaults have none.
                        protocol: h.protocol.or(Some(Protocol::Ssh)),
                        port: h.port,
                        username: h.user,
                        password: h
                            .password
                            .filter(|_| with_passwords)
                            .map(|p| Secret::new(p.to_string())),
                        ssh_key: h.ssh_key,
                        ..Settings::default()
                    };
                    names.entry(i.name.clone()).or_insert(n.id);
                    if let Some(j) = h.jump {
                        jumps.push((n.id, j));
                    }
                    n
                }
            };
            node.notes = i.notes;
            out.push(node);
        }
        out
    }
    let mut names = HashMap::new();
    let mut jumps = Vec::new();
    let mut nodes = build(items, with_passwords, &mut names, &mut jumps);
    let mut doc = Document::new();
    doc.nodes = std::mem::take(&mut nodes);
    for (id, jump) in jumps {
        let target = match jump {
            Jump::Direct => Some(model::NO_JUMP),
            Jump::Via(name) => names.get(&name).copied().filter(|t| *t != id),
        };
        if let Ok(s) = doc.settings_mut(Some(id)) {
            s.jump = target;
        }
    }
    doc.nodes
}

/// Keeps the hosts at the preview rows `keep` (numbered as [`rows`] numbers them, folders
/// included) and the folders on their way. Bastions were resolved against the whole file
/// first; a host whose bastion is left out gets none set (it then connects as a host without
/// `ProxyJump` would: directly or through the defaults' bastion).
fn select(nodes: Vec<Node>, keep: &[usize]) -> Res<Vec<Node>> {
    fn walk(
        nodes: Vec<Node>,
        keep: &HashSet<usize>,
        row: &mut usize,
        kept: &mut HashSet<Uuid>,
    ) -> Vec<Node> {
        let mut out = Vec::new();
        for mut n in nodes {
            let at = *row;
            *row += 1;
            match &mut n.kind {
                Kind::Folder { children } => {
                    *children = walk(std::mem::take(children), keep, row, kept);
                    if !children.is_empty() {
                        out.push(n);
                    }
                }
                // Rows past the preview's limit were never shown, so cannot have been picked.
                Kind::Host { .. } if at < MAX_ROWS && keep.contains(&at) => {
                    kept.insert(n.id);
                    out.push(n);
                }
                Kind::Host { .. } => {}
            }
        }
        out
    }
    fn unjump(nodes: &mut [Node], kept: &HashSet<Uuid>) {
        for n in nodes {
            if n.settings
                .jump
                .is_some_and(|j| j != model::NO_JUMP && !kept.contains(&j))
            {
                n.settings.jump = None;
            }
            if let Kind::Folder { children } = &mut n.kind {
                unjump(children, kept);
            }
        }
    }
    let keep: HashSet<usize> = keep.iter().copied().collect();
    if keep.is_empty() {
        return Err(trs!(
            "Zaznacz co najmniej jeden host.",
            "Select at least one host."
        )
        .into());
    }
    let mut kept = HashSet::new();
    let mut nodes = walk(nodes, &keep, &mut 0, &mut kept);
    if kept.len() != keep.len() {
        return Err(trs!(
            "Zaznaczenie nie pasuje do pliku. Wczytaj go jeszcze raz.",
            "The selection does not match the file. Load it again."
        )
        .into());
    }
    unjump(&mut nodes, &kept);
    Ok(nodes)
}

/// Imports the file into a new top-level folder `folder`, or into the existing folder
/// `parent` (exactly one of the two); returns the folder's id. `hash` is the preview's: a
/// file changed since is refused (the user saw something else). `selected`: the preview's
/// row numbers of the hosts to import; `None` imports everything (also rows past the preview).
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)] // flat arguments are what the frontend sends
pub fn import_apply(
    store: State<'_, Store>,
    source: Source,
    picked: bool,
    password: Option<String>,
    hash: String,
    with_passwords: bool,
    folder: Option<String>,
    parent: Option<Uuid>,
    selected: Option<Vec<usize>>,
) -> Res<Uuid> {
    let password = password.map(Zeroizing::new);
    if folder.is_some() == parent.is_some() {
        return Err(trs!(
            "Wybierz istniejący folder albo podaj nazwę nowego.",
            "Choose an existing folder or give a name for a new one."
        )
        .into());
    }
    let (bytes, now) = read(source, picked)?;
    if now != hash {
        return Err(trs!(
            "Plik zmienił się od podglądu. Wczytaj go jeszcze raz.",
            "The file changed since the preview. Load it again."
        )
        .into());
    }
    let parsed = parse(source, &bytes, password.as_deref().map(String::as_str))?;
    if parsed.items.is_empty() {
        return Err(trs!(
            "W pliku nie ma niczego do zaimportowania.",
            "There is nothing to import in the file."
        )
        .into());
    }
    let mut nodes = to_nodes(parsed.items, with_passwords);
    if let Some(keep) = selected {
        nodes = select(nodes, &keep)?;
    }
    let tree = crate::store::tree_error;
    match parent {
        None => {
            let name = clean_name(folder.as_deref().unwrap_or("")).ok_or(trs!(
                "Nazwa folderu jest pusta albo za długa.",
                "The folder name is empty or too long."
            ))?;
            let mut top = Node::folder(&name);
            if let Kind::Folder { children } = &mut top.kind {
                *children = nodes;
            }
            let id = top.id;
            store.change_with(|doc| doc.add(None, top).map_err(tree))?;
            Ok(id)
        }
        // One change: a folder too deep for the last item saves none of them.
        Some(p) => store.change_with(|doc| {
            nodes
                .into_iter()
                .try_for_each(|n| doc.add(Some(p), n))
                .map_err(tree)?;
            Ok(p)
        }),
    }
}

/// The file to import from, picked in the system's window (never typed into the page).
#[tauri::command]
pub async fn import_pick<R: Runtime>(app: AppHandle<R>, source: Source) -> Option<String> {
    use tauri_plugin_dialog::DialogExt as _;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut dialog = app.dialog().file();
    dialog = match source {
        Source::SshConfig => {
            let dir = std::env::home_dir().map(|h| h.join(".ssh"));
            let d = dialog.set_title(trs!(
                "Plik konfiguracji OpenSSH",
                "OpenSSH configuration file"
            ));
            match dir.filter(|d| d.is_dir()) {
                Some(d2) => d.set_directory(d2),
                None => d,
            }
        }
        Source::Mremoteng => dialog
            .set_title(trs!(
                "Plik połączeń mRemoteNG (confCons.xml)",
                "mRemoteNG connections file (confCons.xml)"
            ))
            .add_filter("mRemoteNG", &["xml"]),
    };
    dialog.pick_file(move |p| {
        let _ = tx.send(p);
    });
    let path = rx.await.ok().flatten().and_then(|p| p.into_path().ok())?;
    let shown = path.display().to_string();
    *PICKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((source, path));
    Some(shown)
}
