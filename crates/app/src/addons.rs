//! Add-ons: one JSON file that names a command to show (meters, a table) and commands to run on
//! a row of it, on the SSH server of a session. Two are built in, others come from a GitHub
//! repository at one commit. Nothing runs before the user approved exactly that text, source
//! and level on this computer ([`crate::approvals`]). The page never sends a command: it
//! previews, approves what was previewed and names what to run. The list is this computer's
//! (`plugins.json`, never synced).

use std::collections::HashSet;
use std::io::Read as _;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::State;
use uuid::Uuid;

use crate::approvals::{Approved, Need, addon_need, hex, shown};
use crate::sessions::{Run, Sessions};
use crate::store::Store;

type Res<T> = Result<T, String>;

/// Add-ons are hidden until 0.7.1 (as `ADDONS_ENABLED` in ui/src/lib/addons.ts): the commands
/// refuse and an import brings none. On in tests only, which keep the hidden code working.
pub(crate) const ADDONS_ENABLED: bool = cfg!(test);

fn enabled() -> Res<()> {
    if ADDONS_ENABLED {
        Ok(())
    } else {
        Err(trs!("Dodatki są wyłączone.", "Add-ons are turned off.").into())
    }
}

/// What every command checks first.
fn open_and_enabled(store: &Store) -> Res<()> {
    store.require_unlocked()?;
    enabled()
}

const BUILTIN: [(&str, &str); 2] = [
    ("monitor", include_str!("../addons/monitor.json")),
    ("docker", include_str!("../addons/docker.json")),
];

const FILE: &str = "plugins.json";
/// Of an add-on's file.
const MAX_TEXT: usize = 32 * 1024;
const MAX_ADDONS: usize = 32;
/// Of `plugins.json`: every add-on at its largest, escaped, fits.
const MAX_FILE: u64 = 4 * 1024 * 1024;
const MAX_COMMAND: usize = 8 * 1024;
const MAX_LABEL: usize = 64;
const MAX_METERS: usize = 8;
const MAX_COLUMNS: usize = 6;
const MAX_ACTIONS: usize = 8;
const MAX_ROWS: usize = 200;
const MAX_CELL: usize = 256;
/// Of a command's answer.
const MAX_OUT: usize = 64 * 1024;
const VIEW_TIME: Duration = Duration::from_secs(10);
const ACTION_TIME: Duration = Duration::from_secs(30);

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Label {
    pl: String,
    en: String,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    format: u32,
    name: Label,
    version: String,
    /// Seconds between refreshes of the view.
    interval: u32,
    view: View,
    #[serde(default)]
    actions: Vec<Action>,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct View {
    command: String,
    #[serde(default)]
    meters: Vec<MeterDef>,
    #[serde(default)]
    columns: Vec<Label>,
}

#[derive(Deserialize, Serialize, Debug)]
#[serde(deny_unknown_fields)]
struct MeterDef {
    id: String,
    label: Label,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Action {
    id: String,
    label: Label,
    command: String,
}

/// One installed add-on, as saved.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: Uuid,
    /// The name of a built-in, or `owner/repo` on GitHub.
    source: String,
    commit: Option<String>,
    /// Of the text approved (or, imported, the one the other computer had).
    sha256: String,
    control: bool,
    /// `None`: a built-in (its text is in the program), or imported and not fetched.
    text: Option<String>,
}

impl Entry {
    fn text(&self) -> Option<&str> {
        builtin(&self.source).or(self.text.as_deref())
    }

    /// What must be approved for it to run as it is now.
    fn need(&self, text: &str) -> Need {
        let commit = self.commit.as_deref();
        addon_need(self.id, &self.source, commit, &sha256(text), self.control)
    }

    /// The description, only if exactly it is approved.
    fn approved(&self, approved: &Approved) -> Res<Option<Descriptor>> {
        let Some(text) = self.text() else {
            return Ok(None);
        };
        let yes = approved.has(&self.need(text)).map_err(|e| {
            tr!(
                "Nie udało się odczytać zgód: {e}",
                "Could not read the approvals: {e}"
            )
        })?;
        Ok(if yes { describe(text).ok() } else { None })
    }
}

/// An add-on of an export file.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub(crate) struct Exported {
    pub source: String,
    commit: Option<String>,
    sha256: String,
}

fn builtin(source: &str) -> Option<&'static str> {
    BUILTIN.iter().find(|b| b.0 == source).map(|b| b.1)
}

