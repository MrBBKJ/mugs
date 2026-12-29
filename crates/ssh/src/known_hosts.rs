//! Host keys recorded in OpenSSH `known_hosts` files: the app's own file (written here, mode
//! 0600, each learned line tagged with the tree host's id, or one tag
//! for all typed hosts) and, when a host allows it, the
//! user's `~/.ssh/known_hosts` (only read).
//!
//! Unlike russh's helpers, a file that exists but cannot be read is an error (the connect is
//! refused), never "nothing recorded" (which would turn into a first-use prompt).

use std::io::Read as _;
use std::path::Path;

use data_encoding::BASE64;
use hmac::{Hmac, KeyInit, Mac};
use russh::keys::{PublicKey, parse_public_key_base64};
use sha1::Sha1;

/// Larger files are refused (an OpenSSH known_hosts of thousands of hosts is far smaller).
pub const MAX_FILE: u64 = 8 * 1024 * 1024;
/// Comment that ties a learned line to the tree host (or typed hosts) it was accepted for.
const ID_TAG: &str = "mrm-host=";

/// One recorded key for the host asked about.
#[derive(Debug)]
pub struct Recorded {
    /// 1-based line in its file.
    pub line: usize,
    pub key: PublicKey,
    /// `@revoked`: this key must never be accepted for the host.
    pub revoked: bool,
}

/// What a file says about `host`:`port` (and, for the app's file, the tree host `id`).
/// A missing file says nothing; any other problem is an error.
pub fn lookup(
    path: &Path,
    host: &str,
    port: u16,
    id: Option<&str>,
) -> Result<Vec<Recorded>, String> {
    scan(path, &names(host, port), id, false, |_| true)
}

/// [`lookup`] for lines that may be about other servers: one that cannot be read is left out,
/// unless `or_revoked` and it is a `@revoked` line.
pub fn lookup_others(
    path: &Path,
    host: &str,
    port: u16,
    id: Option<&str>,
    or_revoked: bool,
) -> Result<Vec<Recorded>, String> {
    scan(path, &names(host, port), id, false, |revoked| {
        revoked && or_revoked
    })
}

/// As written, and in the one spelling every other way of writing it has.
fn names(host: &str, port: u16) -> [String; 2] {
    [name_of(host, port), name_of(&tcp::canonical(host), port)]
}

/// The `@cert-authority` keys for `host`:`port`. As OpenSSH does, a pattern without the port
/// covers a server on another port too.
pub fn authorities(path: &Path, host: &str, port: u16) -> Result<Vec<Recorded>, String> {
    scan(path, &ca_names(host, port), None, true, |_| true)
}

/// Whether a CA line with `patterns` is one of [`authorities`] for `host`:`port`.
pub fn ca_covers(patterns: &str, host: &str, port: u16) -> bool {
    ca_names(host, port).iter().any(|n| matches(patterns, n))
}

/// Whether a plain (not CA) line with `patterns` is one [`lookup`] finds for `host`:`port`.
pub fn covers(patterns: &str, host: &str, port: u16) -> bool {
    matches(patterns, &name_of(host, port))
        || matches(&tidy(patterns), &name_of(&tcp::canonical(host), port))
}

fn ca_names(host: &str, port: u16) -> [String; 2] {
    [name_of(host, port), host.to_string()]
}

/// How a server is named in a known_hosts line.
fn name_of(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_string()
    } else {
        format!("[{host}]:{port}")
    }
}

