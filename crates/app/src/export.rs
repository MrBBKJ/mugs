//! Mugs' own export file: hosts, folders, passwords, defaults, key maps, saved commands and the
//! settings that make sense on another computer, sealed like the hosts file ([`vault`]) under
//! its own password. Never in it: approvals, YubiKey entries, remembered server keys, this
//! computer's folders, key files. Importing adds beside what is there, under new ids, so no
//! approval given here ever applies to what came in (the key map ids too). The user picks what
//! goes in ([`Pick`]); the file says what it was written without.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::Ordering;

use model::{Document, KeyMap, KeyMapDef, Kind, NO_JUMP, Node, Settings, Snippet};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Runtime, State};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::file::Config;
use crate::store::Store;

type Res<T> = Result<T, String>;

/// Of the export file itself; the document inside has its own schema number. 2: written without
/// the defaults or the program settings; a program that knows only 1 would put empty defaults
/// over its own, so it must refuse such a file as newer. A full file stays 1.
const FORMAT: u32 = 2;

/// The page's own settings (`localStorage`) that travel; checked again by the page.
const UI_KEYS: [&str; 5] = ["theme", "shortcuts", "language", "notify", "terminalPaste"];
const MAX_UI_VALUE: usize = 8 * 1024;

#[derive(Serialize, Deserialize)]
pub(crate) struct Bundle {
    format: u32,
    schema: u32,
    pub document: Document,
    #[serde(default)]
    program: Option<Program>,
    #[serde(default)]
    pub ui: BTreeMap<String, String>,
    /// Which add-ons were installed: where from and which version, never their text, level or
    /// approval. They go with the program settings.
    #[serde(default)]
    pub addons: Vec<crate::addons::Exported>,
    /// The defaults were left out: the empty ones in `document` must replace nothing.
    #[serde(default)]
    no_defaults: bool,
}

/// What goes into the file.
#[derive(Deserialize, Default)]
pub struct Pick {
    /// The chosen hosts and folders (a folder does not bring its contents); `None`: all.
    nodes: Option<Vec<Uuid>>,
    passwords: bool,
    defaults: bool,
    keymaps: bool,
    snippets: bool,
    program: bool,
}

#[cfg(test)]
impl Pick {
    pub(crate) fn all() -> Self {
        Pick {
            nodes: None,
            passwords: true,
            defaults: true,
            keymaps: true,
            snippets: true,
            program: true,
        }
    }
}

/// The settings of `config.json` that mean the same on another computer (no folders).
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Program {
    auto_lock_minutes: u32,
    confirm_quit: bool,
    update_check: bool,
    rdp_files_clipboard: bool,
    rdp_max_file_gb: u32,
    rdp_max_total_gb: u32,
    host_check_minutes: u32,
}

impl Program {
    fn of(c: &Config) -> Self {
        Program {
            auto_lock_minutes: c.auto_lock_minutes,
            confirm_quit: c.confirm_quit,
            update_check: c.update_check,
            rdp_files_clipboard: c.rdp_files_clipboard,
            rdp_max_file_gb: c.rdp_max_file_gb,
            rdp_max_total_gb: c.rdp_max_total_gb,
            host_check_minutes: c.host_check_minutes,
        }
    }

    /// Puts them into `c`; a value this program does not allow leaves the one set there, and
    /// so does one that protects less (auto lock, update check, server files to the clipboard).
    fn merge(&self, c: &mut Config) {
        // 0 is "never": the weakest.
        let strength = |m: u32| if m == 0 { u32::MAX } else { m };
        if crate::file::AUTO_LOCK_CHOICES.contains(&self.auto_lock_minutes)
            && strength(self.auto_lock_minutes) <= strength(c.auto_lock_minutes)
        {
            c.auto_lock_minutes = self.auto_lock_minutes;
        }
        c.confirm_quit |= self.confirm_quit;
        c.update_check |= self.update_check;
        c.rdp_files_clipboard &= self.rdp_files_clipboard;
        let (file, total) = (self.rdp_max_file_gb, self.rdp_max_total_gb);
        if crate::rdp_files::Limits::from_gb(file, total).is_ok() {
            (c.rdp_max_file_gb, c.rdp_max_total_gb) = (file, total);
        }
        // Off here stays off: a file must not start the program talking to its hosts.
        if c.host_check_minutes != 0 && crate::status::CHOICES.contains(&self.host_check_minutes) {
            c.host_check_minutes = self.host_check_minutes;
        }
    }

    fn apply(&self, store: &Store) -> Res<()> {
        let mut c = Config::load(&store.data);
        self.merge(&mut c);
        c.save(&store.data)?;
        store
            .file
            .auto_lock_minutes
            .store(c.auto_lock_minutes, Ordering::Relaxed);
        store.reach.set_minutes(c.host_check_minutes);
        Ok(())
    }
}

fn clean_ui(mut ui: BTreeMap<String, String>) -> BTreeMap<String, String> {
    ui.retain(|k, v| UI_KEYS.contains(&k.as_str()) && v.len() <= MAX_UI_VALUE);
    ui
}

/// The limits of the other imports, on what an export file may hold; also before writing one,
/// so that no file is written that would not be taken back. Checked before anything copies the
/// values from host to host.
fn check_limits(doc: &Document) -> Res<()> {
    fn text(v: &Option<String>, max: usize) -> bool {
        v.as_ref().is_none_or(|v| v.len() <= max)
    }
    fn fits(s: &Settings) -> bool {
        s.username
            .as_ref()
            .is_none_or(|u| u.chars().count() <= model::MAX_USERNAME_CHARS)
            && s.password
                .as_ref()
                .is_none_or(|p| p.expose().chars().count() <= model::MAX_PASSWORD_CHARS)
            && text(&s.encoding, 64)
            && text(&s.ssh_key, 4 * model::MAX_SSH_KEY_PATH)
            && text(&s.ssh_cert, 4 * model::MAX_SSH_KEY_PATH)
            && text(&s.kerberos_realm, model::MAX_KERBEROS_NAME)
            // A name, brackets and a port.
            && text(&s.kerberos_kdc, model::MAX_KERBEROS_NAME + 8)
            && text(&s.kerberos_name, model::MAX_KERBEROS_NAME)
            && text(&s.proxmox_url, model::MAX_PROXMOX_URL)
            && s.proxmox_token
                .as_ref()
                .is_none_or(|t| t.expose().len() <= model::MAX_PROXMOX_TOKEN)
            && text(&s.login_commands, model::MAX_LOGIN_COMMANDS)
            && text(&s.ssh_forwards, model::MAX_FORWARDS_TEXT)
            && text(&s.terminal_type, model::MAX_TERMINAL_TYPE)
            && text(&s.answerback, model::MAX_ANSWERBACK)
            && s.appearance.check().is_ok()
    }
    fn walk(nodes: &[Node], level: usize, count: &mut usize, notes: &mut usize) -> Res<()> {
        for n in nodes {
            *notes += n
                .connection_notes
                .iter()
                .map(|c| c.text.len())
                .sum::<usize>();
            let fit = n.connection_notes.len() <= model::MAX_CONNECTION_NOTES
                && n.connection_notes
                    .iter()
                    .all(|c| c.text.len() <= model::MAX_CONNECTION_NOTE)
                && *notes <= model::MAX_ALL_CONNECTION_NOTES;
            *count += 1;
            if *count > crate::import::MAX_ITEMS {
                return Err(tr!(
                    "Za dużo hostów i folderów (najwyżej {}).",
                    "Too many hosts and folders (at most {}).",
                    crate::import::MAX_ITEMS
                ));
            }
            let address = match &n.kind {
                Kind::Host { address } => address.len() <= 255,
                Kind::Folder { .. } => true,
            };
            if !address || !fit || !fits(&n.settings) {
                let name: String = n
                    .name
                    .chars()
                    .filter(|&c| !model::hidden_char(c))
                    .take(60)
                    .collect();
                return Err(tr!(
                    "Za długa albo niedozwolona wartość: {name}",
                    "A value is too long or not allowed: {name}"
                ));
            }
            if !n.children().is_empty() {
                if level >= crate::import::MAX_LEVELS {
                    return Err(tr!(
                        "Za dużo zagnieżdżonych folderów (najwyżej {}).",
                        "Too many nested folders (at most {}).",
                        crate::import::MAX_LEVELS
                    ));
                }
                walk(n.children(), level + 1, count, notes)?;
            }
        }
        Ok(())
    }
    walk(&doc.nodes, 0, &mut 0, &mut 0)?;
    if !fits(&doc.defaults)
        || !fits(&doc.rdp_defaults)
        || doc
            .keymaps
            .iter()
            .any(|m| m.bindings.len() > model::MAX_BINDINGS)
    {
        return Err(trs!(
            "Za długa albo niedozwolona wartość w ustawieniach domyślnych albo mapach klawiszy.",
            "A value in the default settings or key maps is too long or not allowed."
        )
        .into());
    }
    Ok(())
}

