//! Which key of this computer's `~/.ssh` logs in where neither the hosts file nor the host
//! has a key or a password: the one `~/.ssh/config` names for the host, else the only private
//! key there, else the one the user chose (kept in this device's `config.json`).

use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::State;

use crate::file::Config;
use crate::import::ssh_config::{compiled, glob, words};
use crate::sessions::Sessions;
use crate::store::Store;

/// Included files read at most, and how deep.
const MAX_FILES: usize = 64;
const MAX_DEPTH: usize = 8;
const MAX_CONFIG: u64 = 256 * 1024;
/// Keys offered to choose from at most.
const MAX_KEYS: usize = 100;

/// The host asked about: its name in the tree, its address and the user logged in.
pub struct For<'a> {
    pub name: &'a str,
    pub address: &'a str,
    pub user: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Choice {
    /// Try this key (`None`: none).
    Use(Option<PathBuf>),
    /// Several keys and no usable choice yet: ask.
    Ask(Vec<String>),
}

/// `chosen`: the stored choice (`Config::ssh_default_key`; empty: no key).
pub fn default_key(home: &Path, chosen: Option<&str>, host: &For<'_>) -> Choice {
    if let Some(named) = from_config(home, host) {
        return Choice::Use(named);
    }
    if chosen == Some("") {
        return Choice::Use(None);
    }
    let mut keys = scan(home);
    if let Some(c) = chosen.filter(|c| keys.iter().any(|k| k == c)) {
        return Choice::Use(Some(c.into()));
    }
    if keys.len() > 1 {
        return Choice::Ask(keys);
    }
    Choice::Use(keys.pop().map(PathBuf::from))
}

/// The private keys in `~/.ssh` (told by how the file begins), the usual names first.
fn scan(home: &Path) -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(home.join(".ssh")) else {
        return Vec::new();
    };
    let mut keys: Vec<String> = dir
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_private_key(p))
        .filter_map(|p| p.into_os_string().into_string().ok())
        .collect();
    let rank = |k: &str| {
        let name = Path::new(k).file_name().and_then(|n| n.to_str());
        ["id_ed25519", "id_ecdsa", "id_rsa"]
            .iter()
            .position(|u| name == Some(u))
            .unwrap_or(3)
    };
    keys.sort_by(|a, b| (rank(a), a).cmp(&(rank(b), b)));
    keys.truncate(MAX_KEYS);
    keys
}

fn is_private_key(path: &Path) -> bool {
    use std::io::Read as _;
    // A regular file of a key's size only; a FIFO does not block.
    let Ok(file) = vault::open_file(path) else {
        return false;
    };
    if file
        .metadata()
        .map_or(true, |m| m.len() > ssh::MAX_KEY_FILE)
    {
        return false;
    }
    let mut head = Vec::new();
    if file.take(64).read_to_end(&mut head).is_err() {
        return false;
    }
    let first = head.split(|&b| b == b'\n').next().unwrap_or_default();
    let first = first.strip_suffix(b"\r").unwrap_or(first);
    first.starts_with(b"PuTTY-User-Key-File-")
        || (first.starts_with(b"-----BEGIN ") && first.ends_with(b"PRIVATE KEY-----"))
}

#[derive(Default)]
struct Block {
    patterns: Vec<String>,
    /// The block an `Include` stood in: that one must apply too.
    parent: Option<usize>,
    hostname: Option<String>,
    user: Option<String>,
}

struct SshConfig {
    ssh: PathBuf,
    home: PathBuf,
    blocks: Vec<Block>,
    /// `IdentityFile` values in file order, each with its block.
    identities: Vec<(usize, String)>,
    files: usize,
}

