//! Mugs' own export file: hosts, folders, passwords, defaults, key maps, saved commands and the
//! settings that make sense on another computer, sealed like the hosts file ([`vault`]) under
//! its own password. Never in it: approvals, YubiKey entries, remembered server keys, this
//! computer's folders, key files. Importing adds beside what is there, under new ids, so no
//! approval given here ever applies to what came in (the key map ids too).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::Ordering;

use model::{Document, KeyMap, Kind, NO_JUMP, Node, Settings, Snippet};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Runtime, State};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::file::Config;
use crate::store::Store;

type Res<T> = Result<T, String>;

/// Of the export file itself; the document inside has its own schema number.
const FORMAT: u32 = 1;

/// The page's own settings (`localStorage`) that travel; checked again by the page.
const UI_KEYS: [&str; 5] = ["theme", "shortcuts", "language", "notify", "terminalPaste"];
const MAX_UI_VALUE: usize = 8 * 1024;

#[derive(Serialize, Deserialize)]
pub(crate) struct Bundle {
    format: u32,
    schema: u32,
    pub document: Document,
    program: Program,
    #[serde(default)]
    pub ui: BTreeMap<String, String>,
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

    /// Writes them here; a value this program does not allow leaves the one set here, and so
    /// does one that protects less (auto lock, update check, server files to the clipboard).
    fn apply(&self, store: &Store) -> Res<()> {
        let mut c = Config::load(&store.data);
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
            && text(&s.login_commands, model::MAX_LOGIN_COMMANDS)
            && text(&s.ssh_forwards, model::MAX_FORWARDS_TEXT)
            && text(&s.terminal_type, model::MAX_TERMINAL_TYPE)
            && text(&s.answerback, model::MAX_ANSWERBACK)
            && s.appearance.check().is_ok()
    }
    fn walk(nodes: &[Node], level: usize, count: &mut usize) -> Res<()> {
        for n in nodes {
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
            if !address || !fits(&n.settings) {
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
                walk(n.children(), level + 1, count)?;
            }
        }
        Ok(())
    }
    walk(&doc.nodes, 0, &mut 0)?;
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
) -> Res<Zeroizing<Vec<u8>>> {
    let document = store.with_open(|o| {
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
    check_limits(&document)?;
    let bundle = Bundle {
        format: FORMAT,
        schema: Document::SCHEMA,
        document,
        program: Program::of(&Config::load(&store.data)),
        ui: clean_ui(ui),
    };
    Ok(Zeroizing::new(
        serde_json::to_vec(&bundle).map_err(|e| e.to_string())?,
    ))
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
        let plain = build(store, session, ui)?;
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
            let suffix = " (import)";
            let keep = model::MAX_KEYMAP_NAME - suffix.len();
            map.name = format!(
                "{}{suffix}",
                map.name.chars().take(keep).collect::<String>()
            );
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

/// Takes the file's defaults. The bastion, key programming by the server and logging every
/// session stay as set here; the returned values are the file's three, for its own hosts.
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
        (only.jump, only.udk, only.auto_log) = (file.jump, file.udk, file.auto_log);
        *doc.defaults_of_mut(group) = new;
    }
    Ok(theirs)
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
    if take.defaults {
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
    /// This computer's program settings become the file's, if `take` asks for it.
    pub(crate) fn take_program(
        &self,
        take: Take,
    ) -> Option<impl FnOnce(&Store) -> Res<()> + use<>> {
        let program = self.program.clone();
        take.program
            .then_some(move |store: &Store| program.apply(store))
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
        let plain = build(store, store.session_now(), ui).unwrap();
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
                program: program.clone(),
                ui: Default::default(),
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
}