fn sha256(text: &str) -> String {
    hex(text.as_bytes())
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// An add-on's file, checked: nothing unknown, within the limits, nothing that cannot be seen.
fn describe(text: &str) -> Res<Descriptor> {
    let bad = |what: &str| tr!("Nieprawidłowy dodatek: {what}", "Invalid add-on: {what}");
    if text.len() > MAX_TEXT {
        return Err(bad("size"));
    }
    // serde's message quotes the file: made visible.
    let d: Descriptor = serde_json::from_str(text).map_err(|e| bad(&shown(&e.to_string())))?;
    if d.format != 1 {
        return Err(bad("format"));
    }
    if !(3..=3600).contains(&d.interval) {
        return Err(bad("interval"));
    }
    if d.view.meters.len() > MAX_METERS
        || d.view.columns.len() > MAX_COLUMNS
        || d.actions.len() > MAX_ACTIONS
    {
        return Err(bad("meters/columns/actions"));
    }
    let plain = |s: &str| {
        !s.is_empty() && s.chars().count() <= MAX_LABEL && !s.chars().any(model::hidden_char)
    };
    let labels = [&d.name]
        .into_iter()
        .chain(d.view.meters.iter().map(|m| &m.label))
        .chain(&d.view.columns)
        .chain(d.actions.iter().map(|a| &a.label));
    for l in labels {
        if !plain(&l.pl) || !plain(&l.en) {
            return Err(bad("label"));
        }
    }
    if !plain(&d.version) {
        return Err(bad("version"));
    }
    for command in [&d.view.command]
        .into_iter()
        .chain(d.actions.iter().map(|a| &a.command))
    {
        // Also what reads as a space or as nothing, but is not one to the shell.
        let hidden = |c: char| {
            !matches!(c, ' ' | '\n' | '\t')
                && (c.is_whitespace()
                    || model::hidden_char(c)
                    || matches!(
                        c,
                        '\u{115f}' | '\u{1160}' | '\u{2800}' | '\u{3164}' | '\u{ffa0}'
                    ))
        };
        if command.trim().is_empty() || command.len() > MAX_COMMAND || command.chars().any(hidden) {
            return Err(bad("command"));
        }
    }
    let meters: Vec<&str> = d.view.meters.iter().map(|m| m.id.as_str()).collect();
    let actions: Vec<&str> = d.actions.iter().map(|a| a.id.as_str()).collect();
    for ids in [meters, actions] {
        let mut seen = HashSet::new();
        let ok = |id: &str| {
            (1..=32).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        };
        if !ids.into_iter().all(|id| ok(id) && seen.insert(id)) {
            return Err(bad("id"));
        }
    }
    Ok(d)
}

/// Also what goes after `sh -s --`: no shell or option can read it as anything else.
fn row_id(id: &str) -> bool {
    id.len() <= 128
        && id.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

#[derive(Serialize, Debug)]
pub struct Meter {
    id: String,
    value: f64,
    max: f64,
    unit: &'static str,
}

#[derive(Serialize, Debug)]
pub struct Row {
    id: String,
    cells: Vec<String>,
}

#[derive(Serialize, Debug)]
pub struct AddonData {
    meters: Vec<Meter>,
    rows: Vec<Row>,
    more: bool,
}

/// The view command's answer: `meter id value max unit` and `row id cell...`, tab separated.
/// Anything else refuses all of it.
fn answer(d: &Descriptor, out: &[u8]) -> Res<AddonData> {
    let bad = || {
        trs!(
            "Serwer odpowiedział w nieznany sposób.",
            "The server's answer is not understood."
        )
        .to_string()
    };
    let text = std::str::from_utf8(out).map_err(|_| bad())?;
    let mut data = AddonData {
        meters: Vec::new(),
        rows: Vec::new(),
        more: false,
    };
    let (mut meters, mut rows) = (HashSet::new(), HashSet::new());
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields[..] {
            ["meter", id, value, max, unit] => {
                let number = |s: &str| {
                    s.parse::<f64>()
                        .ok()
                        .filter(|n| n.is_finite() && *n >= 0.0)
                        .ok_or_else(bad)
                };
                let unit = match unit {
                    "%" => "%",
                    "B" => "B",
                    _ => return Err(bad()),
                };
                if !d.view.meters.iter().any(|m| m.id == id) || !meters.insert(id) {
                    return Err(bad());
                }
                data.meters.push(Meter {
                    id: id.into(),
                    value: number(value)?,
                    max: number(max)?,
                    unit,
                });
            }
            ["row", id, ref cells @ ..] => {
                if !row_id(id) || cells.len() != d.view.columns.len() || !rows.insert(id) {
                    return Err(bad());
                }
                if data.rows.len() == MAX_ROWS {
                    data.more = true;
                    continue;
                }
                let cell = |c: &&str| shown(&c.chars().take(MAX_CELL).collect::<String>());
                data.rows.push(Row {
                    id: id.into(),
                    cells: cells.iter().map(cell).collect(),
                });
            }
            _ => return Err(bad()),
        }
    }
    Ok(data)
}

/// One change of `plugins.json` at a time.
fn writing() -> MutexGuard<'static, ()> {
    static WRITE: Mutex<()> = Mutex::new(());
    WRITE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The installed add-ons. A file that cannot be read is an error, so it is never written over.
fn load(data: &Path) -> Res<Vec<Entry>> {
    let path = data.join(FILE);
    let shown_path = path.display();
    let failed = |e: String| {
        tr!(
            "Nie udało się odczytać listy dodatków ({shown_path}): {e}",
            "Could not read the list of add-ons ({shown_path}): {e}"
        )
    };
    let file = match vault::open_file(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed(e.to_string())),
    };
    let mut text = String::new();
    file.take(MAX_FILE + 1)
        .read_to_string(&mut text)
        .map_err(|e| failed(e.to_string()))?;
    if text.len() as u64 > MAX_FILE {
        return Err(failed(trs!("za duży plik", "the file is too large").into()));
    }
    serde_json::from_str(&text).map_err(|e| failed(shown(&e.to_string())))
}