/// The export file's plain contents for the file open now.
pub(crate) fn build(
    store: &Store,
    session: u64,
    ui: BTreeMap<String, String>,
    pick: &Pick,
) -> Res<Zeroizing<Vec<u8>>> {
    let mut document = store.with_open(|o| {
        same_session(store, session)?;
        // Built anew: no history, device name or retired passwords of this file.
        Ok(Document {
            schema: Document::SCHEMA,
            manual_order: true,
            defaults: o.doc.defaults.clone(),
            rdp_defaults: o.doc.rdp_defaults.clone(),
            nodes: o.doc.nodes.clone(),
            keymaps: o.doc.keymaps.clone(),
            snippets: o.doc.snippets.clone(),
            ..Document::default()
        })
    })?;
    cut(&mut document, pick);
    check_limits(&document)?;
    let addons = if pick.program {
        crate::addons::export(&store.data)?
    } else {
        Vec::new()
    };
    // Also before writing, as the limits above: no file that would not be taken back.
    crate::addons::check_exported(&addons).map_err(|()| {
        trs!(
            "Lista dodatków ma nieprawidłowy wpis: usuń go albo wyłącz ustawienia programu.",
            "The list of add-ons has a bad entry: remove it or leave out the program settings."
        )
    })?;
    let bundle = Bundle {
        format: if pick.defaults && pick.program {
            1
        } else {
            FORMAT
        },
        schema: Document::SCHEMA,
        document,
        program: pick
            .program
            .then(|| Program::of(&Config::load(&store.data))),
        // The page's settings are the program's too.
        ui: if pick.program {
            clean_ui(ui)
        } else {
            BTreeMap::new()
        },
        addons,
        no_defaults: !pick.defaults,
    };
    model::to_secret_json(&bundle).map_err(|e| e.to_string())
}

/// Leaves in `doc` only what `pick` asks for, and what that needs to connect as it does here.
fn cut(doc: &mut Document, pick: &Pick) {
    if !pick.defaults {
        // Into every host, before any is left out: the bastions added below need them too.
        let mut nodes = std::mem::take(&mut doc.nodes);
        let none = Document::new();
        keep_defaults(&mut nodes, &none, |g| doc.defaults_of(g));
        doc.nodes = nodes;
        doc.defaults = Settings::default();
        doc.rdp_defaults = Settings::default();
    }
    if let Some(chosen) = &pick.nodes {
        let mut jumps = HashMap::new();
        jumps_of(&doc.nodes, &mut Vec::new(), &mut jumps);
        let mut keep: HashSet<Uuid> = chosen.iter().copied().collect();
        let mut next: Vec<Uuid> = keep.iter().copied().collect();
        follow(&jumps, &mut keep, &mut next);
        // The default bastion only for a host that goes through it.
        if let Some(j) = doc.defaults.jump {
            if inherits_jump(&doc.nodes, &keep) && keep.insert(j) {
                follow(&jumps, &mut keep, &mut vec![j]);
            }
            if !keep.contains(&j) {
                doc.defaults.jump = None;
            }
        }
        doc.nodes = prune(std::mem::take(&mut doc.nodes), &keep);
        scrub(&mut doc.nodes, &chosen.iter().copied().collect());
    }

    let mut kept = HashSet::new();
    let mut maps = HashSet::new();
    let mut used = |s: &Settings| {
        if let Some(KeyMap::Custom(id)) = s.keymap {
            maps.insert(id);
        }
    };
    used(&doc.defaults);
    used(&doc.rdp_defaults);
    each(&mut doc.nodes, &mut |n| {
        kept.insert(n.id);
        used(&n.settings);
    });
    if !pick.keymaps {
        doc.keymaps.retain(|m| maps.contains(&m.id));
    }
    // A Proxmox entry that is not in the file is not brought along.
    each(&mut doc.nodes, &mut |n| {
        n.settings.proxmox_host = n.settings.proxmox_host.filter(|h| kept.contains(h));
    });
    // One for a host that was not chosen would still be in the file.
    if let Some(chosen) = &pick.nodes {
        kept.retain(|id| chosen.contains(id));
    }
    doc.snippets
        .retain(|s| pick.snippets && s.target.is_none_or(|t| kept.contains(&t)));

    // Certificate files stay on this computer, always.
    each(&mut doc.nodes, &mut |n| n.settings.ssh_cert = None);
    doc.defaults.ssh_cert = None;
    doc.rdp_defaults.ssh_cert = None;

    if !pick.passwords {
        // The secrets in the settings.
        each(&mut doc.nodes, &mut |n| {
            (n.settings.password, n.settings.proxmox_token) = (None, None);
        });
        doc.defaults.password = None;
        doc.rdp_defaults.password = None;
    }
}

/// Adds the bastions of `next`, and theirs; each id once, so a loop ends.
fn follow(jumps: &HashMap<Uuid, Vec<Uuid>>, keep: &mut HashSet<Uuid>, next: &mut Vec<Uuid>) {
    while let Some(id) = next.pop() {
        for &j in jumps.get(&id).into_iter().flatten() {
            if keep.insert(j) {
                next.push(j);
            }
        }
    }
}

/// Whether a kept SSH or Telnet host takes the defaults' bastion.
fn inherits_jump(nodes: &[Node], keep: &HashSet<Uuid>) -> bool {
    nodes.iter().any(|n| {
        n.settings.jump.is_none()
            && match &n.kind {
                Kind::Folder { children } => inherits_jump(children, keep),
                Kind::Host { .. } => {
                    keep.contains(&n.id) && n.settings.protocol != Some(model::Protocol::Rdp)
                }
            }
    })
}

/// Takes what the user did not tick off the nodes that came only as a way to a chosen one. A
/// chosen node's folders keep what it inherits, not their notes. Returns whether anything chosen is in `nodes`.
fn scrub(nodes: &mut [Node], chosen: &HashSet<Uuid>) -> bool {
    let mut any = false;
    for n in nodes {
        let below = match &mut n.kind {
            Kind::Folder { children } => scrub(children, chosen),
            Kind::Host { .. } => false,
        };
        if chosen.contains(&n.id) {
            any = true;
            continue;
        }
        n.notes.clear();
        n.connection_notes.clear();
        if below {
            any = true;
            continue;
        }
        n.settings.ssh_forwards = None;
        n.settings.password = None;
        n.settings.proxmox_token = None;
        n.settings.proxmox_url = None;
        n.settings.login_commands = None;
        n.settings.answerback = None;
        // Its keys may send text; not needed to connect through it.
        n.settings.keymap = None;
    }
    any
}

/// For each node: its own bastion and its folders'.
fn jumps_of(nodes: &[Node], above: &mut Vec<Uuid>, out: &mut HashMap<Uuid, Vec<Uuid>>) {
    for n in nodes {
        let depth = above.len();
        // An RDP host never goes through one: a value left there must not bring a host along.
        let rdp = n.settings.protocol == Some(model::Protocol::Rdp);
        above.extend(n.settings.jump.filter(|&j| j != NO_JUMP && !rdp));
        out.insert(n.id, above.clone());
        jumps_of(n.children(), above, out);
        above.truncate(depth);
    }
}

/// The nodes in `keep`, and the folders on their way.
fn prune(nodes: Vec<Node>, keep: &HashSet<Uuid>) -> Vec<Node> {
    nodes
        .into_iter()
        .filter_map(|mut n| {
            if let Kind::Folder { children } = &mut n.kind {
                *children = prune(std::mem::take(children), keep);
                if !children.is_empty() {
                    return Some(n);
                }
            }
            keep.contains(&n.id).then_some(n)
        })
        .collect()
}

fn same_session(store: &Store, session: u64) -> Res<()> {
    if store.session_now() == session {
        Ok(())
    } else {
        Err(trs!(
            "Plik z hostami zmienił się w międzyczasie. Spróbuj ponownie.",
            "The hosts file changed in the meantime. Try again."
        )
        .into())
    }
}

/// Never over the hosts file in use, nor into the program's own folder.
fn check_target(store: &Store, path: &Path) -> Res<()> {
    let real = |d: &Path| d.canonicalize().unwrap_or_else(|_| d.to_path_buf());
    let full = |p: &Path| match (p.parent(), p.file_name()) {
        (Some(d), Some(n)) => real(d).join(n),
        _ => p.to_path_buf(),
    };
    let (target, vault) = (full(path), store.path());
    let same_file = target == full(&vault)
        || path
            .canonicalize()
            .is_ok_and(|p| Some(p) == vault.canonicalize().ok());
    if same_file || target.starts_with(real(&store.data)) {
        return Err(trs!(
            "Wybierz inny plik: tu są pliki programu.",
            "Choose another file: the program's files are here."
        )
        .into());
    }
    Ok(())
}