impl SshConfig {
    /// `inside`: the block the file was included from (0: the top).
    fn read(&mut self, path: &Path, inside: usize, depth: usize) {
        use std::io::Read as _;
        if depth > MAX_DEPTH || self.files >= MAX_FILES {
            return;
        }
        self.files += 1;
        let mut text = String::new();
        let Ok(file) = vault::open_file(path) else {
            return;
        };
        if file.take(MAX_CONFIG).read_to_string(&mut text).is_err() {
            return;
        }
        let parent = (inside != 0).then_some(inside);
        // `None`: inside a `Match` block, passed over.
        let mut current = Some(inside);
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            let end = line.find(|c: char| c.is_whitespace() || c == '=');
            let (key, rest) = line.split_at(end.unwrap_or(line.len()));
            let rest = rest.trim_start().trim_start_matches('=').trim();
            let mut values = words(rest);
            match key.to_ascii_lowercase().as_str() {
                "host" => {
                    current = Some(self.blocks.len());
                    self.blocks.push(Block {
                        patterns: values,
                        parent,
                        ..Block::default()
                    });
                }
                "match" => current = None,
                "include" => {
                    if let Some(at) = current {
                        for pattern in values {
                            for file in self.included(&pattern) {
                                self.read(&file, at, depth + 1);
                            }
                        }
                    }
                }
                key => {
                    let (Some(at), false) = (current, values.is_empty()) else {
                        continue;
                    };
                    let value = values.swap_remove(0);
                    match key {
                        "identityfile" => self.identities.push((at, value)),
                        "hostname" => {
                            self.blocks[at].hostname.get_or_insert(value);
                        }
                        "user" => {
                            self.blocks[at].user.get_or_insert(value);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// The files of an `Include`: relative to `~/.ssh`, wildcards in the last part.
    fn included(&self, pattern: &str) -> Vec<PathBuf> {
        if model::is_network_path(pattern) {
            return Vec::new();
        }
        let path = match pattern.strip_prefix("~/") {
            Some(rest) => self.home.join(rest),
            None => self.ssh.join(pattern),
        };
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if !name.contains(['*', '?']) {
            return vec![path];
        }
        let wanted: Vec<char> = name.chars().collect();
        let Some(Ok(dir)) = path.parent().map(std::fs::read_dir) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = dir
            .flatten()
            .filter(|e| {
                let n: Vec<char> = e.file_name().to_string_lossy().chars().collect();
                n.first() != Some(&'.') && glob(&wanted, &n)
            })
            .map(|e| e.path())
            .collect();
        files.sort();
        files
    }

    /// Whether the patterns of a block (and of the one it was included in) take `name`.
    fn takes(&self, at: usize, name: &str) -> bool {
        let block = &self.blocks[at];
        let name_chars: Vec<char> = name.chars().collect();
        let patterns = compiled(&block.patterns);
        block.parent.is_none_or(|p| self.takes(p, name))
            && patterns.iter().any(|(no, p)| !no && glob(p, &name_chars))
            && !patterns.iter().any(|(no, p)| *no && glob(p, &name_chars))
    }

    /// Whether the name in the tree is an alias of this address: the `HostName` ssh would use
    /// for it (the first of the blocks that take it) is the address. A name alone, which the
    /// hosts file may set to anything, picks no key.
    fn alias(&self, host: &For<'_>) -> bool {
        (0..self.blocks.len())
            .filter(|&at| self.takes(at, host.name))
            .find_map(|at| self.blocks[at].hostname.as_deref())
            .is_some_and(|h| {
                h.replace("%h", host.name)
                    .eq_ignore_ascii_case(host.address)
            })
    }

    /// Whether a block speaks of this host: by its address, by its name in the tree (see
    /// [`Self::alias`]), or as another alias of this address.
    fn applies(&self, at: usize, host: &For<'_>) -> bool {
        let block = &self.blocks[at];
        if block.parent.is_some_and(|p| !self.applies(p, host)) {
            return false;
        }
        let name: Vec<char> = host.name.chars().collect();
        let address: Vec<char> = host.address.chars().collect();
        let patterns = compiled(&block.patterns);
        if patterns
            .iter()
            .any(|(no, p)| *no && (glob(p, &name) || glob(p, &address)))
        {
            return false;
        }
        let hit = |n: &[char]| patterns.iter().any(|(no, p)| !no && glob(p, n));
        let of_address = block
            .hostname
            .as_deref()
            .is_some_and(|h| h.eq_ignore_ascii_case(host.address));
        hit(&address)
            || (hit(&name) && self.alias(host))
            || (of_address && block.user.as_deref().is_none_or(|u| u == host.user))
    }
}

/// `~` and the `%` tokens of an `IdentityFile`; `None`: one that cannot be filled in, or not a
/// local absolute path.
fn expand(value: &str, home: &Path, host: &For<'_>) -> Option<PathBuf> {
    if model::is_network_path(value) {
        return None;
    }
    // The address and the user come from the hosts file: a part of a name, never of a path.
    let part = |v: &'_ str| v != ".." && !v.contains(['/', '\\']);
    let mut out = String::new();
    let mut rest = value;
    if let Some(after) = value
        .strip_prefix('~')
        .filter(|r| r.starts_with(['/', '\\']))
    {
        out.push_str(home.to_str()?);
        rest = after;
    }
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            '%' => out.push('%'),
            'd' => out.push_str(home.to_str()?),
            'h' if part(host.address) => out.push_str(host.address),
            'r' if part(host.user) => out.push_str(host.user),
            'u' => {
                out.push_str(&std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).ok()?)
            }
            _ => return None,
        }
    }
    let path = PathBuf::from(&out);
    (model::check_ssh_key_path(&out) && path.is_absolute()).then_some(path)
}

/// The key `~/.ssh/config` names for this host: the first that exists. `Some(None)`:
/// `IdentityFile none`. `None`: it says nothing usable.
fn from_config(home: &Path, host: &For<'_>) -> Option<Option<PathBuf>> {
    let ssh = home.join(".ssh");
    let mut config = SshConfig {
        ssh: ssh.clone(),
        home: home.to_path_buf(),
        // Options before the first Host are for every host.
        blocks: vec![Block {
            patterns: vec!["*".into()],
            ..Block::default()
        }],
        identities: Vec::new(),
        files: 0,
    };
    config.read(&ssh.join("config"), 0, 0);
    for (at, value) in &config.identities {
        if !config.applies(*at, host) {
            continue;
        }
        if value.eq_ignore_ascii_case("none") {
            return Some(None);
        }
        if let Some(path) = expand(value, home, host).filter(|p| p.is_file()) {
            return Some(Some(path));
        }
    }
    None
}

#[derive(Serialize)]
pub struct DefaultKeySetting {
    /// Private keys found in `~/.ssh`.
    keys: Vec<String>,
    /// `None`: not chosen yet; empty: no key; else one of the paths chosen.
    chosen: Option<String>,
}

/// The default key of this computer, for Settings.
#[tauri::command]
pub fn settings_ssh_default_key(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
) -> Result<DefaultKeySetting, String> {
    store.require_unlocked()?;
    Ok(DefaultKeySetting {
        keys: sessions.home().map(scan).unwrap_or_default(),
        chosen: Config::load(&store.data).ssh_default_key,
    })
}

/// `choice`: one of the found keys, `""` for none, `null` to be asked again. The page is not
/// trusted to name any other file.
#[tauri::command]
pub fn settings_ssh_default_key_set(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    choice: Option<String>,
) -> Result<(), String> {
    store.require_unlocked()?;
    if let Some(c) = choice.as_deref().filter(|c| !c.is_empty())
        && !sessions
            .home()
            .is_some_and(|h| scan(h).iter().any(|k| k == c))
    {
        return Err(trs!(
            "Nie ma takiego klucza w ~/.ssh.",
            "There is no such key in ~/.ssh."
        )
        .into());
    }
    let mut config = Config::load(&store.data);
    config.ssh_default_key = choice;
    config.save(&store.data)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nx\n";

    fn home() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join(".ssh");
        std::fs::create_dir_all(ssh.join("conf.d")).unwrap();
        (dir, ssh)
    }

    fn of<'a>(name: &'a str, address: &'a str) -> For<'a> {
        For {
            name,
            address,
            user: "root",
        }
    }

    #[test]
    fn one_key_is_taken_several_are_asked_about() {
        let (dir, ssh) = home();
        let h = of("web", "10.0.0.1");
        std::fs::write(ssh.join("id_rsa.pub"), "ssh-rsa AAAA").unwrap();
        std::fs::write(ssh.join("known_hosts"), "x").unwrap();
        assert_eq!(default_key(dir.path(), None, &h), Choice::Use(None));
        std::fs::write(ssh.join("work"), KEY).unwrap();
        let work = ssh.join("work").to_str().unwrap().to_string();
        assert_eq!(
            default_key(dir.path(), None, &h),
            Choice::Use(Some(work.clone().into()))
        );
        assert_eq!(default_key(dir.path(), Some(""), &h), Choice::Use(None));
        std::fs::write(ssh.join("id_rsa"), "-----BEGIN RSA PRIVATE KEY-----\r\n").unwrap();
        let rsa = ssh.join("id_rsa").to_str().unwrap().to_string();
        assert_eq!(
            default_key(dir.path(), None, &h),
            Choice::Ask(vec![rsa.clone(), work.clone()])
        );
        assert_eq!(
            default_key(dir.path(), Some(&work), &h),
            Choice::Use(Some(work.clone().into()))
        );
        // The chosen one is gone.
        std::fs::write(ssh.join("other"), KEY).unwrap();
        std::fs::remove_file(ssh.join("work")).unwrap();
        assert!(matches!(
            default_key(dir.path(), Some(&work), &h),
            Choice::Ask(_)
        ));
    }

    #[test]
    fn the_config_names_the_key_by_alias_address_and_include() {
        let (dir, ssh) = home();
        for k in ["a", "b", "c", "d", "e", "h-10.0.0.5"] {
            std::fs::write(ssh.join(k), KEY).unwrap();
        }
        std::fs::write(
            ssh.join("config"),
            "Include conf.d/*\n\
             Match host *\n  IdentityFile ~/.ssh/e\n\
             Host w*\n  HostName 10.0.0.1\n\
             Host web !10.9.*\n  IdentityFile ~/.ssh/missing\n  IdentityFile \"~/.ssh/a\"\n\
             Host alias\n  IdentityFile ~/.ssh/b\n  HostName 10.0.0.2\n\
             Host 10.0.0.4\n  IdentityFile none\n\
             Host short\n  HostName %h.example.com\n  IdentityFile ~/.ssh/d\n\
             Host bare\n  IdentityFile ~/.ssh/e\n\
             Host 10.0.1.*\n  IdentityFile ~/.ssh/keys/%r\n\
             Host *.lan\n  IdentityFile ~/.ssh/keys/%h\n\
             Host 10.0.0.5\n  IdentityFile //server/share/k\n  IdentityFile ~/.ssh/h-%h\n",
        )
        .unwrap();
        std::fs::write(
            ssh.join("conf.d/x"),
            "Host 10.0.0.3\n  IdentityFile %d/.ssh/c\n",
        )
        .unwrap();
        let named = |name, address| from_config(dir.path(), &of(name, address));
        let key = |k: &str| Some(Some(ssh.join(k)));
        assert_eq!(named("web", "10.0.0.1"), key("a"));
        assert_eq!(named("web", "10.9.0.1"), None, "negated");
        assert_eq!(named("x", "10.0.0.2"), key("b"), "the alias of the address");
        assert_eq!(named("alias", "10.0.0.7"), None, "that alias is elsewhere");
        assert_eq!(named("x", "10.0.0.3"), key("c"));
        assert_eq!(named("x", "10.0.0.5"), key("h-10.0.0.5"));
        assert_eq!(named("x", "10.0.0.4"), Some(None));
        assert_eq!(
            named("bare", "10.0.0.6"),
            None,
            "a name alone picks nothing"
        );
        assert_eq!(named("short", "short.example.com"), key("d"));
        assert_eq!(named("x", "10.0.0.8"), None, "Match is passed over");
        std::fs::create_dir(ssh.join("keys")).unwrap();
        for (user, address) in [("../a", "10.0.1.1"), ("..", "10.0.1.1"), ("r", "a\\b.lan")] {
            let host = For {
                name: "x",
                address,
                user,
            };
            assert_eq!(from_config(dir.path(), &host), None, "{user} {address}");
        }
    }
}
