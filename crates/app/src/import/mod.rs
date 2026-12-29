//! Importing hosts from other programs: OpenSSH's `~/.ssh/config`, mRemoteNG's
//! `confCons.xml`, PuTTY's sessions and RDCMan's `.rdg`. The file is picked and read here and parsed as untrusted input (size, count
//! and value limits; anything odd is skipped and listed with the reason). The preview gets
//! names, addresses, protocol, port, user, the jump host and "has a password / notes", never
//! a password or the notes themselves. Mugs' own export file ([`crate::export`]) comes in the
//! same way. Nothing is kept between the preview and the
//! import: the import reads the file again and refuses when it changed in between, so the
//! preview's row numbers (which hosts the user picked) mean the same hosts at the import.

mod mremoteng;
mod putty;
mod rdcman;
pub(crate) mod ssh_config;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use model::{Document, Kind, Node, Protocol, Secret, Settings};
use serde::{Deserialize, Serialize};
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
    Mugs,
    Putty,
    Rdcman,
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
    /// SSH port forwarding rules ([`model::parse_forwards`]).
    pub forwards: Option<String>,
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

fn bad_name() -> &'static str {
    trs!(
        "nazwa nie nadaje się do drzewa",
        "the name cannot be used in the tree"
    )
}

fn bad_address(address: &str) -> String {
    tr!(
        "niepoprawny albo pusty adres „{address}”",
        "invalid or empty address “{address}”"
    )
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
    if user.chars().count() > model::MAX_USERNAME_CHARS || user.chars().any(model::invisible_char) {
        return Err(trs!(
            "nazwa użytkownika za długa albo ze znakami sterującymi lub niewidocznymi",
            "user name too long or with control or invisible characters"
        ));
    }
    Ok(Some(user.to_string()))
}

/// Attributes of one XML element at most; the programs imported from write about a hundred.
const MAX_ATTRIBUTES: usize = 2000;

/// The XML parser compares each attribute of an element with all the earlier ones: a file
/// with huge elements would keep it busy for minutes. An attribute value cannot hold `<`, so
/// a tag never spans two of these pieces.
pub(crate) fn crowded_xml(text: &str) -> bool {
    text.split('<').any(|piece| {
        piece
            .split('=')
            .skip(1)
            .filter(|after| after.trim_start().starts_with(['"', '\'']))
            .count()
            > MAX_ATTRIBUTES
    })
}

/// The file picked in [`import_pick`]: the page only says whether to use it, it never names
/// a path (a page could otherwise make the program read any file).
/// It serves only the session it was picked in ([`Store::session`]).
static PICKED: std::sync::Mutex<Option<(Source, PathBuf, u64)>> = std::sync::Mutex::new(None);

fn picked_file() -> std::sync::MutexGuard<'static, Option<(Source, PathBuf, u64)>> {
    PICKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// At a lock, and once an import used it.
pub(crate) fn forget_picked() {
    // Tests run many stores at once and share the static: only its users may empty it.
    #[cfg(not(test))]
    picked_file().take();
}

/// Tests that pick a file share [`PICKED`]; one at a time.
#[cfg(test)]
pub(crate) static PICK_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn pick_for_test(source: Source, path: PathBuf) {
    *picked_file() = Some((source, path, 0));
}

