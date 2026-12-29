//! Host tree and setting inheritance (host -> its group's defaults -> built-in; folders pass
//! down only their tab colour).
//!
//! Every setting is optional on every level. The first level that sets a value wins;
//! if none does, a built-in default applies.

use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

mod keys;
mod look;
mod notes;
pub use keys::*;
pub use look::*;
pub use notes::*;

/// Deepest allowed folder nesting. Keeps every saved document well inside
/// serde_json's recursion limit, so a saved file can always be opened again.
pub const MAX_DEPTH: usize = 24;
const MAX_NAME_LEN: usize = 200;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Document {
    pub schema: u32,
    /// Defaults of SSH and Telnet hosts. Never a protocol, port, user or password: only a
    /// host has those (schema 7).
    pub defaults: Settings,
    /// Defaults of RDP hosts (schema 7); the same rule as `defaults`.
    #[serde(default, skip_serializing_if = "Settings::is_empty")]
    pub rdp_defaults: Settings,
    pub nodes: Vec<Node>,
    /// Ids of the last saved versions, oldest first; the last one is this version. Tells
    /// whether another copy of the file continues this one, is older, or branched off.
    #[serde(default)]
    pub history: Vec<Uuid>,
    /// When and on which device this version was saved (shown when versions conflict).
    #[serde(default)]
    pub saved_at: u64,
    #[serde(default)]
    pub saved_by: String,
    /// Salts of earlier master passwords. A file sealed with one of them is an old copy put
    /// back (rollback to a password that was changed, maybe because it leaked).
    #[serde(default)]
    pub retired_salts: Vec<[u8; 16]>,
    /// Own key maps (M8), chosen per host with [`KeyMap::Custom`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keymaps: Vec<KeyMapDef>,
    /// The tree is kept in the user's own order. Files from before (shown sorted) are sorted
    /// once on load, so they look as they did.
    #[serde(default)]
    pub manual_order: bool,
    /// Saved commands (schema 6).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snippets: Vec<Snippet>,
}

/// How [`Document::sort`] orders a folder's contents (folders always come first).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum SortBy {
    Name,
    NameDesc,
    Address,
    Protocol,
}

/// Earlier passwords remembered in [`Document::retired_salts`].
pub const MAX_RETIRED_SALTS: usize = 32;

/// Versions remembered in [`Document::history`].
pub const MAX_HISTORY: usize = 64;
const MAX_DEVICE_NAME: usize = 64;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Node {
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub settings: Settings,
    /// The user's own notes (what the server is for, whom to call); see [`clean_text`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// Notes about single connections (schema 9), oldest first; only a host has them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connection_notes: Vec<ConnectionNote>,
    /// A folder's colour (user's decision 2026-12-11, the one thing a folder passes down): a
    /// host inside with no colour of its own takes the nearest one. Unused on a host, whose
    /// colour is a setting. Schema 8: a program at 7 would drop it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<TabColor>,
    #[serde(flatten)]
    pub kind: Kind,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Kind {
    Folder { children: Vec<Node> },
    Host { address: String },
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<Protocol>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<Secret>,
    /// WHATWG encoding name, e.g. "ISO-8859-2" (validated by the app).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keymap: Option<KeyMap>,
    /// Allow old SSH algorithms (SHA-1 key exchange, CBC ciphers, 3DES, DSA host keys).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_ssh: Option<bool>,
    /// Also trust the host keys in the user's `~/.ssh/known_hosts` (read only; off unless set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_known_hosts: Option<bool>,
    /// SSH private key file on this computer (OpenSSH, PEM or PuTTY .ppk); see
    /// [`check_ssh_key_path`]. Only the path is stored; a passphrase is asked when connecting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_key: Option<String>,
    /// SSH user certificate file on this computer; unset: `<key>-cert.pub` beside the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_cert: Option<String>,
    /// Log in with Kerberos (SSH and the built-in RDP client); off unless set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kerberos: Option<bool>,
    /// SSH: the service's realm; RDP: the user's domain. See [`check_realm`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kerberos_realm: Option<String>,
    /// RDP: the KDC, `host[:port]`; unset: the system's. See [`check_kdc`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kerberos_kdc: Option<String>,
    /// The server's name in Kerberos when it is not the address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kerberos_name: Option<String>,
    /// SSH: hand the ticket to the server; off unless set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kerberos_delegate: Option<bool>,
    /// Password (RDP: NTLM) when Kerberos does not work; on unless set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kerberos_fallback: Option<bool>,
    /// A Proxmox entry's API address, `https://host[:port]` (host only; used from 0.7.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxmox_url: Option<String>,
    /// `user@realm!id=secret` (host only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxmox_token: Option<Secret>,
    /// The Proxmox entry (another host) whose machine this host is (host only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxmox_host: Option<Uuid>,
    /// Its machine number there, 100 to 999999999 (host only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxmox_vm: Option<u32>,
    /// SSH host to connect through (bastion). That host's own `jump` makes a chain.
    /// [`NO_JUMP`] (the nil id): directly, even when the defaults name a bastion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump: Option<Uuid>,
    /// Which RDP client draws the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp_backend: Option<RdpBackend>,
    /// RDP and VNC share the clipboard (text) with the server. Off: RDP opens no clipboard
    /// channel, VNC passes nothing either way. VNC: off when not set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp_clipboard: Option<bool>,
    /// Seconds between keepalives (SSH keepalive, Telnet NOP, TCP keepalive and the limit on
    /// unacknowledged data, the Windows client's own); 0: off. See [`check_keepalive`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keepalive: Option<u32>,
    /// Connect again by itself when the connection drops (not after the user closed it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_reconnect: Option<bool>,
    /// Seconds to wait for the connection; see [`check_connect_timeout`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_timeout: Option<u32>,
    /// SSH compression (zlib), for slow links.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_compression: Option<bool>,
    /// Typed into an SSH session once it is open, each line with Enter; see [`check_login_commands`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_commands: Option<String>,
    /// SSH port forwarding, one rule per line (`-L 8080:db:5432`, `-R 9000:localhost:3000`);
    /// see [`parse_forwards`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_forwards: Option<String>,
    /// What the terminal does when the server rings the bell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bell: Option<Bell>,
    /// Selecting text in the terminal copies it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_on_select: Option<bool>,
    /// The right mouse button pastes into the terminal (instead of the menu).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_click_paste: Option<bool>,
    /// Save every session's output to this computer's log folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_log: Option<bool>,
    /// RDP sound: here, on the server or off (Windows' own client only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp_sound: Option<RdpSound>,
    /// RDP: this computer's drives on the server (Windows' own client only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp_drives: Option<bool>,
    /// RDP: this computer's printers on the server (Windows' own client; on Linux and macOS
    /// the built-in one too, with CUPS' `lp`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp_printers: Option<bool>,
    /// RDP: this computer's smart cards, a YubiKey too, on the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp_smart_cards: Option<bool>,
    /// RDP: programs on the server may ask for a FIDO2 security key here (each time with the
    /// user's agreement).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp_security_keys: Option<bool>,
    /// RDP (host only, built-in client): a server without NLA is allowed, TLS only; it gets
    /// the password after the certificate check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp_without_nla: Option<bool>,
    /// RDP colour depth: 16, 24 or 32 bits; see [`check_rdp_colors`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp_colors: Option<u8>,
    /// RDP visual effects for the link speed (wallpaper, animations, themes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp_speed: Option<RdpSpeed>,
    /// Terminal type the server is told (SSH `TERM`, Telnet TTYPE), e.g. "vt220".
    /// Unset: "xterm-256color" for SSH, "XTERM" for Telnet. See [`check_terminal_type`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_type: Option<String>,
    /// Terminal size: follow the window, or a fixed number of columns and rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<Screen>,
    /// The server may switch between 80 and 132 columns (DECCOLM, `ESC[?3h` / `ESC[?3l`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_switch: Option<bool>,
    /// Font, colours, cursor, history, tab colour; each field inherits on its own.
    #[serde(default, skip_serializing_if = "Appearance::is_empty")]
    pub appearance: Appearance,
    /// The server may program keys (VT220 DECUDK); off unless allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udk: Option<bool>,
    /// National character set put in G0 when the session starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nrcs: Option<Nrcs>,
    /// Sent when the server asks with ENQ (0x05); see [`check_answerback`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answerback: Option<String>,
}

impl Settings {
    pub fn is_empty(&self) -> bool {
        *self == Settings::default()
    }

    /// Clears what only a host may set (the defaults never hold it). The tab colour too: it
    /// comes from the host or its folders, and the defaults have no field for it.
    fn strip_host_only(&mut self) {
        self.appearance.tab_color = None;
        self.protocol = None;
        self.port = None;
        self.username = None;
        self.password = None;
        // A rule in the defaults would open the same tunnel on every SSH server.
        self.ssh_forwards = None;
        self.proxmox_url = None;
        self.proxmox_token = None;
        self.proxmox_host = None;
        self.proxmox_vm = None;
        self.rdp_without_nla = None;
    }
}

/// Which defaults a host takes: the terminals' (SSH, Telnet) or RDP's.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    Terminal,
    Rdp,
}

/// A host's own "no bastion": connect directly although the defaults name one. Stored as
/// the nil id in `jump`, which no node has.
pub const NO_JUMP: Uuid = Uuid::nil();

/// Longest terminal type name.
pub const MAX_TERMINAL_TYPE: usize = 32;

/// A terminal type is 1 to 32 characters `a-z 0-9 - + . _` (terminfo names). The value
/// goes to the server as is (SSH) or in capitals (Telnet), so nothing else is let through.
pub fn check_terminal_type(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= MAX_TERMINAL_TYPE
        && t.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'+' | b'.' | b'_')
        })
}

pub const MAX_SSH_KEY_PATH: usize = 1024;
/// A host's user name and password, in characters.
pub const MAX_USERNAME_CHARS: usize = 256;
pub const MAX_PASSWORD_CHARS: usize = 1024;

/// A Proxmox address and token, in bytes; the machine numbers Proxmox gives out.
pub const MAX_PROXMOX_URL: usize = 300;
pub const MAX_PROXMOX_TOKEN: usize = 512;
/// A Kerberos realm or server name, in bytes.
pub const MAX_KERBEROS_NAME: usize = 255;

/// 1 to 255 ASCII letters, digits and `. - _`.
pub fn check_realm(realm: &str) -> bool {
    !realm.is_empty()
        && realm.len() <= MAX_KERBEROS_NAME
        && realm
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// A name or address exactly as [`check_address`] takes it (no spaces around).
pub fn check_server_name(name: &str) -> bool {
    check_address(name) == Ok(name)
}

/// `host`, `host:port`, `[v6]`, `[v6]:port` or a bare IPv6 address; port 1 to 65535.
pub fn check_kdc(kdc: &str) -> bool {
    let (host, port) = if let Some(rest) = kdc.strip_prefix('[') {
        match rest.split_once(']') {
            Some((host, "")) if host.contains(':') => (host, None),
            Some((host, port)) if host.contains(':') => match port.strip_prefix(':') {
                Some(port) => (host, Some(port)),
                None => return false,
            },
            _ => return false,
        }
    } else {
        match kdc.split_once(':') {
            // Two or more colons: an IPv6 address, which has no port without brackets.
            Some((host, port)) if !port.contains(':') => (host, Some(port)),
            _ => (kdc, None),
        }
    };
    check_server_name(host)
        && port.is_none_or(|p| {
            p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|p| p > 0)
        })
}

/// What the terminal does on a bell (BEL).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Bell {
    /// Only the mark on the tab.
    None,
    /// The terminal flashes.
    Visual,
    /// A short tone.
    Sound,
}

/// Where RDP sound plays.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum RdpSound {
    Local,
    Server,
    Off,
}

/// RDP visual effects for the link: all on a LAN, fewer on slower links.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum RdpSpeed {
    Lan,
    Broadband,
    Modem,
}

impl RdpSpeed {
    /// RDP performance flags (MS-RDPBCGR TS_EXTENDED_INFO_PACKET): what the server leaves out.
    pub fn flags(self) -> u32 {
        const NO_WALLPAPER: u32 = 0x1;
        const NO_FULL_WINDOW_DRAG: u32 = 0x2;
        const NO_MENU_ANIMATIONS: u32 = 0x4;
        const NO_THEMES: u32 = 0x8;
        const NO_CURSOR_SHADOW: u32 = 0x20;
        const FONT_SMOOTHING: u32 = 0x80;
        const DESKTOP_COMPOSITION: u32 = 0x100;
        match self {
            RdpSpeed::Lan => FONT_SMOOTHING | DESKTOP_COMPOSITION,
            RdpSpeed::Broadband => NO_WALLPAPER | FONT_SMOOTHING,
            RdpSpeed::Modem => {
                NO_WALLPAPER
                    | NO_FULL_WINDOW_DRAG
                    | NO_MENU_ANIMATIONS
                    | NO_THEMES
                    | NO_CURSOR_SHADOW
            }
        }
    }
}

/// Wait this long for a connection unless a host says otherwise.
pub const DEFAULT_CONNECT_TIMEOUT: u32 = 20;
/// Login commands, in bytes.
pub const MAX_LOGIN_COMMANDS: usize = 1024;

/// Connect timeout seconds: 5 to 300.
pub fn check_connect_timeout(seconds: u32) -> bool {
    (5..=300).contains(&seconds)
}

/// At most 1 KB, nothing [`invisible_char`] but new lines and tabs: the user approves these
/// commands by reading them. Other spaces stay (0.7.1 ran them; the card shows their code).
pub fn check_login_commands(text: &str) -> bool {
    text.len() <= MAX_LOGIN_COMMANDS
        && text
            .chars()
            .all(|c| c == '\n' || c == '\t' || !invisible_char(c))
}

/// Longest forwarding text, and most rules in it.
pub const MAX_FORWARDS_TEXT: usize = 8 * 1024;
pub const MAX_FORWARDS: usize = 16;

/// One SSH port forwarding rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forward {
    /// `-R`: the server listens and this computer connects; `-L` and `-D` the other way round.
    pub remote: bool,
    /// Where the listening side binds; `None`: this computer's loopback (`-L`), the server's
    /// default (`-R`, usually its loopback too).
    pub bind: Option<String>,
    pub bind_port: u16,
    /// Where the other side connects to; `None`: `-D`, a SOCKS proxy whose client names it.
    pub target: Option<(String, u16)>,
}

impl Forward {
    /// The rule as one line, `-L [bind:]port:host:port` or `-D [bind:]port` (IPv6 in
    /// brackets): what the user is shown and approves.
    pub fn spec(&self) -> String {
        let br = |a: &str| {
            if a.contains(':') {
                format!("[{a}]")
            } else {
                a.to_string()
            }
        };
        let bind = self.bind.as_deref().map(|b| format!("{}:", br(b)));
        let bind = bind.unwrap_or_default();
        match &self.target {
            Some((host, port)) => format!(
                "-{} {bind}{}:{}:{port}",
                if self.remote { 'R' } else { 'L' },
                self.bind_port,
                br(host),
            ),
            None => format!("-D {bind}{}", self.bind_port),
        }
    }
}

/// The parts of a rule between the colons, an address in brackets when it is IPv6 (`[::1]`).
fn forward_parts(spec: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut rest = spec;
    while !rest.is_empty() {
        let (part, after) = if let Some(inner) = rest.strip_prefix('[') {
            let end = inner.find(']')?;
            let after = &inner[end + 1..];
            if !(after.is_empty() || after.starts_with(':')) {
                return None;
            }
            let addr = &inner[..end];
            // Brackets only around an IPv6 address (so `[*]` or `[db]` is no way around the checks).
            if !addr.contains(':')
                || !addr
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() || ":.".contains(c))
            {
                return None;
            }
            (addr, after.strip_prefix(':').unwrap_or(after))
        } else {
            match rest.split_once(':') {
                Some((a, b)) => (a, b),
                None => (rest, ""),
            }
        };
        parts.push(part);
        rest = after;
    }
    Some(parts)
}

