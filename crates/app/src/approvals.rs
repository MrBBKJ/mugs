//! What a host does by itself when it connects (port forwarding, commands typed after login,
//! and for RDP this computer's smart cards, drives and printers on the server) comes from the
//! hosts file, which another device in the sync (or whoever shares the file) may have changed.
//! It runs only once the user approved exactly that, for this server, on this computer: one
//! line `host-id digest` per host in `approvals`, beside `known_hosts` and never synced. Any
//! change to it or to the server asks again.

use std::io::Read as _;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use sha2::{Digest as _, Sha256};
use uuid::Uuid;

/// Far more than one line per host of any real tree; a larger file is not this program's.
const MAX_FILE: u64 = 1024 * 1024;

pub struct Approved {
    path: PathBuf,
    /// One approval written at a time (two tabs may ask at once).
    write: Mutex<()>,
}

/// What an approval covers: the host, the server it reaches (`address:port`), the forwarding
/// rules, each as [`model::Forward::spec`], and the login commands. 64 hex digits.
pub fn digest(host: Uuid, server: &str, rules: &[String], commands: Option<&str>) -> String {
    let mut h = Sha256::new();
    // The count keeps a rule and a command that reads like one apart.
    h.update(format!("{host}\n{server}\n{}\n", rules.len()));
    for part in rules.iter().map(String::as_str).chain(commands) {
        h.update(part);
        h.update("\n");
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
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

    /// The user approved `digest` for `host` on this computer.
    pub fn contains(&self, host: Uuid, digest: &str) -> std::io::Result<bool> {
        let line = format!("{host} {digest}");
        Ok(self.read()?.lines().any(|l| l.trim() == line))
    }

    /// Records the approval; the host's earlier one goes.
    pub fn approve(&self, host: Uuid, digest: &str) -> std::io::Result<()> {
        if digest.len() != 64 || !digest.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                trs!("nieprawidłowa zgoda", "invalid approval"),
            ));
        }
        let _one = self.write.lock().unwrap_or_else(PoisonError::into_inner);
        let id = host.to_string();
        let mut text: String = self
            .read()?
            .lines()
            .filter(|l| !l.is_empty() && l.split(' ').next() != Some(id.as_str()))
            .map(|l| format!("{l}\n"))
            .collect();
        text.push_str(&format!("{id} {digest}\n"));
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        vault::write_atomic(&self.path, text.as_bytes(), &self.path, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_approval_covers_exactly_this_on_this_server_and_replaces_the_last() {
        let dir = tempfile::tempdir().unwrap();
        let a = Approved::new(dir.path().join("approvals"));
        let (h, other) = (Uuid::new_v4(), Uuid::new_v4());
        let rules = vec!["-L 8080:db:5432".to_string()];
        let d = digest(h, "10.0.0.1:22", &rules, None);
        assert_eq!(d.len(), 64);
        for changed in [
            digest(other, "10.0.0.1:22", &rules, None),
            digest(h, "10.0.0.2:22", &rules, None),
            digest(h, "10.0.0.1:2222", &rules, None),
            digest(h, "10.0.0.1:22", &["-R 8080:db:5432".to_string()], None),
            digest(
                h,
                "10.0.0.1:22",
                &[rules[0].clone(), "-L 1:a:1".into()],
                None,
            ),
            digest(h, "10.0.0.1:22", &rules, Some("sudo -i")),
            digest(h, "10.0.0.1:22", &[], Some(&rules[0])),
        ] {
            assert_ne!(changed, d);
        }

        assert!(!a.contains(h, &d).unwrap(), "no file: nothing approved");
        a.approve(h, &d).unwrap();
        a.approve(other, &digest(other, "x:22", &rules, None))
            .unwrap();
        assert!(a.contains(h, &d).unwrap());
        assert!(!a.contains(other, &d).unwrap(), "per host");

        let newer = digest(h, "10.0.0.1:22", &[], None);
        a.approve(h, &newer).unwrap();
        assert!(
            !a.contains(h, &d).unwrap(),
            "the old rules need asking again"
        );
        assert!(a.contains(h, &newer).unwrap());
        assert!(
            a.contains(other, &digest(other, "x:22", &rules, None))
                .unwrap()
        );

        assert!(a.approve(h, "not a digest").is_err());
        assert!(a.approve(h, &format!("{d}\n{other} {d}")).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.path().join("approvals"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "private: {mode:o}");
        }
    }
}
