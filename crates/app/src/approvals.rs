//! What the hosts file makes this computer do at a connect (port forwarding, commands typed
//! after login, keys of an own map that type text, old SSH algorithms, a private key file of
//! this computer, Windows' RDP client, an RDP server without NLA, this computer's smart cards,
//! drives and printers on the
//! server) and what a saved command types comes from a file that another device in the sync (or whoever shares it) may have
//! changed. It happens only once the user approved exactly that on this computer: one line
//! `id kind digest file` in `approvals`, beside `known_hosts` and never synced. `id` is the
//! host (for a key map: the map; nil: the default settings), `file` the hosts file it was
//! approved in (by its path); a new kind asks only about hosts that have it.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use model::{Action, KeyMapDef};
use model::{Document, Group, Kind, Node, Protocol, RdpBackend, Settings};
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::store::Connection;

/// Far more than one line per host of any real tree; a larger file is not this program's.
const MAX_FILE: u64 = 1024 * 1024;

pub struct Approved {
    path: PathBuf,
    /// One approval written at a time (two tabs may ask at once).
    write: Mutex<()>,
}

pub const FORWARDS: &str = "forwards";
pub const COMMANDS: &str = "commands";
pub const KEYMAP: &str = "keymap";
/// The RDP (and VNC) key remaps of an own map; asked apart from what it types in terminals.
pub const KEYMAP_RDP: &str = "keymap-rdp";
/// The text sent when the server asks with ENQ.
pub const ANSWERBACK: &str = "answerback";
pub const LEGACY: &str = "legacy-ssh";
pub const SSH_KEY: &str = "ssh-key";
pub const SSH_CERT: &str = "ssh-cert";
/// Kerberos options: the KDC gets data derived from the password, the server maybe the ticket.
pub const KERBEROS: &str = "kerberos";
pub const RDP_CLIENT: &str = "rdp-client";
pub const SMART_CARDS: &str = "smart-cards";
pub const DRIVES: &str = "drives";
pub const PRINTERS: &str = "printers";
/// An RDP server without NLA gets the password inside TLS, checked only by its certificate.
pub const WITHOUT_NLA: &str = "rdp-without-nla";
/// Folders shared by the built-in client: their paths and what the server may do with them.
pub const FOLDERS: &str = "rdp-folders";
/// The text a saved command types, whether Enter follows and where it is offered.
pub const SNIPPET: &str = "snippet";
/// What an add-on runs on a server, and whether it may only look or also act.
pub const ADDON: &str = "addon";
/// A VNC host's user name and password given to whoever answers at its address: macOS login
/// is neither encrypted as a whole nor is the server checked.
pub const VNC_ACCOUNT: &str = "vnc-account";
/// This computer's clipboard shared with a VNC server, over a connection nothing checks.
pub const VNC_CLIPBOARD: &str = "vnc-clipboard";
/// The address a Proxmox entry's API token is sent to.
pub const PROXMOX: &str = "proxmox";

/// The `file` of typed (quick) hosts: they are in no hosts file.
const QUICK: &str = "quick";

/// The `file` of add-on approvals: add-ons are this computer's, in no hosts file, so no sweep
/// of one drops them.
const ADDONS: &str = "addon";

/// What tells one hosts file from another: its path (the document has no id of its own).
pub fn file_tag(path: &Path) -> String {
    hex(path.to_string_lossy().as_bytes())
}

/// One thing to approve.
pub struct Need {
    pub id: Uuid,
    pub kind: &'static str,
    /// Which hop of the connection it is about.
    pub hop: usize,
    /// What is approved, without the server it is approved for.
    payload: String,
    file: String,
    digest: String,
    /// The line of the default settings that approves it too: set there on this computer.
    by_default: Option<String>,
}