/// Written one way only: digits, no sign, no leading zero (what the host form shows is
/// exactly what runs).
fn forward_port(p: &str) -> Option<u16> {
    (!p.is_empty() && p.len() <= 5 && !p.starts_with('0') && p.bytes().all(|b| b.is_ascii_digit()))
        .then(|| p.parse::<u16>().ok())
        .flatten()
}

/// `[bind:]port` of `-D`. A SOCKS proxy has no password: it listens on loopback only.
fn socks_spec(spec: &str) -> Option<(Option<String>, u16)> {
    // `forward_parts` drops a trailing colon.
    if spec.ends_with(':') {
        return None;
    }
    let (bind, port) = match forward_parts(spec)?[..] {
        [port] => (None, port),
        [bind, port] => (Some(bind), port),
        _ => return None,
    };
    let loopback =
        |b: &str| b == "localhost" || b.parse::<std::net::IpAddr>().is_ok_and(|a| a.is_loopback());
    if !bind.is_none_or(loopback) {
        return None;
    }
    Some((bind.map(str::to_string), forward_port(port)?))
}

/// `[bind:]port:host:hostport` of `-L` and `-R`.
fn forward_spec(spec: &str) -> Option<(Option<String>, u16, String, u16)> {
    let parts = forward_parts(spec)?;
    let port = forward_port;
    let ip = |h: &str| h.parse::<std::net::IpAddr>().is_ok();
    // A name ending in a number is no name: the system resolver reads `0` as 0.0.0.0 and
    // `2130706433` or `127.1` as 127.0.0.1, so the rule would not do what it shows.
    let host_ok = |h: &str| {
        let last = h.strip_suffix('.').unwrap_or(h).rsplit('.').next();
        let number = last.is_none_or(|l| {
            let l = l.to_ascii_lowercase();
            l.bytes().all(|b| b.is_ascii_digit())
                || l.strip_prefix("0x")
                    .is_some_and(|x| x.bytes().all(|b| b.is_ascii_hexdigit()))
        });
        ip(h)
            || (!number
                && h.len() <= 253
                && h.chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c)))
    };
    // Where it listens decides who can reach it: an address, never a name to look up.
    let bind_ok = |b: &str| b == "*" || b == "localhost" || ip(b);
    let (bind, rest) = match parts.len() {
        3 => (None, &parts[..]),
        4 => (Some(parts[0]), &parts[1..]),
        _ => return None,
    };
    if !bind.is_none_or(bind_ok) || !host_ok(rest[1]) {
        return None;
    }
    Some((
        bind.map(str::to_string),
        port(rest[0])?,
        rest[1].to_string(),
        port(rest[2])?,
    ))
}

/// The forwarding rules, one per line: `-L [bind:]port:host:hostport` (a port here leads to
/// `host:hostport` as the server sees it) or `-R [bind:]port:host:hostport` (a port on the
/// server leads to `host:hostport` as this computer sees it). `bind` is an IP address,
/// `localhost` or `*`. `-D [bind:]port` is a SOCKS proxy here, loopback only. Empty lines are skipped. `Err`: the number (from 1) of the first line
/// that is not a rule.
pub fn parse_forwards(text: &str) -> Result<Vec<Forward>, usize> {
    if text.len() > MAX_FORWARDS_TEXT {
        return Err(1);
    }
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (remote, bind, bind_port, target) = if let Some(spec) = line.strip_prefix("-D") {
            let (bind, bind_port) = socks_spec(spec.trim()).ok_or(i + 1)?;
            (false, bind, bind_port, None)
        } else {
            let (remote, spec) = if let Some(r) = line.strip_prefix("-L") {
                (false, r)
            } else if let Some(r) = line.strip_prefix("-R") {
                (true, r)
            } else {
                return Err(i + 1);
            };
            let (bind, bind_port, host, port) = forward_spec(spec.trim()).ok_or(i + 1)?;
            (remote, bind, bind_port, Some((host, port)))
        };
        // One rule per listening port and direction: the server names an `-R` port only by
        // its number, and a second listener on the same port here could only fail.
        let twin = out
            .iter()
            .any(|f: &Forward| f.remote == remote && f.bind_port == bind_port);
        if out.len() == MAX_FORWARDS || twin {
            return Err(i + 1);
        }
        out.push(Forward {
            remote,
            bind,
            bind_port,
            target,
        });
    }
    Ok(out)
}

/// RDP colour depth: 16, 24 or 32.
pub fn check_rdp_colors(bits: u8) -> bool {
    matches!(bits, 16 | 24 | 32)
}

/// Keepalive every 30 s unless a host says otherwise.
pub const DEFAULT_KEEPALIVE: u32 = 30;

/// Keepalive seconds: 0 (off) or 5 to 3600.
pub fn check_keepalive(seconds: u32) -> bool {
    seconds == 0 || (5..=3600).contains(&seconds)
}

/// A key file path: 1 to 1024 characters, no control characters, not on the network. Whether
/// the file exists is checked when connecting (the setting may come from another computer).
pub fn check_ssh_key_path(p: &str) -> bool {
    let n = p.chars().count();
    n > 0
        && n <= MAX_SSH_KEY_PATH
        && !p.trim().is_empty()
        && !p.chars().any(char::is_control)
        && !is_network_path(p)
}

/// A path Windows would open over the network or as a device, and so contact (and log in
/// to) another machine just by looking at it: two separators first (UNC `\\host\share`,
/// `\\?\UNC\`, `\\.\`) or an NT path `\??\…`. Checked on every system: the setting may
/// come from another computer. A local drive in long form (`\\?\C:\…`, `\??\C:\…`) is fine,
/// unless a `..` in it could climb back out of the drive (`\\?\C:\..\UNC\…`).
pub fn is_network_path(p: &str) -> bool {
    let sep = |c: char| c == '\\' || c == '/';
    // `~/` is joined to the home folder when connecting: what follows must stay inside it,
    // and a rooted or network rest would replace it.
    if let Some(rest) = p.strip_prefix('~').and_then(|r| r.strip_prefix(sep)) {
        return rest.starts_with(sep);
    }
    let c: Vec<char> = p.chars().take(6).collect();
    let drive_after =
        |i: usize| c.get(i).is_some_and(char::is_ascii_alphabetic) && c.get(i + 1) == Some(&':');
    // `..`, also with the dots and spaces Windows cuts off a name.
    let climbs = || {
        p.split(sep)
            .any(|s| s.starts_with("..") && s.chars().all(|c| c == '.' || c == ' '))
    };
    match c.as_slice() {
        // `\\?\C:` and `\??\C:`: this computer's drive.
        [a, b, '?', d, ..] if sep(*a) && sep(*b) && sep(*d) => !drive_after(4) || climbs(),
        [a, '?', '?', d, ..] if sep(*a) && sep(*d) => !drive_after(4) || climbs(),
        [a, b, ..] => sep(*a) && sep(*b),
        _ => false,
    }
}

/// Column and row limits of a fixed screen.
pub const SCREEN_COLS: std::ops::RangeInclusive<u16> = 20..=300;
pub const SCREEN_ROWS: std::ops::RangeInclusive<u16> = 5..=200;

/// What happens to the terminal when the window (the tab) changes size; the choices of
/// PuTTY's "When window is resized".
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum Screen {
    /// "Change the number of rows and columns": as many as fit, the font stays.
    #[default]
    Fit,
    /// "Change the size of the font": always `cols` × `rows`, the font scales to the window.
    Fixed { cols: u16, rows: u16 },
    /// "Change font size when maximised": rows and columns follow the window, but with the
    /// window maximised the screen is `cols` × `rows` and the font scales.
    Maximised { cols: u16, rows: u16 },
    /// "Forbid resizing completely": always `cols` × `rows` at the set font size.
    Locked { cols: u16, rows: u16 },
}

impl Screen {
    /// Columns and rows of the modes that have them.
    pub fn size(self) -> Option<(u16, u16)> {
        match self {
            Screen::Fit => None,
            Screen::Fixed { cols, rows }
            | Screen::Maximised { cols, rows }
            | Screen::Locked { cols, rows } => Some((cols, rows)),
        }
    }

    /// Whether a size is within [`SCREEN_COLS`] and [`SCREEN_ROWS`].
    pub fn is_valid(self) -> bool {
        self.size()
            .is_none_or(|(c, r)| SCREEN_COLS.contains(&c) && SCREEN_ROWS.contains(&r))
    }

    /// The same size brought into the limits (for values read from a file).
    pub fn clamped(self) -> Screen {
        let fix = |c: u16, r: u16| {
            (
                c.clamp(*SCREEN_COLS.start(), *SCREEN_COLS.end()),
                r.clamp(*SCREEN_ROWS.start(), *SCREEN_ROWS.end()),
            )
        };
        match self {
            Screen::Fit => Screen::Fit,
            Screen::Fixed { cols, rows } => {
                let (cols, rows) = fix(cols, rows);
                Screen::Fixed { cols, rows }
            }
            Screen::Maximised { cols, rows } => {
                let (cols, rows) = fix(cols, rows);
                Screen::Maximised { cols, rows }
            }
            Screen::Locked { cols, rows } => {
                let (cols, rows) = fix(cols, rows);
                Screen::Locked { cols, rows }
            }
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RdpBackend {
    /// IronRDP inside the app (all systems).
    #[default]
    Builtin,
    /// The operating system's own client (mstsc, Windows only), in its own window.
    System,
    /// Windows' own client as a control (mstscax) drawn in the tab (Windows only).
    Embedded,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Ssh,
    Telnet,
    Rdp,
    /// Last: sorting by protocol goes by this order.
    Vnc,
}

impl Protocol {
    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Ssh => 22,
            Protocol::Telnet => 23,
            Protocol::Rdp => 3389,
            Protocol::Vnc => 5900,
        }
    }

    pub fn group(self) -> Group {
        match self {
            Protocol::Rdp => Group::Rdp,
            Protocol::Ssh | Protocol::Telnet | Protocol::Vnc => Group::Terminal,
        }
    }
}

/// A password. Wiped on drop, never printed by `Debug`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: String) -> Self {
        Secret(s)
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// Where an effective value came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Own,
    /// A folder's colour (only the tab colour comes from a folder).
    Folder,
    Defaults,
    BuiltIn,
}

#[derive(Debug)]
pub struct Inherited<T> {
    pub value: T,
    pub from: Source,
}

#[derive(Debug)]
pub struct Effective<'a> {
    pub protocol: Inherited<Protocol>,
    pub port: Inherited<u16>,
    pub username: Option<Inherited<&'a str>>,
    pub password: Option<Inherited<&'a Secret>>,
    pub encoding: Inherited<&'a str>,
    pub keymap: Inherited<KeyMap>,
    pub legacy_ssh: Inherited<bool>,
    pub user_known_hosts: Inherited<bool>,
    pub ssh_key: Option<Inherited<&'a str>>,
    pub ssh_cert: Option<Inherited<&'a str>>,
    pub kerberos: Inherited<bool>,
    pub kerberos_realm: Option<Inherited<&'a str>>,
    pub kerberos_kdc: Option<Inherited<&'a str>>,
    pub kerberos_name: Option<Inherited<&'a str>>,
    pub kerberos_delegate: Inherited<bool>,
    pub kerberos_fallback: Inherited<bool>,
    pub jump: Option<Inherited<Uuid>>,
    pub rdp_backend: Inherited<RdpBackend>,
    pub rdp_clipboard: Inherited<bool>,
    pub keepalive: Inherited<u32>,
    pub auto_reconnect: Inherited<bool>,
    pub connect_timeout: Inherited<u32>,
    pub ssh_compression: Inherited<bool>,
    pub login_commands: Option<Inherited<&'a str>>,
    pub ssh_forwards: Option<Inherited<&'a str>>,
    pub bell: Inherited<Bell>,
    pub copy_on_select: Inherited<bool>,
    pub right_click_paste: Inherited<bool>,
    pub auto_log: Inherited<bool>,
    pub rdp_sound: Inherited<RdpSound>,
    pub rdp_drives: Inherited<bool>,
    pub rdp_printers: Inherited<bool>,
    pub rdp_smart_cards: Inherited<bool>,
    pub rdp_security_keys: Inherited<bool>,
    pub rdp_without_nla: Inherited<bool>,
    pub rdp_colors: Inherited<u8>,
    pub rdp_speed: Inherited<RdpSpeed>,
    /// `None`: the protocol's own default (see [`Settings::terminal_type`]).
    pub terminal_type: Option<Inherited<&'a str>>,
    pub screen: Inherited<Screen>,
    pub column_switch: Inherited<bool>,
    pub look: Look<'a>,
    pub udk: Inherited<bool>,
    pub nrcs: Option<Inherited<Nrcs>>,
    pub answerback: Option<Inherited<&'a str>>,
}

/// `value` as JSON in one buffer of the exact size: a growing one would leave copies of the
/// passwords behind in freed memory.
pub fn to_secret_json<T: Serialize>(value: &T) -> serde_json::Result<Zeroizing<Vec<u8>>> {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 += b.len();
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut size = Count(0);
    serde_json::to_writer(&mut size, value)?;
    let mut out = Zeroizing::new(Vec::with_capacity(size.0));
    serde_json::to_writer(&mut *out, value)?;
    Ok(out)
}

/// Unsets text longer than the editor allows. For folders before their settings are copied
/// into every host: one huge value times many hosts would take all the memory.
fn drop_oversize(s: &mut Settings) {
    let text = |v: &mut Option<String>, max: usize| drop(v.take_if(|v| v.len() > max));
    drop(
        s.username
            .take_if(|u| u.chars().count() > MAX_USERNAME_CHARS),
    );
    drop(
        s.password
            .take_if(|p| p.expose().chars().count() > MAX_PASSWORD_CHARS),
    );
    drop(
        s.proxmox_token
            .take_if(|t| t.expose().len() > MAX_PROXMOX_TOKEN),
    );
    text(&mut s.encoding, 64);
    text(&mut s.ssh_key, 4 * MAX_SSH_KEY_PATH);
    text(&mut s.ssh_cert, 4 * MAX_SSH_KEY_PATH);
    text(&mut s.kerberos_realm, MAX_KERBEROS_NAME);
    // A name, brackets and a port.
    text(&mut s.kerberos_kdc, MAX_KERBEROS_NAME + 8);
    text(&mut s.kerberos_name, MAX_KERBEROS_NAME);
    text(&mut s.proxmox_url, MAX_PROXMOX_URL);
    text(&mut s.login_commands, MAX_LOGIN_COMMANDS);
    text(&mut s.ssh_forwards, MAX_FORWARDS_TEXT);
    text(&mut s.terminal_type, MAX_TERMINAL_TYPE);
    text(&mut s.answerback, MAX_ANSWERBACK);
    if s.appearance.check().is_err() {
        s.appearance = Default::default();
    }
}