/// The lines about any of `names`: the CA lines (`ca`), or all the other ones.
fn scan(
    path: &Path,
    names: &[String],
    id: Option<&str>,
    ca: bool,
    // Whether a line that cannot be read fails it all (given: is the line `@revoked`).
    refuses: impl Fn(bool) -> bool,
) -> Result<Vec<Recorded>, String> {
    let text = match read(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut found = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let mut first = fields.next().unwrap_or_default();
        let mut revoked = false;
        let mut authority = false;
        if first.starts_with('@') {
            match first {
                "@revoked" => revoked = true,
                // A CA line vouches for certificates only, never for a plain key.
                "@cert-authority" => authority = true,
                _ => continue,
            }
            first = fields.next().unwrap_or_default();
        }
        if authority != ca {
            continue;
        }
        let (Some(_kind), Some(base64)) = (fields.next(), fields.next()) else {
            continue;
        };
        // CA lines stay as written: a CA is trusted for no more than the line says.
        let tidied = (!ca).then(|| tidy(first));
        let covered =
            |n: &String| matches(first, n) || tidied.as_ref().is_some_and(|t| matches(t, n));
        if !names.iter().any(covered) {
            continue;
        }
        // A line learned for another tree host with the same address (e.g. the same private
        // address behind another bastion) is not about this one. Lines without a tag (older
        // versions, the user's file) are about every host with that address.
        let tag = fields.find_map(|c| c.strip_prefix(ID_TAG));
        if let (Some(tag), Some(id)) = (tag, id)
            && tag != id
        {
            continue;
        }
        let key = match parse_public_key_base64(base64) {
            Ok(key) => key,
            Err(e) if refuses(revoked) => {
                return Err(tr!(
                    "{}, wiersz {}: {e}",
                    "{}, line {}: {e}",
                    path.display(),
                    i + 1
                ));
            }
            Err(_) => continue,
        };
        found.push(Recorded {
            line: i + 1,
            key,
            revoked,
        });
    }
    Ok(found)
}

/// What one line says, for showing the remembered keys (`None`: blank or a comment).
#[derive(Debug, PartialEq, Eq)]
pub struct Described {
    /// The host patterns as written (`host`, `[host]:port`, hashed `|1|…`, lists).
    pub hosts: String,
    /// SHA-256 fingerprint; `None` when the key cannot be read (a damaged line).
    pub fingerprint: Option<String>,
    /// The tree host it was learned for (`mrm-host=`), if tagged.
    pub id: Option<String>,
    pub revoked: bool,
    /// `@cert-authority`: the key of a CA, not of a host.
    pub ca: bool,
}

pub fn describe(line: &str) -> Option<Described> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let mut fields = line.split_whitespace();
    let mut first = fields.next()?;
    let revoked = first == "@revoked";
    let ca = first == "@cert-authority";
    if first.starts_with('@') {
        first = fields.next().unwrap_or_default();
    }
    let _kind = fields.next();
    let fingerprint = fields
        .next()
        .and_then(|k| parse_public_key_base64(k).ok())
        .map(|k| k.fingerprint(russh::keys::HashAlg::Sha256).to_string());
    let id = fields
        .find_map(|c| c.strip_prefix(ID_TAG))
        .map(str::to_string);
    Some(Described {
        hosts: first.to_string(),
        fingerprint,
        id,
        revoked,
        ca,
    })
}

/// Held while a pinned-key file (SSH or RDP) is appended to or rewritten, so removing a key
/// in Settings never drops one learned at the same moment in this program.
pub static PIN_FILES: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Adds a line for `host`:`port` tied to the tree host `id`. The file is created (and kept)
/// readable by this user only.
pub fn learn(
    path: &Path,
    host: &str,
    port: u16,
    key: &PublicKey,
    id: Option<&str>,
) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    // The host from a synced file is untrusted: a space, `#` or newline would add a line
    // about other hosts. Same characters as `model::check_address`.
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%');
    if host.is_empty() || host.len() > 255 || !host.chars().all(plain) {
        return Err(fail(&trs!(
            "nieprawidłowy adres hosta",
            "invalid host address"
        )));
    }
    let tag = id.map(|id| format!(" {ID_TAG}{id}")).unwrap_or_default();
    let key = bare(key).map_err(|e| fail(&e))?;
    append(path, &format!("{} {key}{tag}", name_of(host, port)))
}

/// Trusts the CA key (`type base64 [comment]`) for the servers matching `pattern`.
pub fn add_authority(path: &Path, pattern: &str, key: &str) -> Result<(), String> {
    append(path, &authority(pattern, key)?)
}

/// The line [`add_authority`] writes for them, if both are right.
pub fn authority(pattern: &str, key: &str) -> Result<String, String> {
    // Anything else (a space, a newline) would add a line, or another field to this one.
    let allowed = |c: char| {
        c.is_ascii_alphanumeric()
            || matches!(c, '.' | '-' | '_' | ':' | '%' | '*' | '?' | '[' | ']' | ',')
    };
    if pattern.is_empty() || pattern.len() > 1024 || !pattern.chars().all(allowed) {
        return Err(trs!("nieprawidłowy wzorzec hostów", "invalid host pattern").into());
    }
    let bad = || trs!("to nie jest klucz publiczny CA", "not a CA public key").to_string();
    let mut fields = key.split_whitespace();
    let (Some(kind), Some(base64)) = (fields.next(), fields.next()) else {
        return Err(bad());
    };
    let parsed = parse_public_key_base64(base64).map_err(|_| bad())?;
    if parsed.algorithm().as_str() != kind {
        return Err(bad());
    }
    let key = bare(&parsed).map_err(|e| e.to_string())?;
    Ok(format!("@cert-authority {pattern} {key}"))
}