pub(crate) fn write(store: &Store, path: &Path, password: &str, plain: &[u8]) -> Res<()> {
    check_target(store, path)?;
    let key = vault::Key::new(password.as_bytes()).map_err(crate::store::vault_error)?;
    let bytes = key.seal(plain).map_err(crate::store::vault_error)?;
    vault::write_file(path, &bytes).map_err(|e| {
        tr!(
            "Nie udało się zapisać pliku: {e}",
            "Could not save the file: {e}"
        )
    })
}

/// Writes an export file where the user picks. `current`: the master password (an unlocked
/// window alone must not get every password under a new one). Returns false if cancelled.
#[tauri::command]
pub async fn export_save<R: Runtime>(
    app: AppHandle<R>,
    store: State<'_, Store>,
    current: String,
    password: String,
    ui: BTreeMap<String, String>,
    pick: Pick,
) -> Res<bool> {
    use tauri_plugin_dialog::DialogExt as _;
    let (current, password) = (Zeroizing::new(current), Zeroizing::new(password));
    crate::store::check_master_password(&password)?;
    let session = store.session()?;
    crate::file::blocking(app.clone(), move |store| {
        crate::file::check_current(store, &current).map(|_| ())
    })
    .await?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title(trs!("Plik eksportu", "Export file"))
        .set_file_name("mugs-export.mugs")
        .add_filter("Mugs", &["mugs"])
        .save_file(move |p| {
            let _ = tx.send(p);
        });
    let Some(path) = rx.await.ok().flatten().and_then(|p| p.into_path().ok()) else {
        return Ok(false);
    };
    crate::file::blocking(app, move |store| {
        let plain = build(store, session, ui, &pick)?;
        write(store, &path, &password, &plain)
    })
    .await?;
    Ok(true)
}

/// Opens an export file's bytes. `Ok(None)`: the password is wrong.
pub(crate) fn open(bytes: &[u8], password: &str) -> Res<Option<Bundle>> {
    #[derive(Deserialize)]
    struct Head {
        format: u32,
        schema: u32,
    }
    let plain = match vault::open(bytes, password.as_bytes()) {
        Ok((_, plain)) => plain,
        Err(vault::Error::WrongPasswordOrCorrupt) => return Ok(None),
        Err(e) => return Err(crate::store::vault_error(e)),
    };
    let not_export = || {
        trs!(
            "To nie jest plik eksportu Mugs.",
            "This is not a Mugs export file."
        )
        .to_string()
    };
    // The numbers first: a newer file is refused as newer, whatever else changed in it.
    // serde errors can quote file content, so none is passed on.
    let head: Head = serde_json::from_slice(&plain).map_err(|_| not_export())?;
    if head.format > FORMAT || head.schema > Document::SCHEMA {
        return Err(trs!(
            "Ten plik eksportu zapisała nowsza wersja programu. Zaktualizuj program.",
            "A newer version of the program wrote this export file. Update the program."
        )
        .into());
    }
    let mut bundle: Bundle = serde_json::from_slice(&plain).map_err(|_| not_export())?;
    check_limits(&bundle.document)?;
    crate::addons::check_exported(&bundle.addons).map_err(|()| not_export())?;
    bundle.document = std::mem::take(&mut bundle.document).upgraded();
    bundle.ui = clean_ui(std::mem::take(&mut bundle.ui));
    Ok(Some(bundle))
}

fn each(nodes: &mut [Node], f: &mut impl FnMut(&mut Node)) {
    for n in nodes {
        f(n);
        if let Kind::Folder { children } = &mut n.kind {
            each(children, f);
        }
    }
}

/// A key map's name when one of that name is here already.
fn imported_name(name: &str) -> String {
    let suffix = " (import)";
    let keep = model::MAX_KEYMAP_NAME - suffix.len();
    format!("{}{suffix}", name.chars().take(keep).collect::<String>())
}

/// Puts the bundle's key maps into `doc` and gives everything in it new ids. Returns the nodes
/// (to be placed in the tree by the caller) and the old → new node ids.
fn renew(doc: &mut Document, from: &mut Document) -> Res<HashMap<Uuid, Uuid>> {
    let mut maps = HashMap::new();
    for mut map in std::mem::take(&mut from.keymaps) {
        // Always a new id, also for a map that is here already: approvals are kept by id.
        let old = map.id;
        if doc.keymaps.len() >= model::MAX_KEYMAPS {
            return Err(trs!(
                "Za dużo map klawiszy: usuń którąś i importuj ponownie.",
                "Too many key maps: delete some and import again."
            )
            .into());
        }
        if doc.keymaps.iter().any(|m| m.name == map.name) {
            map.name = imported_name(&map.name);
        }
        map.id = Uuid::new_v4();
        maps.insert(old, map.id);
        doc.keymaps.push(map);
    }

    let mut ids = HashMap::new();
    each(&mut from.nodes, &mut |n| {
        let new = Uuid::new_v4();
        ids.insert(std::mem::replace(&mut n.id, new), new);
    });
    let relink = |s: &mut Settings| {
        if let Some(j) = s.jump
            && j != NO_JUMP
        {
            s.jump = ids.get(&j).copied();
        }
        if let Some(KeyMap::Custom(id)) = s.keymap {
            s.keymap = maps.get(&id).map(|&m| KeyMap::Custom(m));
        }
        s.proxmox_host = s.proxmox_host.and_then(|h| ids.get(&h).copied());
    };
    each(&mut from.nodes, &mut |n| relink(&mut n.settings));
    relink(&mut from.defaults);
    relink(&mut from.rdp_defaults);
    Ok(ids)
}

/// What of the bundle goes in.
#[derive(Deserialize, Clone, Copy, Default)]
pub struct Take {
    /// Replace the defaults here with the file's. Off: the imported hosts get the file's
    /// default values as their own, so they connect as they did.
    defaults: bool,
    /// Replace this computer's program settings with the file's.
    program: bool,
    /// Add the file's saved commands (text that goes to a server with one click).
    snippets: bool,
}

/// Hosts that take `theirs` values (by group) where they set none, so that they connect as
/// they did although the defaults here (`doc`'s) are not the file's.
fn keep_defaults<'a>(
    nodes: &mut [Node],
    doc: &Document,
    theirs: impl Fn(model::Group) -> &'a Settings,
) {
    each(nodes, &mut |n| {
        if !matches!(n.kind, Kind::Host { .. }) {
            return;
        }
        let group = n.settings.protocol.unwrap_or(model::Protocol::Ssh).group();
        let theirs = theirs(group);
        if theirs == doc.defaults_of(group) {
            return;
        }
        model::fill(&mut n.settings, theirs);
        // Direct in its own file: the default bastion here must not reroute it.
        if n.settings.jump.is_none() && doc.defaults_of(group).jump.is_some() {
            n.settings.jump = Some(NO_JUMP);
        }
        if n.settings.jump == Some(n.id) {
            n.settings.jump = Some(NO_JUMP);
        }
    });
}

/// Takes the file's defaults. The bastion, key programming by the server, logging every
/// session and the certificate file stay as set here; the returned values are the file's four,
/// for its own hosts.
fn take_defaults(doc: &mut Document, from: &Document) -> Res<[Settings; 2]> {
    let mut theirs = [Settings::default(), Settings::default()];
    for (group, only) in [model::Group::Terminal, model::Group::Rdp]
        .into_iter()
        .zip(&mut theirs)
    {
        let file = from.defaults_of(group);
        let mut new = crate::store::saved_defaults(file)?;
        let own = doc.defaults_of(group);
        (new.jump, new.udk, new.auto_log) = (own.jump, own.udk, own.auto_log);
        new.ssh_cert.clone_from(&own.ssh_cert);
        (only.jump, only.udk, only.auto_log) = (file.jump, file.udk, file.auto_log);
        only.ssh_cert.clone_from(&file.ssh_cert);
        *doc.defaults_of_mut(group) = new;
    }
    Ok(theirs)
}

/// A value an import would change, for the preview. `None`: not set here (or the password).
#[derive(Serialize, Debug, PartialEq)]
pub(crate) struct Change {
    pub section: &'static str,
    /// The serde name in [`Settings`] ("appearance.<field>") or [`Program`].
    pub field: String,
    pub from: Option<Value>,
    pub to: Option<Value>,
}

/// Settings by field name, without the password; the appearance's fields one by one.
pub(crate) fn fields(s: &Settings) -> BTreeMap<String, Value> {
    let mut s = s.clone();
    (s.password, s.proxmox_token) = (None, None);
    let appearance = serde_json::to_value(std::mem::take(&mut s.appearance));
    let mut out: BTreeMap<String, Value> = object(serde_json::to_value(s)).collect();
    out.extend(object(appearance).map(|(k, v)| (format!("appearance.{k}"), v)));
    out
}