impl Need {
    /// `route`: user and `address:port` of every server up to the one it is about.
    fn new(
        id: Uuid,
        kind: &'static str,
        hop: usize,
        route: &[(Option<&str>, &str, u16)],
        payload: &impl Serialize,
        file: &str,
    ) -> Need {
        let payload = serde_json::to_string(payload).expect("plain data");
        let digest = hex(&serde_json::to_vec(&(id, kind, route, &payload)).expect("plain data"));
        Need {
            id,
            kind,
            hop,
            payload,
            file: file.into(),
            digest,
            by_default: None,
        }
    }

    fn line(&self) -> String {
        format!("{} {} {} {}", self.id, self.kind, self.digest, self.file)
    }
}

/// SHA-256 in lowercase hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// What answers one question: exactly these.
pub fn answer_digest(pending: &[Need]) -> String {
    let all: Vec<&str> = pending.iter().map(|n| n.digest.as_str()).collect();
    hex(all.join("\n").as_bytes())
}

/// The address of a Proxmox entry.
pub fn proxmox_need(id: Uuid, url: &str, file: &str) -> Need {
    Need::new(id, PROXMOX, 0, &[], &url, file)
}

/// The options of the default settings that need approval. Approved there (set on this
/// computer), they need none for the hosts that take them, also ones added later.
pub fn default_needs(doc: &Document, file: &str) -> Vec<Need> {
    let (t, r) = (&doc.defaults, &doc.rdp_defaults);
    let need = |kind, payload: &str| Need::new(Uuid::nil(), kind, 0, &[], &payload, file);
    let legacy = (t.legacy_ssh == Some(true)).then(|| need(LEGACY, ""));
    let key = t.ssh_key.as_deref().map(|k| need(SSH_KEY, k));
    let client = r
        .rdp_backend
        .filter(|b| *b != RdpBackend::Builtin)
        .map(|b| need(RDP_CLIENT, &format!("{b:?}")));
    let cert = t.ssh_cert.as_deref().map(|c| need(SSH_CERT, c));
    let answerback = t.answerback.as_deref().map(|a| need(ANSWERBACK, a));
    [legacy, key, cert, client, answerback]
        .into_iter()
        .flatten()
        .collect()
}

/// What a connection needs approved, the key map aside. `windows`: this is Windows, where the
/// file can choose Windows' own RDP client (which does not check the app's known certificates).
pub fn host_needs(conn: &Connection, windows: bool) -> Vec<Need> {
    let route: Vec<_> = conn
        .hops
        .iter()
        .map(|h| (h.user.as_deref(), h.address.as_str(), h.port))
        .collect();
    let mut out = Vec::new();
    for (i, (h, &id)) in conn.hops.iter().zip(&conn.ids).enumerate() {
        let file = if h.key_tag == crate::store::QUICK_TAG {
            QUICK
        } else {
            &conn.file
        };
        let need = |kind, payload: &str| Need::new(id, kind, i, &route[..=i], &payload, file);
        let target = i + 1 == conn.hops.len();
        // Windows' own client signs in by itself: these options never reach it.
        let kerberos = h.kerberos.as_ref().filter(|_| {
            h.protocol == Protocol::Ssh || (target && conn.rdp_backend == RdpBackend::Builtin)
        });
        if let Some(k) = kerberos {
            out.push(need(
                KERBEROS,
                &serde_json::to_string(k).expect("plain data"),
            ));
        }
        if target
            && matches!(h.protocol, Protocol::Ssh | Protocol::Telnet)
            && let Some(a) = conn.answerback.as_deref().filter(|a| !a.is_empty())
        {
            out.push(need(ANSWERBACK, a));
        }
        match h.protocol {
            Protocol::Ssh => {
                if h.legacy_ssh {
                    out.push(need(LEGACY, ""));
                }
                if let Some(k) = &h.ssh_key {
                    out.push(need(SSH_KEY, k));
                }
                if let Some(c) = &h.ssh_cert {
                    out.push(need(SSH_CERT, c));
                }
                if target {
                    let rules: Vec<String> = conn
                        .ssh_forwards
                        .as_deref()
                        .and_then(|f| model::parse_forwards(f).ok())
                        .unwrap_or_default()
                        .iter()
                        .map(model::Forward::spec)
                        .collect();
                    if !rules.is_empty() {
                        out.push(need(FORWARDS, &rules.join("\n")));
                    }
                    if let Some(c) = &conn.login_commands {
                        out.push(need(COMMANDS, c));
                    }
                }
            }
            Protocol::Rdp if target => {
                if conn.rdp_backend == RdpBackend::Builtin
                    && conn.rdp_drives
                    && !conn.rdp_folders.is_empty()
                {
                    let shared: Vec<(&str, bool)> = conn
                        .rdp_folders
                        .iter()
                        .map(|f| (f.path.as_str(), f.write))
                        .collect();
                    out.push(need(
                        FOLDERS,
                        &serde_json::to_string(&shared).expect("plain data"),
                    ));
                }
                let client = windows && conn.rdp_backend != RdpBackend::Builtin;
                if client {
                    out.push(need(RDP_CLIENT, &format!("{:?}", conn.rdp_backend)));
                }
                if !client && conn.rdp_without_nla {
                    out.push(need(WITHOUT_NLA, ""));
                }
                // Drives: only Windows' own client passes them. Printers: it does, and
                // elsewhere the built-in one too.
                for (on, kind) in [
                    (conn.rdp_smart_cards, SMART_CARDS),
                    (client && conn.rdp_drives, DRIVES),
                    ((client || !windows) && conn.rdp_printers, PRINTERS),
                ] {
                    if on {
                        out.push(need(kind, ""));
                    }
                }
            }
            Protocol::Vnc if target => {
                if h.user.is_some() {
                    out.push(need(VNC_ACCOUNT, ""));
                }
                if conn.rdp_clipboard {
                    out.push(need(VNC_CLIPBOARD, ""));
                }
            }
            _ => {}
        }
    }
    for n in &mut out {
        n.by_default = conn
            .defaults
            .iter()
            .find(|d| d.kind == n.kind && d.payload == n.payload)
            .map(Need::line);
    }
    out
}