/// `type base64`: the key's own comment (if any) is dropped.
fn bare(key: &PublicKey) -> Result<String, russh::keys::ssh_key::Error> {
    let text = key.to_openssh()?;
    Ok(text
        .split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" "))
}

/// Adds one line to the app's file, created (and kept) readable by this user only.
fn append(path: &Path, line: &str) -> Result<(), String> {
    use std::io::Write as _;
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let _pin = PIN_FILES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| fail(&e))?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut file = opts.open(path).map_err(|e| fail(&e))?;
    // A file from before this rule (or made by hand) is narrowed too.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| fail(&e))?;
    }
    let ends_in_newline = {
        let len = file.metadata().map_err(|e| fail(&e))?.len();
        len == 0 || {
            use std::io::{Seek as _, SeekFrom};
            let mut last = [0u8];
            file.seek(SeekFrom::End(-1)).map_err(|e| fail(&e))?;
            file.read_exact(&mut last).map_err(|e| fail(&e))?;
            last[0] == b'\n'
        }
    };
    let line = format!("{}{line}\n", if ends_in_newline { "" } else { "\n" });
    file.write_all(line.as_bytes()).map_err(|e| fail(&e))?;
    file.sync_all().map_err(|e| fail(&e))
}

/// The whole file as text; a regular file (a symlink to one is fine) of at most [`MAX_FILE`].
fn read(path: &Path) -> std::io::Result<String> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::other(trs!(
            "to nie jest zwykły plik",
            "not a regular file"
        )));
    }
    if meta.len() > MAX_FILE {
        return Err(std::io::Error::other(trs!(
            "plik jest za duży",
            "the file is too large"
        )));
    }
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(MAX_FILE + 1)
        .read_to_string(&mut text)?;
    Ok(text)
}

/// `patterns` with each plain name in its one spelling (hashed names cannot be read).
fn tidy(patterns: &str) -> String {
    let one = |p: &str| {
        if p.starts_with('|') {
            return p.to_string();
        }
        let (not, p) = p.strip_prefix('!').map_or(("", p), |p| ("!", p));
        match p.strip_prefix('[').and_then(|p| p.split_once("]:")) {
            Some((host, port)) => format!("{not}[{}]:{port}", tcp::canonical(host)),
            None => format!("{not}{}", tcp::canonical(p)),
        }
    };
    patterns.split(',').map(one).collect::<Vec<_>>().join(",")
}

/// OpenSSH host patterns: a list of names, `*` and `?` wildcards, `!` negations (a matching
/// negation wins), and hashed names (`|1|salt|hash`, HMAC-SHA1).
fn matches(patterns: &str, name: &str) -> bool {
    // OpenSSH lowercases the name before it writes or hashes it.
    let name = name.to_ascii_lowercase();
    let mut hit = false;
    for p in patterns.split(',') {
        if let Some(hashed) = p.strip_prefix("|1|") {
            hit |= hashed_matches(hashed, &name);
        } else if let Some(neg) = p.strip_prefix('!') {
            if glob(&neg.to_ascii_lowercase(), &name) {
                return false;
            }
        } else {
            hit |= glob(&p.to_ascii_lowercase(), &name);
        }
    }
    hit
}

fn hashed_matches(hashed: &str, name: &str) -> bool {
    let mut parts = hashed.split('|');
    let (Some(salt), Some(hash)) = (parts.next(), parts.next()) else {
        return false;
    };
    let (Ok(salt), Ok(hash)) = (
        BASE64.decode(salt.as_bytes()),
        BASE64.decode(hash.as_bytes()),
    ) else {
        return false;
    };
    let Ok(mac) = <Hmac<Sha1> as KeyInit>::new_from_slice(&salt) else {
        return false;
    };
    mac.chain_update(name.as_bytes())
        .verify_slice(&hash)
        .is_ok()
}