/// `picked`: the file from [`import_pick`]; otherwise OpenSSH's own `~/.ssh/config` or
/// PuTTY's `~/.putty/sessions`.
fn read(source: Source, picked: bool, session: u64) -> Res<(Vec<u8>, String)> {
    let chosen = picked_file()
        .clone()
        .filter(|(s, _, at)| *s == source && *at == session)
        .map(|(_, p, _)| p);
    let home = || {
        std::env::home_dir().ok_or(trs!(
            "Nie wiem, gdzie jest katalog domowy.",
            "The home folder is unknown."
        ))
    };
    let path = match (picked, chosen, source) {
        (true, Some(p), _) => p,
        (true, None, _) => {
            return Err(trs!("Wybierz plik jeszcze raz.", "Choose the file again.").into());
        }
        (false, _, Source::SshConfig) => home()?.join(".ssh").join("config"),
        (false, _, Source::Putty) => home()?.join(".putty").join("sessions"),
        (false, _, Source::Rdcman) => {
            return Err(trs!("Wybierz plik RDCMan.", "Choose an RDCMan file.").into());
        }
        (false, _, Source::Mremoteng) => {
            return Err(trs!("Wybierz plik mRemoteNG.", "Choose an mRemoteNG file.").into());
        }
        (false, _, Source::Mugs) => {
            return Err(trs!("Wybierz plik eksportu.", "Choose an export file.").into());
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
    if source == Source::Putty && !picked {
        bytes = putty::read_dir(&path)?;
    } else {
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
    // Of this session too: a preview made in another one does not pass.
    let digest = crate::approvals::hex(&bytes);
    let hash = format!("{session}-{digest}");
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
        Source::Putty => putty::parse(bytes),
        Source::Rdcman => rdcman::parse(bytes),
        Source::Mugs => unreachable!("an export file does not go through `Item`"),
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
    /// A host or folder of this name is here already.
    exists: bool,
}

/// A key map or saved command of an export file.
#[derive(Serialize)]
pub struct Named {
    name: String,
    exists: bool,
}

/// A saved command of an export file, its text made safe to show.
#[derive(Serialize)]
pub struct Command {
    name: String,
    exists: bool,
    text: String,
    enter: bool,
}

/// What an export file holds beside the tree.
#[derive(Serialize)]
pub struct Extras {
    keymaps: Vec<Named>,
    snippets: Vec<Command>,
    /// Taking the file's defaults would change something here.
    defaults: bool,
    /// Taking the file's program settings (and add-ons) would change something here.
    program: bool,
    /// The add-ons of the file; `exists`: installed here already.
    addons: Vec<Named>,
    changes: Vec<crate::export::Change>,
    /// The page's own settings, for it to apply.
    ui: std::collections::BTreeMap<String, String>,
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
    /// Only for an export file read with the right password.
    mugs: Option<Extras>,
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
                    exists: false,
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
                exists: false,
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

/// Rows of an export file's tree, numbered as [`select`] numbers them.
fn node_rows(
    nodes: &[Node],
    depth: usize,
    names: &HashMap<Uuid, String>,
    out: &mut Vec<Row>,
    more: &mut bool,
) {
    for n in nodes {
        if out.len() >= MAX_ROWS {
            *more = true;
            return;
        }
        let s = &n.settings;
        let address = match &n.kind {
            Kind::Host { address } => Some(address.clone()),
            Kind::Folder { .. } => None,
        };
        out.push(Row {
            depth,
            name: shown(&n.name),
            folder: address.is_none(),
            address: address.as_deref().map(shown),
            protocol: s.protocol,
            port: s.port,
            user: s.username.as_deref().map(shown),
            has_password: s.password.is_some(),
            has_notes: !n.notes.is_empty(),
            via: s.jump.and_then(|j| {
                if j == model::NO_JUMP {
                    Some(trs!("bezpośrednio", "direct").into())
                } else {
                    names.get(&j).map(|n| shown(n))
                }
            }),
            exists: false,
        });
        node_rows(n.children(), depth + 1, names, out, more);
    }
}

fn each_node<'a>(nodes: &'a [Node], f: &mut impl FnMut(&'a Node)) {
    for n in nodes {
        f(n);
        each_node(n.children(), f);
    }
}

fn mugs_preview(
    store: &Store,
    session: u64,
    bytes: &[u8],
    hash: String,
    password: Option<&str>,
) -> Res<Preview> {
    let mut preview = Preview {
        hash,
        rows: Vec::new(),
        more: false,
        hosts: 0,
        folders: 0,
        skipped: Vec::new(),
        passwords: Passwords::NeedPassword,
        mugs: None,
    };
    let Some(password) = password else {
        return Ok(preview);
    };
    let Some(bundle) = crate::export::open(bytes, password)? else {
        preview.passwords = Passwords::WrongPassword;
        return Ok(preview);
    };
    let doc = &bundle.document;
    let mut names = HashMap::new();
    each_node(&doc.nodes, &mut |n| {
        names.insert(n.id, n.name.clone());
        match n.kind {
            Kind::Folder { .. } => preview.folders += 1,
            Kind::Host { .. } => preview.hosts += 1,
        }
    });
    node_rows(&doc.nodes, 0, &names, &mut preview.rows, &mut preview.more);
    store.with_open(|o| {
        if store.session_now() != session {
            return Err(trs!("Wybierz plik jeszcze raz.", "Choose the file again.").into());
        }
        let mut here = HashSet::new();
        each_node(&o.doc.nodes, &mut |n| {
            here.insert(shown(&n.name));
        });
        for r in &mut preview.rows {
            r.exists = here.contains(&r.name);
        }
        let named = |name: &str, exists: bool| Named {
            name: shown(name),
            exists,
        };
        let changes = bundle.changes(&o.doc, &store.data);
        // An unreadable list here: importing says so.
        let installed = crate::addons::export(&store.data).unwrap_or_default();
        let addons: Vec<Named> = bundle
            .addons
            .iter()
            .map(|a| {
                let here = installed
                    .iter()
                    .any(|i| i.source.eq_ignore_ascii_case(&a.source));
                named(&a.source, here)
            })
            .collect();
        preview.mugs = Some(Extras {
            keymaps: doc
                .keymaps
                .iter()
                .map(|m| named(&m.name, o.doc.keymaps.iter().any(|h| h.name == m.name)))
                .collect(),
            snippets: doc
                .snippets
                .iter()
                .map(|s| Command {
                    name: shown(&s.name),
                    exists: o.doc.snippets.iter().any(|h| h.name == s.name),
                    // Line by line: new lines stay, anything else unseen is written out.
                    text: s
                        .text
                        .split('\n')
                        .map(crate::approvals::shown)
                        .collect::<Vec<_>>()
                        .join("\n"),
                    enter: s.enter,
                })
                .collect(),
            defaults: changes.iter().any(|c| c.section != "program"),
            program: changes.iter().any(|c| c.section == "program")
                || addons.iter().any(|a| !a.exists),
            addons,
            changes,
            ui: bundle.ui.clone(),
        });
        Ok(())
    })?;
    preview.passwords = Passwords::Read;
    Ok(preview)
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
    let session = store.session()?;
    let (bytes, hash) = read(source, picked, session)?;
    if source == Source::Mugs {
        let password = password.as_deref().map(String::as_str);
        return mugs_preview(&store, session, &bytes, hash, password);
    }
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
        mugs: None,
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
                        ssh_forwards: h.forwards,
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
/// `parent` (exactly one of the two; an export file may have neither: the top level);
/// returns the folder's id. `hash` is the preview's: a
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
    take: Option<crate::export::Take>,
) -> Res<Option<Uuid>> {
    let password = password.map(Zeroizing::new);
    let session = store.session()?;
    let mugs = source == Source::Mugs;
    if (folder.is_some() == parent.is_some()) && !(mugs && folder.is_none()) {
        return Err(trs!(
            "Wybierz istniejący folder albo podaj nazwę nowego.",
            "Choose an existing folder or give a name for a new one."
        )
        .into());
    }
    let (bytes, now) = read(source, picked, session)?;
    if now != hash {
        return Err(trs!(
            "Plik zmienił się od podglądu. Wczytaj go jeszcze raz.",
            "The file changed since the preview. Load it again."
        )
        .into());
    }
    // The open file must still be the one the preview was made with, checked with the lock held.
    let same = || {
        if store.session_now() == session {
            Ok(())
        } else {
            Err(trs!("Wybierz plik jeszcze raz.", "Choose the file again.").to_string())
        }
    };
    if mugs {
        let password = password.as_deref().map(String::as_str).unwrap_or_default();
        let bundle = crate::export::open(&bytes, password)?.ok_or(trs!(
            "Nieprawidłowe hasło pliku.",
            "Wrong password of the file."
        ))?;
        let take = take.unwrap_or_default();
        let program = bundle.take_program(take);
        let id = store.change_with(|doc| {
            same()?;
            let pick = |nodes: Vec<Node>| match &selected {
                None => Ok(nodes),
                // Everything unticked: only the maps, commands and settings.
                Some(keep) if keep.is_empty() => Ok(Vec::new()),
                Some(keep) => select(nodes, keep),
            };
            crate::export::add(doc, bundle, take, pick, folder.as_deref(), parent)
        })?;
        // Forms loaded before the import hold old defaults.
        store.replaced();
        forget_picked();
        // Only once the hosts file is written: a refused or failed import changes no setting.
        if let Some(program) = program {
            program(&store).map_err(|e| {
                tr!(
                    "Zaimportowano, ale ustawień programu nie zapisano: {e}",
                    "Imported, but the program settings were not saved: {e}"
                )
            })?;
        }
        return Ok(id);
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
            store.change_with(|doc| {
                same()?;
                doc.add(None, top).map_err(tree)
            })?;
            forget_picked();
            Ok(Some(id))
        }
        // One change: a folder too deep for the last item saves none of them.
        Some(p) => {
            store.change_with(|doc| {
                same()?;
                nodes
                    .into_iter()
                    .try_for_each(|n| doc.add(Some(p), n))
                    .map_err(tree)
            })?;
            forget_picked();
            Ok(Some(p))
        }
    }
}

/// The file to import from, picked in the system's window (never typed into the page).
#[tauri::command]
pub async fn import_pick<R: Runtime>(
    app: AppHandle<R>,
    store: State<'_, Store>,
    source: Source,
) -> Res<Option<String>> {
    use tauri_plugin_dialog::DialogExt as _;
    // No file window behind the lock screen.
    let session = store.session()?;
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
        Source::Putty => dialog
            .set_title(trs!(
                "Eksport rejestru z sesjami PuTTY (.reg)",
                "Registry export with PuTTY sessions (.reg)"
            ))
            .add_filter("PuTTY", &["reg"]),
        Source::Rdcman => dialog
            .set_title(trs!("Plik RDCMan (.rdg)", "RDCMan file (.rdg)"))
            .add_filter("RDCMan", &["rdg"]),
        Source::Mugs => dialog
            .set_title(trs!("Plik eksportu Mugs", "Mugs export file"))
            .add_filter("Mugs", &["mugs"]),
    };
    dialog.pick_file(move |p| {
        let _ = tx.send(p);
    });
    let Some(path) = rx.await.ok().flatten().and_then(|p| p.into_path().ok()) else {
        return Ok(None);
    };
    // Locked while the window was open: the choice is dropped.
    if store.session()? != session {
        return Ok(None);
    }
    let shown = path.display().to_string();
    *picked_file() = Some((source, path, session));
    Ok(Some(shown))
}