/// What of an own map needs a yes (see [`KeyMapDef::guarded`]): the key or `[button]`, and
/// what it does.
fn guarded(map: &KeyMapDef) -> Vec<(String, &Action)> {
    let keys = map.bindings.iter().filter(|b| map.guarded(b)).map(|b| {
        let mods = [
            (b.ctrl, "Ctrl+"),
            (b.alt, "Alt+"),
            (b.shift, "Shift+"),
            (b.meta, "Meta+"),
        ];
        let mods: String = mods.iter().filter(|m| m.0).map(|m| m.1).collect();
        (format!("{mods}{}", b.key), &b.action)
    });
    let buttons = map
        .buttons
        .iter()
        .filter(|b| KeyMapDef::guarded_button(b))
        .map(|b| (format!("[{}]", b.label), &b.action));
    keys.chain(buttons).collect()
}

/// The approval of what a map does; one for every host of the file that uses the map.
pub fn keymap_need(map: &KeyMapDef, file: &str) -> Option<Need> {
    let all = guarded(map);
    (!all.is_empty()).then(|| Need::new(map.id, KEYMAP, 0, &[], &all, file))
}

/// The approval of a map's RDP key remaps.
pub fn rdp_keymap_need(map: &KeyMapDef, file: &str) -> Option<Need> {
    let all: Vec<(&str, &str)> = map.rdp.iter().map(|r| (&*r.from, &*r.to)).collect();
    (!all.is_empty()).then(|| Need::new(map.id, KEYMAP_RDP, 0, &[], &all, file))
}

/// [`shown_sends`] for the remaps: the key pressed and the key the server gets.
pub fn shown_remaps(map: &KeyMapDef) -> Vec<ShownSend> {
    map.rdp
        .iter()
        .map(|r| ShownSend {
            on: shown(&r.from),
            text: format!("→ {}", shown(&r.to)),
        })
        .collect()
}

/// The answerback as a row of the same list.
pub fn shown_answerback(text: &str) -> ShownSend {
    ShownSend {
        on: "ENQ".into(),
        text: shown(text),
    }
}