/// `*` any run, `?` one character; iterative, so a hostile pattern cannot take long.
fn glob(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut i, mut j, mut star, mut mark) = (0, 0, None, 0);
    while j < t.len() {
        if i < p.len() && (p[i] == '?' || p[i] == t[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if let Some(s) = star {
            i = s + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIDFTPYb4wG7bevSXeoaW3FCr6tsqHuK3EnTqBVW9t2fo";
    const ED2: &str = "AAAAC3NzaC1lZDI1NTE5AAAAILw1Aq2LS8tPk8q0hIuoUBZUXs5gE2/kJd7mOKaXHgoZ";

    fn file(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, text).unwrap();
        (dir, path)
    }

    #[test]
    fn an_untagged_line_covers_only_its_port() {
        assert!(covers("10.0.0.1", "10.0.0.1", 22));
        assert!(!covers("10.0.0.1", "10.0.0.1", 2222));
        assert!(covers("[h]:2222,other", "H", 2222));
    }

    #[test]
    fn another_spelling_of_a_pinned_address_finds_its_key() {
        for (pinned, asked) in [
            ("server.example", "Server.Example."),
            ("server.example.", "server.example"),
            ("10.0.0.5", "::ffff:10.0.0.5"),
            ("[::ffff:10.0.0.5]:2222", "10.0.0.5"),
        ] {
            let port = if pinned.starts_with('[') { 2222 } else { 22 };
            let (_d, path) = file(&format!("{pinned} ssh-ed25519 {ED}\n"));
            assert_eq!(
                lookup(&path, asked, port, None).unwrap().len(),
                1,
                "{asked}"
            );
            assert!(covers(pinned, asked, port), "{pinned} {asked}");
        }
        assert!(!covers("10.0.0.5", "10.0.0.6", 22));
    }

    #[test]
    fn patterns_wildcards_negation_and_hashed_names() {
        assert!(matches("a.example,b.example", "b.example"));
        assert!(matches("*.corp", "db.corp"));
        assert!(!matches("*.corp,!db.corp", "db.corp"), "a negation wins");
        assert!(matches("[10.0.0.?]:2222", "[10.0.0.5]:2222"));
        assert!(
            !matches("10.0.0.5", "[10.0.0.5]:2222"),
            "another port is another host"
        );
        assert!(matches("DB.Corp", "db.corp"));
        // ssh-keygen -H for "test.example", salt of 20 zero bytes.
        let mac = <Hmac<Sha1> as KeyInit>::new_from_slice(&[0; 20]).unwrap();
        let hash = BASE64.encode(&mac.chain_update(b"test.example").finalize().into_bytes());
        let salt = BASE64.encode(&[0; 20]);
        assert!(matches(&format!("|1|{salt}|{hash}"), "test.example"));
        assert!(!matches(&format!("|1|{salt}|{hash}"), "other.example"));
        assert!(
            matches(&format!("|1|{salt}|{hash}"), "Test.Example"),
            "OpenSSH hashes the lowercased name"
        );
        assert!(!matches("|1|niebase64|x", "test.example"));
        assert!(!glob("*a*a*a*a*a*b", &"a".repeat(200)));
    }

    #[test]
    fn lines_for_another_tree_host_and_ca_lines_do_not_count() {
        let (_d, path) = file(&format!(
            "# komentarz\n\
             10.0.0.5 ssh-ed25519 {ED} mrm-host=aaa\n\
             10.0.0.5 ssh-ed25519 {ED2} mrm-host=bbb\n\
             @cert-authority 10.0.0.5 ssh-ed25519 {ED2}\n\
             @revoked 10.0.0.5 ssh-ed25519 {ED2}\n\
             10.0.0.5 ssh-ed25519 {ED}\n"
        ));
        let a = lookup(&path, "10.0.0.5", 22, Some("aaa")).unwrap();
        assert_eq!(
            a.iter().map(|r| (r.line, r.revoked)).collect::<Vec<_>>(),
            [(2, false), (5, true), (6, false)]
        );
        let b = lookup(&path, "10.0.0.5", 22, Some("bbb")).unwrap();
        assert_eq!(b.iter().map(|r| r.line).collect::<Vec<_>>(), [3, 5, 6]);
        assert!(lookup(&path, "10.0.0.6", 22, None).unwrap().is_empty());
    }

    #[test]
    fn missing_is_empty_but_unreadable_or_damaged_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            lookup(&dir.path().join("brak"), "h", 22, None)
                .unwrap()
                .is_empty()
        );
        assert!(lookup(dir.path(), "h", 22, None).is_err(), "a directory");
        let (_d, path) = file("h ssh-ed25519 to-nie-klucz\n");
        assert!(
            lookup(&path, "h", 22, None).is_err(),
            "a broken line for this host"
        );
        let (_d, path) = file("inny ssh-ed25519 to-nie-klucz\n");
        assert!(
            lookup(&path, "h", 22, None).unwrap().is_empty(),
            "other hosts' lines are not parsed"
        );
        let big = tempfile::tempdir().unwrap();
        let path = big.path().join("known_hosts");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(MAX_FILE + 1)
            .unwrap();
        assert!(lookup(&path, "h", 22, None).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let (_d, path) = file("h ssh-ed25519 x\n");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
            // Root reads it anyway; everyone else must get an error, not "nothing recorded".
            if std::fs::read(&path).is_err() {
                assert!(lookup(&path, "h", 22, None).is_err());
            }
        }
    }

    #[test]
    fn describe_shows_host_fingerprint_and_tag() {
        let d = describe(&format!("[10.0.0.5]:2222 ssh-ed25519 {ED} mrm-host=aaa")).unwrap();
        assert_eq!(d.hosts, "[10.0.0.5]:2222");
        assert!(d.fingerprint.unwrap().starts_with("SHA256:"));
        assert_eq!(d.id.as_deref(), Some("aaa"));
        let bad = describe("h ssh-ed25519 zepsute").unwrap();
        assert_eq!((bad.hosts.as_str(), bad.fingerprint), ("h", None));
        assert!(
            describe(&format!("@revoked h ssh-ed25519 {ED}"))
                .unwrap()
                .revoked
        );
        assert_eq!(describe("  # komentarz"), None);
        assert_eq!(describe(""), None);
    }

    #[test]
    fn learned_lines_are_tagged_and_the_file_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("known_hosts");
        let key = parse_public_key_base64(ED).unwrap();
        learn(&path, "10.0.0.5", 2222, &key, Some("aaa")).unwrap();
        learn(&path, "srv", 22, &key, None).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            format!("[10.0.0.5]:2222 ssh-ed25519 {ED} mrm-host=aaa\nsrv ssh-ed25519 {ED}\n")
        );
        assert_eq!(
            lookup(&path, "10.0.0.5", 2222, Some("aaa")).unwrap().len(),
            1
        );
        assert!(
            lookup(&path, "10.0.0.5", 2222, Some("bbb"))
                .unwrap()
                .is_empty()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            // An older, wider file is narrowed on the next write.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            learn(&path, "x", 22, &key, None).unwrap();
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn authorities_are_added_and_found_only_as_authorities() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        add_authority(
            &path,
            "*.corp,10.0.0.?",
            &format!("ssh-ed25519 {ED} ca@corp"),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("@cert-authority *.corp,10.0.0.? ssh-ed25519 {ED}\n")
        );
        assert_eq!(authorities(&path, "db.corp", 22).unwrap().len(), 1);
        assert_eq!(authorities(&path, "db.corp", 2222).unwrap().len(), 1);
        assert!(authorities(&path, "db.example", 22).unwrap().is_empty());
        assert!(lookup(&path, "db.corp", 22, None).unwrap().is_empty());
        assert!(
            describe(&std::fs::read_to_string(&path).unwrap())
                .unwrap()
                .ca
        );
        let key = format!("ssh-ed25519 {ED}");
        for bad in ["", "a b", "a\n*", "!a", "a#"] {
            assert!(add_authority(&path, bad, &key).is_err(), "{bad:?}");
        }
        for bad in ["", "ssh-ed25519", "ssh-rsa AAAA", &format!("ssh-rsa {ED}")] {
            assert!(add_authority(&path, "h", bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_host_name_that_would_change_the_line_is_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let key = parse_public_key_base64(ED).unwrap();
        for bad in ["a b", "srv\n*", "srv#x", "*", "a,b", "[a]", "", " srv"] {
            assert!(learn(&path, bad, 22, &key, None).is_err(), "{bad:?}");
        }
        assert!(!path.exists(), "nothing written");
        learn(&path, "fe80::1%eth0", 22, &key, None).unwrap();
    }
}