fn object(v: serde_json::Result<Value>) -> impl Iterator<Item = (String, Value)> {
    match v {
        Ok(Value::Object(o)) => o,
        _ => Default::default(),
    }
    .into_iter()
}

/// Text from a file as it can be read ([`crate::approvals::shown`]).
pub(crate) fn readable(v: Value) -> Value {
    match v {
        Value::String(s) => Value::String(crate::approvals::shown(&s)),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (k, readable(v))).collect()),
        v => v,
    }
}

/// An own map's name in a [`Change`], so that one called "vt220" is not the built-in.
fn custom_name(name: &str) -> Value {
    serde_json::json!({ "custom": name })
}

/// A key map as (what it does, what it is called): an import gives it a new id and maybe a
/// new name.
fn map_of(s: &Settings, maps: &[KeyMapDef]) -> (Option<Value>, Option<Value>) {
    let Some(KeyMap::Custom(id)) = s.keymap else {
        let built_in = s.keymap.and_then(|k| serde_json::to_value(k).ok());
        return (built_in.clone(), built_in);
    };
    let Some(map) = maps.iter().find(|m| m.id == id) else {
        return (None, None);
    };
    let mut content = serde_json::to_value(map).ok();
    if let Some(o) = content.as_mut().and_then(Value::as_object_mut) {
        o.retain(|k, _| k != "id" && k != "name");
    }
    (content, Some(custom_name(&map.name)))
}

/// What [`take_defaults`] would change in `doc`, tried on a copy. Empty when the import
/// would refuse the file's defaults.
fn default_changes(doc: &Document, from: &Document, out: &mut Vec<Change>) {
    let copy = |d: &Document| Document {
        defaults: d.defaults.clone(),
        rdp_defaults: d.rdp_defaults.clone(),
        keymaps: d.keymaps.clone(),
        ..Document::new()
    };
    let (mut after, mut theirs) = (copy(doc), copy(from));
    if renew(&mut after, &mut theirs)
        .and_then(|_| take_defaults(&mut after, &theirs))
        .is_err()
    {
        return;
    }
    for (group, section) in [
        (model::Group::Terminal, "terminal"),
        (model::Group::Rdp, "rdp"),
    ] {
        let (old, new) = (doc.defaults_of(group), after.defaults_of(group));
        let mut push = |field: &str, from: Option<Value>, to: Option<Value>| {
            out.push(Change {
                section,
                field: field.to_string(),
                from: from.map(readable),
                to: to.map(readable),
            });
        };
        if old.password != new.password {
            push("password", None, None);
        }
        let (mut a, mut b) = (fields(old), fields(new));
        a.remove("keymap");
        b.remove("keymap");
        let names: std::collections::BTreeSet<String> = a.keys().chain(b.keys()).cloned().collect();
        for f in names {
            if a.get(&f) != b.get(&f) {
                push(&f, a.remove(&f), b.remove(&f));
            }
        }
        let (was, was_name) = map_of(old, &doc.keymaps);
        let (will, will_name) = map_of(new, &after.keymaps);
        // The same map from an earlier import of this file is no change either.
        let (_, file_name) = map_of(from.defaults_of(group), &from.keymaps);
        let earlier = file_name
            .as_ref()
            .and_then(|v| v["custom"].as_str())
            .map(|n| custom_name(&imported_name(n)));
        if was != will || (was_name != file_name && was_name != earlier) {
            push("keymap", was_name, will_name);
        }
    }
}

/// Adds the bundle to `doc`; `pick` leaves only the chosen nodes. Returns the folder the hosts
/// went to (`None`: the top level, or there were none).
pub(crate) fn add(
    doc: &mut Document,
    mut bundle: Bundle,
    take: Take,
    pick: impl FnOnce(Vec<Node>) -> Res<Vec<Node>>,
    folder: Option<&str>,
    parent: Option<Uuid>,
) -> Res<Option<Uuid>> {
    let from = &mut bundle.document;
    let ids = renew(doc, from)?;
    let mut nodes = std::mem::take(&mut from.nodes);
    if take.defaults && !bundle.no_defaults {
        let [terminal, rdp] = take_defaults(doc, from)?;
        keep_defaults(&mut nodes, doc, |g| match g {
            model::Group::Terminal => &terminal,
            model::Group::Rdp => &rdp,
        });
    } else {
        keep_defaults(&mut nodes, doc, |g| from.defaults_of(g));
    }
    let mut nodes = pick(nodes)?;
    let mut kept = HashSet::new();
    each(&mut nodes, &mut |n| {
        kept.insert(n.id);
    });

    let snippets = std::mem::take(&mut from.snippets);
    for mut s in snippets.into_iter().filter(|_| take.snippets) {
        if let Some(t) = s.target {
            // One for a host that stays behind would otherwise be offered everywhere.
            match ids.get(&t).filter(|t| kept.contains(t)) {
                Some(&new) => s.target = Some(new),
                None => continue,
            }
        }
        let same = |o: &Snippet| {
            (&o.name, &o.text, o.enter, o.target) == (&s.name, &s.text, s.enter, s.target)
        };
        if doc.snippets.iter().any(same) {
            continue;
        }
        if doc.snippets.len() >= model::MAX_SNIPPETS {
            return Err(trs!(
                "Za dużo zapisanych poleceń: usuń któreś i importuj ponownie.",
                "Too many saved commands: delete some and import again."
            )
            .into());
        }
        if doc.snippets.iter().any(|o| o.name == s.name) {
            let suffix = " (import)";
            let keep = model::MAX_SNIPPET_NAME - suffix.len();
            s.name = format!("{}{suffix}", s.name.chars().take(keep).collect::<String>());
        }
        s.id = Uuid::new_v4();
        doc.snippets.push(s);
    }

    if nodes.is_empty() {
        return Ok(None);
    }
    let tree = crate::store::tree_error;
    let target = match (folder, parent) {
        (Some(name), _) => {
            let name = crate::import::clean_name(name).ok_or(trs!(
                "Nazwa folderu jest pusta albo za długa.",
                "The folder name is empty or too long."
            ))?;
            let top = Node::folder(&name);
            let id = top.id;
            doc.add(None, top).map_err(tree)?;
            Some(id)
        }
        (None, p) => p,
    };
    for n in nodes {
        doc.add(target, n).map_err(tree)?;
    }
    Ok(target)
}

impl Bundle {
    /// What taking the file's defaults and program settings would change here; writes nothing.
    pub(crate) fn changes(&self, doc: &Document, data: &Path) -> Vec<Change> {
        let mut out = Vec::new();
        if !self.no_defaults {
            default_changes(doc, &self.document, &mut out);
        }
        if let Some(program) = &self.program {
            let mut c = Config::load(data);
            let before = serde_json::to_value(Program::of(&c));
            program.merge(&mut c);
            let mut after: BTreeMap<String, Value> =
                object(serde_json::to_value(Program::of(&c))).collect();
            for (field, from) in object(before) {
                let to = after.remove(&field);
                if to.as_ref() != Some(&from) {
                    out.push(Change {
                        section: "program",
                        field,
                        from: Some(from),
                        to,
                    });
                }
            }
        }
        out
    }