pub fn sends_as_shown(map: &KeyMapDef, charset: crate::codec::Charset) -> bool {
    guarded(map).iter().all(|(_, a)| match a {
        Action::Send { text } => crate::codec::sent_as_shown(charset, text),
        _ => true,
    })
}

#[derive(Serialize, Debug)]
pub struct ShownSend {
    on: String,
    text: String,
}

pub fn shown_sends(map: &KeyMapDef) -> Vec<ShownSend> {
    guarded(map)
        .into_iter()
        .map(|(on, action)| ShownSend {
            on,
            text: match action {
                Action::Send { text } => shown(text),
                Action::Paste => trs!("wklej schowek", "paste the clipboard").into(),
                Action::Copy => trs!("kopiuj", "copy").into(),
                Action::Nothing => trs!("nic", "nothing").into(),
                Action::Terminal { key } => format!("→ {}", shown(key)),
            },
        })
        .collect()
}

/// Text from the file as it can be read: control and invisible characters written out.
pub fn shown(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\x1b' => out.push_str("\\e"),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\\' => out.push_str("\\\\"),
            '^' => out.push_str("\\^"),
            '\x7f' => out.push_str("^?"),
            c if c < ' ' => out.extend(['^', char::from(c as u8 + 64)]),
            c if model::unseen(c) => out.push_str(&format!("<U+{:04X}>", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// The approval of one saved command as it is now. The name is part of it: two approved
/// commands must not be able to swap names unnoticed.
pub fn snippet_need(s: &model::Snippet, file: &str) -> Need {
    let what = (&s.name, &s.text, s.enter, s.target);
    Need::new(s.id, SNIPPET, 0, &[], &what, file)
}

impl Need {
    /// What the page sends back to approve exactly what it showed.
    pub fn digest(&self) -> &str {
        &self.digest
    }
}

/// The approval of one add-on as it is now. `sha256`: of the text that would run.
pub fn addon_need(
    id: Uuid,
    source: &str,
    commit: Option<&str>,
    sha256: &str,
    control: bool,
) -> Need {
    Need::new(
        id,
        ADDON,
        0,
        &[],
        &(source, commit, sha256, control),
        ADDONS,
    )
}

/// Every approval the file's hosts, maps and defaults ask for, one per id and kind.
fn all_needs(
    doc: &Document,
    file: &str,
    windows: bool,
    // This computer's settings: the folders shared with hosts.
    config: &crate::file::Config,
) -> HashMap<(Uuid, &'static str), Need> {
    // One index instead of a walk of the tree per host and hop: this runs under the store lock.
    fn walk<'a>(nodes: &'a [Node], index: &mut HashMap<Uuid, &'a Node>, hosts: &mut Vec<Uuid>) {
        for n in nodes {
            index.insert(n.id, n);
            match &n.kind {
                Kind::Folder { children } => walk(children, index, hosts),
                Kind::Host { .. } => hosts.push(n.id),
            }
        }
    }
    let (mut index, mut hosts) = (HashMap::new(), Vec::new());
    walk(&doc.nodes, &mut index, &mut hosts);
    // A connection reads only the host, its bastions and the defaults: each host is looked at
    // in a document of just those (key maps are asked for below).
    let mut alone = Document {
        defaults: doc.defaults.clone(),
        rdp_defaults: doc.rdp_defaults.clone(),
        ..Document::default()
    };
    let needs = hosts.into_iter().flat_map(|id| {
        alone.nodes.clear();
        let mut next = Some(id);
        while let Some(&n) = next.and_then(|id| index.get(&id)) {
            let seen = alone.nodes.iter().any(|m| m.id == n.id);
            if seen || alone.nodes.len() > model::MAX_JUMPS + 1 || !n.children().is_empty() {
                break;
            }
            alone.nodes.push(n.clone());
            let group = n.settings.protocol.unwrap_or(Protocol::Ssh).group();
            next = n.settings.jump.or(doc.defaults_of(group).jump);
        }
        crate::store::connection_in(&alone, id, file)
            .map(|mut c| {
                c.rdp_folders = config.folders(id);
                host_needs(&c, windows)
            })
            .unwrap_or_default()
    });
    let proxmox = index.values().filter_map(|n| {
        let url = n.settings.proxmox_url.as_deref()?;
        matches!(n.kind, Kind::Host { .. }).then(|| proxmox_need(n.id, url, file))
    });
    needs
        .chain(proxmox)
        .chain(default_needs(doc, file))
        .chain(doc.keymaps.iter().filter_map(|m| keymap_need(m, file)))
        .chain(doc.keymaps.iter().filter_map(|m| rdp_keymap_need(m, file)))
        .chain(doc.snippets.iter().map(|s| snippet_need(s, file)))
        .map(|n| ((n.id, n.kind), n))
        .collect()
}

/// An edit on this computer set this option of the host (itself or in its defaults): the
/// user's own choice. Forms send every field back, so an unchanged value is not one.
fn set_here(before: &Document, after: &Document, n: &Need) -> bool {
    let value = |s: &Settings| match n.kind {
        LEGACY => s.legacy_ssh.map(|v| v.to_string()),
        WITHOUT_NLA => s.rdp_without_nla.map(|v| v.to_string()),
        VNC_CLIPBOARD => s.rdp_clipboard.map(|v| v.to_string()),
        SSH_KEY => s.ssh_key.clone(),
        ANSWERBACK => s.answerback.clone(),
        SSH_CERT => s.ssh_cert.clone(),
        PROXMOX => s.proxmox_url.clone(),
        // Kerberos never: its approval joins several values, inherited ones too, so changing
        // one here would approve a KDC another device wrote. It asks once, in the window.
        RDP_CLIENT => s.rdp_backend.map(|v| format!("{v:?}")),
        _ => None,
    };
    if n.id.is_nil() {
        let group = if n.kind == RDP_CLIENT {
            Group::Rdp
        } else {
            Group::Terminal
        };
        return value(after.defaults_of(group)) != value(before.defaults_of(group));
    }
    let own = after.find(n.id).and_then(|node| value(&node.settings));
    own.is_some() && before.find(n.id).and_then(|o| value(&o.settings)) != own
}

impl Approved {
    pub fn new(path: PathBuf) -> Self {
        Approved {
            path,
            write: Mutex::new(()),
        }
    }

    fn read(&self) -> std::io::Result<String> {
        let file = match vault::open_file(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
            Err(e) => return Err(e),
        };
        let mut text = String::new();
        file.take(MAX_FILE + 1).read_to_string(&mut text)?;
        if text.len() as u64 > MAX_FILE {
            return Err(std::io::Error::other(trs!(
                "plik jest za duży",
                "the file is too large"
            )));
        }
        Ok(text)
    }

    pub fn has(&self, need: &Need) -> std::io::Result<bool> {
        let line = need.line();
        let text = self.read()?;
        Ok(text
            .lines()
            .any(|l| l == line || Some(l) == need.by_default.as_deref()))
    }

    /// Drops the lines `gone` picks (id, kind, file, whole line) and records `add`, one line
    /// per id, kind and file, in one write.
    fn update(
        &self,
        gone: impl Fn(Uuid, &str, &str, &str) -> bool,
        add: &[&Need],
    ) -> std::io::Result<()> {
        let _one = self.write.lock().unwrap_or_else(PoisonError::into_inner);
        let old = self.read()?;
        let mut text: String = old
            .lines()
            .filter(|l| {
                let f: Vec<&str> = l.split(' ').collect();
                // Anything else is from an older version: it covers nothing now.
                let [id, kind, _, file] = f[..] else {
                    return false;
                };
                Uuid::parse_str(id).is_ok_and(|id| {
                    !gone(id, kind, file, l)
                        && !add
                            .iter()
                            .any(|n| n.id == id && n.kind == kind && n.file == file)
                })
            })
            .map(|l| format!("{l}\n"))
            .collect();
        for n in add {
            text.push_str(&n.line());
            text.push('\n');
        }
        if text == old {
            return Ok(());
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        vault::write_atomic(&self.path, text.as_bytes(), &self.path, None)
    }

    /// The user approved these on this computer.
    pub fn approve(&self, needs: &[Need]) -> std::io::Result<()> {
        self.update(|_, _, _, _| false, &needs.iter().collect::<Vec<_>>())
    }

    /// Every approval of this host goes.
    pub fn revoke(&self, id: Uuid) -> std::io::Result<()> {
        self.update(|i, _, _, _| i == id, &[])
    }

    /// Every approval of typed (quick) hosts goes.
    pub fn revoke_quick(&self) -> std::io::Result<()> {
        self.update(|_, _, file, _| file == QUICK, &[])
    }

    /// The folders shared with this host changed: what was approved of them goes.
    pub fn forget_folders(&self, id: Uuid) -> std::io::Result<()> {
        self.update(|i, kind, _, _| i == id && kind == FOLDERS, &[])
    }

    /// This computer's settings, beside the approvals.
    fn config(&self) -> crate::file::Config {
        crate::file::Config::load(self.path.parent().unwrap_or(Path::new("")))
    }

    /// The hosts file is now at another path: its approvals go with it.
    pub fn moved(&self, from: &str, to: &str) -> std::io::Result<()> {
        let _one = self.write.lock().unwrap_or_else(PoisonError::into_inner);
        let old = self.read()?;
        let text: String = old
            .lines()
            .map(|l| match l.strip_suffix(from) {
                Some(head) => format!("{head}{to}\n"),
                None => format!("{l}\n"),
            })
            .collect();
        if text == old {
            return Ok(());
        }
        vault::write_atomic(&self.path, text.as_bytes(), &self.path, None)
    }

    /// The document of `file` as it is now: approvals of that file that nothing in it asks for
    /// (removed or changed here or elsewhere) go. Never adds one.
    pub fn sweep(&self, doc: &Document, file: &str, windows: bool) -> std::io::Result<()> {
        if self.read()?.is_empty() {
            return Ok(());
        }
        let current: HashSet<String> = all_needs(doc, file, windows, &self.config())
            .values()
            .map(Need::line)
            .collect();
        self.update(|_, _, f, line| f == file && !current.contains(line), &[])
    }

    /// At a connect: approvals that no longer match what the host (or its map) asks for go,
    /// so that putting it back asks again. A bastion is only judged by what it is used for.
    pub fn prune(&self, conn: &Connection, needs: &[Need]) -> std::io::Result<()> {
        let map = conn.keymap.as_ref().map(|m| m.id);
        let map_lines: Vec<String> = conn
            .keymap
            .iter()
            .flat_map(|m| [keymap_need(m, &conn.file), rdp_keymap_need(m, &conn.file)])
            .flatten()
            .map(|n| n.line())
            .collect();
        let last = conn.ids.last().copied();
        let quick = conn
            .hops
            .last()
            .is_some_and(|h| h.key_tag == crate::store::QUICK_TAG);
        self.update(
            |id, kind, file, line| {
                let ours = file == conn.file || (quick && file == QUICK && Some(id) == last);
                // A connection does not use the Proxmox address: its approval is not its to judge.
                if !ours || kind == PROXMOX {
                    return false;
                }
                if id.is_nil() {
                    return !conn.defaults.iter().any(|d| d.line() == line);
                }
                // A map's two approvals are judged by the map, whatever the protocol.
                if kind == KEYMAP || kind == KEYMAP_RDP {
                    return Some(id) == map && !map_lines.iter().any(|m| m == line);
                }
                let judged = {
                    Some(id) == last
                        || (conn.ids.contains(&id)
                            && matches!(kind, LEGACY | SSH_KEY | SSH_CERT | KERBEROS))
                };
                judged && !needs.iter().any(|n| n.line() == line)
            },
            &[],
        )
    }

    /// [`Approved::prune`] for a terminal on this computer: only the map it uses is judged.
    pub fn prune_map(&self, map: Uuid, need: Option<&Need>, file: &str) -> std::io::Result<()> {
        let keep = need.map(Need::line);
        self.update(
            |id, kind, f, line| {
                id == map && kind == KEYMAP && f == file && keep.as_deref() != Some(line)
            },
            &[],
        )
    }

    /// The user changed `file` from `before` to `after` on this computer: what was approved
    /// and only moved (address, user name) stays approved, and an SSH key, old algorithms or
    /// RDP client set here are approved; what is gone goes. A key map is never approved by a
    /// save. `from_current`: the edit was made looking at the current document; a form loaded
    /// before another version arrived sends old values back, which approves nothing.
    pub fn record(
        &self,
        before: &Document,
        after: &Document,
        file: &str,
        windows: bool,
        from_current: bool,
    ) -> std::io::Result<()> {
        if from_current {
            let config = self.config();
            let old = all_needs(before, file, windows, &config);
            let new = all_needs(after, file, windows, &config);
            let mut add = Vec::new();
            for (key, n) in &new {
                // Folders and a VNC account never go to another server without asking, also
                // after an edit here.
                if matches!(n.kind, KEYMAP | FOLDERS | VNC_ACCOUNT) {
                    continue;
                }
                // Nor the clipboard of a VNC host, unless it was turned on by this edit.
                let carried = match old.get(key) {
                    Some(o) if n.kind != VNC_CLIPBOARD => o.payload == n.payload && self.has(o)?,
                    _ => false,
                };
                if carried || set_here(before, after, n) {
                    add.push(n);
                }
            }
            self.update(|_, _, _, _| false, &add)?;
        }
        self.sweep(after, file, windows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_hosts_approvals_go_together() {
        let dir = tempfile::tempdir().unwrap();
        let a = Approved::new(dir.path().join("approvals"));
        let need = |file| Need::new(Uuid::new_v4(), LEGACY, 0, &[], &"", file);
        let (typed, tree) = (need(QUICK), need("f"));
        a.approve(&[need(QUICK)]).unwrap();
        a.approve(&[typed, tree]).unwrap();
        a.revoke_quick().unwrap();
        let left = std::fs::read_to_string(dir.path().join("approvals")).unwrap();
        assert!(
            left.lines().count() == 1 && left.ends_with(" f\n"),
            "{left}"
        );
    }

    #[test]
    fn rdp_without_nla_asks_unless_set_here_and_again_for_another_address() {
        let mut doc = Document::new();
        let mut node = Node::host("kde", "kde.lan");
        node.settings.protocol = Some(Protocol::Rdp);
        let before = node.clone();
        node.settings.rdp_without_nla = Some(true);
        let id = node.id;
        doc.add(None, node).unwrap();
        let needs =
            |doc: &Document| host_needs(&crate::store::connection_in(doc, id, "f").unwrap(), false);
        let dir = tempfile::tempdir().unwrap();
        let a = Approved::new(dir.path().join("approvals"));
        // As it comes from an import or the sync: nothing approved it.
        let n = needs(&doc);
        assert_eq!(n.iter().map(|n| n.kind).collect::<Vec<_>>(), [WITHOUT_NLA]);
        assert!(!a.has(&n[0]).unwrap());
        // Set in the form on this computer: that is the yes, for this address only.
        let mut old = Document::new();
        old.add(None, before).unwrap();
        a.record(&old, &doc, "f", false, true).unwrap();
        assert!(a.has(&needs(&doc)[0]).unwrap());
        let Kind::Host { address } = &mut doc.node_mut(id).unwrap().kind else {
            panic!("a host");
        };
        *address = "other.lan".into();
        assert!(!a.has(&needs(&doc)[0]).unwrap());
    }

    #[test]
    fn the_vnc_clipboard_asks_unless_set_here_and_again_for_another_address() {
        let mut doc = Document::new();
        let mut node = Node::host("vm", "vm.lan");
        node.settings.protocol = Some(Protocol::Vnc);
        let before = node.clone();
        node.settings.rdp_clipboard = Some(true);
        let id = node.id;
        doc.add(None, node).unwrap();
        let needs =
            |doc: &Document| host_needs(&crate::store::connection_in(doc, id, "f").unwrap(), false);
        let dir = tempfile::tempdir().unwrap();
        let a = Approved::new(dir.path().join("approvals"));
        let n = needs(&doc);
        assert_eq!(
            n.iter().map(|n| n.kind).collect::<Vec<_>>(),
            [VNC_CLIPBOARD]
        );
        assert!(!a.has(&n[0]).unwrap());
        let mut old = Document::new();
        old.add(None, before).unwrap();
        a.record(&old, &doc, "f", false, true).unwrap();
        assert!(a.has(&needs(&doc)[0]).unwrap());
        // Another server, though the address was typed here: asked again.
        let same = doc.clone();
        let Kind::Host { address } = &mut doc.node_mut(id).unwrap().kind else {
            panic!("a host");
        };
        *address = "other.lan".into();
        a.record(&same, &doc, "f", false, true).unwrap();
        assert!(!a.has(&needs(&doc)[0]).unwrap());
        // RDP has its own channel and server check: nothing to ask.
        doc.node_mut(id).unwrap().settings.protocol = Some(Protocol::Rdp);
        assert!(needs(&doc).is_empty());
    }

    #[test]
    fn an_add_on_approval_stays_until_its_content_or_level_changes() {
        let dir = tempfile::tempdir().unwrap();
        let a = Approved::new(dir.path().join("approvals"));
        let id = Uuid::new_v4();
        let need = |commit, sha, control| addon_need(id, "o/r", Some(commit), sha, control);
        a.approve(&[need("c1", "s1", false)]).unwrap();
        let file = file_tag(Path::new("/x/hosts.mrmv"));
        a.sweep(&Document::default(), &file, false).unwrap();
        a.prune_map(Uuid::new_v4(), None, &file).unwrap();
        let mut doc = Document::default();
        let host = Node::host("h", "10.0.0.1");
        let host_id = host.id;
        doc.nodes.push(host);
        let conn = crate::store::connection_in(&doc, host_id, &file).unwrap();
        a.prune(&conn, &[]).unwrap();
        a.moved(&file, &file_tag(Path::new("/y"))).unwrap();
        assert!(a.has(&need("c1", "s1", false)).unwrap());
        for other in [
            need("c2", "s1", false),
            need("c1", "s2", false),
            need("c1", "s1", true),
        ] {
            assert!(!a.has(&other).unwrap());
        }
        a.revoke(id).unwrap();
        assert!(!a.has(&need("c1", "s1", false)).unwrap());
    }

    #[test]
    fn one_private_line_per_id_and_kind_the_rest_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("approvals");
        let (h, other) = (Uuid::new_v4(), Uuid::new_v4());
        // A line from before kinds covers nothing and goes with the next write.
        std::fs::write(&path, format!("{h} {}\n", "a".repeat(64))).unwrap();
        let a = Approved::new(path.clone());
        let need = |id, kind, what: &str| Need::new(id, kind, 0, &[(None, "x", 22)], &what, "f");
        let (one, two) = (need(h, FORWARDS, "a"), need(h, FORWARDS, "b"));
        let new_kind = need(h, "plugins", "p");
        a.approve(&[need(h, FORWARDS, "a"), need(other, FORWARDS, "a")])
            .unwrap();
        a.approve(std::slice::from_ref(&new_kind)).unwrap();
        assert!(a.has(&one).unwrap() && a.has(&new_kind).unwrap());
        a.approve(std::slice::from_ref(&two)).unwrap();
        assert!(!a.has(&one).unwrap() && a.has(&two).unwrap());
        assert!(a.has(&need(other, FORWARDS, "a")).unwrap(), "per host");
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 3);
        a.revoke(h).unwrap();
        assert!(!a.has(&two).unwrap() && !a.has(&new_kind).unwrap());
        assert!(a.has(&need(other, FORWARDS, "a")).unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "private: {mode:o}");
        }
    }
}