fn save(data: &Path, list: &[Entry]) -> Res<()> {
    let path = data.join(FILE);
    let text = serde_json::to_vec_pretty(list).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(data)
        .map_err(|e| e.to_string())
        .and_then(|()| vault::write_atomic(&path, &text, &path, None).map_err(|e| e.to_string()))
        .map_err(|e| {
            tr!(
                "Nie udało się zapisać listy dodatków: {e}",
                "Could not save the list of add-ons: {e}"
            )
        })
}

fn find(data: &Path, id: &str) -> Res<Entry> {
    load(data)?
        .into_iter()
        .find(|e| e.id.to_string() == id)
        .ok_or_else(|| {
            trs!(
                "Ten dodatek nie jest już zainstalowany.",
                "This add-on is no longer installed."
            )
            .into()
        })
}

pub(crate) fn export(data: &Path) -> Res<Vec<Exported>> {
    Ok(load(data)?
        .into_iter()
        .map(|e| Exported {
            source: e.source,
            commit: e.commit,
            sha256: e.sha256,
        })
        .collect())
}

/// What an export file says about add-ons, before anything of the file is taken.
pub(crate) fn check_exported(list: &[Exported]) -> Result<(), ()> {
    let ok = |a: &Exported| {
        is_hex(&a.sha256, 64)
            && match &a.commit {
                None => builtin(&a.source).is_some(),
                Some(c) => is_hex(c, 40) && parse_repo(&a.source).is_some_and(|r| r == a.source),
            }
    };
    (list.len() <= MAX_ADDONS && list.iter().all(ok))
        .then_some(())
        .ok_or(())
}

/// Adds the add-ons of an export file that are not here: not fetched and not approved.
pub(crate) fn import(data: &Path, add: &[Exported]) -> Res<()> {
    let _one = writing();
    if add.is_empty() {
        return Ok(());
    }
    let mut list = load(data)?;
    let before = list.len();
    for a in add {
        if !list
            .iter()
            .any(|e| e.source.eq_ignore_ascii_case(&a.source))
        {
            if list.len() >= MAX_ADDONS {
                return Err(too_many());
            }
            list.push(Entry {
                id: Uuid::new_v4(),
                source: a.source.clone(),
                commit: a.commit.clone(),
                sha256: a.sha256.clone(),
                control: false,
                text: None,
            });
        }
    }
    if list.len() == before {
        return Ok(());
    }
    save(data, &list)
}

fn too_many() -> String {
    tr!(
        "Za dużo dodatków (najwyżej {}).",
        "Too many add-ons (at most {}).",
        MAX_ADDONS
    )
}

/// `owner/repo` or `https://github.com/owner/repo`, nothing else.
fn parse_repo(input: &str) -> Option<String> {
    let path = input.strip_prefix("https://github.com/").unwrap_or(input);
    let (owner, repo) = path.split_once('/')?;
    let owner_ok = (1..=39).contains(&owner.len())
        && !owner.starts_with('-')
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let repo_ok = (1..=100).contains(&repo.len())
        && !matches!(repo, "." | "..")
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
    (owner_ok && repo_ok).then(|| path.into())
}

/// The body of a 200 answer of at most `limit` bytes.
fn get(url: &str, accept: &str, limit: usize) -> Res<String> {
    let failed = |e: String| {
        tr!(
            "Nie udało się pobrać dodatku z GitHuba: {e}",
            "Could not get the add-on from GitHub: {e}"
        )
    };
    let mut answer = crate::updates::agent()
        .get(url)
        .header("Accept", accept)
        .call()
        .map_err(|e| failed(e.to_string()))?;
    if answer.status().as_u16() != 200 {
        return Err(failed(format!("HTTP {}", answer.status().as_u16())));
    }
    let bytes = answer
        .body_mut()
        .with_config()
        .limit(limit as u64 + 1)
        .read_to_vec()
        .map_err(|e| failed(e.to_string()))?;
    if bytes.len() > limit {
        return Err(failed(trs!("za duży plik", "the file is too large").into()));
    }
    String::from_utf8(bytes).map_err(|_| failed("UTF-8".into()))
}