    /// This computer's program settings become the file's and the file's add-ons are added
    /// (not approved), if `take` asks for it.
    pub(crate) fn take_program(
        &self,
        take: Take,
    ) -> Option<impl FnOnce(&Store) -> Res<()> + use<>> {
        let program = self.program.clone().filter(|_| take.program);
        let addons = self.addons.clone();
        program.map(|program| {
            move |store: &Store| {
                program.apply(store)?;
                crate::addons::import(&store.data, &addons)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approvals::Approved;
    use model::{Action, Binding, KeyMapDef, Secret};

    const PW: &str = "Eksport haslo 1!";

    fn store(dir: &Path) -> Store {
        let store = Store::new(dir.join("data"));
        store.set_path(dir.join("hosts.mrmv"));
        crate::store::create_for_test(&store, "Master haslo 1!");
        store
    }

    /// A bastion and a host behind it with a password and an own key map, a command for that
    /// host, a default.
    fn fill_in(store: &Store) {
        store
            .change(|d| {
                let map: KeyMapDef = KeyMapDef {
                    id: Uuid::new_v4(),
                    name: "moja".into(),
                    template: Default::default(),
                    bindings: vec![Binding {
                        key: "F1".into(),
                        ctrl: false,
                        alt: false,
                        shift: false,
                        meta: false,
                        action: Action::Send { text: "x\r".into() },
                    }],
                    buttons: vec![],
                    rdp: vec![],
                };
                let bastion = Node::host("bastion", "10.0.0.1");
                let mut aix = Node::host("aix", "10.0.0.2");
                aix.settings.jump = Some(bastion.id);
                aix.settings.keymap = Some(KeyMap::Custom(map.id));
                aix.settings.password = Some(Secret::new("tajne".into()));
                aix.settings.login_commands = Some("uptime".into());
                d.snippets.push(Snippet {
                    id: Uuid::new_v4(),
                    name: "df".into(),
                    text: "df -g".into(),
                    enter: true,
                    target: Some(aix.id),
                });
                d.keymaps.push(map);
                d.defaults.encoding = Some("ISO-8859-2".into());
                d.history.push(Uuid::new_v4());
                d.saved_by = "stary-komputer".into();
                d.retired_salts.push([7; 16]);
                let mut folder = Node::folder("dom");
                if let Kind::Folder { children } = &mut folder.kind {
                    children.extend([bastion, aix]);
                }
                d.add(None, folder)
            })
            .unwrap();
    }

    fn exported(store: &Store, path: &Path) -> Vec<u8> {
        let ui = [("theme", "{}"), ("evil", "1")]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into();
        let plain = build(store, store.session_now(), ui, &Pick::all()).unwrap();
        write(store, path, PW, &plain).unwrap();
        std::fs::read(path).unwrap()
    }

    fn find<'a>(nodes: &'a [Node], name: &str) -> &'a Node {
        fn walk<'a>(nodes: &'a [Node], name: &str) -> Option<&'a Node> {
            nodes.iter().find_map(|n| {
                (n.name == name)
                    .then_some(n)
                    .or_else(|| walk(n.children(), name))
            })
        }
        walk(nodes, name).unwrap()
    }

    #[test]
    fn a_round_trip_keeps_links_under_new_ids_and_carries_nothing_of_this_computer() {
        let dir = tempfile::tempdir().unwrap();
        let here = store(dir.path());
        fill_in(&here);
        let file = dir.path().join("out.mugs");
        let bytes = exported(&here, &file);
        assert!(!bytes.windows(5).any(|w| w == b"tajne"), "sealed");

        let bundle = open(&bytes, PW).unwrap().unwrap();
        assert_eq!(bundle.ui.len(), 1, "only known page settings");
        let doc = &bundle.document;
        assert!(doc.history.is_empty() && doc.retired_salts.is_empty() && doc.saved_by.is_empty());
        let (_, plain) = vault::open(&bytes, PW.as_bytes()).unwrap();
        let plain = String::from_utf8(plain.to_vec()).unwrap();
        for path_key in ["logFolder", "downloadFolder", "vault", "approv", "yubikey"] {
            assert!(!plain.contains(path_key), "{path_key}");
        }

        // Approved here before the export: none of it applies to the import.
        let approved = Approved::new(dir.path().join("approvals"));
        let needs = |d: &Document, host: Uuid| {
            let conn = crate::store::connection_in(d, host, "f").unwrap();
            let mut needs = crate::approvals::host_needs(&conn, false);
            let Some(KeyMap::Custom(map)) = find(&d.nodes, "aix").settings.keymap else {
                panic!("an own map");
            };
            let map = d.keymaps.iter().find(|m| m.id == map).unwrap();
            needs.extend(crate::approvals::keymap_need(map, "f"));
            needs
        };
        let old = here.with_open(|o| Ok(o.doc.clone())).unwrap();
        let before = needs(&old, find(&old.nodes, "aix").id);
        assert_eq!(before.len(), 2, "commands and the key map");
        approved.approve(&before).unwrap();

        // Into the same file: beside what is there, nothing shared.
        let take = Take {
            snippets: true,
            ..Take::default()
        };
        here.change_with(|d| add(d, bundle, take, Ok, Some("Import"), None))
            .unwrap();
        let new = here.with_open(|o| Ok(o.doc.clone())).unwrap();
        assert_eq!(new.keymaps.len(), 2);
        assert_eq!(new.snippets.len(), 2);
        let top = find(&new.nodes, "Import");
        let (bastion, aix) = (find(top.children(), "bastion"), find(top.children(), "aix"));
        assert_ne!(aix.id, find(&old.nodes, "aix").id);
        assert_eq!(aix.settings.jump, Some(bastion.id));
        assert_eq!(new.snippets[1].target, Some(aix.id));
        assert_eq!(new.snippets[1].name, "df (import)");
        assert_eq!(aix.settings.password.as_ref().unwrap().expose(), "tajne");
        let conn = crate::store::connection_in(&new, aix.id, "f").unwrap();
        let mut after = crate::approvals::host_needs(&conn, false);
        after.extend(crate::approvals::keymap_need(&new.keymaps[1], "f"));
        assert_eq!(after.len(), 2);
        assert!(after.iter().all(|n| !approved.has(n).unwrap()));

        // Into an empty file: the defaults as their own values unless they are taken over.
        for take_defaults in [false, true] {
            let other = tempfile::tempdir().unwrap();
            let there = store(other.path());
            let bundle = open(&bytes, PW).unwrap().unwrap();
            let take = Take {
                defaults: take_defaults,
                program: false,
                snippets: false,
            };
            there
                .change_with(|d| add(d, bundle, take, Ok, None, None))
                .unwrap();
            let doc = there.with_open(|o| Ok(o.doc.clone())).unwrap();
            let aix = find(&doc.nodes, "aix");
            assert!(doc.snippets.is_empty(), "only when ticked");
            assert_eq!(doc.defaults.encoding.is_some(), take_defaults);
            assert_eq!(aix.settings.encoding.is_some(), !take_defaults);
            assert_eq!(aix.settings.keymap, Some(KeyMap::Custom(doc.keymaps[0].id)));
        }
    }

    #[test]
    fn a_direct_host_stays_direct_past_the_default_bastion_here() {
        let mut doc = Document::new();
        doc.defaults.jump = Some(Uuid::new_v4());
        let mut theirs = Document::new();
        theirs.defaults.encoding = Some("ISO-8859-2".into());
        let mut nodes = vec![Node::host("h", "10.0.0.1")];
        keep_defaults(&mut nodes, &doc, |g| theirs.defaults_of(g));
        assert_eq!(nodes[0].settings.jump, Some(NO_JUMP));
    }

    #[test]
    fn replaced_defaults_keep_the_bastion_udk_and_logging_set_here() {
        let mut here = Document::new();
        here.defaults.auto_log = Some(false);
        let mut from = Document::new();
        from.defaults.jump = Some(Uuid::new_v4());
        from.defaults.udk = Some(true);
        from.defaults.auto_log = Some(true);
        from.defaults.encoding = Some("latin2".into());
        let [theirs, _] = take_defaults(&mut here, &from).unwrap();
        let d = &here.defaults;
        assert_eq!((d.jump, d.udk, d.auto_log), (None, None, Some(false)));
        assert_eq!(
            d.encoding.as_deref(),
            Some("ISO-8859-2"),
            "as a save writes it"
        );
        assert_eq!(theirs.jump, from.defaults.jump, "kept by the file's hosts");
        from.defaults.connect_timeout = Some(1);
        assert!(
            take_defaults(&mut here, &from).is_err(),
            "the save's checks"
        );
    }

    #[test]
    fn program_settings_from_a_file_never_protect_less() {
        let dir = tempfile::tempdir().unwrap();
        let here = store(dir.path());
        let mut weak = Program::of(&Config::default());
        (
            weak.auto_lock_minutes,
            weak.update_check,
            weak.rdp_files_clipboard,
        ) = (0, false, true);
        weak.apply(&here).unwrap();
        let c = Config::load(&here.data);
        assert_eq!(
            (c.auto_lock_minutes, c.update_check, c.rdp_files_clipboard),
            (15, true, false)
        );
        weak.auto_lock_minutes = 5;
        weak.apply(&here).unwrap();
        assert_eq!(Config::load(&here.data).auto_lock_minutes, 5);
    }