/// Sets every field of `own` that is unset to the one from `from` (when that is set).
pub fn fill(own: &mut Settings, from: &Settings) {
    fn take<T: Clone>(o: &mut Option<T>, f: &Option<T>) {
        if o.is_none() {
            o.clone_from(f);
        }
    }
    take(&mut own.protocol, &from.protocol);
    take(&mut own.port, &from.port);
    take(&mut own.username, &from.username);
    take(&mut own.password, &from.password);
    take(&mut own.encoding, &from.encoding);
    take(&mut own.keymap, &from.keymap);
    take(&mut own.legacy_ssh, &from.legacy_ssh);
    take(&mut own.user_known_hosts, &from.user_known_hosts);
    take(&mut own.ssh_key, &from.ssh_key);
    take(&mut own.ssh_cert, &from.ssh_cert);
    take(&mut own.kerberos, &from.kerberos);
    take(&mut own.kerberos_realm, &from.kerberos_realm);
    take(&mut own.kerberos_kdc, &from.kerberos_kdc);
    take(&mut own.kerberos_name, &from.kerberos_name);
    take(&mut own.kerberos_delegate, &from.kerberos_delegate);
    take(&mut own.kerberos_fallback, &from.kerberos_fallback);
    take(&mut own.jump, &from.jump);
    take(&mut own.rdp_backend, &from.rdp_backend);
    take(&mut own.rdp_clipboard, &from.rdp_clipboard);
    take(&mut own.keepalive, &from.keepalive);
    take(&mut own.auto_reconnect, &from.auto_reconnect);
    take(&mut own.connect_timeout, &from.connect_timeout);
    take(&mut own.ssh_compression, &from.ssh_compression);
    take(&mut own.login_commands, &from.login_commands);
    take(&mut own.ssh_forwards, &from.ssh_forwards);
    take(&mut own.bell, &from.bell);
    take(&mut own.copy_on_select, &from.copy_on_select);
    take(&mut own.right_click_paste, &from.right_click_paste);
    take(&mut own.auto_log, &from.auto_log);
    take(&mut own.rdp_sound, &from.rdp_sound);
    take(&mut own.rdp_drives, &from.rdp_drives);
    take(&mut own.rdp_printers, &from.rdp_printers);
    take(&mut own.rdp_smart_cards, &from.rdp_smart_cards);
    take(&mut own.rdp_security_keys, &from.rdp_security_keys);
    take(&mut own.rdp_without_nla, &from.rdp_without_nla);
    take(&mut own.rdp_colors, &from.rdp_colors);
    take(&mut own.rdp_speed, &from.rdp_speed);
    take(&mut own.terminal_type, &from.terminal_type);
    take(&mut own.screen, &from.screen);
    take(&mut own.column_switch, &from.column_switch);
    take(&mut own.udk, &from.udk);
    take(&mut own.nrcs, &from.nrcs);
    take(&mut own.answerback, &from.answerback);
    let (a, f) = (&mut own.appearance, &from.appearance);
    take(&mut a.font_family, &f.font_family);
    take(&mut a.font_size, &f.font_size);
    take(&mut a.colors, &f.colors);
    take(&mut a.cursor_style, &f.cursor_style);
    take(&mut a.cursor_blink, &f.cursor_blink);
    take(&mut a.scrollback, &f.scrollback);
    take(&mut a.line_height, &f.line_height);
    take(&mut a.bold_bright, &f.bold_bright);
    take(&mut a.tab_color, &f.tab_color);
}

/// The colour of the innermost folder on `path` (outermost first) that has one.
fn folder_color(path: &[&Node]) -> Option<TabColor> {
    path.iter().rev().find_map(|n| match n.kind {
        Kind::Folder { .. } => n.color.filter(|c| *c != TabColor::None),
        Kind::Host { .. } => None,
    })
}

/// Longest bastion chain followed before giving up.
pub const MAX_JUMPS: usize = 5;

#[derive(Debug, PartialEq, Eq)]
pub enum TreeError {
    NotFound,
    ParentNotFolder,
    IntoItself,
    TooDeep,
    BadName,
    BadAddress,
    /// Bastion missing, not a host, or the chain loops / is too long.
    BadJump,
}

impl fmt::Display for TreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            TreeError::NotFound => "node not found",
            TreeError::ParentNotFolder => "target is not a folder",
            TreeError::IntoItself => "a folder cannot be moved into itself",
            TreeError::TooDeep => "folders are nested too deeply",
            TreeError::BadName => "name is empty or too long",
            TreeError::BadAddress => "address is empty, too long or contains spaces",
            TreeError::BadJump => "bastion missing, not a host, looping or chain too long",
        })
    }
}

impl std::error::Error for TreeError {}

/// Returns the trimmed name, or an error if it is empty or too long.
pub fn check_name(name: &str) -> Result<&str, TreeError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_LEN || name.chars().any(hidden_char) {
        return Err(TreeError::BadName);
    }
    Ok(name)
}

/// Returns the trimmed host address, or an error if it is empty, too long or has spaces or control characters.
pub fn check_address(address: &str) -> Result<&str, TreeError> {
    let address = address.trim();
    // Host names, IPv4 and IPv6 (with an optional %zone). Nothing else: the address also
    // keys known_hosts, where characters like `,` `[` `|` `#` have meaning.
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%');
    if address.is_empty() || address.len() > 255 || !address.chars().all(allowed) {
        return Err(TreeError::BadAddress);
    }
    Ok(address)
}

/// Another device may have written two nodes with one id, or the nil id (which stands for
/// "no bastion", see [`NO_JUMP`]): the tree finds nodes by id, so each of those gets a new one.
/// Derived from the old id and the tree's order, not random: until the file is saved, every
/// load gives the same ids (approvals, the selection and sync compare by id).
fn unique_ids(
    nodes: &mut [Node],
    seen: &mut std::collections::HashSet<Uuid>,
    // Where the search for each shared id got to: thousands of nodes with one id stay linear.
    tried: &mut std::collections::HashMap<Uuid, u128>,
) {
    for n in nodes {
        let old = n.id;
        if n.id == NO_JUMP || seen.contains(&n.id) {
            let k = tried.entry(old).or_insert(0);
            while n.id == NO_JUMP || seen.contains(&n.id) {
                *k += 1;
                let mixed =
                    old.as_u128() ^ k.wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C835);
                n.id = uuid::Builder::from_random_bytes(mixed.to_be_bytes()).into_uuid();
            }
        }
        seen.insert(n.id);
        if let Kind::Folder { children } = &mut n.kind {
            unique_ids(children, seen, tried);
        }
    }
}

/// Names from another device: hidden characters (they could turn a prompt's text around)
/// out, and cut to [`MAX_NAME_LEN`].
fn clean_names(nodes: &mut [Node]) {
    for n in nodes {
        let clean: String = n.name.chars().filter(|&c| !hidden_char(c)).collect();
        let clean: String = clean.trim().chars().take(MAX_NAME_LEN).collect();
        n.name = match clean.trim_end() {
            "" => "?".into(),
            c => c.into(),
        };
        if let Kind::Folder { children } = &mut n.kind {
            clean_names(children);
        }
    }
}

/// User names from another device stand before the address in login prompts: nothing
/// [`invisible_char`] stays.
fn clean_user(s: &mut Settings) {
    if let Some(u) = &mut s.username
        && u.chars().any(invisible_char)
    {
        u.retain(|c| !invisible_char(c));
        if u.is_empty() {
            s.username = None;
        }
    }
}

fn clean_users(nodes: &mut [Node]) {
    for n in nodes {
        clean_user(&mut n.settings);
        if let Kind::Folder { children } = &mut n.kind {
            clean_users(children);
        }
    }
}

/// Notes from another device: cleaned and cut to [`MAX_NOTES`].
fn clean_notes(nodes: &mut [Node]) {
    for n in nodes {
        if !n.notes.is_empty() {
            n.notes = cut(clean_text(&n.notes), MAX_NOTES);
        }
        if matches!(n.kind, Kind::Folder { .. }) {
            n.connection_notes.clear();
        }
        n.connection_notes.retain_mut(|c| {
            c.text = cut(clean_text(&c.text), MAX_CONNECTION_NOTE);
            !c.text.trim().is_empty()
        });
        let extra = n
            .connection_notes
            .len()
            .saturating_sub(MAX_CONNECTION_NOTES);
        if extra > 0 {
            n.connection_notes.sort_by_key(|c| c.at);
            n.connection_notes.drain(..extra);
        }
        if let Kind::Folder { children } = &mut n.kind {
            clean_notes(children);
        }
    }
}

impl Node {
    pub fn folder(name: &str) -> Self {
        Node {
            id: Uuid::new_v4(),
            name: name.into(),
            settings: Settings::default(),
            notes: String::new(),
            connection_notes: Vec::new(),
            color: None,
            kind: Kind::Folder { children: vec![] },
        }
    }

    pub fn host(name: &str, address: &str) -> Self {
        Node {
            id: Uuid::new_v4(),
            name: name.into(),
            settings: Settings::default(),
            notes: String::new(),
            connection_notes: Vec::new(),
            color: None,
            kind: Kind::Host {
                address: address.into(),
            },
        }
    }

    pub fn children(&self) -> &[Node] {
        match &self.kind {
            Kind::Folder { children } => children,
            Kind::Host { .. } => &[],
        }
    }

    /// Levels of folders below this node (a host or an empty folder is 0).
    fn height(&self) -> usize {
        self.children()
            .iter()
            .map(|c| 1 + c.height())
            .max()
            .unwrap_or(0)
    }
}

/// Compares like a person would: runs of digits by their value, so `srv2` < `srv10` and
/// `10.0.0.9` < `10.0.0.10`; everything else character by character.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let run = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(c) = it.next_if(char::is_ascii_digit) {
                        digits.push(c);
                    }
                    let trimmed = digits.trim_start_matches('0').to_string();
                    (trimmed, digits.len())
                };
                let ((da, la), (db, lb)) = (run(&mut a), run(&mut b));
                // Longer number (without leading zeros) is bigger; same length: by digits;
                // equal values: fewer leading zeros first.
                let o = da
                    .len()
                    .cmp(&db.len())
                    .then_with(|| da.cmp(&db))
                    .then(la.cmp(&lb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                a.next();
                b.next();
            }
        }
    }
}

impl Document {
    /// 2: version history (`history`, `saved_at`, `saved_by`). 3: M8 terminal settings
    /// (key maps, appearance; older programs cannot read them). 4: the user's tree order
    /// (`manual_order`; a program at 3 would drop the flag and the order would be sorted
    /// away) and folders without settings. 5: "no bastion" ([`NO_JUMP`]), "no tab colour"
    /// the RDP clipboard switch (a program at 4 would drop the switch and share the
    /// clipboard again) and trusting `~/.ssh/known_hosts`. 6: notes, saved commands and the
    /// keepalive setting (a program at 5 would drop them). 7: separate RDP defaults and no
    /// protocol, port, user or password in the defaults (a program at 6 would give every host
    /// the SSH defaults and lose the moved values). 8: a folder's colour ([`Node::color`]; a
    /// program at 7 would drop it on its next save). 9: SSH certificates, Kerberos, the Proxmox
    /// fields and notes about connections (a program at 8 would drop them). 10: the VNC
    /// protocol, `-D` forwards and RDP without NLA (a program at 9 cannot read the first, would
    /// refuse to save the second and drop the third). 1 to 9 are read and upgraded.
    pub const SCHEMA: u32 = 10;

    pub fn new() -> Self {
        Document {
            schema: Self::SCHEMA,
            manual_order: true,
            ..Default::default()
        }
    }

    pub fn to_json(&self) -> Zeroizing<Vec<u8>> {
        to_secret_json(self).expect("document serializes")
    }

    /// Parses a document. Schemas 1 to `SCHEMA - 1` are upgraded; a newer one keeps its
    /// number, for the caller to refuse.
    pub fn from_json(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        Ok(serde_json::from_slice::<Document>(bytes)?.upgraded())
    }

    /// What [`Document::from_json`] does to a parsed document (also one nested in an export).
    pub fn upgraded(mut self) -> Self {
        let doc = &mut self;
        let read = doc.schema;
        if (1..Self::SCHEMA).contains(&doc.schema) {
            doc.schema = Self::SCHEMA;
        }
        // Keep the newest: the last entry is this version's id.
        let extra = doc.history.len().saturating_sub(MAX_HISTORY);
        doc.history.drain(..extra);
        let extra = doc.retired_salts.len().saturating_sub(MAX_RETIRED_SALTS);
        doc.retired_salts.drain(..extra);
        doc.saved_by = doc
            .saved_by
            .chars()
            .filter(|&c| !hidden_char(c))
            .take(MAX_DEVICE_NAME)
            .collect();
        // Another device may have written anything: keep only what passes the limits.
        doc.keymaps.truncate(MAX_KEYMAPS);
        doc.keymaps = std::mem::take(&mut doc.keymaps)
            .into_iter()
            .map(KeyMapDef::sanitized)
            .collect();
        doc.snippets.truncate(MAX_SNIPPETS);
        doc.snippets = std::mem::take(&mut doc.snippets)
            .into_iter()
            .filter_map(Snippet::sanitized)
            .collect();
        clean_names(&mut doc.nodes);
        // Before the user names are copied from folders and defaults to hosts.
        clean_users(&mut doc.nodes);
        clean_user(&mut doc.defaults);
        clean_user(&mut doc.rdp_defaults);
        clean_notes(&mut doc.nodes);
        unique_ids(
            &mut doc.nodes,
            &mut Default::default(),
            &mut Default::default(),
        );
        doc.flatten_folder_settings();
        // Before 7 the defaults are copied into hosts too (`split_defaults`).
        if (1..7).contains(&read) {
            drop_oversize(&mut doc.defaults);
        }
        // Before 8 the defaults could hold a tab colour (now a host's or a folder's): the hosts
        // that took it keep it. After the folders, as below.
        if (1..8).contains(&read) {
            doc.push_default_colours(read >= 7);
        }
        // After the folders: a folder's value was nearer to a host than the defaults'.
        if (1..7).contains(&read) {
            doc.split_defaults();
        }
        // Another device may have put them there: they would reach every host.
        doc.defaults.strip_host_only();
        doc.rdp_defaults.strip_host_only();
        if !doc.manual_order {
            let _ = doc.sort(None, SortBy::Name, true);
            doc.manual_order = true;
        }
        self
    }

    /// Files from before folders lost their settings: each host takes, for every field it
    /// does not set, the value of its nearest folder that does (so it connects as before),
    /// then folders are cleared. A host that is its own folder's bastion keeps no bastion.
    pub fn flatten_folder_settings(&mut self) {
        fn walk(nodes: &mut [Node], above: &mut Vec<Settings>) {
            for n in nodes {
                match &mut n.kind {
                    Kind::Folder { children } => {
                        let mut own = std::mem::take(&mut n.settings);
                        drop_oversize(&mut own);
                        above.push(own);
                        walk(children, above);
                        above.pop();
                    }
                    Kind::Host { .. } => {
                        for folder in above.iter().rev() {
                            fill(&mut n.settings, folder);
                        }
                        if n.settings.jump == Some(n.id) {
                            // It connected directly, whatever the defaults said.
                            n.settings.jump = Some(NO_JUMP);
                        }
                    }
                }
            }
        }
        walk(&mut self.nodes, &mut Vec::new());
    }

    /// Files before schema 7 had one set of defaults, protocol, port, user and password
    /// included. Those four move into every host that does not set them (each host gets its
    /// protocol), and RDP hosts get a copy of the rest, so every host connects as before.
    fn split_defaults(&mut self) {
        fn walk(nodes: &mut [Node], d: &Settings) {
            for n in nodes {
                match &mut n.kind {
                    Kind::Folder { children } => walk(children, d),
                    Kind::Host { .. } => {
                        let s = &mut n.settings;
                        s.protocol = s.protocol.or(d.protocol).or(Some(Protocol::Ssh));
                        s.port = s.port.or(d.port);
                        if s.username.is_none() {
                            s.username.clone_from(&d.username);
                        }
                        if s.password.is_none() {
                            s.password.clone_from(&d.password);
                        }
                    }
                }
            }
        }
        let mut d = std::mem::take(&mut self.defaults);
        // From another device: over the limits a host's form has, it goes into no host.
        d.username = d
            .username
            .filter(|u| u.chars().count() <= MAX_USERNAME_CHARS);
        d.password = d
            .password
            .filter(|p| p.expose().chars().count() <= MAX_PASSWORD_CHARS);
        walk(&mut self.nodes, &d);
        self.defaults = d;
        self.defaults.strip_host_only();
        self.rdp_defaults = self.defaults.clone();
    }

