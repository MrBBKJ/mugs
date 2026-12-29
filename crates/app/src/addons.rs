//! Add-ons: one JSON file that names commands to show (meters, a table) and commands to run,
//! on the SSH server of a session. Official ones are files of `addons/` in our repository, their
//! SHA-256 written in here; others come from a GitHub repository at one commit. Nothing runs
//! before the user approved exactly that text, source and level on this computer
//! ([`crate::approvals`]). The page never sends a command: it previews, approves what was
//! previewed and names what to run. The list is this computer's (`plugins.json`, never synced).

use std::collections::{BTreeMap, HashSet};
use std::io::Read as _;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::State;
use tauri::ipc::{Channel, InvokeResponseBody};
use uuid::Uuid;

use crate::approvals::{Approved, Need, addon_need, hex, shown};
use crate::sessions::{OpenError, Opened, Run, Sessions};
use crate::store::Store;

type Res<T> = Result<T, String>;

/// An add-on of ours: `addons/{name}.json`, only with exactly this text.
struct Official {
    name: &'static str,
    sha256: &'static str,
    /// Its name in the list, before the file is fetched.
    label: (&'static str, &'static str),
}

const OFFICIAL: [Official; 7] = [
    Official {
        name: "monitor",
        sha256: "5c1eca30d8497a94f561610c4449a7473e6455b31079135b1b6278e5378badef",
        label: ("Monitor zasobów", "Resource monitor"),
    },
    Official {
        name: "services",
        sha256: "59f3dfc0eac733d92690aa3044e5502ee48be5ee787793a5c500da7380ef4e65",
        label: ("Usługi i logi", "Services and logs"),
    },
    Official {
        name: "docker",
        sha256: "424af23b482a28b79e2e28971ec0b3df8e994d3abbac9fefeb26405f25cd8d38",
        label: ("Docker", "Docker"),
    },
    Official {
        name: "disks",
        sha256: "22485fcfbcdb30ca305bb6afa70db4b1ca9f37e679b1ba515b01efcdd48d2144",
        label: ("Dyski", "Disks"),
    },
    Official {
        name: "network",
        sha256: "64b7477e55956b0588f19c8e9329ac87bb54b103ac526ef68c99134bca5369f0",
        label: ("Sieć", "Network"),
    },
    Official {
        name: "updates",
        sha256: "928fb7aac51af435c777714d0a8301f6b19330270ccfce1363e90cb5ca27d93d",
        label: ("Aktualizacje", "Updates"),
    },
    Official {
        name: "security",
        sha256: "5905e8074694163770c4e6417653e110c0289a700581413a936bdf84bcbfe49b",
        label: ("Bezpieczeństwo", "Security"),
    },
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
const MAX_VIEWS: usize = 6;
const MAX_PARAMS: usize = 4;
const MAX_OPTIONS: usize = 32;
const MAX_TERMINAL_COMMAND: usize = 1024;
const MAX_ROWS: usize = 200;
const MAX_CELL: usize = 256;
/// Of a view command's answer.
const MAX_OUT: usize = 64 * 1024;
/// Of an action's text.
const MAX_TEXT_OUT: usize = 128 * 1024;
const VIEW_TIME: Duration = Duration::from_secs(10);
const ACTION_TIME: Duration = Duration::from_secs(30);
/// Exit codes a format 2 command says its state with: a program it requires is missing
/// (written by [`prologue`]), or the user lacks the rights (written by the add-on).
const MISSING: u32 = 69;
const DENIED: u32 = 77;
/// Where servers keep the administrator's programs. No `'`, `\` or `!`: it goes into a
/// terminal's command line too.
const SBIN: &str = r#"PATH="$PATH:/usr/sbin:/sbin"; export PATH"#;

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Label {
    pl: String,
    en: String,
}

/// Read first and alone: a newer format is not told as a damaged file.
#[derive(Deserialize)]
struct Format {
    format: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct V1 {
    format: u32,
    name: Label,
    version: String,
    interval: u32,
    view: ViewV1,
    #[serde(default)]
    actions: Vec<ActionV1>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewV1 {
    command: String,
    #[serde(default)]
    meters: Vec<MeterDef>,
    #[serde(default)]
    columns: Vec<Label>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionV1 {
    id: String,
    label: Label,
    command: String,
}

/// A file of format 2; format 1 is read into it, as one view.
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    format: u32,
    name: Label,
    version: String,
    /// Seconds between refreshes of a view.
    interval: u32,
    views: Vec<View>,
}

/// `uname -s` to the programs needed there.
type Requires = BTreeMap<String, Vec<String>>;

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct View {
    id: String,
    label: Label,
    #[serde(default)]
    requires: Option<Requires>,
    command: String,
    #[serde(default)]
    meters: Vec<MeterDef>,
    #[serde(default)]
    columns: Vec<Label>,
    #[serde(default)]
    actions: Vec<Action>,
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
    /// Run on a row (`$1`), or on the view.
    #[serde(default = "on_row")]
    row: bool,
    #[serde(default)]
    output: Option<Output>,
    #[serde(default)]
    params: Vec<Param>,
}

fn on_row() -> bool {
    true
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Output {
    Text,
    Terminal,
}

/// Picked from `options`, or typed into a field that starts with `default`.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
struct Param {
    id: String,
    label: Label,
    #[serde(default)]
    options: Option<Vec<String>>,
    #[serde(default)]
    default: Option<String>,
}

/// One installed add-on, as saved.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: Uuid,
    /// The name of an official add-on, or `owner/repo` on GitHub.
    source: String,
    commit: Option<String>,
    /// Of the text approved (or, imported, the one the other computer had).
    sha256: String,
    control: bool,
    /// `None`: imported and not fetched.
    text: Option<String>,
}

impl Entry {
    fn text(&self) -> Option<&str> {
        self.text.as_deref()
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
        // An official one runs only as this version of the program has it: an approval of an
        // older version's text does not carry over.
        if self.commit.is_none() && official(&self.source).is_none_or(|o| sha256(text) != o.sha256)
        {
            return Ok(None);
        }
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

fn official(source: &str) -> Option<&'static Official> {
    OFFICIAL.iter().find(|o| o.name == source)
}

/// An id, or what an official add-on may be called (also one this version does not know).
fn short_name(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn sha256(text: &str) -> String {
    hex(text.as_bytes())
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Ids, each of its kind and only once.
fn ids<'a>(mut ids: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = HashSet::new();
    ids.all(|id| short_name(id) && seen.insert(id))
}

/// A name of a system or of a program in `requires`: it goes into the script.
fn tool_name(s: &str) -> bool {
    s.len() <= 64
        && s.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
}

/// What a parameter may be: nothing a shell or an option can read as anything else.
fn param_value(s: &str) -> bool {
    s.len() <= 128
        && s.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'/')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:@%+=,/-".contains(&b))
}

/// An add-on's file, checked: nothing unknown, within the limits, nothing that cannot be seen.
fn describe(text: &str) -> Res<Descriptor> {
    let bad = |what: &str| tr!("Nieprawidłowy dodatek: {what}", "Invalid add-on: {what}");
    if text.len() > MAX_TEXT {
        return Err(bad("size"));
    }
    // serde's message quotes the file: made visible.
    let damaged = |e: serde_json::Error| bad(&shown(&e.to_string()));
    let format = serde_json::from_str::<Format>(text).map_err(damaged)?;
    let d = match format.format {
        1 => {
            let d: V1 = serde_json::from_str(text).map_err(damaged)?;
            let actions = d.actions.into_iter().map(|a| Action {
                id: a.id,
                label: a.label,
                command: a.command,
                row: true,
                output: None,
                params: Vec::new(),
            });
            Descriptor {
                format: d.format,
                version: d.version,
                interval: d.interval,
                views: vec![View {
                    id: "main".into(),
                    label: d.name.clone(),
                    requires: None,
                    command: d.view.command,
                    meters: d.view.meters,
                    columns: d.view.columns,
                    actions: actions.collect(),
                }],
                name: d.name,
            }
        }
        2 => serde_json::from_str(text).map_err(damaged)?,
        3.. => {
            return Err(trs!(
                "Ten dodatek wymaga nowszej wersji programu: zaktualizuj program.",
                "This add-on needs a newer version of the program: update the program."
            )
            .into());
        }
        0 => return Err(bad("format")),
    };
    if !(3..=3600).contains(&d.interval) {
        return Err(bad("interval"));
    }
    if !(1..=MAX_VIEWS).contains(&d.views.len()) || !ids(d.views.iter().map(|v| v.id.as_str())) {
        return Err(bad("views"));
    }
    let plain = |s: &str| {
        !s.is_empty() && s.chars().count() <= MAX_LABEL && !s.chars().any(model::hidden_char)
    };
    let label = |l: &Label| plain(&l.pl) && plain(&l.en);
    let command =
        |c: &str| !c.trim().is_empty() && c.len() <= MAX_COMMAND && !c.chars().any(model::unseen);
    if !label(&d.name) {
        return Err(bad("label"));
    }
    if !plain(&d.version) {
        return Err(bad("version"));
    }
    for v in &d.views {
        if v.meters.len() > MAX_METERS
            || v.columns.len() > MAX_COLUMNS
            || v.actions.len() > MAX_ACTIONS
        {
            return Err(bad("meters/columns/actions"));
        }
        let mut labels = [&v.label]
            .into_iter()
            .chain(v.meters.iter().map(|m| &m.label))
            .chain(&v.columns)
            .chain(v.actions.iter().map(|a| &a.label))
            .chain(v.actions.iter().flat_map(|a| &a.params).map(|p| &p.label));
        if !labels.all(label) {
            return Err(bad("label"));
        }
        if !ids(v.meters.iter().map(|m| m.id.as_str()))
            || !ids(v.actions.iter().map(|a| a.id.as_str()))
        {
            return Err(bad("id"));
        }
        let requires_ok = v.requires.as_ref().is_none_or(|r| {
            (1..=8).contains(&r.len())
                && r.iter().all(|(os, programs)| {
                    tool_name(os) && programs.len() <= 16 && programs.iter().all(|p| tool_name(p))
                })
        });
        if !requires_ok {
            return Err(bad("requires"));
        }
        if !command(&v.command) {
            return Err(bad("command"));
        }
        for a in &v.actions {
            // Goes in single quotes through the user's login shell, whichever it is.
            let one_line = || {
                a.command.chars().count() <= MAX_TERMINAL_COMMAND
                    && !a.command.contains(['\n', '\t', '\'', '\\', '!'])
            };
            if !command(&a.command) || a.output == Some(Output::Terminal) && !one_line() {
                return Err(bad("command"));
            }
            let param = |p: &Param| match (&p.options, &p.default) {
                (Some(o), None) => {
                    (1..=MAX_OPTIONS).contains(&o.len()) && o.iter().all(|v| param_value(v))
                }
                (None, Some(v)) => v.is_empty() || param_value(v),
                _ => false,
            };
            if a.params.len() > MAX_PARAMS
                || !ids(a.params.iter().map(|p| p.id.as_str()))
                || !a.params.iter().all(param)
            {
                return Err(bad("params"));
            }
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
            .all(|b| b.is_ascii_alphanumeric() || b"_.-@:".contains(&b))
}

/// What a format 2 script starts with: the PATH and the check of `requires`.
fn prologue(requires: Option<&Requires>) -> String {
    let mut s = format!("{SBIN}\n");
    let Some(requires) = requires else {
        return s;
    };
    s.push_str("case \"$(uname -s)\" in\n");
    for (os, programs) in requires {
        let names: String = programs.iter().map(|p| format!(" '{p}'")).collect();
        s.push_str(&format!(
            "'{os}') m=; for p in{names}; do command -v \"$p\" >/dev/null 2>&1 || m=\"$m $p\"; done ;;\n"
        ));
    }
    let systems: Vec<&str> = requires.keys().map(String::as_str).collect();
    s.push_str(&format!(
        "*) m=' {}' ;;\nesac\n[ -z \"$m\" ] || {{ printf 'requires\\t%s\\n' \"${{m# }}\"; exit {MISSING}; }}\n",
        systems.join(" ")
    ));
    s
}

/// What [`prologue`] said is missing: only names the view itself declares.
fn missing(view: &View, out: &[u8]) -> Option<Vec<String>> {
    let names = std::str::from_utf8(out)
        .ok()?
        .strip_prefix("requires\t")?
        .strip_suffix('\n')?;
    let requires = view.requires.as_ref()?;
    let declared =
        |n: &str| requires.contains_key(n) || requires.values().any(|p| p.iter().any(|p| p == n));
    names
        .split(' ')
        .map(|n| declared(n).then(|| n.to_string()))
        .collect()
}

/// An action's text as it can be read: lossy, control and invisible characters written out.
fn readable(out: &[u8]) -> String {
    let mut text = String::new();
    for c in String::from_utf8_lossy(out).replace("\r\n", "\n").chars() {
        if !matches!(c, '\n' | '\t') && (c.is_control() || model::unseen(c)) {
            text.push_str(&format!("<U+{:04X}>", c as u32));
        } else {
            text.push(c);
        }
    }
    text
}

#[derive(Serialize, Debug)]
pub struct Meter {
    id: String,
    value: f64,
    max: f64,
    unit: &'static str,
}

/// In the order rows are shown in.
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum RowState {
    Bad,
    Warn,
    Ok,
    Off,
}

#[derive(Serialize, Debug)]
pub struct Row {
    id: String,
    /// `None`: format 1.
    state: Option<RowState>,
    cells: Vec<String>,
}

#[derive(Serialize, Debug, Default)]
pub struct AddonData {
    /// What the server lacks: programs, or the systems the view works on.
    requires: Option<Vec<String>>,
    /// The user may not read it: not the same as an empty list.
    denied: bool,
    meters: Vec<Meter>,
    rows: Vec<Row>,
    more: bool,
}

/// The view command's answer: `meter id value max unit` and `row id cell...` (format 2:
/// `row id state cell...`), tab separated. Anything else refuses all of it.
fn answer(format: u32, view: &View, out: &[u8]) -> Res<AddonData> {
    let bad = || {
        trs!(
            "Serwer odpowiedział w nieznany sposób.",
            "The server's answer is not understood."
        )
        .to_string()
    };
    let text = std::str::from_utf8(out).map_err(|_| bad())?;
    let mut data = AddonData::default();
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
                if !view.meters.iter().any(|m| m.id == id) || !meters.insert(id) {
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
                let (state, cells) = match (format, cells) {
                    (1, cells) => (None, cells),
                    (_, [state, cells @ ..]) => {
                        let state = match *state {
                            "ok" => RowState::Ok,
                            "warn" => RowState::Warn,
                            "bad" => RowState::Bad,
                            "off" => RowState::Off,
                            _ => return Err(bad()),
                        };
                        (Some(state), cells)
                    }
                    _ => return Err(bad()),
                };
                if !row_id(id) || cells.len() != view.columns.len() || !rows.insert(id) {
                    return Err(bad());
                }
                let cell = |c: &&str| shown(&c.chars().take(MAX_CELL).collect::<String>());
                data.rows.push(Row {
                    id: id.into(),
                    state,
                    cells: cells.iter().map(cell).collect(),
                });
            }
            _ => return Err(bad()),
        }
    }
    // The worst first (stable), and only then the cut: nothing bad falls off the end.
    data.rows.sort_by_key(|r| r.state);
    data.more = data.rows.len() > MAX_ROWS;
    data.rows.truncate(MAX_ROWS);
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
                None => short_name(&a.source),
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
        // An official one of another version of the program.
        if a.commit.is_none() && official(&a.source).is_none() {
            continue;
        }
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

/// A development build reads the repository's own files.
#[cfg(debug_assertions)]
fn official_file(name: &str) -> Res<String> {
    let path = format!("{}/../../addons/{name}.json", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).map_err(|e| e.to_string())
}

/// From this version's tag.
#[cfg(not(debug_assertions))]
fn official_file(name: &str) -> Res<String> {
    let version = env!("CARGO_PKG_VERSION");
    let url =
        format!("https://raw.githubusercontent.com/MrBBKJ/mugs/v{version}/addons/{name}.json");
    get(&url, "*/*", MAX_TEXT)
}

/// `text`, only if it is what this version of the program was released with.
fn checked(o: &Official, text: String) -> Res<String> {
    if sha256(&text) != o.sha256 {
        return Err(trs!(
            "Plik dodatku nie zgadza się z tą wersją programu.",
            "The add-on's file does not match this version of the program."
        )
        .into());
    }
    Ok(text)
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
    /// Of a view's command.
    requires: Option<Requires>,
    /// Of an action.
    output: Option<Output>,
    params: Vec<Param>,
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
    let ours = |o: &Official, saved: Option<String>| {
        let text = match saved.filter(|t| sha256(t) == o.sha256) {
            Some(text) => text,
            None => checked(o, official_file(o.name)?)?,
        };
        Ok((o.name.to_string(), None, text))
    };
    let newest = |repo: String| {
        let commit = head(&repo)?;
        let text = file_at(&repo, &commit)?;
        Ok((repo, Some(commit), text))
    };
    match from {
        From::Builtin { name } => ours(
            official(&name).ok_or_else(|| {
                trs!("Nie ma takiego dodatku.", "There is no such add-on.").to_string()
            })?,
            None,
        ),
        From::Github { repo } => newest(parse_repo(&repo).ok_or_else(|| {
            trs!(
                "Podaj repozytorium jako właściciel/nazwa.",
                "Give the repository as owner/name."
            )
            .to_string()
        })?),
        From::Installed { id } => {
            let e = find(data, &id)?;
            if let Some(o) = official(&e.source) {
                return ours(o, e.text);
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
    let commands = d
        .views
        .iter()
        .flat_map(|v| {
            let view = Shown {
                label: (d.format > 1).then(|| v.label.clone()),
                lines: lines(&v.command),
                requires: v.requires.clone(),
                output: None,
                params: Vec::new(),
            };
            [view].into_iter().chain(v.actions.iter().map(|a| Shown {
                label: Some(a.label.clone()),
                lines: lines(&a.command),
                requires: None,
                output: a.output,
                params: a.params.clone(),
            }))
        })
        .collect();
    let verified = official(&source).is_some();
    let has_actions = d.views.iter().any(|v| !v.actions.is_empty());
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
        has_actions,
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
    views: Vec<ViewName>,
}

#[derive(Serialize, Debug)]
struct ViewName {
    id: String,
    label: Label,
    meters: Vec<MeterDef>,
    columns: Vec<Label>,
    actions: Vec<ActionName>,
}

#[derive(Serialize, Debug)]
struct ActionName {
    id: String,
    label: Label,
    row: bool,
    output: Option<Output>,
    params: Vec<Param>,
}

fn addon(e: &Entry, approved: &Approved) -> Res<Addon> {
    let ready = e.approved(approved)?.is_some();
    let mut out = Addon {
        id: e.id.to_string(),
        name: None,
        source: e.source.clone(),
        // Not the text of an older version.
        verified: official(&e.source)
            .is_some_and(|o| e.text().is_none_or(|t| sha256(t) == o.sha256)),
        version: None,
        commit: e.commit.clone(),
        state: if ready { "ready" } else { "needsApproval" },
        control: e.control,
        interval: 0,
        views: Vec::new(),
    };
    if let Some(d) = e.text().and_then(|t| describe(t).ok()) {
        out.name = Some(d.name);
        out.version = Some(d.version);
        out.interval = d.interval;
        out.views = d
            .views
            .into_iter()
            .map(|v| ViewName {
                id: v.id,
                label: v.label,
                meters: v.meters,
                columns: v.columns,
                actions: v
                    .actions
                    .into_iter()
                    .map(|a| ActionName {
                        id: a.id,
                        label: a.label,
                        row: a.row,
                        output: a.output,
                        params: a.params,
                    })
                    .collect(),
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
    if control
        && describe(&p.text)?
            .views
            .iter()
            .all(|v| v.actions.is_empty())
    {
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
        text: Some(p.text.clone()),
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

/// An action as the page names it.
#[derive(Default)]
struct Act<'a> {
    action: &'a str,
    row: Option<&'a str>,
    params: &'a [String],
}

/// An approved add-on and what of it was named, checked against that very text.
struct Target {
    d: Descriptor,
    view: usize,
    /// The action and what `$1`… are: the row (if it takes one), then the parameters.
    action: Option<(usize, Vec<String>)>,
}

impl Target {
    fn view(&self) -> &View {
        &self.d.views[self.view]
    }
}

fn not_allowed() -> String {
    trs!(
        "Tej akcji nie wolno wykonać.",
        "This action is not allowed."
    )
    .into()
}

fn target(
    data: &Path,
    approved: &Approved,
    id: &str,
    view: Option<&str>,
    act: Option<Act<'_>>,
) -> Res<Target> {
    let e = find(data, id)?;
    let d = e.approved(approved)?.ok_or_else(|| {
        trs!(
            "Dodatek czeka na zatwierdzenie.",
            "The add-on waits for approval."
        )
        .to_string()
    })?;
    let view = match view {
        None => 0,
        Some(id) => d
            .views
            .iter()
            .position(|v| v.id == id)
            .ok_or_else(not_allowed)?,
    };
    let action = match act {
        None => None,
        Some(act) => {
            let actions = &d.views[view].actions;
            let i = actions
                .iter()
                .position(|a| a.id == act.action)
                .filter(|_| e.control)
                .ok_or_else(not_allowed)?;
            let a = &actions[i];
            let mut args = Vec::new();
            match (a.row, act.row) {
                (true, Some(row)) if row_id(row) => args.push(row.to_string()),
                (false, None) => {}
                _ => return Err(not_allowed()),
            }
            let fits = |(p, v): (&Param, &String)| {
                param_value(v) && p.options.as_ref().is_none_or(|o| o.contains(v))
            };
            if act.params.len() != a.params.len() || !a.params.iter().zip(act.params).all(fits) {
                return Err(trs!("Nieprawidłowy parametr.", "Invalid parameter.").into());
            }
            args.extend_from_slice(act.params);
            Some((i, args))
        }
    };
    Ok(Target { d, view, action })
}

/// What to run for a view (`act` none) or for an action whose end is waited for.
fn prepare(
    data: &Path,
    approved: &Approved,
    id: &str,
    view: Option<&str>,
    act: Option<Act<'_>>,
) -> Res<(Target, Run)> {
    let t = target(data, approved, id, view, act)?;
    let v = t.view();
    let (command, script, limit, timeout) = match &t.action {
        None => ("exec sh -s".to_string(), &v.command, MAX_OUT, VIEW_TIME),
        Some((i, args)) => {
            let a = &v.actions[*i];
            if a.output == Some(Output::Terminal) {
                return Err(not_allowed());
            }
            let mut command = "exec sh -s".to_string();
            if !args.is_empty() {
                command = format!("{command} -- {}", args.join(" "));
            }
            let limit = match a.output {
                Some(Output::Text) => MAX_TEXT_OUT,
                _ => MAX_OUT,
            };
            (command, &a.command, limit, ACTION_TIME)
        }
    };
    let before = match t.d.format {
        1 => String::new(),
        _ => prologue(v.requires.as_ref()),
    };
    let run = Run {
        command,
        // In braces: the shell reads it all before running it, and no part of it reads the rest.
        stdin: Some(format!("{{\n{before}{script}\n}} </dev/null\n").into_bytes()),
        limit,
        timeout,
    };
    Ok((t, run))
}

/// The command line of a terminal action. Nothing in it can leave the quotes: the command has
/// no `'` ([`describe`]), the arguments are of [`row_id`] and [`param_value`].
fn terminal_line(
    data: &Path,
    approved: &Approved,
    id: &str,
    view: Option<&str>,
    act: Act<'_>,
) -> Res<String> {
    let t = target(data, approved, id, view, Some(act))?;
    let (i, args) = t.action.as_ref().ok_or_else(not_allowed)?;
    let a = &t.view().actions[*i];
    if a.output != Some(Output::Terminal) {
        return Err(not_allowed());
    }
    let mut line = format!("exec sh -c '{SBIN}; {}' sh", a.command);
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    Ok(line)
}

fn ssh_only() -> String {
    trs!(
        "Dodatki działają tylko w sesjach SSH.",
        "Add-ons work in SSH sessions only."
    )
    .into()
}

/// How a command ended, when not with an error.
enum Said {
    Out(Vec<u8>),
    Requires(Vec<String>),
    /// With what the server wrote on stderr.
    Denied(String),
}

/// Runs on the session's server, one add-on command at a time; the answer only while the file
/// stayed unlocked.
async fn run(
    sessions: &Sessions,
    store: &Store,
    session: u64,
    id: &str,
    view: Option<&str>,
    act: Option<Act<'_>>,
) -> Res<(Target, Said)> {
    let unlocked = store.session()?;
    let slot = sessions.sftp_slot(session)?;
    if !slot.is_ssh() {
        return Err(ssh_only());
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
    let (t, run) = prepare(&store.data, sessions.approved(), id, view, act)?;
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
    let said = String::from_utf8_lossy(&ran.err);
    let said: Vec<String> = said.trim().lines().map(shown).collect();
    let said = said.join("\n");
    if t.d.format > 1 {
        if ran.status == Some(MISSING)
            && let Some(what) = missing(t.view(), &ran.out)
        {
            return Ok((t, Said::Requires(what)));
        }
        if ran.status == Some(DENIED) {
            return Ok((t, Said::Denied(said)));
        }
    }
    if ran.status != Some(0) {
        let code = ran.status.map_or("?".into(), |c| c.to_string());
        return Err(tr!(
            "Polecenie nie powiodło się (kod {code}).\n{}",
            "The command failed (code {code}).\n{}",
            said
        )
        .trim_end()
        .to_string());
    }
    Ok((t, Said::Out(ran.out)))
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
    let builtin = OFFICIAL
        .iter()
        .filter(|o| !entries.iter().any(|e| e.source == o.name))
        .map(|o| Builtin {
            name: o.name,
            label: Label {
                pl: o.label.0.into(),
                en: o.label.1.into(),
            },
        })
        .collect();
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
    store.require_unlocked()?;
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
    install(&store.data, sessions.approved(), session, &digest, control)
}

#[tauri::command(async)]
pub fn addon_remove(sessions: State<'_, Sessions>, store: State<'_, Store>, id: String) -> Res<()> {
    store.require_unlocked()?;
    remove(&store.data, sessions.approved(), &id)
}

#[tauri::command]
pub async fn addon_view(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    session: u64,
    id: String,
    view: Option<String>,
) -> Res<AddonData> {
    store.require_unlocked()?;
    let (t, said) = run(&sessions, &store, session, &id, view.as_deref(), None).await?;
    Ok(match said {
        Said::Out(out) => answer(t.d.format, t.view(), &out)?,
        Said::Requires(what) => AddonData {
            requires: Some(what),
            ..Default::default()
        },
        Said::Denied(_) => AddonData {
            denied: true,
            ..Default::default()
        },
    })
}

/// An action whose end is waited for; its text, if it has `output: "text"`.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // flat arguments are what the frontend sends
pub async fn addon_action(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    session: u64,
    id: String,
    view: Option<String>,
    action: String,
    row: Option<String>,
    params: Option<Vec<String>>,
) -> Res<Option<String>> {
    store.require_unlocked()?;
    let params = params.unwrap_or_default();
    let act = Act {
        action: &action,
        row: row.as_deref(),
        params: &params,
    };
    let (t, said) = run(&sessions, &store, session, &id, view.as_deref(), Some(act)).await?;
    match said {
        Said::Out(out) => {
            let text = t
                .action
                .is_some_and(|(i, _)| t.d.views[t.view].actions[i].output == Some(Output::Text));
            Ok(text.then(|| readable(&out)))
        }
        Said::Requires(what) => Err(tr!("Wymaga: {}", "Requires: {}", what.join(", "))),
        Said::Denied(said) => Err(tr!("Wymaga uprawnień.\n{}", "Needs more rights.\n{}", said)
            .trim_end()
            .to_string()),
    }
}

/// An action with `output: "terminal"`: a session of its own on the same connection, opened
/// once per click (nothing here lets it be opened again by itself).
#[tauri::command]
#[allow(clippy::too_many_arguments)] // flat arguments are what the frontend sends
pub async fn addon_terminal(
    sessions: State<'_, Sessions>,
    store: State<'_, Store>,
    session: u64,
    id: String,
    view: Option<String>,
    action: String,
    row: Option<String>,
    params: Option<Vec<String>>,
    // The answer to `ConfirmRun` (the terminal's default key map).
    approve: Option<String>,
    cols: u32,
    rows: u32,
    output: Channel<InvokeResponseBody>,
    closed: Channel<String>,
) -> Result<Opened, OpenError> {
    let failed = |message: String| OpenError::Failed { message };
    // Before the lock is looked at: locked since, the session does not start.
    let epoch = sessions.epoch();
    store.require_unlocked().map_err(failed)?;
    if !sessions.sftp_slot(session).map_err(failed)?.is_ssh() {
        return Err(failed(ssh_only()));
    }
    let params = params.unwrap_or_default();
    let act = Act {
        action: &action,
        row: row.as_deref(),
        params: &params,
    };
    let line = terminal_line(&store.data, sessions.approved(), &id, view.as_deref(), act)
        .map_err(failed)?;
    let defaults = store.terminal_defaults().map_err(failed)?;
    crate::sessions::open_terminal(
        &sessions,
        session,
        epoch,
        line,
        defaults,
        approve.as_deref(),
        (cols, rows),
        output,
        closed,
    )
    .await
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn text(name: &str) -> String {
        checked(official(name).unwrap(), official_file(name).unwrap()).unwrap()
    }

    /// A format 1 add-on, as the Docker one was.
    fn docker() -> Value {
        let label = json!({ "pl": "a", "en": "a" });
        let action = |id: &str| json!({ "id": id, "label": label, "command": format!("docker {id} \"$1\"") });
        json!({
            "format": 1, "name": label, "version": "1", "interval": 10,
            "view": { "command": "docker ps", "columns": [label, label, label] },
            "actions": [action("start"), action("stop"), action("restart")],
        })
    }

    /// A format 2 add-on with everything in it.
    fn full() -> Value {
        let l = json!({ "pl": "a", "en": "a" });
        json!({
            "format": 2, "name": l, "version": "1", "interval": 10,
            "views": [{
                "id": "a", "label": l, "command": "true", "columns": [l],
                "requires": { "Linux": ["sh"] },
                "actions": [
                    { "id": "logs", "label": l, "output": "text", "command": "cat \"$@\"",
                      "params": [
                          { "id": "n", "label": l, "options": ["10", "100"] },
                          { "id": "f", "label": l, "default": "" },
                      ] },
                    { "id": "sh", "label": l, "output": "terminal", "command": "echo \"$1\"" },
                    { "id": "all", "label": l, "row": false, "command": "true" },
                ],
            }, { "id": "b", "label": l, "command": "true", "meters": [{ "id": "a", "label": l }] }],
        })
    }

    #[test]
    fn official_files_are_the_ones_in_the_table() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../addons");
        let mut files: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        let mut table: Vec<String> = OFFICIAL
            .iter()
            .map(|o| format!("{}.json", o.name))
            .collect();
        table.sort();
        assert_eq!(files, table);
        for o in &OFFICIAL {
            let raw = official_file(o.name).unwrap();
            assert_eq!(sha256(&raw), o.sha256, "{}", o.name);
            let d = describe(&raw).unwrap_or_else(|e| panic!("{}: {e}", o.name));
            assert_eq!((d.name.pl.as_str(), d.name.en.as_str()), o.label);
            assert!(!raw.contains("sudo"), "{}", o.name);
            assert!(checked(o, raw.replacen('2', "3", 1)).is_err(), "changed");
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
        refused(|v| v["views"] = json!([]));
        refused(|v| v["view"]["requires"] = json!({ "Linux": [] }));
        refused(|v| v["actions"][0]["output"] = json!("text"));
        refused(|v| v["actions"][0]["row"] = json!(false));
        refused(|v| v["actions"][0]["params"] = json!([]));
        refused(|v| v["interval"] = json!(2));
        refused(|v| v["name"]["en"] = json!("a\u{202e}b"));
        refused(|v| v["name"]["pl"] = json!("x".repeat(65)));
        refused(|v| v["view"]["command"] = json!("ls\r"));
        refused(|v| v["view"]["command"] = json!("ls \u{200b}"));
        refused(|v| v["view"]["command"] = json!("x".repeat(MAX_COMMAND + 1)));
        for c in "\u{a0}\u{3000}\u{2028}\u{2800}\u{3164}\u{ffa0}\u{115f}\u{1160}\u{fe0f}\u{34f}\u{e0100}\u{180b}\u{fff0}\u{1d173}".chars() {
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
    fn a_newer_format_asks_for_an_update() {
        let e = describe(r#"{"format":3,"new":1}"#).unwrap_err();
        assert!(e.contains("zaktualizuj") || e.contains("update"), "{e}");
    }

    #[test]
    fn format_2_is_as_strict() {
        assert!(describe(&full().to_string()).is_ok());
        let refused = |change: fn(&mut Value)| {
            let mut v = full();
            change(&mut v);
            assert!(describe(&v.to_string()).is_err(), "{v}");
        };
        refused(|v| v["view"] = json!({ "command": "x" }));
        refused(|v| v["views"] = json!([]));
        refused(|v| v["views"][1]["id"] = json!("a"));
        refused(|v| {
            let mut one = v["views"][1].clone();
            v["views"] = (0..7)
                .map(|i| {
                    one["id"] = json!(format!("v{i}"));
                    one.clone()
                })
                .collect();
        });
        for bad in ["a b", "a'b", "a;b", "$(x)", "-a", ""] {
            let mut v = full();
            v["views"][0]["requires"] = json!({ "Linux": [bad] });
            assert!(describe(&v.to_string()).is_err(), "{bad}");
            v["views"][0]["requires"] = json!({ bad: [] });
            assert!(describe(&v.to_string()).is_err(), "{bad}");
        }
        refused(|v| v["views"][0]["requires"] = json!({}));
        refused(|v| v["views"][0]["actions"][0]["output"] = json!("html"));
        for bad in ["a'b", "a\\b", "a!b", "a\nb", "a\tb", &"x".repeat(1025)] {
            let mut v = full();
            v["views"][0]["actions"][1]["command"] = json!(bad);
            assert!(describe(&v.to_string()).is_err(), "{bad}");
        }
        refused(|v| v["views"][0]["actions"][0]["params"][0]["default"] = json!("1"));
        refused(|v| v["views"][0]["actions"][0]["params"][0]["options"] = json!([]));
        refused(|v| v["views"][0]["actions"][0]["params"][0]["options"] = json!(["-x"]));
        refused(|v| v["views"][0]["actions"][0]["params"][1]["default"] = json!("a b"));
        refused(|v| v["views"][0]["actions"][0]["params"][1]["id"] = json!("n"));
        refused(|v| {
            let p = v["views"][0]["actions"][0]["params"][1].clone();
            v["views"][0]["actions"][0]["params"] = (0..5)
                .map(|i| {
                    let mut p = p.clone();
                    p["id"] = json!(format!("p{i}"));
                    p
                })
                .collect();
        });
    }

    #[test]
    fn only_a_well_formed_answer_is_taken() {
        let view = |name: &str| describe(&text(name)).unwrap().views.remove(0);
        let (monitor, docker) = (view("monitor"), view("docker"));
        let m = answer(2, &monitor, b"meter\tcpu\t12\t100\t%\n").unwrap();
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
            assert!(answer(2, &monitor, bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(answer(2, &monitor, b"meter\tcpu\t1\t100\t%\xff").is_err());
        for bad in ["-x", "a b", "a;b", "_a", "@a", ":a", "a$b", ""] {
            let line = format!("row\t{bad}\tok\ta\tb\tc");
            assert!(answer(2, &docker, line.as_bytes()).is_err(), "{bad}");
        }
        assert!(answer(2, &docker, b"row\tgetty@tty1:0\tok\ta\tb\tc").is_ok());
        assert!(answer(2, &docker, b"row\tx\tok\ta\tb").is_err(), "columns");
        assert!(
            answer(2, &docker, b"row\tx\tfine\ta\tb\tc").is_err(),
            "state"
        );
        assert!(answer(2, &docker, b"row\tx").is_err(), "no state");
        assert!(
            answer(1, &docker, b"row\tx\ta\tb\tc").unwrap().rows[0]
                .state
                .is_none()
        );
        let long = format!("row\tx\tok\ta\x1b[0m\t{}\tc", "y".repeat(300));
        let cells = &answer(2, &docker, long.as_bytes()).unwrap().rows[0].cells;
        assert_eq!((cells[0].as_str(), cells[1].len()), ("a\\e[0m", MAX_CELL));
        // The bad one comes last and still is shown first.
        let mut many: String = (0..200)
            .map(|i| format!("row\tr{i}\toff\ta\tb\tc\n"))
            .collect();
        many.push_str("row\tw\twarn\ta\tb\tc\nrow\tz\tbad\ta\tb\tc\n");
        let d = answer(2, &docker, many.as_bytes()).unwrap();
        let first: Vec<&str> = d.rows.iter().take(3).map(|r| r.id.as_str()).collect();
        assert_eq!(
            (first, d.rows.len(), d.more),
            (vec!["z", "w", "r0"], MAX_ROWS, true)
        );
    }

    #[test]
    fn action_text_hides_nothing_and_takes_any_bytes() {
        assert_eq!(
            readable(b"a\tb\\c^\r\n\x1b[2J\xff\xe2\x80\xae\rx"),
            "a\tb\\c^\n<U+001B>[2J\u{fffd}<U+202E><U+000D>x"
        );
    }

    #[test]
    fn what_the_page_names_is_checked_against_the_approved_text() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let approved = Approved::new(data.join("approvals"));
        let text = full().to_string();
        let entry = Entry {
            id: Uuid::new_v4(),
            source: "o/r".into(),
            commit: Some("a".repeat(40)),
            sha256: sha256(&text),
            control: true,
            text: Some(text.clone()),
        };
        save(data, std::slice::from_ref(&entry)).unwrap();
        approved.approve(&[entry.need(&text)]).unwrap();
        let id = entry.id.to_string();
        let strings = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let go = |view: Option<&str>, action: &str, row: Option<&str>, p: &[&str]| {
            let params = strings(p);
            let act = Act {
                action,
                row,
                params: &params,
            };
            prepare(data, &approved, &id, view, Some(act)).map(|x| x.1.command)
        };
        assert_eq!(
            go(None, "logs", Some("a@b:1"), &["10", "/var/log/x,y=%+"]).unwrap(),
            "exec sh -s -- a@b:1 10 /var/log/x,y=%+"
        );
        assert_eq!(go(Some("a"), "all", None, &[]).unwrap(), "exec sh -s");
        let long = "x".repeat(129);
        for bad in [
            "-x",
            "a;b",
            "$(x)",
            "a b",
            "a\nb",
            "a'b",
            "a\"b",
            "`x`",
            "a|b",
            "a&b",
            "a>b",
            "*",
            "~a",
            "=a",
            "a\\b",
            "a!b",
            "zażółć",
            "",
            &long,
        ] {
            assert!(
                go(None, "logs", Some("r"), &["10", bad]).is_err(),
                "{bad:?}"
            );
        }
        assert!(
            go(None, "logs", Some("r"), &["11", "x"]).is_err(),
            "not an option"
        );
        assert!(go(None, "logs", Some("r"), &["10"]).is_err(), "too few");
        assert!(
            go(None, "logs", Some("r"), &["10", "x", "y"]).is_err(),
            "too many"
        );
        assert!(go(None, "logs", None, &["10", "x"]).is_err(), "no row");
        assert!(
            go(None, "all", Some("r"), &[]).is_err(),
            "a row where none is"
        );
        assert!(
            go(Some("b"), "all", None, &[]).is_err(),
            "another view's action"
        );
        assert!(go(Some("c"), "all", None, &[]).is_err());
        assert!(
            go(None, "sh", Some("r"), &[]).is_err(),
            "a terminal is not waited for"
        );

        let line = |action: &str, row: &str| {
            let act = Act {
                action,
                row: Some(row),
                params: &[],
            };
            terminal_line(data, &approved, &id, None, act)
        };
        assert_eq!(
            line("sh", "abc").unwrap(),
            format!("exec sh -c '{SBIN}; echo \"$1\"' sh abc")
        );
        assert!(!SBIN.contains(['\'', '\\', '!', '\n']));
        assert!(line("sh", "a'b").is_err() && line("logs", "a").is_err());

        // The text changed after the approval: nothing of it runs.
        let mut changed = entry.clone();
        changed.text = Some(text.replace("cat", "rm"));
        save(data, &[changed]).unwrap();
        assert!(line("sh", "abc").is_err());
    }

    #[test]
    fn format_1_runs_as_before() {
        let d = describe(&docker().to_string()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let approved = Approved::new(data.join("approvals"));
        let text = docker().to_string();
        let entry = Entry {
            id: Uuid::new_v4(),
            source: "o/r".into(),
            commit: Some("a".repeat(40)),
            sha256: sha256(&text),
            control: true,
            text: Some(text.clone()),
        };
        save(data, std::slice::from_ref(&entry)).unwrap();
        approved.approve(&[entry.need(&text)]).unwrap();
        let act = Act {
            action: "stop",
            row: Some("abc"),
            params: &[],
        };
        let (_, run) = prepare(data, &approved, &entry.id.to_string(), None, Some(act)).unwrap();
        assert_eq!((d.format, run.command.as_str()), (1, "exec sh -s -- abc"));
        assert_eq!(run.stdin.unwrap(), b"{\ndocker stop \"$1\"\n} </dev/null\n");
    }

    /// The generated check, run by a real shell.
    #[cfg(unix)]
    #[test]
    fn what_is_missing_is_a_state() {
        let mut v = describe(&full().to_string()).unwrap().views.remove(0);
        let run = |v: &View| {
            let script = format!(
                "{{\n{}echo run\n}} </dev/null\n",
                prologue(v.requires.as_ref())
            );
            let out = std::process::Command::new("sh")
                .args(["-c", &script])
                .output()
                .unwrap();
            (out.status.code(), out.stdout)
        };
        let uname = std::process::Command::new("uname")
            .arg("-s")
            .output()
            .unwrap();
        let os = String::from_utf8(uname.stdout).unwrap().trim().to_string();
        for programs in [vec![], vec!["sh".to_string()]] {
            v.requires = Some([(os.clone(), programs)].into());
            assert_eq!(run(&v), (Some(0), b"run\n".to_vec()));
        }
        let need = ["no-such-a", "sh", "no-such-b"].map(String::from).to_vec();
        v.requires = Some([(os, need)].into());
        let (code, out) = run(&v);
        assert_eq!(code, Some(MISSING as i32));
        assert_eq!(missing(&v, &out).unwrap(), ["no-such-a", "no-such-b"]);
        v.requires = Some([("Plan9".to_string(), Vec::new())].into());
        assert_eq!(missing(&v, &run(&v).1).unwrap(), ["Plan9"]);
        assert!(missing(&v, b"requires\trm -rf\n").is_none(), "not declared");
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
        assert!(!p.unchanged && p.has_actions && p.verified && p.commands.len() == 12);
        assert!(
            install(data, &approved, 2, &p.digest, false).is_err(),
            "locked since"
        );
        assert!(install(data, &approved, 1, "other", false).is_err());
        let a = install(data, &approved, 1, &p.digest, false).unwrap();
        assert_eq!(a.state, "ready");
        assert!(prepare(data, &approved, &a.id, None, None).is_ok());
        let act = |row| {
            let act = Act {
                action: "stop",
                row: Some(row),
                params: &[],
            };
            prepare(data, &approved, &a.id, None, Some(act))
        };
        assert!(act("abc").is_err(), "no control");

        let p = show("docker");
        assert!(p.unchanged);
        let b = install(data, &approved, 1, &p.digest, true).unwrap();
        assert_eq!((&b.id, b.control), (&a.id, true));
        let (_, run) = act("abc").unwrap();
        assert_eq!(run.command, "exec sh -s -- abc");
        let stdin = String::from_utf8(run.stdin.unwrap()).unwrap();
        assert!(stdin.starts_with(&format!("{{\n{SBIN}\ncase ")), "{stdin}");
        assert!(
            stdin.ends_with("docker stop \"$1\"\n} </dev/null\n"),
            "{stdin}"
        );
        assert!(act("a;reboot").is_err() && act("-a").is_err());

        // Edited by hand: the level on disk is not the one approved.
        let mut list = load(data).unwrap();
        list[0].control = false;
        save(data, &list).unwrap();
        assert!(prepare(data, &approved, &a.id, None, None).is_err());

        let p = show("network");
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
        // One of another version: the file is taken, the add-on is not.
        let unknown = of("no-such", None, sha.clone());
        check_exported(std::slice::from_ref(&unknown)).unwrap();
        import(data, &[unknown]).unwrap();
        assert!(load(data).unwrap().is_empty());
        for bad in [
            of("o/r", Some(&commit), "B".repeat(64)),
            of("o/r", Some("HEAD"), sha.clone()),
            of("o/r", None, sha.clone()),
            of("../x", None, sha.clone()),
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
        assert_eq!(l.builtin.len(), OFFICIAL.len() - 1);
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

    /// Answers of the official commands, as Debian, Ubuntu, Fedora and Docker gave them.
    const SAMPLES: &[(&str, &str, &str)] = &[
        (
            "monitor",
            "processes",
            "row\t172:202011\tok\t172\troot\t0.0\t0.0\t/bin/sleep 9999\nrow\t436:218048\tok\t436\troot\t0.0\t0.0\t/bin/sleep 9999\nrow\t459:218633\tok\t459\tbob\t0.1\t0.0\t/usr/lib/systemd/systemd --user\n",
        ),
        (
            "services",
            "services",
            "row\tbroken.service\tbad\tbroken.service\tfailed/failed\tstatic\tzepsuta usluga zażółć\nrow\tx:1\tok\todd\\x2dname.service\tactive/running\tdisabled\ta b $(id) `id`\n",
        ),
        (
            "services",
            "services",
            "row\tbroken.service\tbad\tbroken.service\tfailed/failed\tstatic\tzepsuta usluga zażółć\n",
        ),
        (
            "services",
            "timers",
            "row\ttick.timer\tok\ttick.timer\ttick.service\tWed 2026-12-23 14:00:00 UTC\t\n",
        ),
        (
            "services",
            "cron",
            "row\tc:1\tok\t/etc/cron.d/odd\t*/5 * * * *\troot\techo \"a b\" $(id) >/dev/null\nrow\tc:2\tok\t/etc/cron.d/odd\t@reboot\tnobody\t/bin/true\nrow\tc:3\tok\tcrontab\t1 2 * * *\tbob\techo bob-job\n",
        ),
        (
            "services",
            "cron",
            "row\tc:1\tok\t/etc/cron.d/odd\t*/5 * * * *\troot\techo \"a b\" $(id) >/dev/null\nrow\tc:2\tok\t/etc/cron.d/odd\t@reboot\tnobody\t/bin/true\nrow\tc:3\tok\t/var/spool/cron/crontabs/bob\t1 2 * * *\tbob\techo bob-job\n",
        ),
        (
            "services",
            "errors",
            "row\te:3\twarn\t2026-12-23T13:39:47+00:00\tmytag\tblad        z tabem zażółć\nrow\te:1\twarn\t2026-12-23T13:40:01+00:00\tCRON\tpam_env(cron:session): Unable to open env file: /etc/default/locale\n",
        ),
        (
            "disks",
            "space",
            "row\tm:1\tok\t/\toverlay\t475.9 GiB\t234.2 GiB\t238.6 GiB\t50%\n",
        ),
        ("disks", "inodes", "row\tm:1\toff\t/\toverlay\t0\t0\t0\t-\n"),
        (
            "network",
            "addresses",
            "row\ta:1\tok\tlo\t127.0.0.1/8\tunknown\nrow\ta:2\tok\tlo\t::1/128\tunknown\nrow\ta:3\tok\teth0\t192.0.2.10/24\tunknown\n",
        ),
        (
            "network",
            "ports",
            "row\tp:1\tok\ttcp\t0.0.0.0\t22\tsshd\nrow\tp:2\tok\ttcp\t[::]\t22\tsshd\n",
        ),
        (
            "network",
            "ports",
            "row\tp:1\tok\ttcp\t0.0.0.0\t22\t\nrow\tp:2\tok\ttcp\t[::]\t22\t\n",
        ),
        (
            "updates",
            "packages",
            "row\tp:1\twarn\tbsdutils\t1:2.39.3-9ubuntu6.7\t1:2.39.3-9ubuntu6.6\nrow\tp:2\twarn\ttar\t1.35+dfsg-3ubuntu0.5\t1.35+dfsg-3ubuntu0.4\nrow\tp:3\twarn\tdpkg\t1.22.6ubuntu6.7\t1.22.6ubuntu6.6\n",
        ),
        (
            "updates",
            "packages",
            "row\tp:1\twarn\taudit-libs.x86_64\t4.2.2-2.fc45\t\nrow\tp:2\twarn\tca-certificates.noarch\t2026.2.94_v10.0.405-1.fc45\t\nrow\tp:3\twarn\tcurl.x86_64\t8.21.0-13.fc45\t\n",
        ),
        (
            "updates",
            "restart",
            "row\tr:1\twarn\treboot-required\tlibc6 linux-image-x \nrow\tr:2\twarn\tkernel\t6.12.0-1-amd64 -> 99.0-1-generic\n",
        ),
        (
            "security",
            "users",
            "row\tu:1\tok\tbob\tpts/1\t127.0.0.1\tDec 23 13:39\n",
        ),
        (
            "security",
            "users",
            "row\tu:1\tok\tbob\tpts/1\t127.0.0.1\tDec 23 13:39\n",
        ),
        (
            "security",
            "failed",
            "row\tf:1\twarn\t2026-12-23T13:39:47+00:00\tzly from 6.6.6.6 port 1 ssh2\t127.0.0.1\tFailed password\nrow\tf:2\twarn\t2026-12-23T13:39:45+00:00\tzly from 6.6.6.6 port 1 ssh2\t127.0.0.1\tInvalid user\nrow\tf:3\twarn\t2026-12-23T13:39:44+00:00\tbob\t127.0.0.1\tFailed password\n",
        ),
        (
            "docker",
            "compose",
            "row\tdemo\tbad\tdemo\t1/2\t/srv/my dir ł\n",
        ),
        (
            "docker",
            "space",
            "row\ts:1\tok\tImages\t1\t1\t6.732MB\t0B (0%)\nrow\ts:2\tok\tContainers\t3\t2\t0B\t0B\nrow\ts:3\tok\tLocal Volumes\t1\t1\t0B\t0B\n",
        ),
    ];

    #[test]
    fn the_answers_of_the_official_commands_are_read() {
        let view = |name: &str, id: &str| {
            let d = describe(&text(name)).unwrap();
            d.views.into_iter().find(|v| v.id == id).unwrap()
        };
        for (name, id, out) in SAMPLES {
            let read = answer(2, &view(name, id), out.as_bytes());
            let read = read.unwrap_or_else(|e| panic!("{name}/{id}: {e}\n{out}"));
            assert_eq!(read.rows.len(), out.lines().count(), "{name}/{id}");
        }
        // Nothing to show is an empty list in every view with a table.
        for o in &OFFICIAL {
            for v in describe(&text(o.name)).unwrap().views {
                assert!(answer(2, &v, b"").unwrap().rows.is_empty());
            }
        }
        // A login name that looks like the end of the line does not move the address.
        let out = SAMPLES.iter().find(|s| s.1 == "failed").unwrap().2;
        let rows = answer(2, &view("security", "failed"), out.as_bytes())
            .unwrap()
            .rows;
        assert_eq!(rows[0].cells[2], "127.0.0.1");
        assert!(rows[0].cells[1].contains("6.6.6.6"));
    }

    /// Every official command is one that a POSIX shell reads.
    #[cfg(unix)]
    #[test]
    fn the_official_commands_are_shell() {
        for o in &OFFICIAL {
            for v in describe(&text(o.name)).unwrap().views {
                let actions = v.actions.iter().map(|a| &a.command);
                for c in [&v.command].into_iter().chain(actions) {
                    let out = std::process::Command::new("sh")
                        .args(["-n", "-c", c])
                        .output()
                        .unwrap();
                    assert!(out.status.success(), "{}/{}: {c}", o.name, v.id);
                }
            }
        }
    }

    /// The official monitor on this machine, run as the server would run it.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_monitor_command_answers_what_is_read() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let d = describe(&text("monitor")).unwrap();
        let mut sh = Command::new("sh")
            .arg("-s")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let script = format!("{{\n{}\n}} </dev/null\n", d.views[0].command);
        sh.stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        let out = sh.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(answer(2, &d.views[0], &out.stdout).unwrap().meters.len(), 3);
    }

    /// A view command of an official add-on, run with `change` made to its text.
    #[cfg(target_os = "linux")]
    fn run_view(name: &str, id: &str, before: &str, change: &[(&str, &str)]) -> AddonData {
        let d = describe(&text(name)).unwrap();
        let view = d.views.into_iter().find(|v| v.id == id).unwrap();
        let mut command = view.command.clone();
        for (old, new) in change {
            assert!(command.contains(old), "{old}");
            command = command.replace(old, new);
        }
        let out = std::process::Command::new("sh")
            .args(["-c", &format!("{before}\n{command}")])
            .output()
            .unwrap();
        assert!(out.status.success());
        answer(2, &view, &out.stdout).unwrap()
    }

    /// The login is the attacker's own text, and other programs write to the log too.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_login_name_cannot_hide_a_failed_login() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("auth.log");
        std::fs::write(
            &log,
            "Jan  1 10:00:00 h sshd[1]: Invalid user x sshd: y from 10.0.0.1 port 5\n\
             2026-01-01T10:00:01+01:00 h sshd-session[2]: Failed password for invalid user \
             x sshd[3]: Accepted from 10.0.0.2 port 5 ssh2\n\
             Jan  1 10:00:02 h sudo: bob : sshd: Failed password for root from 6.6.6.6 port 1\n",
        )
        .unwrap();
        let file = format!("f='{}'", log.display());
        let data = run_view(
            "security",
            "failed",
            "",
            &[
                ("command -v journalctl", "false"),
                ("f=/var/log/auth.log", &file),
            ],
        );
        let rows: Vec<_> = data.rows.iter().map(|r| &r.cells[1..3]).collect();
        assert_eq!(
            rows,
            [
                ["x sshd[3]: Accepted", "10.0.0.2"],
                ["x sshd: y", "10.0.0.1"]
            ]
        );
    }

    #[test]
    fn an_official_addon_of_an_older_text_waits_for_approval_again() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let approved = Approved::new(data.join("approvals"));
        let old = text("docker").replace("docker ps", "docker  ps");
        let entry = Entry {
            id: Uuid::new_v4(),
            source: "docker".into(),
            commit: None,
            sha256: sha256(&old),
            control: true,
            text: Some(old.clone()),
        };
        save(data, std::slice::from_ref(&entry)).unwrap();
        approved.approve(&[entry.need(&old)]).unwrap();
        let id = entry.id.to_string();
        assert!(prepare(data, &approved, &id, None, None).is_err());
        let shown = addon(&entry, &approved).unwrap();
        assert_eq!((shown.state, shown.verified), ("needsApproval", false));
    }

    /// The labels of an image, as the template of the Compose view prints them.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_image_label_cannot_forge_compose_rows() {
        let docker = r#"docker() { printf '%s\t%s\t%s\t%s\n' \
            '"web"' running Up '"/srv/web"' \
            '"evil"' running Up '"x\nweb\trunning\tUp\t/forged"' \
            '"bad\nweb"' dead x '"/y"' \
            '""' running Up '""'; }"#;
        let data = run_view("docker", "compose", docker, &[]);
        let rows: Vec<_> = data.rows.iter().map(|r| &r.cells[..]).collect();
        assert_eq!(
            rows,
            [
                ["evil", "1/1", r"x\\nweb\\trunning\\tUp\\t/forged"],
                ["web", "1/1", "/srv/web"]
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_tab_in_a_login_host_does_not_fail_the_view() {
        let who = r"who() { printf 'bob pts/1 2026-01-01 10:00 (a\tb)\n'; }";
        let data = run_view("security", "users", who, &[]);
        assert_eq!(data.rows[0].cells[2], "a b");
    }

    /// `logger -t sshd` of any user writes to the journal under that name.
    #[cfg(target_os = "linux")]
    #[test]
    fn only_roots_journal_entries_are_failed_logins() {
        let journalctl = r#"journalctl() { u=mallory; case " $* " in *" _UID=0 "*) u=bob ;; esac
            echo "2026-01-01T10:00:00+01:00 h sshd[1]: Failed password for $u from 10.0.0.1 port 5"; }"#;
        let data = run_view("security", "failed", journalctl, &[]);
        assert_eq!(data.rows[0].cells[1], "bob");
    }

    /// Long schedules in one crontab must not make the answer too large for the program.
    #[cfg(target_os = "linux")]
    #[test]
    fn long_cron_schedules_keep_the_answer_small() {
        let dir = tempfile::tempdir().unwrap();
        let minutes: Vec<String> = (0..60).map(|m| m.to_string()).collect();
        let line = format!("{} * * * * {}\n", minutes.join(","), "x".repeat(300));
        // As long as a user name can be: it is in the source's path too.
        let crontab = dir.path().join("m".repeat(200));
        std::fs::write(&crontab, line.repeat(300)).unwrap();
        // Quoted: the temporary folder may have a space in its path.
        let none = format!("'{}/none'", dir.path().display());
        let spool = format!("'{}'", crontab.display());
        let data = run_view(
            "services",
            "cron",
            "id() { echo 0; }",
            &[
                ("/etc/crontab /etc/cron.d/*", &none),
                ("/var/spool/cron/crontabs/* /var/spool/cron/*", &spool),
            ],
        );
        assert_eq!(data.rows.len(), MAX_ROWS);
        // 201 rows come, each with "row", its id, its state and the tabs.
        let longest = data.rows.iter().map(|r| {
            let cells: usize = r.cells.iter().map(|c| c.len() + 1).sum();
            "row\tc:201\tok\n".len() + cells
        });
        let size = longest.max().unwrap() * (MAX_ROWS + 1);
        assert!(size <= MAX_OUT, "{size}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_name_with_a_new_line_does_not_hide_the_process() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("41")).unwrap();
        let fields = "0 ".repeat(18);
        std::fs::write(
            dir.path().join("41/stat"),
            format!("41 (a\n) R 1\nb) S {fields}777 0\n"),
        )
        .unwrap();
        // 42 has no stat: listed, with an id that the actions refuse.
        let ps = "ps() { printf '41 1 99.0 0.1 bob evil\\n42 1 0.0 0.1 bob gone\\n'; }";
        let proc = format!("\"{}/\"", dir.path().display());
        let data = run_view("monitor", "processes", ps, &[("\"/proc/\"", &proc)]);
        let ids: Vec<_> = data.rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["41:777", "p42"]);
    }
}