    #[test]
    fn a_file_past_the_limits_is_refused_and_shared_ids_load_quickly() {
        let key = vault::Key::new(PW.as_bytes()).unwrap();
        let program = Program::of(&Config::default());
        let file = |document: Document| {
            let bundle = Bundle {
                format: FORMAT,
                schema: Document::SCHEMA,
                document,
                program: Some(program.clone()),
                ui: Default::default(),
                addons: Vec::new(),
                no_defaults: false,
            };
            key.seal(&serde_json::to_vec(&bundle).unwrap()).unwrap()
        };
        let host = Node::host("h", "10.0.0.1");
        let mut doc = Document::new();
        doc.nodes = vec![host.clone(); crate::import::MAX_ITEMS];
        let loaded = open(&file(doc.clone()), PW).unwrap().unwrap();
        let ids: HashSet<Uuid> = loaded.document.nodes.iter().map(|n| n.id).collect();
        assert_eq!(ids.len(), crate::import::MAX_ITEMS);
        doc.nodes.push(host.clone());
        assert!(open(&file(doc.clone()), PW).is_err(), "too many");

        doc.nodes = vec![host.clone()];
        doc.defaults.encoding = Some("x".repeat(65));
        assert!(
            open(&file(doc.clone()), PW).is_err(),
            "long text in the defaults"
        );
        doc.defaults.encoding = None;
        doc.nodes[0].settings.appearance.font_family = Some("f".repeat(65));
        assert!(open(&file(doc.clone()), PW).is_err(), "long font");

        let mut deep = Node::folder("f");
        for _ in 0..crate::import::MAX_LEVELS {
            let mut up = Node::folder("f");
            up.kind = Kind::Folder {
                children: vec![deep],
            };
            deep = up;
        }
        doc.nodes = vec![deep.clone()];
        assert!(open(&file(doc.clone()), PW).unwrap().is_some());
        deep.kind = Kind::Folder {
            children: vec![deep.clone()],
        };
        doc.nodes = vec![deep];
        assert!(open(&file(doc), PW).is_err(), "too deep");
    }

    #[test]
    fn schema_9_fields_in_an_export() {
        let dir = tempfile::tempdir().unwrap();
        let here = store(dir.path());
        let mut pve = Node::host("pve", "10.0.0.1");
        pve.settings.proxmox_token = Some(Secret::new("root@pam!m=secret-pve".into()));
        pve.settings.proxmox_url = Some("https://pve:8006".into());
        let mut vm = Node::host("vm", "10.0.0.2");
        vm.settings.proxmox_host = Some(pve.id);
        vm.settings.proxmox_vm = Some(101);
        vm.settings.ssh_cert = Some("/here-cert.pub".into());
        let (pve_id, vm_id) = (pve.id, vm.id);
        here.change(|d| {
            d.defaults.ssh_cert = Some("/default-cert.pub".into());
            d.add(None, pve)?;
            d.add(None, vm)?;
            d.add_connection_note(vm_id, "note-vm", 1, None).unwrap();
            Ok::<_, model::TreeError>(())
        })
        .unwrap();
        let export = |pick: Pick| {
            let plain = build(&here, here.session_now(), Default::default(), &pick).unwrap();
            String::from_utf8(plain.to_vec()).unwrap()
        };
        let all = export(Pick::all());
        assert!(all.contains("secret-pve") && all.contains("note-vm"));
        assert!(!all.contains("-cert.pub"));
        // Without the defaults their values go into the hosts first: still no certificate.
        let without = export(Pick {
            defaults: false,
            passwords: false,
            ..Pick::all()
        });
        assert!(!without.contains("-cert.pub") && !without.contains("secret-pve"));
        let alone = export(Pick {
            nodes: Some(vec![vm_id]),
            ..Pick::all()
        });
        assert!(!alone.contains(&pve_id.to_string()) && !alone.contains("secret-pve"));
        // Both picked: the link follows the new ids.
        write(&here, &dir.path().join("a.mugs"), PW, all.as_bytes()).unwrap();
        let bytes = std::fs::read(dir.path().join("a.mugs")).unwrap();
        let bundle = open(&bytes, PW).unwrap().unwrap();
        let take = Take {
            defaults: true,
            ..Take::default()
        };
        let preview = bundle.changes(&Document::new(), dir.path());
        assert!(!format!("{preview:?}").contains("secret-pve"));
        let mut doc = Document::new();
        doc.defaults.ssh_cert = Some("/mine-cert.pub".into());
        add(&mut doc, bundle, take, Ok, None, None).unwrap();
        assert_eq!(doc.defaults.ssh_cert.as_deref(), Some("/mine-cert.pub"));
        let pve = find(&doc.nodes, "pve");
        assert_eq!(find(&doc.nodes, "vm").settings.proxmox_host, Some(pve.id));
        assert_eq!(find(&doc.nodes, "vm").connection_notes.len(), 1);
    }

    /// Written by the programs before schema 9 (the hosts file by 0.6.0, the export by 0.6.1),
    /// with made-up data.
    #[test]
    fn schema_8_files_are_taken_without_loss() {
        let hosts = include_bytes!("../tests-data/schema8-hosts.bin");
        let (_, plain) = vault::open(hosts, b"Master haslo 1!").unwrap();
        let old: serde_json::Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(old["schema"], 8);
        let mut new: serde_json::Value =
            serde_json::from_slice(&Document::from_json(&plain).unwrap().to_json()).unwrap();
        assert_eq!(new["schema"], 10);
        new["schema"] = 8.into();
        assert_eq!(new, old);

        let export = include_bytes!("../tests-data/schema8-export.bin");
        let bundle = open(export, PW).unwrap().unwrap();
        let mut doc = Document::new();
        let take = Take {
            defaults: true,
            program: false,
            snippets: true,
        };
        add(&mut doc, bundle, take, Ok, None, None).unwrap();
        let aix = find(&doc.nodes, "aix");
        assert_eq!(
            aix.settings.password.as_ref().unwrap().expose(),
            "fixture-pass"
        );
        assert_eq!(aix.notes, "opis");
        assert_eq!(aix.settings.jump, Some(find(&doc.nodes, "bastion").id));
        assert_eq!(doc.defaults.encoding.as_deref(), Some("ISO-8859-2"));
        assert_eq!(doc.rdp_defaults.rdp_colors, Some(16));
        assert_eq!((doc.keymaps.len(), doc.snippets.len()), (1, 1));
    }

    /// Written by the code of 0.7.0, with made-up data.
    #[test]
    fn schema_9_files_are_taken_without_loss() {
        let hosts = include_bytes!("../tests-data/schema9-hosts.bin");
        let (_, plain) = vault::open(hosts, b"Master haslo 1!").unwrap();
        let old: serde_json::Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(old["schema"], 9);
        let parsed = crate::store::parse(&plain).unwrap();
        let mut new: serde_json::Value = serde_json::from_slice(&parsed.to_json()).unwrap();
        assert_eq!(new["schema"], 10);
        new["schema"] = 9.into();
        assert_eq!(new, old);

        let export = include_bytes!("../tests-data/schema9-export.bin");
        let bundle = open(export, PW).unwrap().unwrap();
        let mut doc = Document::new();
        let take = Take {
            defaults: true,
            ..Take::default()
        };
        add(&mut doc, bundle, take, Ok, None, None).unwrap();
        let aix = find(&doc.nodes, "aix");
        let s = &aix.settings;
        assert_eq!(s.password.as_ref().unwrap().expose(), "fixture-pass");
        assert_eq!(
            s.ssh_forwards.as_deref(),
            Some("-L 8080:db:5432\n-R 9000:localhost:3000")
        );
        assert_eq!(s.kerberos_realm.as_deref(), Some("EXAMPLE.TEST"));
        assert_eq!(s.proxmox_host, Some(find(&doc.nodes, "pve").id));
        assert_eq!(s.proxmox_vm, Some(101));
        assert_eq!(aix.connection_notes.len(), 1);
        assert_eq!(doc.rdp_defaults.rdp_colors, Some(16));
    }