    /// Gives each host without a tab colour of its own the one of its defaults (`split`: the
    /// file has separate RDP defaults, schema 7; before, every host took `defaults`).
    fn push_default_colours(&mut self, split: bool) {
        fn walk(nodes: &mut [Node], terminal: Option<TabColor>, rdp: Option<TabColor>) {
            for n in nodes {
                match &mut n.kind {
                    Kind::Folder { children } => walk(children, terminal, rdp),
                    Kind::Host { .. } => {
                        let rdp_host = n.settings.protocol == Some(Protocol::Rdp);
                        let own = &mut n.settings.appearance.tab_color;
                        *own = own.or(if rdp_host { rdp } else { terminal });
                    }
                }
            }
        }
        let terminal = self.defaults.appearance.tab_color;
        let rdp = if split {
            self.rdp_defaults.appearance.tab_color
        } else {
            terminal
        };
        walk(&mut self.nodes, terminal, rdp);
    }

    /// The defaults a group of hosts takes.
    pub fn defaults_of(&self, group: Group) -> &Settings {
        match group {
            Group::Terminal => &self.defaults,
            Group::Rdp => &self.rdp_defaults,
        }
    }

    pub fn defaults_of_mut(&mut self, group: Group) -> &mut Settings {
        match group {
            Group::Terminal => &mut self.defaults,
            Group::Rdp => &mut self.rdp_defaults,
        }
    }

    /// Marks this as a new version, about to be saved by `device` at `now` (Unix seconds).
    pub fn stamp(&mut self, device: &str, now: u64) {
        self.history.push(Uuid::new_v4());
        let extra = self.history.len().saturating_sub(MAX_HISTORY);
        self.history.drain(..extra);
        self.saved_at = now;
        self.saved_by = device.chars().take(MAX_DEVICE_NAME).collect();
    }

    /// Records that the password with `salt` was replaced.
    pub fn retire_salt(&mut self, salt: [u8; 16]) {
        if !self.retired_salts.contains(&salt) {
            self.retired_salts.push(salt);
        }
        let extra = self.retired_salts.len().saturating_sub(MAX_RETIRED_SALTS);
        self.retired_salts.drain(..extra);
    }

    /// This version's id (`None` before the first save with history).
    pub fn version(&self) -> Option<Uuid> {
        self.history.last().copied()
    }

    pub fn find(&self, id: Uuid) -> Option<&Node> {
        self.path(id).and_then(|p| p.last().copied())
    }

    /// The node and all its ancestors, outermost first.
    fn path(&self, id: Uuid) -> Option<Vec<&Node>> {
        fn walk<'a>(nodes: &'a [Node], id: Uuid, path: &mut Vec<&'a Node>) -> bool {
            for n in nodes {
                path.push(n);
                if n.id == id || walk(n.children(), id, path) {
                    return true;
                }
                path.pop();
            }
            false
        }
        let mut path = Vec::new();
        walk(&self.nodes, id, &mut path).then_some(path)
    }

    fn children_mut(&mut self, parent: Option<Uuid>) -> Result<&mut Vec<Node>, TreeError> {
        fn find_mut(nodes: &mut [Node], id: Uuid) -> Option<&mut Node> {
            for n in nodes {
                if n.id == id {
                    return Some(n);
                }
                if let Kind::Folder { children } = &mut n.kind
                    && let Some(found) = find_mut(children, id)
                {
                    return Some(found);
                }
            }
            None
        }
        let Some(id) = parent else {
            return Ok(&mut self.nodes);
        };
        match &mut find_mut(&mut self.nodes, id)
            .ok_or(TreeError::NotFound)?
            .kind
        {
            Kind::Folder { children } => Ok(children),
            Kind::Host { .. } => Err(TreeError::ParentNotFolder),
        }
    }

    /// Mutable access to a node; `None` targets the defaults.
    pub fn settings_mut(&mut self, id: Option<Uuid>) -> Result<&mut Settings, TreeError> {
        match id {
            None => Ok(&mut self.defaults),
            Some(id) => Ok(&mut self.node_mut(id)?.settings),
        }
    }

    pub fn node_mut(&mut self, id: Uuid) -> Result<&mut Node, TreeError> {
        let parent = self.path(id).ok_or(TreeError::NotFound)?;
        let parent = parent.len().checked_sub(2).map(|i| parent[i].id);
        self.children_mut(parent)?
            .iter_mut()
            .find(|n| n.id == id)
            .ok_or(TreeError::NotFound)
    }

    /// Adds `node` (with its subtree) at the end of `parent` (`None` = top level).
    pub fn add(&mut self, parent: Option<Uuid>, node: Node) -> Result<(), TreeError> {
        check_name(&node.name)?;
        let depth = match parent {
            None => 0,
            Some(id) => self.path(id).ok_or(TreeError::NotFound)?.len(),
        };
        if depth + node.height() >= MAX_DEPTH {
            return Err(TreeError::TooDeep);
        }
        self.children_mut(parent)?.push(node);
        Ok(())
    }

    /// Copies a node (a folder with everything in it) under new ids, named "… (kopia)", and
    /// puts the copy right after the original. Settings come along, passwords included; they
    /// never leave the document. Returns the copy's id.
    pub fn duplicate(&mut self, id: Uuid) -> Result<Uuid, TreeError> {
        fn renew(n: &mut Node) {
            n.id = Uuid::new_v4();
            // They tell what was done on the original, not on the copy.
            n.connection_notes.clear();
            if let Kind::Folder { children } = &mut n.kind {
                children.iter_mut().for_each(renew);
            }
        }
        let path = self.path(id).ok_or(TreeError::NotFound)?;
        let parent = path.len().checked_sub(2).map(|i| path[i].id);
        let mut copy = (*path.last().expect("path ends at the node")).clone();
        renew(&mut copy);
        let suffix = lang::trs!(" (kopia)", " (copy)");
        let keep = MAX_NAME_LEN - suffix.chars().count();
        copy.name = format!(
            "{}{suffix}",
            copy.name.chars().take(keep).collect::<String>()
        );
        let new = copy.id;
        let siblings = self.children_mut(parent)?;
        let i = siblings
            .iter()
            .position(|n| n.id == id)
            .ok_or(TreeError::NotFound)?;
        siblings.insert(i + 1, copy);
        Ok(new)
    }

    /// Removes a node and its whole subtree.
    pub fn remove(&mut self, id: Uuid) -> Result<Node, TreeError> {
        let path = self.path(id).ok_or(TreeError::NotFound)?;
        let parent = path.len().checked_sub(2).map(|i| path[i].id);
        let siblings = self.children_mut(parent)?;
        let i = siblings
            .iter()
            .position(|n| n.id == id)
            .ok_or(TreeError::NotFound)?;
        Ok(siblings.remove(i))
    }

    /// Moves a node into `new_parent` (`None` = top level), placed before the sibling
    /// `before` there, or at the end when that is `None` or not in that folder.
    pub fn move_node(
        &mut self,
        id: Uuid,
        new_parent: Option<Uuid>,
        before: Option<Uuid>,
    ) -> Result<(), TreeError> {
        if before == Some(id) {
            // Placed before itself: where it already is.
            return self.find(id).map(|_| ()).ok_or(TreeError::NotFound);
        }
        if let Some(target) = new_parent {
            let target_path = self.path(target).ok_or(TreeError::NotFound)?;
            if target_path.iter().any(|n| n.id == id) {
                return Err(TreeError::IntoItself);
            }
            if !matches!(
                target_path.last().map(|n| &n.kind),
                Some(Kind::Folder { .. })
            ) {
                return Err(TreeError::ParentNotFolder);
            }
        }
        let mut probe = self.clone();
        let node = probe.remove(id)?;
        probe.add(new_parent, node)?;
        let list = probe.children_mut(new_parent)?;
        let moved = list.pop().expect("just added");
        let at = before
            .and_then(|b| list.iter().position(|n| n.id == b))
            .unwrap_or(list.len());
        list.insert(at, moved);
        *self = probe;
        Ok(())
    }

    /// Sorts a folder's contents (`None` = the top level), with its subfolders when
    /// `recursive`. Folders come first, by name; hosts by the chosen key, then name.
    pub fn sort(
        &mut self,
        parent: Option<Uuid>,
        by: SortBy,
        recursive: bool,
    ) -> Result<(), TreeError> {
        // Protocols are worked out before borrowing mutably, in one walk (what `effective`
        // gives: own, else SSH, as the defaults hold no protocol since schema 7; a lookup per
        // node made loading a big synced tree quadratic, audit run-2).
        let mut protocols = std::collections::HashMap::new();
        if by == SortBy::Protocol {
            fn walk(nodes: &[Node], m: &mut std::collections::HashMap<Uuid, u8>) {
                for n in nodes {
                    let p = n.settings.protocol.unwrap_or(Protocol::Ssh);
                    m.insert(n.id, p as u8);
                    walk(n.children(), m);
                }
            }
            walk(&self.nodes, &mut protocols);
        }
        fn order(
            list: &mut [Node],
            by: SortBy,
            recursive: bool,
            protocols: &std::collections::HashMap<Uuid, u8>,
        ) {
            let name = |n: &Node| n.name.to_lowercase();
            let name = |a: &Node, b: &Node| natural_cmp(&name(a), &name(b));
            list.sort_by(|a, b| {
                let folders = (!matches!(a.kind, Kind::Folder { .. }))
                    .cmp(&!matches!(b.kind, Kind::Folder { .. }));
                let both_hosts = !matches!(a.kind, Kind::Folder { .. })
                    && !matches!(b.kind, Kind::Folder { .. });
                let key = match by {
                    SortBy::NameDesc => name(b, a),
                    SortBy::Address if both_hosts => {
                        let addr = |n: &Node| match &n.kind {
                            Kind::Host { address } => address.to_lowercase(),
                            Kind::Folder { .. } => String::new(),
                        };
                        natural_cmp(&addr(a), &addr(b)).then_with(|| name(a, b))
                    }
                    SortBy::Protocol if both_hosts => protocols
                        .get(&a.id)
                        .cmp(&protocols.get(&b.id))
                        .then_with(|| name(a, b)),
                    _ => name(a, b),
                };
                folders.then(key)
            });
            if recursive {
                for n in list {
                    if let Kind::Folder { children } = &mut n.kind {
                        order(children, by, true, protocols);
                    }
                }
            }
        }
        let list = self.children_mut(parent)?;
        order(list, by, recursive, &protocols);
        Ok(())
    }

    /// Settings in effect for a node (`None` = the terminals' defaults). With `skip_own`, the
    /// node's own settings are ignored: the result is what it would inherit. A host takes the
    /// defaults of its protocol's group (RDP or terminals).
    pub fn effective(&self, id: Option<Uuid>, skip_own: bool) -> Option<Effective<'_>> {
        // Folders only group hosts (user's decision 2026-11-28): a host's own value, else the
        // defaults, else the built-in one. Old files with folder settings are flattened on load.
        let Some(id) = id else {
            return Some(self.effective_defaults(Group::Terminal, skip_own));
        };
        let path = self.path(id)?;
        let own = &path.last()?.settings;
        let group = own.protocol.unwrap_or(Protocol::Ssh).group();
        let mut chain = Vec::with_capacity(2);
        if !skip_own {
            chain.push((Source::Own, own));
        }
        chain.push((Source::Defaults, self.defaults_of(group)));
        let mut e = resolve(&chain, group);
        // The tab colour: the host's own, else the nearest folder's, else the defaults'.
        let above = &path[..path.len() - 1];
        if let (false, Some(c)) = (
            matches!(&e.look.tab_color, Some(t) if t.from == Source::Own),
            folder_color(above),
        ) {
            e.look.tab_color = Some(Inherited {
                value: c,
                from: Source::Folder,
            });
        }
        Some(e)
    }

    /// The colour a node takes from the folders around it (not its own).
    pub fn color_above(&self, id: Uuid) -> Option<TabColor> {
        let p = self.path(id)?;
        folder_color(&p[..p.len() - 1])
    }

    /// The colour a host in `folder` (`None` = top level) takes from its folders.
    pub fn color_in(&self, folder: Option<Uuid>) -> Option<TabColor> {
        folder
            .and_then(|f| self.path(f))
            .and_then(|p| folder_color(&p))
    }

    /// A group's defaults in effect; with `builtin_only`, the built-in values under them.
    pub fn effective_defaults(&self, group: Group, builtin_only: bool) -> Effective<'_> {
        let chain = match builtin_only {
            true => vec![],
            false => vec![(Source::Defaults, self.defaults_of(group))],
        };
        resolve(&chain, group)
    }
}