/// The newest commit of the repository's default branch.
fn head(repo: &str) -> Res<String> {
    let url = format!("https://api.github.com/repos/{repo}/commits/HEAD");
    let commit = get(&url, "application/vnd.github.sha", 40)?;
    if !is_hex(&commit, 40) {
        return Err(trs!(
            "GitHub nie podał wersji repozytorium.",
            "GitHub did not say the repository's version."
        )
        .into());
    }
    Ok(commit)
}

fn file_at(repo: &str, commit: &str) -> Res<String> {
    let url = format!("https://raw.githubusercontent.com/{repo}/{commit}/mugs-addon.json");
    get(&url, "*/*", MAX_TEXT)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum From {
    Builtin { name: String },
    Github { repo: String },
    Installed { id: String },
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    label: Option<Label>,
    /// Exactly what runs: nothing hidden gets past [`describe`].
    lines: Vec<String>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AddonPreview {
    digest: String,
    name: Label,
    owner: String,
    source: String,
    verified: bool,
    version: String,
    commit: Option<String>,
    sha256: String,
    /// Installed, approved and with this very content already.
    unchanged: bool,
    commands: Vec<Shown>,
    has_actions: bool,
}

/// What the last preview showed: the only thing that can be installed.
struct Pending {
    digest: String,
    session: u64,
    source: String,
    commit: Option<String>,
    text: String,
}

fn pending() -> MutexGuard<'static, Option<Pending>> {
    static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
    PENDING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The source, commit and text to preview.
fn resolve(data: &Path, approved: &Approved, from: From) -> Res<(String, Option<String>, String)> {
    let built = |name: &str| {
        builtin(name)
            .map(|t| (name.to_string(), None, t.to_string()))
            .ok_or_else(|| trs!("Nie ma takiego dodatku.", "There is no such add-on.").to_string())
    };
    let newest = |repo: String| {
        let commit = head(&repo)?;
        let text = file_at(&repo, &commit)?;
        Ok((repo, Some(commit), text))
    };
    match from {
        From::Builtin { name } => built(&name),
        From::Github { repo } => newest(parse_repo(&repo).ok_or_else(|| {
            trs!(
                "Podaj repozytorium jako właściciel/nazwa.",
                "Give the repository as owner/name."
            )
            .to_string()
        })?),
        From::Installed { id } => {
            let e = find(data, &id)?;
            if builtin(&e.source).is_some() {
                return built(&e.source);
            }
            // The file may have been changed by hand: it goes into an address.
            let Some(repo) = parse_repo(&e.source).filter(|r| *r == e.source) else {
                return Err(trs!("Nie ma takiego dodatku.", "There is no such add-on.").into());
            };
            // Ready: an update. Not approved: what is here is to be approved first. Imported,
            // without text: the newest version, never the file's commit (GitHub serves a
            // fork's commits under the parent's address).
            let ready = e.approved(approved)?.is_some();
            match e.text {
                Some(text) if !ready => Ok((repo, e.commit, text)),
                _ => newest(repo),
            }
        }
    }
}

fn preview(data: &Path, approved: &Approved, session: u64, from: From) -> Res<AddonPreview> {
    let (source, commit, text) = resolve(data, approved, from)?;
    let d = describe(&text)?;
    let sha = sha256(&text);
    let digest = sha256(&serde_json::to_string(&(&source, &commit, &sha)).expect("plain data"));
    let here = load(data)?
        .into_iter()
        .find(|e| e.source.eq_ignore_ascii_case(&source));
    let unchanged = match here {
        Some(e) => e.sha256 == sha && e.approved(approved)?.is_some(),
        None => false,
    };
    let lines = |c: &str| c.split('\n').map(String::from).collect();
    let commands = [Shown {
        label: None,
        lines: lines(&d.view.command),
    }]
    .into_iter()
    .chain(d.actions.iter().map(|a| Shown {
        label: Some(a.label.clone()),
        lines: lines(&a.command),
    }))
    .collect();
    let verified = builtin(&source).is_some();
    let out = AddonPreview {
        digest: digest.clone(),
        name: d.name,
        owner: match source.split_once('/') {
            Some((owner, _)) if !verified => owner.into(),
            _ => "Mugs".into(),
        },
        source: source.clone(),
        verified,
        version: d.version,
        commit: commit.clone(),
        sha256: sha,
        unchanged,
        commands,
        has_actions: !d.actions.is_empty(),
    };
    *pending() = Some(Pending {
        digest,
        session,
        source,
        commit,
        text,
    });
    Ok(out)
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Addon {
    id: String,
    /// `None`: not fetched yet.
    name: Option<Label>,
    source: String,
    verified: bool,
    version: Option<String>,
    commit: Option<String>,
    state: &'static str,
    control: bool,
    interval: u32,
    meters: Vec<MeterDef>,
    columns: Vec<Label>,
    actions: Vec<ActionName>,
}

#[derive(Serialize, Debug)]
struct ActionName {
    id: String,
    label: Label,
}

fn addon(e: &Entry, approved: &Approved) -> Res<Addon> {
    let ready = e.approved(approved)?.is_some();
    let mut out = Addon {
        id: e.id.to_string(),
        name: None,
        source: e.source.clone(),
        verified: builtin(&e.source).is_some(),
        version: None,
        commit: e.commit.clone(),
        state: if ready { "ready" } else { "needsApproval" },
        control: e.control,
        interval: 0,
        meters: Vec::new(),
        columns: Vec::new(),
        actions: Vec::new(),
    };
    if let Some(d) = e.text().and_then(|t| describe(t).ok()) {
        out.name = Some(d.name);
        out.version = Some(d.version);
        out.interval = d.interval;
        out.meters = d.view.meters;
        out.columns = d.view.columns;
        out.actions = d
            .actions
            .into_iter()
            .map(|a| ActionName {
                id: a.id,
                label: a.label,
            })
            .collect();
    }
    Ok(out)
}

/// Installs (or replaces, under its id) what the preview `digest` showed, and approves it.
fn install(
    data: &Path,
    approved: &Approved,
    session: u64,
    digest: &str,
    control: bool,
) -> Res<Addon> {
    let again = || trs!("Wyświetl dodatek jeszcze raz.", "Show the add-on again.").to_string();
    let p = pending()
        .take_if(|p| p.digest == digest && p.session == session)
        .ok_or_else(again)?;
    if control && describe(&p.text)?.actions.is_empty() {
        return Err(trs!(
            "Ten dodatek niczego nie steruje.",
            "This add-on controls nothing."
        )
        .into());
    }
    let _one = writing();
    let mut list = load(data)?;
    let old = list
        .iter()
        .position(|e| e.source.eq_ignore_ascii_case(&p.source));
    if old.is_none() && list.len() >= MAX_ADDONS {
        return Err(too_many());
    }
    let entry = Entry {
        id: old.map_or_else(Uuid::new_v4, |i| list[i].id),
        sha256: sha256(&p.text),
        control,
        text: builtin(&p.source).is_none().then(|| p.text.clone()),
        source: p.source,
        commit: p.commit,
    };
    match old {
        Some(i) => list[i] = entry.clone(),
        None => list.push(entry.clone()),
    }
    // Saved first: a failed write leaves the old version approved; a failed approval only asks.
    save(data, &list)?;
    approved.approve(&[entry.need(&p.text)]).map_err(|e| {
        tr!(
            "Nie udało się zapisać zgody: {e}",
            "Could not save the approval: {e}"
        )
    })?;
    addon(&entry, approved)
}

fn remove(data: &Path, approved: &Approved, id: &str) -> Res<()> {
    let _one = writing();
    let mut list = load(data)?;
    let Some(i) = list.iter().position(|e| e.id.to_string() == id) else {
        return Ok(());
    };
    // The approval first: what stays after a failed write cannot run.
    approved.revoke(list[i].id).map_err(|e| {
        tr!(
            "Nie udało się cofnąć zgody: {e}",
            "Could not withdraw the approval: {e}"
        )
    })?;
    list.remove(i);
    save(data, &list)
}

/// What to run for the view (`act` none) or for an action on a row, if approved as it is now.
fn prepare(
    data: &Path,
    approved: &Approved,
    id: &str,
    act: Option<(&str, &str)>,
) -> Res<(Descriptor, Run)> {
    let e = find(data, id)?;
    let d = e.approved(approved)?.ok_or_else(|| {
        trs!(
            "Dodatek czeka na zatwierdzenie.",
            "The add-on waits for approval."
        )
        .to_string()
    })?;
    let (command, script, timeout) = match act {
        None => ("exec sh -s".to_string(), &d.view.command, VIEW_TIME),
        Some((action, row)) => {
            let found = d.actions.iter().find(|a| a.id == action);
            let Some(a) = found.filter(|_| e.control && row_id(row)) else {
                return Err(trs!(
                    "Tej akcji nie wolno wykonać.",
                    "This action is not allowed."
                )
                .into());
            };
            (format!("exec sh -s -- {row}"), &a.command, ACTION_TIME)
        }
    };
    let run = Run {
        command,
        // In braces: the shell reads it all before running it, and no part of it reads the rest.
        stdin: Some(format!("{{\n{script}\n}} </dev/null\n").into_bytes()),
        limit: MAX_OUT,
        timeout,
    };
    Ok((d, run))
}

/// Runs on the session's server, one add-on command at a time; the answer only while the file
/// stayed unlocked.
async fn run(
    sessions: &Sessions,
    store: &Store,
    session: u64,
    id: &str,
    act: Option<(&str, &str)>,
) -> Res<(Descriptor, Vec<u8>)> {
    let unlocked = store.session()?;
    let slot = sessions.sftp_slot(session)?;
    if !slot.is_ssh() {
        return Err(trs!(
            "Dodatki działają tylko w sesjach SSH.",
            "Add-ons work in SSH sessions only."
        )
        .into());
    }
    let _one = slot.addon.lock().await;
    let same = || {
        if store.session()? == unlocked {
            Ok::<_, String>(())
        } else {
            Err(trs!(
                "Plik z hostami był w międzyczasie zablokowany.",
                "The hosts file was locked in the meantime."
            )
            .into())
        }
    };
    // Looked at after the wait: locked or removed meanwhile, nothing runs.
    same()?;
    let (d, run) = prepare(&store.data, sessions.approved(), id, act)?;
    let ran = sessions.exec(session, run)?.await;
    same()?;
    let lost = || {
        trs!(
            "Utracono połączenie z serwerem.",
            "The connection to the server was lost."
        )
        .to_string()
    };
    let ran = ran.map_err(|_| lost())?.map_err(|e| match e {
        ssh::ExecError::Refused => trs!(
            "Serwer nie pozwala uruchomić polecenia.",
            "The server does not allow running the command."
        )
        .to_string(),
        ssh::ExecError::Timeout => {
            trs!("Polecenie trwało za długo.", "The command took too long.").to_string()
        }
        ssh::ExecError::TooLarge => trs!(
            "Polecenie odpowiedziało zbyt dużą ilością danych.",
            "The command answered with too much data."
        )
        .to_string(),
        ssh::ExecError::Lost => lost(),
    })?;
    if ran.status != Some(0) {
        let said = String::from_utf8_lossy(&ran.err);
        let said: Vec<String> = said.trim().lines().map(shown).collect();
        let code = ran.status.map_or("?".into(), |c| c.to_string());
        return Err(tr!(
            "Polecenie nie powiodło się (kod {code}).\n{}",
            "The command failed (code {code}).\n{}",
            said.join("\n")
        )
        .trim_end()
        .to_string());
    }
    Ok((d, ran.out))
}

#[derive(Serialize)]
pub struct Builtin {
    name: &'static str,
    label: Label,
}

#[derive(Serialize)]
pub struct List {
    installed: Vec<Addon>,
    /// The built-ins not installed.
    builtin: Vec<Builtin>,
}

fn list(data: &Path, approved: &Approved) -> Res<List> {
    let entries = load(data)?;
    let builtin = BUILTIN
        .iter()
        .filter(|(name, _)| !entries.iter().any(|e| e.source == *name))
        .map(|&(name, text)| {
            let label = describe(text)?.name;
            Ok(Builtin { name, label })
        })
        .collect::<Res<_>>()?;
    Ok(List {
        installed: entries
            .iter()
            .map(|e| addon(e, approved))
            .collect::<Res<_>>()?,
        builtin,
    })
}

#[tauri::command(async)]
pub fn addons_list(sessions: State<'_, Sessions>, store: State<'_, Store>) -> Res<List> {
    open_and_enabled(&store)?;
    list(&store.data, sessions.approved())
}

/// Shows an add-on before it is installed, updated or approved; its text stays here.
#[tauri::command(async)]
pub fn addon_preview(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    from: From,
) -> Res<AddonPreview> {
    let session = store.session()?;
    enabled()?;
    preview(&store.data, sessions.approved(), session, from)
}

#[tauri::command(async)]
pub fn addon_install(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    digest: String,
    control: bool,
) -> Res<Addon> {
    let session = store.session()?;
    enabled()?;
    install(&store.data, sessions.approved(), session, &digest, control)
}

#[tauri::command(async)]
pub fn addon_remove(sessions: State<'_, Sessions>, store: State<'_, Store>, id: String) -> Res<()> {
    open_and_enabled(&store)?;
    remove(&store.data, sessions.approved(), &id)
}

#[tauri::command]
pub async fn addon_view(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    session: u64,
    id: String,
) -> Res<AddonData> {
    open_and_enabled(&store)?;
    let (d, out) = run(&sessions, &store, session, &id, None).await?;
    answer(&d, &out)
}

#[tauri::command]
pub async fn addon_action(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    session: u64,
    id: String,
    action: String,
    row: String,
) -> Res<()> {
    open_and_enabled(&store)?;
    run(&sessions, &store, session, &id, Some((&action, &row))).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn docker() -> Value {
        serde_json::from_str(builtin("docker").unwrap()).unwrap()
    }

    #[test]
    fn built_ins_pass_the_checks_and_ask_for_no_root() {
        for (name, text) in BUILTIN {
            describe(text).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(!text.contains("sudo"), "{name}");
        }
    }

    #[test]
    fn a_file_with_anything_unknown_hidden_or_too_much_is_refused() {
        let refused = |change: fn(&mut Value)| {
            let mut v = docker();
            change(&mut v);
            assert!(describe(&v.to_string()).is_err(), "{v}");
        };
        assert!(describe(&docker().to_string()).is_ok());
        refused(|v| v["root"] = json!(true));
        refused(|v| v["view"]["shell"] = json!("bash"));
        refused(|v| v["actions"][0]["sudo"] = json!(true));
        refused(|v| v["format"] = json!(2));
        refused(|v| v["interval"] = json!(2));
        refused(|v| v["name"]["en"] = json!("a\u{202e}b"));
        refused(|v| v["name"]["pl"] = json!("x".repeat(65)));
        refused(|v| v["view"]["command"] = json!("ls\r"));
        refused(|v| v["view"]["command"] = json!("ls \u{200b}"));
        refused(|v| v["view"]["command"] = json!("x".repeat(MAX_COMMAND + 1)));
        for c in "\u{a0}\u{3000}\u{2028}\u{2800}\u{3164}\u{ffa0}\u{115f}\u{1160}".chars() {
            for at in ["view", "action"] {
                let mut v = docker();
                let command = json!(format!("echo a{c}b"));
                match at {
                    "view" => v["view"]["command"] = command,
                    _ => v["actions"][0]["command"] = command,
                }
                assert!(describe(&v.to_string()).is_err(), "{at} {c:?}");
            }
        }
        let mut polish = docker();
        polish["view"]["command"] = json!("echo 'zażółć gęślą jaźń ŁÓDŹ'");
        assert!(describe(&polish.to_string()).is_ok());
        refused(|v| v["actions"][1]["id"] = json!("start"));
        refused(|v| v["actions"][0]["id"] = json!("Start"));
        refused(|v| {
            let c = v["view"]["columns"][0].clone();
            v["view"]["columns"] = json!(vec![c; MAX_COLUMNS + 1]);
        });
        refused(|v| v["version"] = json!("x".repeat(MAX_TEXT)));
    }

    #[test]
    fn only_a_well_formed_answer_is_taken() {
        let monitor = describe(builtin("monitor").unwrap()).unwrap();
        let docker = describe(builtin("docker").unwrap()).unwrap();
        let m = answer(&monitor, b"meter\tcpu\t12\t100\t%\n").unwrap();
        assert_eq!((m.meters[0].value, m.meters[0].unit), (12.0, "%"));
        for bad in [
            "meter\tcpu\tNaN\t100\t%",
            "meter\tcpu\tinf\t100\t%",
            "meter\tcpu\t-1\t100\t%",
            "meter\tgpu\t1\t100\t%",
            "meter\tcpu\t1\t100\tGB",
            "meter\tcpu\t1\t100\t%\nmeter\tcpu\t1\t100\t%",
            "hello",
            "\n",
        ] {
            assert!(answer(&monitor, bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(answer(&monitor, b"meter\tcpu\t1\t100\t%\xff").is_err());
        for bad in ["-x", "a b", "a;b", "_a", ""] {
            let line = format!("row\t{bad}\ta\tb\tc");
            assert!(answer(&docker, line.as_bytes()).is_err(), "{bad}");
        }
        assert!(answer(&docker, b"row\tx\ta\tb").is_err(), "columns");
        let long = format!("row\tx\ta\x1b[0m\t{}\tc", "y".repeat(300));
        let cells = &answer(&docker, long.as_bytes()).unwrap().rows[0].cells;
        assert_eq!((cells[0].as_str(), cells[1].len()), ("a\\e[0m", MAX_CELL));
        let many: String = (0..201).map(|i| format!("row\tr{i}\ta\tb\tc\n")).collect();
        let d = answer(&docker, many.as_bytes()).unwrap();
        assert_eq!((d.rows.len(), d.more), (MAX_ROWS, true));
    }

    /// The test of [`pending`]: one, as the slot is the program's.
    #[test]
    fn install_approves_what_was_shown_and_the_level_given() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let approved = Approved::new(data.join("approvals"));
        let show = |name: &str| {
            let from = From::Builtin { name: name.into() };
            preview(data, &approved, 1, from).unwrap()
        };
        let p = show("docker");
        assert!(!p.unchanged && p.has_actions && p.verified && p.commands.len() == 4);
        assert!(
            install(data, &approved, 2, &p.digest, false).is_err(),
            "locked since"
        );
        assert!(install(data, &approved, 1, "other", false).is_err());
        let a = install(data, &approved, 1, &p.digest, false).unwrap();
        assert_eq!(a.state, "ready");
        assert!(prepare(data, &approved, &a.id, None).is_ok());
        let act = |row| prepare(data, &approved, &a.id, Some(("stop", row)));
        assert!(act("abc").is_err(), "no control");

        let p = show("docker");
        assert!(p.unchanged);
        let b = install(data, &approved, 1, &p.digest, true).unwrap();
        assert_eq!((&b.id, b.control), (&a.id, true));
        let (_, run) = prepare(data, &approved, &a.id, Some(("stop", "abc"))).unwrap();
        assert_eq!(run.command, "exec sh -s -- abc");
        assert_eq!(run.stdin.unwrap(), b"{\ndocker stop \"$1\"\n} </dev/null\n");
        assert!(act("a;reboot").is_err() && act("-a").is_err());

        // Edited by hand: the level on disk is not the one approved.
        let mut list = load(data).unwrap();
        list[0].control = false;
        save(data, &list).unwrap();
        assert!(prepare(data, &approved, &a.id, None).is_err());

        let p = show("monitor");
        assert!(
            install(data, &approved, 1, &p.digest, true).is_err(),
            "nothing to control"
        );

        remove(data, &approved, &a.id).unwrap();
        assert!(load(data).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(data.join("approvals")).unwrap(), "");
    }

    #[test]
    fn a_damaged_list_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        std::fs::write(data.join(FILE), "{oops").unwrap();
        let add = [Exported {
            source: "monitor".into(),
            commit: None,
            sha256: "0".repeat(64),
        }];
        assert!(load(data).is_err() && import(data, &add).is_err());
        assert_eq!(std::fs::read_to_string(data.join(FILE)).unwrap(), "{oops");
    }

    #[test]
    fn an_import_adds_without_approval_and_refuses_bad_values() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let approved = Approved::new(data.join("approvals"));
        let of = |source: &str, commit: Option<&str>, sha256: String| Exported {
            source: source.into(),
            commit: commit.map(String::from),
            sha256,
        };
        let (commit, sha) = ("a".repeat(40), "b".repeat(64));
        let good = [
            of("monitor", None, sha.clone()),
            of("o/r", Some(&commit), sha.clone()),
        ];
        check_exported(&good).unwrap();
        for bad in [
            of("o/r", Some(&commit), "B".repeat(64)),
            of("o/r", Some("HEAD"), sha.clone()),
            of("o/r", None, sha.clone()),
            of("o/..", Some(&commit), sha.clone()),
            of("https://github.com/o/r", Some(&commit), sha.clone()),
        ] {
            assert!(
                check_exported(std::slice::from_ref(&bad)).is_err(),
                "{bad:?}"
            );
        }
        import(data, &good).unwrap();
        import(data, &good).unwrap();
        assert_eq!(export(data).unwrap(), good);
        let l = list(data, &approved).unwrap();
        assert!(l.installed.iter().all(|a| a.state == "needsApproval"));
        assert_eq!(l.builtin.len(), 1);
    }

    #[test]
    fn repository_addresses() {
        for ok in ["o/r", "https://github.com/My-org/a.b_c"] {
            assert!(parse_repo(ok).is_some(), "{ok}");
        }
        for bad in [
            "o",
            "o/r/",
            "o/r/x",
            "o/..",
            "-o/r",
            "o/r?x",
            "http://github.com/o/r",
            "https://example.com/o/r",
            " o/r",
        ] {
            assert!(parse_repo(bad).is_none(), "{bad}");
        }
    }

    #[test]
    #[ignore = "asks GitHub"]
    fn github_answers_with_a_commit() {
        let commit = head("octocat/Hello-World").unwrap();
        assert!(
            file_at("octocat/Hello-World", &commit).is_err(),
            "no add-on there"
        );
    }

    /// The built-in monitor on this machine, run as the server would run it.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_monitor_command_answers_what_is_read() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let d = describe(builtin("monitor").unwrap()).unwrap();
        let mut sh = Command::new("sh")
            .arg("-s")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let script = format!("{{\n{}\n}} </dev/null\n", d.view.command);
        sh.stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        let out = sh.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(answer(&d, &out.stdout).unwrap().meters.len(), 3);
    }
}