    #[test]
    fn vnc_and_socks_forwards_survive_a_save_and_an_export() {
        let dir = tempfile::tempdir().unwrap();
        let here = store(dir.path());
        let mut screen = Node::host("screen", "10.0.0.1");
        screen.settings.protocol = Some(model::Protocol::Vnc);
        let mut web = Node::host("web", "10.0.0.2");
        web.settings.ssh_forwards = Some("-D 1080".into());
        here.change(|d| {
            d.add(None, screen)?;
            d.add(None, web)
        })
        .unwrap();
        let bytes = exported(&here, &dir.path().join("out.mugs"));
        let saved = here.with_open(|o| Ok(o.doc.clone())).unwrap();
        let saved = crate::store::parse(&saved.to_json()).unwrap();
        let (_dir, _there, imported) = imported(open(&bytes, PW).unwrap().unwrap());
        for doc in [saved, imported] {
            let screen = &find(&doc.nodes, "screen").settings;
            assert_eq!(screen.protocol, Some(model::Protocol::Vnc));
            let web = &find(&doc.nodes, "web").settings;
            assert_eq!(web.ssh_forwards.as_deref(), Some("-D 1080"));
        }
        let newer = format!(r#"{{"schema":{},"nodes":[]}}"#, Document::SCHEMA + 1);
        assert!(crate::store::parse(newer.as_bytes()).is_err());
    }

    #[test]
    fn newer_files_wrong_passwords_and_the_programs_own_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let here = store(dir.path());
        let bytes = exported(&here, &dir.path().join("out.mugs"));
        assert!(open(&bytes, "inne haslo").unwrap().is_none());

        let key = vault::Key::new(PW.as_bytes()).unwrap();
        for (format, schema) in [
            (FORMAT + 1, Document::SCHEMA),
            (FORMAT, Document::SCHEMA + 1),
        ] {
            let newer = format!(r#"{{"format":{format},"schema":{schema},"else":1}}"#);
            let err = open(&key.seal(newer.as_bytes()).unwrap(), PW)
                .err()
                .unwrap();
            assert!(err.contains("nowsza") || err.contains("newer"), "{err}");
        }
        assert!(open(&key.seal(&Document::new().to_json()).unwrap(), PW).is_err());

        for bad in [here.path(), here.data.join("x.mugs")] {
            assert!(write(&here, &bad, PW, b"{}").is_err(), "{}", bad.display());
        }
    }

    /// Exported with `pick`: the file's plain text and the opened bundle.
    fn picked(here: &Store, pick: Pick) -> (String, Bundle) {
        let ui = [("theme".to_string(), "{}".to_string())].into();
        let plain = build(here, here.session_now(), ui, &pick).unwrap();
        let key = vault::Key::new(PW.as_bytes()).unwrap();
        let bundle = open(&key.seal(&plain).unwrap(), PW).unwrap().unwrap();
        (String::from_utf8(plain.to_vec()).unwrap(), bundle)
    }

    /// Imports into a new file with defaults of its own, everything ticked.
    fn imported(bundle: Bundle) -> (tempfile::TempDir, Store, Document) {
        let dir = tempfile::tempdir().unwrap();
        let there = store(dir.path());
        there
            .change(|d| {
                d.defaults.encoding = Some("windows-1250".into());
                Ok(())
            })
            .unwrap();
        let take = Take {
            defaults: true,
            program: true,
            snippets: true,
        };
        assert_eq!(
            bundle.take_program(take).is_some(),
            bundle.program.is_some()
        );
        there
            .change_with(|d| add(d, bundle, take, Ok, None, None))
            .unwrap();
        let doc = there.with_open(|o| Ok(o.doc.clone())).unwrap();
        (dir, there, doc)
    }

    /// target -> middle -> (defaults' bastion) first; `other` is never needed.
    fn chain(here: &Store) -> [Uuid; 4] {
        let first = Node::host("first", "10.0.0.1");
        let mut middle = Node::host("middle", "10.0.0.2");
        let mut target = Node::host("target", "10.0.0.3");
        let other = Node::host("other", "10.0.0.4");
        middle.settings.password = Some(Secret::new("secret-middle".into()));
        middle.notes = "note-middle".into();
        middle.settings.ssh_forwards = Some("-L 8080:forward-middle:80".into());
        middle.settings.login_commands = Some("login-middle".into());
        middle.settings.answerback = Some("answer-middle".into());
        middle.settings.username = Some("root".into());
        target.settings.password = Some(Secret::new("secret-target".into()));
        target.settings.jump = Some(middle.id);
        let ids = [first.id, middle.id, target.id, other.id];
        here.change(|d| {
            let map = |name: &str| KeyMapDef {
                id: Uuid::new_v4(),
                name: name.into(),
                template: Default::default(),
                bindings: vec![],
                buttons: vec![],
                rdp: vec![],
            };
            let (used, unused) = (map("used"), map("unused"));
            target.settings.keymap = Some(KeyMap::Custom(used.id));
            d.keymaps = vec![used, unused];
            d.defaults.jump = Some(first.id);
            d.defaults.encoding = Some("ISO-8859-2".into());
            for (name, target) in [("all", None), ("other", Some(other.id))] {
                d.snippets.push(Snippet {
                    id: Uuid::new_v4(),
                    name: name.into(),
                    text: "w".into(),
                    enter: true,
                    target,
                });
            }
            let mut folder = Node::folder("dom");
            folder.notes = "note-folder".into();
            folder.settings.terminal_type = Some("vt220".into());
            if let Kind::Folder { children } = &mut folder.kind {
                children.extend([first, middle, target, other]);
            }
            d.add(None, folder)
        })
        .unwrap();
        // What a save would strip from the defaults, so that the export has to.
        here.with_open(|o| {
            o.doc.defaults.password = Some(Secret::new("secret-defaults".into()));
            o.doc.rdp_defaults.password = Some(Secret::new("secret-rdp".into()));
            Ok(())
        })
        .unwrap();
        ids
    }

    #[test]
    fn only_the_picked_goes_in_with_what_it_needs_to_connect() {
        let dir = tempfile::tempdir().unwrap();
        let here = store(dir.path());
        let target = chain(&here)[2];
        for defaults in [false, true] {
            let (_, bundle) = picked(
                &here,
                Pick {
                    nodes: Some(vec![target]),
                    defaults,
                    keymaps: false,
                    ..Pick::all()
                },
            );
            let doc = &bundle.document;
            let folder = find(&doc.nodes, "dom");
            let names: Vec<&str> = folder.children().iter().map(|n| n.name.as_str()).collect();
            assert_eq!(names, ["first", "middle", "target"]);
            assert_eq!(doc.keymaps.len(), 1);
            assert_eq!(doc.keymaps[0].name, "used");
            assert_eq!(doc.snippets.len(), 1);
            assert_eq!(doc.defaults.jump.is_some(), defaults);
        }
        let (_, none) = picked(
            &here,
            Pick {
                nodes: Some(vec![]),
                defaults: false,
                ..Pick::all()
            },
        );
        assert!(none.document.nodes.is_empty());
    }

    #[test]
    fn a_bastion_that_was_not_picked_brings_no_key_map_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let here = store(dir.path());
        let [_, middle, target, _] = chain(&here);
        here.with_open(|o| {
            let map = o.doc.keymaps.iter().find(|m| m.name != "used").unwrap().id;
            each(&mut o.doc.nodes, &mut |n| {
                if n.id == middle {
                    n.settings.keymap = Some(KeyMap::Custom(map));
                }
            });
            Ok(())
        })
        .unwrap();
        let (_, bundle) = picked(
            &here,
            Pick {
                nodes: Some(vec![target]),
                keymaps: false,
                ..Pick::all()
            },
        );
        assert_eq!(find(&bundle.document.nodes, "middle").settings.keymap, None);
        let names: Vec<_> = bundle.document.keymaps.iter().map(|m| &m.name).collect();
        assert_eq!(names, ["used"]);
    }

    #[test]
    fn a_bastion_that_was_not_picked_brings_only_the_way_through() {
        let dir = tempfile::tempdir().unwrap();
        let here = store(dir.path());
        let [_, middle, target, _] = chain(&here);
        let only = |nodes: Vec<Uuid>| Pick {
            nodes: Some(nodes),
            ..Pick::all()
        };
        let (plain, bundle) = picked(&here, only(vec![target]));
        for left in [
            "secret-middle",
            "note-middle",
            "login-middle",
            "answer-middle",
            "forward-middle",
            "note-folder",
        ] {
            assert!(!plain.contains(left), "{left}");
        }
        // What a chosen host inherits from the folder stays (moved into it on load).
        let chosen = find(&bundle.document.nodes, "target");
        assert_eq!(chosen.settings.terminal_type.as_deref(), Some("vt220"));
        let bastion = find(&bundle.document.nodes, "middle");
        assert_eq!(bastion.settings.username.as_deref(), Some("root"));
        assert!(plain.contains("secret-target"));
        let (plain, _) = picked(&here, only(vec![target, middle]));
        for kept in ["secret-middle", "note-middle", "forward-middle"] {
            assert!(plain.contains(kept), "{kept}");
        }
    }

    #[test]
    fn the_default_bastion_goes_only_with_a_host_that_uses_it() {
        let dir = tempfile::tempdir().unwrap();
        let here = store(dir.path());
        let target = chain(&here)[2];
        let mut direct = Node::host("direct", "10.0.0.5");
        direct.settings.jump = Some(NO_JUMP);
        let direct_id = direct.id;
        here.change(|d| d.add(None, direct)).unwrap();
        for (nodes, count) in [(vec![], 0), (vec![direct_id], 1), (vec![target], 4)] {
            let (_, bundle) = picked(
                &here,
                Pick {
                    nodes: Some(nodes),
                    ..Pick::all()
                },
            );
            let mut found = 0;
            let mut all = bundle.document.nodes.clone();
            each(&mut all, &mut |_| found += 1);
            assert_eq!(found, count, "hosts and folders");
            assert_eq!(bundle.document.defaults.jump.is_some(), count == 4);
            let (_dir, _there, doc) = imported(bundle);
            assert_eq!(doc.defaults.jump, None);
        }
    }