/// The first value along `chain`, else the built-in one (`group`'s protocol and its port).
fn resolve<'a>(chain: &[(Source, &'a Settings)], group: Group) -> Effective<'a> {
    fn pick<'a, T>(
        chain: &[(Source, &'a Settings)],
        get: impl Fn(&'a Settings) -> Option<T>,
    ) -> Option<Inherited<T>> {
        chain
            .iter()
            .find_map(|(from, s)| get(s).map(|value| Inherited { value, from: *from }))
    }
    let protocol = pick(chain, |s| s.protocol).unwrap_or(Inherited {
        value: match group {
            Group::Terminal => Protocol::Ssh,
            Group::Rdp => Protocol::Rdp,
        },
        from: Source::BuiltIn,
    });
    let port = pick(chain, |s| s.port).unwrap_or(Inherited {
        value: protocol.value.default_port(),
        from: Source::BuiltIn,
    });
    fn builtin<T>(value: T) -> Inherited<T> {
        Inherited {
            value,
            from: Source::BuiltIn,
        }
    }
    let vnc = protocol.value == Protocol::Vnc;
    Effective {
        protocol,
        port,
        username: pick(chain, |s| s.username.as_deref()),
        password: pick(chain, |s| s.password.as_ref()),
        encoding: pick(chain, |s| s.encoding.as_deref()).unwrap_or(builtin("UTF-8")),
        keymap: pick(chain, |s| s.keymap).unwrap_or(builtin(KeyMap::Standard)),
        legacy_ssh: pick(chain, |s| s.legacy_ssh).unwrap_or(builtin(false)),
        user_known_hosts: pick(chain, |s| s.user_known_hosts).unwrap_or(builtin(false)),
        ssh_key: pick(chain, |s| {
            s.ssh_key.as_deref().filter(|k| check_ssh_key_path(k))
        }),
        ssh_cert: pick(chain, |s| {
            s.ssh_cert.as_deref().filter(|k| check_ssh_key_path(k))
        }),
        kerberos: pick(chain, |s| s.kerberos).unwrap_or(builtin(false)),
        kerberos_realm: pick(chain, |s| {
            s.kerberos_realm.as_deref().filter(|r| check_realm(r))
        }),
        kerberos_kdc: pick(chain, |s| {
            s.kerberos_kdc.as_deref().filter(|k| check_kdc(k))
        }),
        kerberos_name: pick(chain, |s| {
            s.kerberos_name.as_deref().filter(|n| check_server_name(n))
        }),
        kerberos_delegate: pick(chain, |s| s.kerberos_delegate).unwrap_or(builtin(false)),
        kerberos_fallback: pick(chain, |s| s.kerberos_fallback).unwrap_or(builtin(true)),
        // "No bastion" ends the search like a bastion would, then means none. RDP never goes
        // through a bastion: a value saved for one (or in the RDP defaults) is ignored.
        jump: match group {
            Group::Terminal => pick(chain, |s| s.jump).filter(|j| j.value != NO_JUMP),
            Group::Rdp => None,
        },
        rdp_backend: pick(chain, |s| s.rdp_backend).unwrap_or(builtin(RdpBackend::Builtin)),
        // VNC: off unless switched on, the server is not checked and nothing is encrypted.
        rdp_clipboard: pick(chain, |s| s.rdp_clipboard).unwrap_or(builtin(!vnc)),
        keepalive: pick(chain, |s| s.keepalive.filter(|k| check_keepalive(*k)))
            .unwrap_or(builtin(DEFAULT_KEEPALIVE)),
        auto_reconnect: pick(chain, |s| s.auto_reconnect).unwrap_or(builtin(false)),
        connect_timeout: pick(chain, |s| {
            s.connect_timeout.filter(|t| check_connect_timeout(*t))
        })
        .unwrap_or(builtin(DEFAULT_CONNECT_TIMEOUT)),
        ssh_compression: pick(chain, |s| s.ssh_compression).unwrap_or(builtin(false)),
        login_commands: pick(chain, |s| {
            s.login_commands
                .as_deref()
                .filter(|c| check_login_commands(c) && !c.trim().is_empty())
        }),
        ssh_forwards: pick(chain, |s| {
            s.ssh_forwards
                .as_deref()
                .filter(|f| parse_forwards(f).is_ok_and(|r| !r.is_empty()))
        }),
        bell: pick(chain, |s| s.bell).unwrap_or(builtin(Bell::None)),
        copy_on_select: pick(chain, |s| s.copy_on_select).unwrap_or(builtin(false)),
        right_click_paste: pick(chain, |s| s.right_click_paste).unwrap_or(builtin(false)),
        auto_log: pick(chain, |s| s.auto_log).unwrap_or(builtin(false)),
        rdp_sound: pick(chain, |s| s.rdp_sound).unwrap_or(builtin(RdpSound::Local)),
        rdp_drives: pick(chain, |s| s.rdp_drives).unwrap_or(builtin(false)),
        rdp_printers: pick(chain, |s| s.rdp_printers).unwrap_or(builtin(false)),
        rdp_smart_cards: pick(chain, |s| s.rdp_smart_cards).unwrap_or(builtin(false)),
        // On, as in Windows' own client: nothing is signed without the user's yes and a touch.
        rdp_security_keys: pick(chain, |s| s.rdp_security_keys).unwrap_or(builtin(true)),
        rdp_without_nla: pick(chain, |s| s.rdp_without_nla).unwrap_or(builtin(false)),
        rdp_colors: pick(chain, |s| s.rdp_colors.filter(|c| check_rdp_colors(*c)))
            .unwrap_or(builtin(32)),
        rdp_speed: pick(chain, |s| s.rdp_speed).unwrap_or(builtin(RdpSpeed::Lan)),
        terminal_type: pick(chain, |s| {
            s.terminal_type
                .as_deref()
                .filter(|t| check_terminal_type(t))
        }),
        screen: pick(chain, |s| s.screen).unwrap_or(builtin(Screen::Fit)),
        column_switch: pick(chain, |s| s.column_switch).unwrap_or(builtin(true)),
        look: look::resolve(chain),
        udk: pick(chain, |s| s.udk).unwrap_or(builtin(false)),
        nrcs: pick(chain, |s| s.nrcs),
        answerback: pick(chain, |s| {
            s.answerback.as_deref().filter(|a| check_answerback(a))
        }),
    }
}

impl Document {
    /// Every host's id and name, in tree order.
    pub fn host_names(&self) -> Vec<(Uuid, String)> {
        fn walk(nodes: &[Node], out: &mut Vec<(Uuid, String)>) {
            for n in nodes {
                match &n.kind {
                    Kind::Folder { children } => walk(children, out),
                    Kind::Host { .. } => out.push((n.id, n.name.clone())),
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.nodes, &mut out);
        out
    }

    /// Bastions to pass through to reach `host`, outermost first (empty = direct).
    /// A bastion named by the defaults is not used by that bastion itself.
    pub fn jump_chain(&self, host: Uuid) -> Result<Vec<Uuid>, TreeError> {
        let mut chain = Vec::new();
        let mut current = host;
        loop {
            let jump = self
                .effective(Some(current), false)
                .ok_or(TreeError::NotFound)?
                .jump;
            let Some(next) = jump.map(|j| j.value).filter(|j| *j != current) else {
                break;
            };
            if !matches!(self.find(next).map(|n| &n.kind), Some(Kind::Host { .. })) {
                return Err(TreeError::BadJump);
            }
            if next == host || chain.contains(&next) || chain.len() == MAX_JUMPS {
                return Err(TreeError::BadJump);
            }
            chain.push(next);
            current = next;
        }
        chain.reverse();
        Ok(chain)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_user_name_loses_invisible_characters_on_load() {
        let mut doc = Document::new();
        let mut host = Node::host("h", "h");
        host.settings.username = Some("ro\u{202e}ot\u{fe0f}".into());
        let id = host.id;
        doc.add(None, host).unwrap();
        doc.defaults.username = Some("\u{200b}".into());
        let read = Document::from_json(&doc.to_json()).unwrap();
        let user = |d: &Document| d.find(id).unwrap().settings.username.clone();
        assert_eq!(user(&read).as_deref(), Some("root"));
        assert_eq!(read.defaults.username, None);
        assert!(invisible_char('\u{fe0f}') && !hidden_char('\u{fe0f}'));
        assert!(unseen('\u{a0}') && !unseen(' ') && !invisible_char('\u{a0}'));
    }

    #[test]
    fn login_commands_with_unusual_spaces_still_run() {
        let text = "a\u{a0}b\u{202f}c\u{2000}d\u{200a}e\u{3000}f";
        assert!(check_login_commands(text));
    }

    #[test]
    fn login_commands_hold_nothing_that_cannot_be_seen() {
        assert!(check_login_commands("sudo -i\n\techo zażółć"));
        for c in [
            '\r',
            '\u{1b}',
            '\u{202e}',
            '\u{2028}',
            '\u{3164}',
            '\u{fe0f}',
            '\u{34f}',
            '\u{e0100}',
            '\u{180b}',
            '\u{fff0}',
            '\u{1d173}',
            '\u{fe0f}',
            '\u{e0100}',
        ] {
            assert!(!check_login_commands(&format!("ls{c}")), "{c:?}");
        }
    }

    #[test]
    fn a_rule_is_shown_in_one_form_that_parses_back_the_same() {
        let text = "-L 8080:db:5432\n-R0.0.0.0:9000:localhost:3000\n-L [::1]:2222:[fe80::1]:22\n-L *:80:web:80";
        let rules = parse_forwards(text).unwrap();
        let specs: Vec<String> = rules.iter().map(Forward::spec).collect();
        assert_eq!(
            specs,
            [
                "-L 8080:db:5432",
                "-R 0.0.0.0:9000:localhost:3000",
                "-L [::1]:2222:[fe80::1]:22",
                "-L *:80:web:80"
            ]
        );
        assert_eq!(parse_forwards(&specs.join("\n")).unwrap(), rules);
    }

    #[test]
    fn socks_rules_are_loopback_only_and_shown_in_one_form() {
        let rules = parse_forwards("-D1080\n-D localhost:1081\n-D [::1]:1082").unwrap();
        assert!(rules.iter().all(|f| !f.remote && f.target.is_none()));
        let specs: Vec<String> = rules.iter().map(Forward::spec).collect();
        assert_eq!(specs, ["-D 1080", "-D localhost:1081", "-D [::1]:1082"]);
        // `-R` listens on the server: the same port there is no clash.
        assert!(parse_forwards("-D 127.0.0.2:1080\n-R 1080:db:80").is_ok());
    }

    #[test]
    fn forwards_parse_like_openssh() {
        use super::{Forward, MAX_FORWARDS, parse_forwards};
        let f = |remote, bind: Option<&str>, bind_port, host: &str, port| Forward {
            remote,
            bind: bind.map(str::to_string),
            bind_port,
            target: Some((host.into(), port)),
        };
        assert_eq!(
            parse_forwards("-L 8080:db.internal:5432\n\n-R0.0.0.0:9000:localhost:3000\n-L [::1]:2222:[fe80::1]:22").unwrap(),
            vec![
                f(false, None, 8080, "db.internal", 5432),
                f(true, Some("0.0.0.0"), 9000, "localhost", 3000),
                f(false, Some("::1"), 2222, "fe80::1", 22),
            ]
        );
        assert_eq!(parse_forwards("").unwrap(), vec![]);
        for ok in [
            "-L localhost:8080:db1:5432",
            "-L 127.0.0.1:8080:10.0.0.5:80",
            "-L *:8080:1.db-2.example.com.:80",
        ] {
            assert!(parse_forwards(ok).is_ok(), "{ok}");
        }
        for (bad, line) in [
            ("-L 8080:db", 1),
            ("ok\n", 1),
            ("-L 8080:db:5432\n-D 0.0.0.0:1080", 2),
            ("-D *:1080", 1),
            ("-D [::]:1080", 1),
            ("-D 10.0.0.1:1080", 1),
            ("-D 1080:", 1),
            ("-D db:1080", 1),
            ("-D 1080:db:80", 1),
            ("-D 0", 1),
            ("-L 1080:db:80\n-D 1080", 2),
            ("-L 0:db:5432", 1),
            ("-L 8080:db:70000", 1),
            ("-L 8080:db host:5432", 1),
            ("-L a:b:8080:db:5432", 1),
            ("-L [::1:2222:db:22", 1),
            ("-L +8080:db:5432", 1),
            ("-L 08080:db:5432", 1),
            ("-L 8080:db:+22", 1),
            ("-L [*]:8080:db:80", 1),
            ("-L [db]:8080:x:80", 1),
            ("-L 8080:[db]:80", 1),
            ("-R 9000:a:1\n-R 127.0.0.1:9000:b:2", 2),
            ("-L 8080:a:1\n-L 8080:b:2", 2),
            ("# web", 1),
            // What the resolver would read as 0.0.0.0 or 127.0.0.1, and names to listen on.
            ("-L 0:8080:db:5432", 1),
            ("-L 0x0:8080:db:5432", 1),
            ("-L 127.1:8080:db:5432", 1),
            ("-L lan.example.com:8080:db:5432", 1),
            ("-R 9000:0:22", 1),
            ("-R 9000:2130706433:22", 1),
            ("-R 9000:0x7F000001:22", 1),
            ("-R 9000:127.0.0.01:22", 1),
            ("-R 9000:127.1.:22", 1),
            ("-R 9000:.:22", 1),
            ("-L [1:2]:8080:db:80", 1),
        ] {
            assert_eq!(parse_forwards(bad), Err(line), "{bad}");
        }
        let many: String = (1..=MAX_FORWARDS + 1)
            .map(|p| format!("-L {p}:h:1\n"))
            .collect();
        assert_eq!(parse_forwards(&many), Err(MAX_FORWARDS + 1));
    }

    use super::*;

    /// defaults(user=root) / dc(port=2222, pw) / aix(proto=telnet) / host
    fn sample() -> (Document, Uuid, Uuid, Uuid) {
        let mut doc = Document::new();
        doc.defaults.username = Some("root".into());
        let mut dc = Node::folder("DC");
        dc.settings.port = Some(2222);
        dc.settings.password = Some(Secret::new("dc-pass".into()));
        let mut aix = Node::folder("AIX");
        aix.settings.protocol = Some(Protocol::Telnet);
        let host = Node::host("aix01", "10.0.0.1");
        let (dc_id, aix_id, host_id) = (dc.id, aix.id, host.id);
        doc.add(None, dc).unwrap();
        doc.add(Some(dc_id), aix).unwrap();
        doc.add(Some(aix_id), host).unwrap();
        (doc, dc_id, aix_id, host_id)
    }

    #[test]
    fn a_host_takes_the_nearest_folders_colour_unless_it_has_its_own() {
        let mut doc = Document::new();
        let mut prod = Node::folder("prod");
        prod.color = Some(TabColor::Red);
        let mut db = Node::folder("db");
        db.color = Some(TabColor::Blue);
        let (prod_id, db_id) = (prod.id, db.id);
        let (web, pg, mut quiet) = (
            Node::host("web", "w"),
            Node::host("pg", "p"),
            Node::host("q", "q"),
        );
        quiet.settings.appearance.tab_color = Some(TabColor::None);
        let (web_id, pg_id, quiet_id) = (web.id, pg.id, quiet.id);
        doc.add(None, prod).unwrap();
        doc.add(Some(prod_id), db).unwrap();
        doc.add(Some(prod_id), web).unwrap();
        doc.add(Some(db_id), pg).unwrap();
        doc.add(Some(prod_id), quiet).unwrap();
        let color = |id| {
            doc.effective(Some(id), false)
                .unwrap()
                .look
                .tab_color
                .map(|t| (t.value, t.from))
        };
        assert_eq!(color(web_id), Some((TabColor::Red, Source::Folder)));
        assert_eq!(
            color(pg_id),
            Some((TabColor::Blue, Source::Folder)),
            "the nearest folder wins"
        );
        assert_eq!(
            color(quiet_id),
            Some((TabColor::None, Source::Own)),
            "its own \"none\" wins"
        );
        assert_eq!(doc.color_in(Some(db_id)), Some(TabColor::Blue));
        assert_eq!(doc.color_in(None), None);
        assert_eq!(
            doc.color_in(Some(prod_id)),
            Some(TabColor::Red),
            "a new host in Prod"
        );
    }

    #[test]
    fn folders_hold_no_settings_hosts_use_their_own_then_the_defaults() {
        // `sample` has folder settings, as a file from before 2026-11-28 would.
        let (mut doc, _, _, host) = sample();
        let e = doc.effective(Some(host), false).unwrap();
        assert_eq!(
            (e.protocol.value, e.protocol.from),
            (Protocol::Ssh, Source::BuiltIn)
        );
        assert_eq!((e.port.value, e.port.from), (22, Source::BuiltIn));
        assert_eq!(
            e.username.map(|u| (u.value, u.from)),
            Some(("root", Source::Defaults))
        );
        assert!(e.password.is_none(), "a folder password is not inherited");

        doc.settings_mut(Some(host)).unwrap().port = Some(23);
        let e = doc.effective(Some(host), false).unwrap();
        assert_eq!((e.port.value, e.port.from), (23, Source::Own));
        let inherited = doc.effective(Some(host), true).unwrap();
        assert_eq!(inherited.port.from, Source::BuiltIn);
    }

    #[test]
    fn old_files_with_folder_settings_keep_how_each_host_connects() {
        let (mut doc, dc, aix, host) = sample();
        doc.settings_mut(Some(dc)).unwrap().protocol = Some(Protocol::Rdp); // the nearer AIX wins
        let mut own = Node::host("own", "10.0.0.9");
        own.settings.port = Some(23); // a host's own value stays
        let own_id = own.id;
        doc.add(Some(aix), own).unwrap();
        doc.schema = 6;
        let back = Document::from_json(&doc.to_json()).unwrap();
        for f in [dc, aix] {
            assert_eq!(
                back.find(f).unwrap().settings,
                Settings::default(),
                "folders cleared"
            );
        }
        let e = back.effective(Some(host), false).unwrap();
        assert_eq!(
            (e.protocol.value, e.protocol.from),
            (Protocol::Telnet, Source::Own)
        );
        assert_eq!((e.port.value, e.port.from), (2222, Source::Own));
        assert_eq!(e.password.map(|p| p.value.expose()), Some("dc-pass"));
        assert_eq!(
            e.username.map(|u| (u.value, u.from)),
            Some(("root", Source::Own)),
            "schema 7: the user name moved from the defaults into the host"
        );
        let e = back.effective(Some(own_id), false).unwrap();
        assert_eq!((e.port.value, e.protocol.value), (23, Protocol::Telnet));

        // A folder bastion: its hosts go through it, the bastion itself connects directly.
        let mut doc = Document::new();
        let mut dc = Node::folder("DC");
        let inner = Node::host("inner", "10.0.0.2");
        let target = Node::host("target", "10.0.0.3");
        let (dc_id, inner_id, target_id) = (dc.id, inner.id, target.id);
        dc.settings.jump = Some(inner_id);
        doc.add(None, dc).unwrap();
        doc.add(Some(dc_id), inner).unwrap();
        doc.add(Some(dc_id), target).unwrap();
        let back = Document::from_json(&doc.to_json()).unwrap();
        assert_eq!(back.jump_chain(target_id).unwrap(), vec![inner_id]);
        assert_eq!(back.jump_chain(inner_id).unwrap(), Vec::<Uuid>::new());
        assert_eq!(back.find(inner_id).unwrap().settings.jump, Some(NO_JUMP));

        // ... directly even when the defaults name another bastion.
        let mut doc = Document::new();
        let other = Node::host("other", "10.0.0.9");
        let mut dc = Node::folder("DC");
        let inner = Node::host("inner", "10.0.0.2");
        let (other_id, dc_id, inner_id) = (other.id, dc.id, inner.id);
        dc.settings.jump = Some(inner_id);
        doc.defaults.jump = Some(other_id);
        doc.add(None, other).unwrap();
        doc.add(None, dc).unwrap();
        doc.add(Some(dc_id), inner).unwrap();
        let back = Document::from_json(&doc.to_json()).unwrap();
        assert_eq!(back.jump_chain(inner_id).unwrap(), Vec::<Uuid>::new());
    }

    #[test]
    fn schema_1_files_are_upgraded_and_versions_stamped() {
        let v1 = br#"{"schema":1,"defaults":{},"nodes":[]}"#;
        let mut doc = Document::from_json(v1).unwrap();
        assert_eq!((doc.schema, doc.version()), (Document::SCHEMA, None));
        doc.stamp(&"x".repeat(500), 1_700_000_000);
        let first = doc.version().unwrap();
        doc.stamp("pc", 1_700_000_001);
        assert_eq!(doc.history, [first, doc.version().unwrap()]);
        assert_eq!((doc.saved_at, doc.saved_by.as_str()), (1_700_000_001, "pc"));
        let back = Document::from_json(&doc.to_json()).unwrap();
        assert_eq!(back.history, doc.history);
        let m8 = br#"{"schema":3,"defaults":{},"nodes":[]}"#;
        assert_eq!(Document::from_json(m8).unwrap().schema, Document::SCHEMA);
        let newer = br#"{"schema":99,"defaults":{},"nodes":[]}"#;
        assert_eq!(
            Document::from_json(newer).unwrap().schema,
            99,
            "left for the caller to refuse"
        );
    }

    #[test]
    fn m3_settings_inherit_with_builtin_defaults() {
        let (mut doc, _, _, host) = sample();
        let e = doc.effective(Some(host), false).unwrap();
        assert_eq!(
            (e.encoding.value, e.encoding.from),
            ("UTF-8", Source::BuiltIn)
        );
        assert_eq!(
            (e.keymap.value, e.legacy_ssh.value, e.jump.is_none()),
            (KeyMap::Standard, false, true)
        );
        let s = doc.settings_mut(Some(host)).unwrap();
        s.encoding = Some("ISO-8859-2".into());
        s.keymap = Some(KeyMap::BackspaceCtrlH);
        s.legacy_ssh = Some(true);
        let e = doc.effective(Some(host), false).unwrap();
        assert_eq!(
            (e.encoding.value, e.encoding.from),
            ("ISO-8859-2", Source::Own)
        );
        assert_eq!(
            (e.keymap.value, e.legacy_ssh.value),
            (KeyMap::BackspaceCtrlH, true)
        );
        assert_eq!(e.rdp_backend.value, RdpBackend::Builtin);
        doc.settings_mut(None).unwrap().rdp_backend = Some(RdpBackend::System);
        let e = doc.effective(Some(host), false).unwrap();
        assert_eq!(
            (e.rdp_backend.value, e.rdp_backend.from),
            (RdpBackend::System, Source::Defaults)
        );
        doc.defaults.rdp_backend = None;
        let json = serde_json::to_string(&doc.defaults).unwrap();
        assert!(!json.contains("rdp_backend"), "unset stays out of the file");
    }

    #[test]
    fn network_key_paths_are_refused() {
        for p in [
            r"~/\\srv\s\k",
            "~///srv/s/k",
            r"~\\\srv\s\k",
            r"~/\??\UNC\srv\s",
        ] {
            assert!(is_network_path(p) && !check_ssh_key_path(p), "{p}");
        }
        for p in [
            r"\\attacker\share\key",
            "//attacker/share/key",
            r"\/attacker/share/key",
            r"\\?\UNC\a\b\k",
            r"\??\UNC\a\b\k",
            r"\\.\pipe\x",
            r"\??\Z\x",
            "//?/C:/../UNC/srv/s/k",
            r"\\?\C:\..\UNC\srv\s\k",
            r"\??\C:\a\.. \..\UNC\srv\s",
        ] {
            assert!(!check_ssh_key_path(p), "{p}");
        }
        for p in [
            "~/.ssh/id_ed25519",
            r"C:\Users\a\.ssh\id",
            r"\\?\C:\Users\a..b\k",
            r"\\?\C:\Users\a\.ssh\id",
            r"\??\D:\keys\id",
            "/home/a/.ssh/id",
            "id",
        ] {
            assert!(check_ssh_key_path(p), "{p}");
        }
    }

    #[test]
    fn a_bad_own_terminal_type_lets_the_defaults_through() {
        let (mut doc, _, _, host_id) = sample();
        doc.settings_mut(None).unwrap().terminal_type = Some("vt100".into());
        doc.settings_mut(Some(host_id)).unwrap().terminal_type = Some("vt220\r\nrm".into());
        let t = doc
            .effective(Some(host_id), false)
            .unwrap()
            .terminal_type
            .unwrap();
        assert_eq!((t.value, t.from), ("vt100", Source::Defaults));
    }

    #[test]
    fn repeated_and_nil_ids_from_another_device_get_new_ones() {
        let mut doc = Document::new();
        let a = Node::host("a", "10.0.0.1");
        let b = Node::host("b", "10.0.0.2");
        let c = Node::host("c", "10.0.0.3");
        let (a_id, b_id) = (a.id, b.id);
        doc.add(None, a).unwrap();
        doc.add(None, b).unwrap();
        doc.add(None, c).unwrap();
        // The second host takes the first one's id, the third the nil id.
        let c_id = doc.nodes[2].id;
        let json = String::from_utf8(doc.to_json().to_vec())
            .unwrap()
            .replace(&b_id.to_string(), &a_id.to_string())
            .replace(&c_id.to_string(), &Uuid::nil().to_string());
        let back = Document::from_json(json.as_bytes()).unwrap();
        let ids: std::collections::HashSet<Uuid> = back.nodes.iter().map(|n| n.id).collect();
        assert_eq!(ids.len(), 3, "every node has its own id");
        assert!(!ids.contains(&NO_JUMP));
        assert!(ids.contains(&a_id), "the first holder keeps its id");
        let again = Document::from_json(json.as_bytes()).unwrap();
        let ids_again: Vec<Uuid> = again.nodes.iter().map(|n| n.id).collect();
        let ids: Vec<Uuid> = back.nodes.iter().map(|n| n.id).collect();
        assert_eq!(ids, ids_again, "the same ids at every load");
    }

    #[test]
    fn terminal_type_and_screen_inherit_and_validate() {
        let (mut doc, _, _, host_id) = sample();
        let e = doc.effective(Some(host_id), false).unwrap();
        assert!(e.terminal_type.is_none());
        assert_eq!(
            (e.screen.value, e.screen.from),
            (Screen::Fit, Source::BuiltIn)
        );
        assert_eq!(
            (e.column_switch.value, e.column_switch.from),
            (true, Source::BuiltIn)
        );

        doc.settings_mut(Some(host_id)).unwrap().terminal_type = Some("vt220".into());
        let fixed = Screen::Fixed {
            cols: 132,
            rows: 24,
        };
        doc.settings_mut(None).unwrap().screen = Some(fixed);
        doc.settings_mut(None).unwrap().column_switch = Some(false);
        let e = doc.effective(Some(host_id), false).unwrap();
        let t = e.terminal_type.unwrap();
        assert_eq!((t.value, t.from), ("vt220", Source::Own));
        assert_eq!((e.screen.value, e.screen.from), (fixed, Source::Defaults));
        assert_eq!(
            (e.column_switch.value, e.column_switch.from),
            (false, Source::Defaults)
        );

        // Saved form, and files without the fields.
        let json = String::from_utf8(doc.to_json().to_vec()).unwrap();
        assert!(
            json.contains(r#""screen":{"mode":"fixed","cols":132,"rows":24}"#),
            "{json}"
        );
        let back = Document::from_json(json.as_bytes()).unwrap();
        assert_eq!(back.defaults.screen, Some(fixed));

        for ok in [
            "vt220",
            "xterm-256color",
            "aixterm",
            "screen.xterm-256color",
            "vt100+",
            "a_b",
        ] {
            assert!(check_terminal_type(ok), "{ok}");
        }
        let long = "x".repeat(MAX_TERMINAL_TYPE + 1);
        for bad in [
            "",
            "VT220",
            "vt 220",
            "vt220\r\n",
            "xterm\u{ff}",
            "é",
            long.as_str(),
        ] {
            assert!(!check_terminal_type(bad), "{bad:?}");
        }
        assert!(Screen::Fixed { cols: 80, rows: 24 }.is_valid());
        assert!(
            Screen::Locked {
                cols: 132,
                rows: 24
            }
            .is_valid()
        );
        assert!(!Screen::Maximised { cols: 80, rows: 2 }.is_valid());
        assert_eq!(
            Screen::Locked { cols: 999, rows: 1 }.clamped(),
            Screen::Locked { cols: 300, rows: 5 }
        );
        assert_eq!(
            serde_json::to_value(Screen::Maximised { cols: 80, rows: 24 }).unwrap(),
            serde_json::json!({ "mode": "maximised", "cols": 80, "rows": 24 })
        );
        assert!(!Screen::Fixed { cols: 19, rows: 24 }.is_valid());
        assert!(
            !Screen::Fixed {
                cols: 80,
                rows: 201
            }
            .is_valid()
        );
        assert_eq!(
            Screen::Fixed {
                cols: 0,
                rows: 9999
            }
            .clamped(),
            Screen::Fixed {
                cols: 20,
                rows: 200
            }
        );
    }

    #[test]
    fn jump_chains_follow_bastions_and_reject_loops() {
        let mut doc = Document::new();
        let dc = Node::folder("DC");
        let outer = Node::host("outer", "bastion.example");
        let inner = Node::host("inner", "10.0.0.2");
        let mut target = Node::host("target", "10.0.0.3");
        let (dc_id, outer_id, inner_id, target_id) = (dc.id, outer.id, inner.id, target.id);
        target.settings.jump = Some(inner_id);
        doc.add(None, dc).unwrap();
        doc.add(None, outer).unwrap();
        doc.add(Some(dc_id), inner).unwrap();
        doc.add(Some(dc_id), target).unwrap();
        assert_eq!(doc.jump_chain(target_id).unwrap(), vec![inner_id]);
        assert_eq!(doc.jump_chain(inner_id).unwrap(), Vec::<Uuid>::new());

        doc.settings_mut(Some(inner_id)).unwrap().jump = Some(outer_id);
        assert_eq!(doc.jump_chain(target_id).unwrap(), vec![outer_id, inner_id]);

        doc.settings_mut(Some(outer_id)).unwrap().jump = Some(target_id);
        assert_eq!(doc.jump_chain(target_id), Err(TreeError::BadJump), "loop");
        doc.settings_mut(Some(outer_id)).unwrap().jump = Some(dc_id);
        assert_eq!(
            doc.jump_chain(target_id),
            Err(TreeError::BadJump),
            "bastion must be a host"
        );
    }

    #[test]
    fn keepalive_inherits_and_a_bad_value_from_another_device_is_not_used() {
        let mut doc = Document::new();
        let host = Node::host("h", "10.0.0.1");
        let id = host.id;
        doc.add(None, host).unwrap();
        let ka = |doc: &Document| doc.effective(Some(id), false).unwrap().keepalive.value;
        assert_eq!(ka(&doc), DEFAULT_KEEPALIVE);
        doc.settings_mut(None).unwrap().keepalive = Some(0);
        assert_eq!(ka(&doc), 0, "off in the defaults");
        doc.settings_mut(Some(id)).unwrap().keepalive = Some(3);
        assert_eq!(ka(&doc), 0, "out of range: skipped, the next one applies");
        assert!(check_keepalive(0) && check_keepalive(5) && check_keepalive(3600));
        assert!(!check_keepalive(4) && !check_keepalive(3601));
    }

    #[test]
    fn notes_and_snippets_survive_a_save_and_are_cleaned_from_other_devices() {
        let v5 = br#"{"schema":5,"defaults":{},"nodes":[]}"#;
        assert_eq!(Document::from_json(v5).unwrap().schema, Document::SCHEMA);
        let mut doc = Document::new();
        let mut host = Node::host("aix01", "10.0.0.7");
        host.notes = "Kontakt: dział AIX\n".into();
        let id = host.id;
        doc.add(None, host).unwrap();
        doc.snippets.push(Snippet {
            id: Uuid::new_v4(),
            name: "errpt".into(),
            text: "errpt | head".into(),
            enter: true,
            target: Some(id),
        });
        let back = Document::from_json(&doc.to_json()).unwrap();
        assert_eq!(back.find(id).unwrap().notes, "Kontakt: dział AIX\n");
        assert_eq!(back.snippets, doc.snippets);

        // What another device wrote: hidden characters go, too long is cut, junk snippets go.
        let hostile = format!(
            r#"{{"schema":6,"defaults":{{}},"nodes":[{{"id":"{id}","name":"h","type":"host","address":"h","notes":"a\u202eb{}"}}],
            "snippets":[{{"id":"{id}","name":"","text":"x"}},{{"id":"{id}","name":"ok","text":"ls\u001b"}}]}}"#,
            "x".repeat(MAX_NOTES + 10)
        );
        let doc = Document::from_json(hostile.as_bytes()).unwrap();
        let notes = &doc.find(id).unwrap().notes;
        assert!(notes.starts_with("ab") && notes.len() == MAX_NOTES);
        assert_eq!(doc.snippets.len(), 1);
        assert_eq!(doc.snippets[0].text, "ls");
    }

    #[test]
    fn schema_5_no_bastion_no_tab_colour_and_clipboard_off_survive_a_save() {
        // A schema-4 file (0.2.0) is read and upgraded.
        let v4 = br#"{"schema":4,"defaults":{"jump":"6f1c1a2e-0000-4000-8000-000000000001"},"nodes":[]}"#;
        assert_eq!(Document::from_json(v4).unwrap().schema, Document::SCHEMA);

        let mut doc = Document::new();
        let bastion = Node::host("bastion", "b.example");
        let direct = Node::host("direct", "10.0.0.9");
        let via = Node::host("via", "10.0.0.8");
        let (b, d, v) = (bastion.id, direct.id, via.id);
        for n in [bastion, direct, via] {
            doc.add(None, n).unwrap();
        }
        doc.settings_mut(None).unwrap().jump = Some(b);
        doc.settings_mut(None).unwrap().appearance.tab_color = Some(TabColor::Red);
        let own = doc.settings_mut(Some(d)).unwrap();
        own.jump = Some(NO_JUMP);
        own.appearance.tab_color = Some(TabColor::None);
        own.rdp_clipboard = Some(false);
        // The defaults' colour is from before schema 8 (now a host's or a folder's).
        doc.schema = 7;

        let back = Document::from_json(&doc.to_json()).unwrap();
        assert_eq!(
            back.defaults.appearance.tab_color, None,
            "left the defaults"
        );
        assert_eq!(
            back.jump_chain(v).unwrap(),
            vec![b],
            "the defaults' bastion"
        );
        assert_eq!(back.jump_chain(d).unwrap(), Vec::<Uuid>::new(), "own: none");
        let e = back.effective(Some(d), false).unwrap();
        assert!(e.jump.is_none());
        assert_eq!(e.look.tab_color.map(|t| t.value), Some(TabColor::None));
        assert_eq!(
            (e.rdp_clipboard.value, e.rdp_clipboard.from),
            (false, Source::Own)
        );
        let e = back.effective(Some(v), false).unwrap();
        assert_eq!(
            (e.rdp_clipboard.value, e.rdp_clipboard.from),
            (true, Source::BuiltIn)
        );
        assert_eq!(e.look.tab_color.map(|t| t.value), Some(TabColor::Red));
        // The bastion itself, inheriting itself from the defaults, still goes directly.
        assert_eq!(back.jump_chain(b).unwrap(), Vec::<Uuid>::new());
    }

    #[test]
    fn rdp_hosts_never_go_through_a_bastion() {
        let mut doc = Document::new();
        let bastion = Node::host("bastion", "b.example");
        let mut win = Node::host("win", "10.0.0.5");
        win.settings.protocol = Some(Protocol::Rdp);
        let (b, w) = (bastion.id, win.id);
        for n in [bastion, win] {
            doc.add(None, n).unwrap();
        }
        // Saved on the host itself (an older version allowed it) and in the RDP defaults.
        doc.settings_mut(Some(w)).unwrap().jump = Some(b);
        doc.rdp_defaults.jump = Some(b);
        assert!(doc.effective(Some(w), false).unwrap().jump.is_none());
        assert!(doc.effective_defaults(Group::Rdp, false).jump.is_none());
        assert_eq!(doc.jump_chain(w).unwrap(), Vec::<Uuid>::new());
    }

    #[test]
    fn port_falls_back_to_protocol_default() {
        let mut doc = Document::new();
        let mut h = Node::host("w", "win");
        h.settings.protocol = Some(Protocol::Rdp);
        let id = h.id;
        doc.add(None, h).unwrap();
        let e = doc.effective(Some(id), false).unwrap();
        assert_eq!((e.port.value, e.port.from), (3389, Source::BuiltIn));
        assert_eq!(
            doc.effective(None, true).unwrap().protocol.from,
            Source::BuiltIn
        );
    }

    #[test]
    fn move_rejects_cycles_and_hosts_as_targets() {
        let (mut doc, dc, aix, host) = sample();
        assert_eq!(
            doc.move_node(dc, Some(aix), None),
            Err(TreeError::IntoItself)
        );
        assert_eq!(
            doc.move_node(dc, Some(dc), None),
            Err(TreeError::IntoItself)
        );
        assert_eq!(
            doc.move_node(aix, Some(host), None),
            Err(TreeError::IntoItself)
        );
        let other = Node::host("other", "b");
        let other_id = other.id;
        doc.add(None, other).unwrap();
        assert_eq!(
            doc.move_node(aix, Some(other_id), None),
            Err(TreeError::ParentNotFolder)
        );
        doc.move_node(host, None, None).unwrap();
        assert_eq!(doc.path(host).unwrap().len(), 1);
        assert!(doc.find(aix).unwrap().children().is_empty());
    }

    #[test]
    fn the_tree_keeps_the_users_order_and_sorts_on_request() {
        let mut doc = Document::new();
        let names = |doc: &Document, parent: Option<Uuid>| -> Vec<String> {
            match parent {
                None => doc.nodes.iter().map(|n| n.name.clone()).collect(),
                Some(p) => doc
                    .find(p)
                    .unwrap()
                    .children()
                    .iter()
                    .map(|n| n.name.clone())
                    .collect(),
            }
        };
        let mut ids = vec![];
        for (n, addr, proto) in [
            ("zeta", "10.0.0.3", Protocol::Ssh),
            ("alfa", "10.0.0.9", Protocol::Rdp),
            ("Beta", "10.0.0.1", Protocol::Telnet),
        ] {
            let mut h = Node::host(n, addr);
            h.settings.protocol = Some(proto);
            ids.push(h.id);
            doc.add(None, h).unwrap();
        }
        let f = Node::folder("pliki");
        let fid = f.id;
        doc.add(None, f).unwrap();
        assert_eq!(
            names(&doc, None),
            ["zeta", "alfa", "Beta", "pliki"],
            "as added"
        );

        // Placed before a sibling, or at the end.
        doc.move_node(ids[2], None, Some(ids[0])).unwrap();
        assert_eq!(names(&doc, None), ["Beta", "zeta", "alfa", "pliki"]);
        doc.move_node(ids[2], None, None).unwrap();
        assert_eq!(names(&doc, None), ["zeta", "alfa", "pliki", "Beta"]);
        doc.move_node(ids[0], Some(fid), None).unwrap();
        doc.move_node(ids[1], Some(fid), Some(ids[0])).unwrap();
        assert_eq!(names(&doc, Some(fid)), ["alfa", "zeta"]);

        // Sorting: folders first, then hosts by the key.
        doc.move_node(ids[0], None, None).unwrap();
        doc.move_node(ids[1], None, None).unwrap();
        doc.sort(None, SortBy::Name, false).unwrap();
        assert_eq!(names(&doc, None), ["pliki", "alfa", "Beta", "zeta"]);
        doc.sort(None, SortBy::NameDesc, false).unwrap();
        assert_eq!(names(&doc, None), ["pliki", "zeta", "Beta", "alfa"]);
        doc.sort(None, SortBy::Address, false).unwrap();
        assert_eq!(names(&doc, None), ["pliki", "Beta", "zeta", "alfa"]);
        doc.sort(None, SortBy::Protocol, false).unwrap();
        assert_eq!(
            names(&doc, None),
            ["pliki", "zeta", "Beta", "alfa"],
            "SSH, Telnet, RDP"
        );
        assert_eq!(
            doc.sort(Some(ids[0]), SortBy::Name, false),
            Err(TreeError::ParentNotFolder)
        );

        // Recursive, and the one-time sort of a file from before manual order.
        doc.move_node(ids[1], Some(fid), None).unwrap();
        doc.move_node(ids[2], Some(fid), None).unwrap();
        doc.sort(None, SortBy::NameDesc, true).unwrap();
        assert_eq!(names(&doc, Some(fid)), ["Beta", "alfa"]);
        let saved = doc.to_json();
        let back = Document::from_json(&saved).unwrap();
        assert_eq!(
            names(&back, Some(fid)),
            ["Beta", "alfa"],
            "manual order kept"
        );
        let mut old: serde_json::Value = serde_json::from_slice(&saved).unwrap();
        old.as_object_mut().unwrap().remove("manual_order");
        let back = Document::from_json(&serde_json::to_vec(&old).unwrap()).unwrap();
        assert_eq!(
            names(&back, Some(fid)),
            ["alfa", "Beta"],
            "old file: sorted as it was shown"
        );
        assert!(back.manual_order);

        // A big synced tree from before manual order loads in linear time (audit run-2: the
        // per-node lookup made 64k hosts take 13 s while the store was locked).
        let mut big = Document::new();
        for i in 0..40_000 {
            big.add(
                None,
                Node {
                    id: Uuid::new_v4(),
                    name: format!("h{i}"),
                    settings: Settings::default(),
                    notes: String::new(),
                    connection_notes: Vec::new(),
                    color: None,
                    kind: Kind::Host {
                        address: format!("h{i}.example"),
                    },
                },
            )
            .unwrap();
        }
        let mut raw: serde_json::Value = serde_json::from_slice(&big.to_json()).unwrap();
        raw.as_object_mut().unwrap().remove("manual_order");
        let raw = serde_json::to_vec(&raw).unwrap();
        let start = std::time::Instant::now();
        let loaded = Document::from_json(&raw).unwrap();
        assert_eq!(loaded.nodes.len(), 40_000);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        let mut by_protocol = loaded;
        by_protocol.sort(None, SortBy::Protocol, false).unwrap();

        // Placed before itself: nothing changes (it used to go to the end).
        let before = names(&back, Some(fid));
        let mut same = back.clone();
        let first = same.children_mut(Some(fid)).unwrap()[0].id;
        same.move_node(first, Some(fid), Some(first)).unwrap();
        assert_eq!(names(&same, Some(fid)), before);
    }

    #[test]
    fn a_copy_gets_new_ids_and_sits_after_the_original() {
        let (mut doc, dc, _, host) = sample();
        doc.settings_mut(Some(host)).unwrap().password = Some(Secret::new("tajne".into()));
        let copy = doc.duplicate(host).unwrap();
        assert_ne!(copy, host);
        let (orig, dup) = (doc.find(host).unwrap(), doc.find(copy).unwrap());
        assert_eq!(dup.name, format!("{} (kopia)", orig.name));
        assert_eq!(dup.settings.protocol, orig.settings.protocol);
        assert!(dup.settings.password.is_some(), "the password comes along");

        // A folder: every node inside gets a new id; the copy follows the original.
        let fcopy = doc.duplicate(dc).unwrap();
        let ids = |n: &Node| {
            let mut v = vec![];
            fn walk(n: &Node, v: &mut Vec<Uuid>) {
                v.push(n.id);
                n.children().iter().for_each(|c| walk(c, v));
            }
            walk(n, &mut v);
            v
        };
        let (a, b) = (ids(doc.find(dc).unwrap()), ids(doc.find(fcopy).unwrap()));
        assert_eq!(a.len(), b.len());
        assert!(a.iter().all(|x| !b.contains(x)));
        let parent = doc.path(dc).unwrap();
        let siblings = match parent.len() {
            1 => doc.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
            n => parent[n - 2].children().iter().map(|n| n.id).collect(),
        };
        let at = siblings.iter().position(|x| *x == dc).unwrap();
        assert_eq!(siblings[at + 1], fcopy);

        // A long name stays within the limit.
        let long = doc.duplicate(host).unwrap();
        doc.node_mut(long).unwrap().name = "x".repeat(MAX_NAME_LEN);
        let again = doc.duplicate(long).unwrap();
        assert!(doc.find(again).unwrap().name.chars().count() <= MAX_NAME_LEN);
        assert_eq!(doc.duplicate(Uuid::new_v4()), Err(TreeError::NotFound));
    }

    #[test]
    fn sorting_reads_numbers_as_numbers() {
        use std::cmp::Ordering::*;
        assert_eq!(natural_cmp("srv2", "srv10"), Less);
        assert_eq!(natural_cmp("10.0.0.9", "10.0.0.10"), Less);
        assert_eq!(natural_cmp("10.0.0.10", "10.0.1.1"), Less);
        assert_eq!(natural_cmp("aix01", "aix1"), Greater);
        assert_eq!(natural_cmp("aix", "aix1"), Less);
        assert_eq!(natural_cmp("b", "a10"), Greater);
        assert_eq!(
            natural_cmp("x99999999999999999999999", "x100000000000000000000000"),
            Less
        );

        let mut doc = Document::new();
        for (name, addr) in [
            ("srv10", "10.0.0.10"),
            ("srv2", "10.0.0.9"),
            ("srv1", "10.0.1.1"),
        ] {
            doc.add(None, Node::host(name, addr)).unwrap();
        }
        let names = |doc: &Document| doc.nodes.iter().map(|n| n.name.clone()).collect::<Vec<_>>();
        doc.sort(None, SortBy::Name, false).unwrap();
        assert_eq!(names(&doc), ["srv1", "srv2", "srv10"]);
        doc.sort(None, SortBy::Address, false).unwrap();
        assert_eq!(names(&doc), ["srv2", "srv10", "srv1"]);
    }

    #[test]
    fn remove_takes_the_subtree() {
        let (mut doc, dc, _, host) = sample();
        doc.remove(dc).unwrap();
        assert!(doc.nodes.is_empty() && doc.find(host).is_none());
    }

    #[test]
    fn addresses_allow_only_host_name_and_ip_characters() {
        for ok in ["srv01.example.com", "10.0.0.5", "fe80::1%eth0", "my_host"] {
            assert_eq!(check_address(ok), Ok(ok));
        }
        for bad in ["a,b", "[a]", "a|b", "a#b", "a b", "żółw", ""] {
            assert_eq!(check_address(bad), Err(TreeError::BadAddress), "{bad}");
        }
    }

    #[test]
    fn names_are_validated() {
        let mut doc = Document::new();
        assert_eq!(doc.add(None, Node::folder("  ")), Err(TreeError::BadName));
        assert_eq!(
            doc.add(None, Node::folder(&"x".repeat(201))),
            Err(TreeError::BadName)
        );
    }

    #[test]
    fn deepest_allowed_tree_survives_a_json_roundtrip() {
        let mut doc = Document::new();
        let mut ids: Vec<Uuid> = Vec::new();
        for i in 0..MAX_DEPTH {
            let f = Node::folder(&format!("f{i}"));
            ids.push(f.id);
            doc.add(ids.len().checked_sub(2).map(|p| ids[p]), f)
                .unwrap();
        }
        assert_eq!(
            doc.add(ids.last().copied(), Node::host("too deep", "a")),
            Err(TreeError::TooDeep)
        );
        let mut sub = Node::folder("sub");
        if let Kind::Folder { children } = &mut sub.kind {
            children.push(Node::host("h", "a"));
        }
        let second_deepest = ids[MAX_DEPTH - 2];
        assert_eq!(
            doc.add(Some(second_deepest), sub),
            Err(TreeError::TooDeep),
            "subtree height counts"
        );
        let back = Document::from_json(&doc.to_json()).unwrap();
        assert_eq!(back.to_json(), doc.to_json());
    }

    /// Every field set: a new field in `Settings` or `Appearance` breaks the build here, so the
    /// migration test covers it too.
    fn every_setting(jump: Uuid) -> Settings {
        Settings {
            protocol: Some(Protocol::Telnet),
            port: Some(2323),
            username: Some("root".into()),
            password: Some(Secret::new("haslo-domyslne".into())),
            encoding: Some("ISO-8859-2".into()),
            keymap: Some(KeyMap::Vt220),
            legacy_ssh: Some(true),
            user_known_hosts: Some(true),
            ssh_key: Some("/home/ja/.ssh/id_ed25519".into()),
            ssh_cert: Some("/home/ja/.ssh/id_ed25519-cert.pub".into()),
            kerberos: Some(true),
            kerberos_realm: Some("FIRMA.LAN".into()),
            kerberos_kdc: Some("kdc.firma.lan:88".into()),
            kerberos_name: Some("srv.firma.lan".into()),
            kerberos_delegate: Some(true),
            kerberos_fallback: Some(false),
            proxmox_url: Some("https://pve.firma.lan:8006".into()),
            proxmox_token: Some(Secret::new("root@pam!mugs=sekret".into())),
            proxmox_host: Some(jump),
            proxmox_vm: Some(100),
            jump: Some(jump),
            rdp_backend: Some(RdpBackend::System),
            rdp_clipboard: Some(false),
            keepalive: Some(60),
            auto_reconnect: Some(true),
            connect_timeout: Some(45),
            ssh_compression: Some(true),
            login_commands: Some("uptime".into()),
            ssh_forwards: Some("-L 8080:db:5432".into()),
            bell: Some(Bell::Visual),
            copy_on_select: Some(true),
            right_click_paste: Some(true),
            auto_log: Some(true),
            rdp_sound: Some(RdpSound::Server),
            rdp_drives: Some(true),
            rdp_printers: Some(true),
            rdp_smart_cards: Some(true),
            rdp_security_keys: Some(false),
            rdp_without_nla: Some(true),
            rdp_colors: Some(16),
            rdp_speed: Some(RdpSpeed::Modem),
            terminal_type: Some("vt220".into()),
            screen: Some(Screen::Fixed {
                cols: 132,
                rows: 24,
            }),
            column_switch: Some(false),
            appearance: Appearance {
                font_family: Some("Hack".into()),
                font_size: Some(16),
                colors: Some(Colors::Dracula),
                cursor_style: Some(CursorStyle::Bar),
                cursor_blink: Some(false),
                scrollback: Some(5000),
                line_height: Some(120),
                bold_bright: Some(false),
                tab_color: Some(TabColor::Red),
            },
            udk: Some(true),
            nrcs: Some(Nrcs::German),
            answerback: Some("AIX".into()),
        }
    }

    /// Every effective value, without where it comes from (moved values are a host's own now).
    /// An exhaustive pattern: a new field must be added here.
    fn values(e: &Effective) -> Vec<String> {
        let Effective {
            protocol,
            port,
            username,
            password,
            encoding,
            keymap,
            legacy_ssh,
            user_known_hosts,
            ssh_key,
            ssh_cert,
            kerberos,
            kerberos_realm,
            kerberos_kdc,
            kerberos_name,
            kerberos_delegate,
            kerberos_fallback,
            jump,
            rdp_backend,
            rdp_clipboard,
            keepalive,
            auto_reconnect,
            connect_timeout,
            ssh_compression,
            login_commands,
            ssh_forwards,
            bell,
            copy_on_select,
            right_click_paste,
            auto_log,
            rdp_sound,
            rdp_drives,
            rdp_printers,
            rdp_smart_cards,
            rdp_security_keys,
            rdp_without_nla,
            rdp_colors,
            rdp_speed,
            terminal_type,
            screen,
            column_switch,
            look,
            udk,
            nrcs,
            answerback,
        } = e;
        let Look {
            font_family,
            font_size,
            colors,
            cursor_style,
            cursor_blink,
            scrollback,
            line_height,
            bold_bright,
            tab_color,
        } = look;
        macro_rules! v {
            ($($x:expr),*) => { vec![$(format!("{:?}", $x.value)),*] };
        }
        macro_rules! o {
            ($($x:expr),*) => { vec![$(format!("{:?}", $x.as_ref().map(|i| &i.value))),*] };
        }
        let mut out = v![
            protocol,
            port,
            encoding,
            keymap,
            legacy_ssh,
            user_known_hosts,
            kerberos,
            kerberos_delegate,
            kerberos_fallback,
            rdp_backend,
            rdp_clipboard,
            keepalive,
            auto_reconnect,
            connect_timeout,
            ssh_compression,
            bell,
            copy_on_select,
            right_click_paste,
            auto_log,
            rdp_sound,
            rdp_drives,
            rdp_printers,
            rdp_smart_cards,
            rdp_security_keys,
            rdp_without_nla,
            rdp_colors,
            rdp_speed,
            screen,
            column_switch,
            udk,
            font_size,
            colors,
            cursor_style,
            cursor_blink,
            scrollback,
            line_height,
            bold_bright
        ];
        out.extend(o![
            username,
            ssh_key,
            ssh_cert,
            kerberos_realm,
            kerberos_kdc,
            kerberos_name,
            jump,
            login_commands,
            ssh_forwards,
            terminal_type,
            nrcs,
            answerback,
            font_family,
            tab_color
        ]);
        out.push(format!("{:?}", password.as_ref().map(|p| p.value.expose())));
        out
    }

    #[test]
    fn schema_6_files_split_the_defaults_and_every_host_connects_as_before() {
        let mut doc = Document::new();
        let mut dc = Node::folder("DC");
        dc.settings.username = Some("z-folderu".into()); // nearer than the defaults
        let plain = Node::host("aix", "10.0.0.1"); // everything from the defaults (Telnet)
        let mut ssh = Node::host("web", "10.0.0.2");
        ssh.settings.protocol = Some(Protocol::Ssh);
        ssh.settings.port = Some(2222);
        ssh.settings.encoding = Some("UTF-8".into());
        let mut rdp = Node::host("win", "10.0.0.3");
        rdp.settings.protocol = Some(Protocol::Rdp);
        let mut rdp_own = Node::host("win2", "10.0.0.4");
        rdp_own.settings.protocol = Some(Protocol::Rdp);
        rdp_own.settings.username = Some("CORP\\admin".into());
        rdp_own.settings.password = Some(Secret::new("wlasne".into()));
        rdp_own.settings.rdp_colors = Some(24);
        let in_dc = Node::host("db", "10.0.0.5");
        let mut ssh_plain = Node::host("bare", "10.0.0.6"); // SSH, the rest from the defaults
        ssh_plain.settings.protocol = Some(Protocol::Ssh);
        let ids = [plain.id, ssh.id, rdp.id, rdp_own.id, in_dc.id, ssh_plain.id];
        let dc_id = dc.id;
        doc.add(None, dc).unwrap();
        for n in [plain, ssh, rdp, rdp_own, ssh_plain] {
            doc.add(None, n).unwrap();
        }
        doc.add(Some(dc_id), in_dc).unwrap();
        doc.defaults = every_setting(ids[1]);
        doc.defaults.ssh_forwards = None; // newer than schema 6
        doc.defaults.rdp_without_nla = None;
        doc.schema = 6;
        let file = doc.to_json();

        // How schema 6 saw it: own values (folders flattened), then the one set of defaults.
        // Except the bastion: RDP no longer goes through one.
        let mut old: Document = serde_json::from_slice(&file).unwrap();
        old.flatten_folder_settings();
        let before: Vec<_> = ids
            .iter()
            .map(|&id| {
                let own = &old.find(id).unwrap().settings;
                let chain = [(Source::Own, own), (Source::Defaults, &old.defaults)];
                let mut e = resolve(&chain, Group::Terminal);
                if own.protocol == Some(Protocol::Rdp) {
                    e.jump = None;
                }
                values(&e)
            })
            .collect();

        let mut new = Document::from_json(&file).unwrap();
        assert_eq!(new.schema, Document::SCHEMA);
        for (&id, was) in ids.iter().zip(&before) {
            let e = new.effective(Some(id), false).unwrap();
            assert_eq!(&values(&e), was, "{}", new.find(id).unwrap().name);
            assert!(
                new.find(id).unwrap().settings.protocol.is_some(),
                "explicit"
            );
        }
        let protocols: Vec<_> = ids
            .iter()
            .map(|&id| new.find(id).unwrap().settings.protocol.unwrap())
            .collect();
        use Protocol::*;
        assert_eq!(protocols, [Telnet, Ssh, Rdp, Rdp, Telnet, Ssh]);
        let in_dc = &new.find(ids[4]).unwrap().settings;
        assert_eq!(in_dc.username.as_deref(), Some("z-folderu"));
        let mut rest = every_setting(ids[1]);
        rest.strip_host_only();
        assert_eq!(new.defaults, rest, "the four fields left the defaults");
        assert_eq!(new.rdp_defaults, rest, "RDP got a full copy of the rest");

        // From now on each group has its own: RDP does not take the terminals' and back.
        new.defaults.encoding = Some("KOI8-R".into());
        new.rdp_defaults.rdp_colors = Some(32);
        let e = |i: usize| new.effective(Some(ids[i]), false).unwrap();
        assert_eq!(e(2).encoding.value, "ISO-8859-2", "RDP: not `defaults`");
        assert_eq!(e(0).encoding.value, "KOI8-R");
        assert_eq!(e(0).rdp_colors.value, 16, "Telnet: not `rdp_defaults`");
        assert_eq!(e(5).rdp_colors.value, 16, "SSH: not `rdp_defaults`");
        let c = e(2).rdp_colors;
        assert_eq!((c.value, c.from), (32, Source::Defaults));
        assert_eq!(e(3).rdp_colors.value, 24, "own wins");
        let i = new.effective_defaults(Group::Rdp, true);
        assert_eq!((i.protocol.value, i.port.value), (Rdp, 3389));

        // Schema 7 is not migrated again: what another device put in the defaults goes
        // nowhere, least of all into a host without a user or password.
        let mut bare = Node::host("nowy", "10.0.0.9");
        bare.settings.protocol = Some(Ssh);
        let bare_id = bare.id;
        new.add(None, bare).unwrap();
        let mut v7: serde_json::Value = serde_json::from_slice(&new.to_json()).unwrap();
        for d in ["defaults", "rdp_defaults"] {
            v7[d]["protocol"] = "rdp".into();
            v7[d]["port"] = 1.into();
            v7[d]["username"] = "obcy".into();
            v7[d]["password"] = "obce".into();
        }
        let back = Document::from_json(&serde_json::to_vec(&v7).unwrap()).unwrap();
        for g in [Group::Terminal, Group::Rdp] {
            assert_eq!(back.defaults_of(g), new.defaults_of(g), "{g:?}");
        }
        let e = back.effective(Some(bare_id), false).unwrap();
        assert!(e.username.is_none() && e.password.is_none());
        assert_eq!((e.protocol.value, e.port.value), (Ssh, 22));
        assert_eq!(e.encoding.value, "KOI8-R");
    }

    #[test]
    fn oversized_login_in_old_defaults_goes_into_no_host() {
        let mut doc = Document::new();
        let host = Node::host("h", "10.0.0.1");
        let id = host.id;
        doc.add(None, host).unwrap();
        doc.defaults.username = Some("u".repeat(MAX_USERNAME_CHARS + 1));
        doc.defaults.password = Some(Secret::new("p".repeat(MAX_PASSWORD_CHARS + 1)));
        doc.schema = 6;
        let back = Document::from_json(&doc.to_json()).unwrap();
        let s = &back.find(id).unwrap().settings;
        assert!(s.username.is_none() && s.password.is_none());
        // At the limits they move as usual.
        doc.defaults.username = Some("u".repeat(MAX_USERNAME_CHARS));
        doc.defaults.password = Some(Secret::new("p".repeat(MAX_PASSWORD_CHARS)));
        let back = Document::from_json(&doc.to_json()).unwrap();
        let s = &back.find(id).unwrap().settings;
        assert!(s.username.is_some() && s.password.is_some());
    }

    #[test]
    fn schema_9_fields_survive_a_save_and_a_schema_8_file_is_upgraded() {
        let mut doc = Document::new();
        let pve = Node::host("pve", "10.0.0.1");
        let mut vm = Node::host("vm", "10.0.0.2");
        vm.settings = every_setting(pve.id);
        vm.connection_notes = vec![ConnectionNote {
            id: Uuid::new_v4(),
            text: "nginx".into(),
            at: 2,
            connected_at: Some(1),
        }];
        let (pve_id, id) = (pve.id, vm.id);
        doc.add(None, pve).unwrap();
        doc.add(None, vm).unwrap();
        doc.defaults = every_setting(pve_id);
        doc.defaults.strip_host_only();
        doc.schema = 8;
        let back = Document::from_json(&doc.to_json()).unwrap();
        assert_eq!(back.schema, Document::SCHEMA);
        let again = Document::from_json(&back.to_json()).unwrap();
        let (was, is) = (doc.find(id).unwrap(), again.find(id).unwrap());
        assert_eq!(is.settings, was.settings);
        assert_eq!(is.connection_notes, was.connection_notes);
        assert_eq!(again.defaults, doc.defaults);
        // Proxmox never comes from the defaults, not even a synced file's.
        doc.defaults.proxmox_token = Some(Secret::new("obcy".into()));
        doc.defaults.proxmox_host = Some(pve_id);
        let back = Document::from_json(&doc.to_json()).unwrap();
        assert!(back.defaults.proxmox_token.is_none() && back.defaults.proxmox_host.is_none());
    }

    #[test]
    fn connection_notes_are_cleaned_limited_and_not_copied() {
        let mut doc = Document::new();
        let host = Node::host("h", "10.0.0.1");
        let (id, folder) = (host.id, Node::folder("f"));
        let folder_id = folder.id;
        doc.add(None, host).unwrap();
        doc.add(None, folder).unwrap();
        let add =
            |d: &mut Document, host, text: &str, at| d.add_connection_note(host, text, at, None);
        assert_eq!(add(&mut doc, folder_id, "x", 1), Err(NoteError::NotAHost));
        assert_eq!(add(&mut doc, id, " \u{202e} ", 1), Err(NoteError::Empty));
        let long = "x".repeat(MAX_CONNECTION_NOTE + 1);
        assert_eq!(add(&mut doc, id, &long, 1), Err(NoteError::TooLong));
        for at in 0..MAX_CONNECTION_NOTES as u64 {
            add(&mut doc, id, "a\u{1b}b", at).unwrap();
        }
        assert_eq!(add(&mut doc, id, "x", 999), Err(NoteError::Full));
        assert_eq!(doc.find(id).unwrap().connection_notes[0].text, "ab");

        let copy = doc.duplicate(id).unwrap();
        assert!(doc.find(copy).unwrap().connection_notes.is_empty());

        // From another device: cleaned, the newest 200 stay, none on a folder.
        let mut extra = doc.find(id).unwrap().connection_notes[0].clone();
        (extra.at, extra.text) = (5000, format!("\u{202e}{long}"));
        doc.node_mut(id)
            .unwrap()
            .connection_notes
            .push(extra.clone());
        doc.node_mut(folder_id)
            .unwrap()
            .connection_notes
            .push(extra);
        let back = Document::from_json(&doc.to_json()).unwrap();
        let notes = &back.find(id).unwrap().connection_notes;
        assert_eq!(notes.len(), MAX_CONNECTION_NOTES);
        assert_eq!(notes.last().unwrap().text.len(), MAX_CONNECTION_NOTE);
        assert!(notes.iter().all(|n| n.at > 0), "the oldest went");
        assert!(back.find(folder_id).unwrap().connection_notes.is_empty());

        // The limit of the whole file.
        for _ in 0..MAX_ALL_CONNECTION_NOTES / MAX_CONNECTION_NOTE / MAX_CONNECTION_NOTES + 1 {
            let h = Node::host("n", "a");
            let h_id = h.id;
            doc.add(None, h).unwrap();
            for _ in 0..MAX_CONNECTION_NOTES {
                if add(&mut doc, h_id, &long[1..], 1) == Err(NoteError::FileFull) {
                    return;
                }
            }
        }
        panic!("no limit");
    }

    #[test]
    fn a_kdc_is_a_host_with_an_optional_port() {
        for ok in [
            "kdc",
            "kdc.firma.lan:88",
            "10.0.0.1:65535",
            "fe80::1",
            "[::1]",
            "[::1]:88",
        ] {
            assert!(check_kdc(ok), "{ok}");
        }
        for bad in [
            "",
            "kdc:0",
            "kdc:",
            "kdc:+88",
            "kdc:65536",
            "a b",
            " kdc",
            "[kdc]:88",
            "[::1]88",
            "tcp/kdc",
        ] {
            assert!(!check_kdc(bad), "{bad}");
        }
        assert!(check_realm("FIRMA.LAN") && !check_realm("a@b") && !check_realm(""));
    }

    #[test]
    fn secrets_never_show_in_debug_output() {
        let (doc, ..) = sample();
        assert!(!format!("{doc:?}").contains("dc-pass"));
    }

    #[test]
    fn an_oversized_folder_value_is_not_copied_into_the_hosts() {
        let mut doc = Document::new();
        let mut folder = Node::folder("f");
        folder.settings.login_commands = Some("x".repeat(MAX_LOGIN_COMMANDS + 1));
        folder.settings.terminal_type = Some("vt220".into());
        let id = folder.id;
        doc.add(None, folder).unwrap();
        doc.add(Some(id), Node::host("h", "10.0.0.1")).unwrap();
        let doc = doc.upgraded();
        let host = &doc.nodes[0].children()[0];
        assert_eq!(host.settings.login_commands, None);
        assert_eq!(host.settings.terminal_type.as_deref(), Some("vt220"));
    }

    #[test]
    fn the_json_is_written_into_one_buffer() {
        let mut doc = Document::new();
        doc.defaults.password = Some(Secret::new("p\"\n".repeat(100)));
        let json = doc.to_json();
        assert_eq!(json.len(), json.capacity());
        assert_eq!(*json, serde_json::to_vec(&doc).unwrap());
    }
}