    #[test]
    fn left_out_defaults_and_program_settings_replace_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let here = store(dir.path());
        let target = chain(&here)[2];
        let (_, bundle) = picked(
            &here,
            Pick {
                nodes: Some(vec![target]),
                defaults: false,
                program: false,
                ..Pick::all()
            },
        );
        assert_eq!(bundle.format, FORMAT);
        assert!(!bundle.program.is_some() && bundle.ui.is_empty());
        let (_dir, _there, doc) = imported(bundle);
        assert_eq!(doc.defaults.encoding.as_deref(), Some("windows-1250"));
        assert_eq!(doc.defaults.jump, None);
        let [first, middle, target] = ["first", "middle", "target"].map(|n| find(&doc.nodes, n).id);
        for id in [first, middle, target] {
            assert_eq!(
                doc.effective(Some(id), false).unwrap().encoding.value,
                "ISO-8859-2"
            );
        }
        assert_eq!(doc.jump_chain(target).unwrap(), vec![first, middle]);
    }

    #[test]
    fn without_passwords_no_secret_is_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let here = store(dir.path());
        chain(&here);
        let (plain, _) = picked(&here, Pick::all());
        assert!(plain.contains("secret-rdp"), "the test sees them");
        let (plain, _) = picked(
            &here,
            Pick {
                passwords: false,
                ..Pick::all()
            },
        );
        assert!(!plain.contains("secret-") && !plain.contains("\"password\""));
    }

    #[test]
    fn a_full_file_of_the_older_form_is_still_taken_whole() {
        let mut doc = Document::new();
        doc.defaults.encoding = Some("ISO-8859-2".into());
        doc.nodes = vec![Node::host("h", "10.0.0.1")];
        // As written before there was a choice: no marker.
        let old = serde_json::json!({
            "format": 1,
            "schema": Document::SCHEMA,
            "document": doc,
            "program": Program::of(&Config::default()),
            "ui": {},
        });
        let key = vault::Key::new(PW.as_bytes()).unwrap();
        let bytes = key.seal(old.to_string().as_bytes()).unwrap();
        let bundle = open(&bytes, PW).unwrap().unwrap();
        assert!(bundle.program.is_some());
        let (_dir, _there, doc) = imported(bundle);
        assert_eq!(doc.defaults.encoding.as_deref(), Some("ISO-8859-2"));
    }

    #[test]
    fn the_preview_lists_what_the_import_really_changes() {
        let dir = tempfile::tempdir().unwrap();
        let here = store(dir.path());
        fill_in(&here);
        let map = here.with_open(|o| Ok(o.doc.keymaps[0].id)).unwrap();
        here.change(|d| {
            d.defaults.keymap = Some(KeyMap::Custom(map));
            d.rdp_defaults.rdp_clipboard = Some(false);
            Ok(())
        })
        .unwrap();
        let bytes = exported(&here, &dir.path().join("out.mugs"));
        let changes =
            |s: &Store, b: &Bundle| s.with_open(|o| Ok(b.changes(&o.doc, &s.data))).unwrap();
        let mut bundle = open(&bytes, PW).unwrap().unwrap();
        assert_eq!(
            changes(&here, &bundle),
            [],
            "the same file, its own map too"
        );

        let secret = Some(Secret::new("tajne-domyslne".into()));
        let d = &mut bundle.document.defaults;
        d.password = secret;
        d.jump = Some(Uuid::new_v4());
        d.login_commands = Some("a\\b\nc".into());
        bundle.document.rdp_defaults.rdp_clipboard = Some(true);
        d.appearance.font_size = Some(20);
        bundle.document.keymaps[0].bindings.clear();
        let program = bundle.program.as_mut().unwrap();
        (program.auto_lock_minutes, program.update_check) = (0, false);
        program.host_check_minutes = 5;
        program.rdp_max_file_gb = 1;

        let list = changes(&here, &bundle);
        let names: Vec<_> = list.iter().map(|c| (c.section, c.field.as_str())).collect();
        assert_eq!(
            names,
            [
                ("terminal", "appearance.fontSize"),
                ("terminal", "login_commands"),
                ("terminal", "keymap"),
                ("rdp", "rdp_clipboard"),
                ("program", "rdpMaxFileGb"),
            ],
            "no weaker program value, no jump, the password is never taken"
        );
        assert_eq!(list[1].to, Some(Value::from("a\\\\b\\nc")));
        assert_eq!(list[2].from, Some(custom_name("moja")));
        assert_eq!(list[2].to, Some(custom_name("moja (import)")));
        let json = serde_json::to_string(&list).unwrap();
        assert!(!json.contains("tajne"));
        let before = Config::load(&here.data);
        assert_eq!(
            before.rdp_max_file_gb,
            Program::of(&Config::default()).rdp_max_file_gb
        );

        // A password that would change is named, never shown.
        here.with_open(|o| {
            o.doc.defaults.password = Some(Secret::new("tajne-tutaj".into()));
            Ok(())
        })
        .unwrap();
        let list = changes(&here, &bundle);
        assert_eq!((list[0].field.as_str(), &list[0].from), ("password", &None));
        assert!(!serde_json::to_string(&list).unwrap().contains("tajne"));

        // The list is what the import then does.
        let take = Take {
            defaults: true,
            program: true,
            snippets: false,
        };
        let program = bundle.take_program(take).unwrap();
        let again: Bundle = serde_json::from_slice(&serde_json::to_vec(&bundle).unwrap()).unwrap();
        let old = here.with_open(|o| Ok(o.doc.clone())).unwrap();
        let old_program = serde_json::to_value(Program::of(&Config::load(&here.data))).unwrap();
        here.change_with(|d| add(d, bundle, take, Ok, Some("Import"), None))
            .unwrap();
        program(&here).unwrap();
        let after = here.with_open(|o| Ok(o.doc.clone())).unwrap();
        // Every change that happened, and no other, was listed.
        let mut happened = Vec::new();
        for (section, was, is) in [
            ("terminal", &old.defaults, &after.defaults),
            ("rdp", &old.rdp_defaults, &after.rdp_defaults),
        ] {
            if was.password != is.password {
                happened.push((section, "password".to_string()));
            }
            let (a, b) = (fields(was), fields(is));
            let names: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
            happened.extend(
                names
                    .into_iter()
                    .filter(|&f| a.get(f) != b.get(f))
                    .map(|f| (section, f.clone())),
            );
        }
        let new_program = serde_json::to_value(Program::of(&Config::load(&here.data))).unwrap();
        happened.extend(
            object(Ok(new_program))
                .filter(|(k, v)| old_program.get(k) != Some(v))
                .map(|(k, _)| ("program", k)),
        );
        happened.sort();
        let mut listed: Vec<_> = list.iter().map(|c| (c.section, c.field.clone())).collect();
        listed.sort();
        assert_eq!(happened, listed);
        assert_eq!(changes(&here, &again), [], "nothing left to take");
        assert_eq!(after.defaults.appearance.font_size, Some(20));
        assert_eq!(
            after
                .defaults
                .login_commands
                .as_deref()
                .map(crate::approvals::shown),
            Some("a\\\\b\\nc".into())
        );
        assert_eq!((after.defaults.jump, after.defaults.password), (None, None));
        let c = Config::load(&here.data);
        assert_eq!(
            (c.rdp_max_file_gb, c.auto_lock_minutes, c.update_check),
            (1, 15, true)
        );
    }

    #[test]
    fn add_ons_go_with_the_program_settings_and_bring_no_approval() {
        let dir = tempfile::tempdir().unwrap();
        let here = store(dir.path());
        let there = store(&dir.path().join("there"));
        let one = r#"[{"id":"00000000-0000-4000-8000-000000000001","source":"monitor",
            "commit":null,"sha256":"SHA","control":true,"text":null}]"#;
        let one = one.replace("SHA", &"a".repeat(64));
        std::fs::write(here.data.join("plugins.json"), one).unwrap();
        let plain = build(&here, here.session_now(), Default::default(), &Pick::all()).unwrap();
        let key = vault::Key::new(PW.as_bytes()).unwrap();
        let sealed = key.seal(&plain).unwrap();
        let bundle = open(&sealed, PW).unwrap().unwrap();
        assert_eq!(bundle.addons.len(), 1);
        let take = Take {
            program: true,
            ..Take::default()
        };
        bundle.take_program(take).unwrap()(&there).unwrap();
        let saved = std::fs::read_to_string(there.data.join("plugins.json")).unwrap();
        assert!(saved.contains("\"control\": false") && !saved.contains("00000000-0000"));
        assert!(!there.data.join("approvals").exists());
        // A file of a version without add-ons.
        let mut old: Value = serde_json::from_slice(&plain).unwrap();
        old.as_object_mut().unwrap().remove("addons");
        let sealed = key.seal(&serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(open(&sealed, PW).unwrap().unwrap().addons.is_empty());
        old["addons"] = serde_json::json!([{"source": "monitor", "commit": null, "sha256": "x"}]);
        let sealed = key.seal(&serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(open(&sealed, PW).is_err(), "a bad digest");
    }
}
