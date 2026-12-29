//! The server keys this program remembers (its own `known_hosts`, `rdp_known_hosts` and
//! `proxmox_known_hosts`),
//! listed and removable in Settings. Removing one makes the next connection ask again
//! whether to trust the key the server shows: the UI asks first. The user's own
//! `~/.ssh/known_hosts` is never written.

use crate::rdp::server_key;
use std::path::Path;

use serde::Serialize;
use tauri::State;
use uuid::Uuid;

use crate::sessions::Sessions;
use crate::store::Store;

type Res<T> = Result<T, String>;

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct KnownKey {
    /// `ssh`, `rdp`, `proxmox` or `ca` (a certificate authority; `host` is its pattern).
    kind: &'static str,
    /// 1-based line in its file (with `host` and `fingerprint`, what a removal must match).
    line: usize,
    host: String,
    /// `None`: the line cannot be read (still listed, so it can be removed).
    fingerprint: Option<String>,
    /// The host in the tree it was accepted for (SSH lines learned by this version).
    name: Option<String>,
    revoked: bool,
}

fn read(path: &Path) -> Res<String> {
    match open(path) {
        Ok((_, t)) => Ok(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(failed(path, e)),
    }
}

fn failed(path: &Path, e: std::io::Error) -> String {
    tr!(
        "Nie można odczytać {}: {e}",
        "Cannot read {}: {e}",
        path.display()
    )
}

/// The whole file as text, read like the SSH side reads it: a regular file (checked on the
/// descriptor, so a FIFO cannot hang the command) of at most `ssh::known_hosts::MAX_FILE`.
/// The file stays open at the end of what was read.
fn open(path: &Path) -> std::io::Result<(std::fs::File, String)> {
    use std::io::Read as _;
    let mut file = vault::open_file(path)?;
    let mut text = String::new();
    (&mut file)
        .take(ssh::known_hosts::MAX_FILE + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > ssh::known_hosts::MAX_FILE {
        return Err(std::io::Error::other(trs!(
            "plik jest za duży",
            "the file is too large"
        )));
    }
    Ok((file, text))
}

/// The entries of one file. RDP and Proxmox lines are `host:port SHA256:…`.
fn entries(kind: &'static str, text: &str) -> Vec<KnownKey> {
    text.lines()
        .enumerate()
        .filter_map(|(i, l)| {
            let mut kind = kind;
            let (host, fingerprint, id, revoked) = if !matches!(kind, "rdp" | "proxmox") {
                let d = ssh::known_hosts::describe(l)?;
                kind = if d.ca { "ca" } else { "ssh" };
                (d.hosts, d.fingerprint, d.id, d.revoked)
            } else {
                let l = l.trim();
                if l.is_empty() {
                    return None;
                }
                let (h, fp) = l.split_once(' ').unwrap_or((l, ""));
                let fp = fp.trim();
                (
                    h.to_string(),
                    fp.starts_with("SHA256:").then(|| fp.to_string()),
                    None,
                    false,
                )
            };
            Some(KnownKey {
                kind,
                line: i + 1,
                host,
                fingerprint,
                name: id,
                revoked,
            })
        })
        .collect()
}

/// The file without line `line`, if that line is still the one shown (`host`, `fingerprint`);
/// otherwise the file changed meanwhile and nothing is removed.
fn without(
    kind: &'static str,
    text: &str,
    line: usize,
    host: &str,
    fingerprint: Option<&str>,
) -> Res<String> {
    let all = entries(kind, text);
    let shown = all
        .iter()
        .find(|e| e.line == line)
        .filter(|e| e.kind == kind && e.host == host && e.fingerprint.as_deref() == fingerprint);
    if shown.is_none() {
        return Err(changed().into());
    }
    // RDP and Proxmox: the same certificate under another spelling of the server (or twice) would stay
    // trusted, and so would a CA written twice. A different one stays: it has its own row.
    let same: Vec<usize> = all
        .iter()
        .filter(|e| {
            let same_server = match kind {
                "rdp" | "proxmox" => {
                    server_key(&e.host).is_some_and(|k| Some(k) == server_key(host))
                }
                "ca" => e.kind == "ca" && e.host == host,
                _ => false,
            };
            same_server && e.fingerprint.as_deref() == fingerprint
        })
        .map(|e| e.line)
        .collect();
    let mut out: String = text
        .lines()
        .enumerate()
        .filter(|(i, _)| i + 1 != line && !same.contains(&(i + 1)))
        .map(|(_, l)| format!("{l}\n"))
        .collect();
    if out.trim().is_empty() {
        out.clear();
    }
    Ok(out)
}

#[tauri::command(async)]
pub fn known_keys_list(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
) -> Res<Vec<KnownKey>> {
    // Names of the tree hosts, by id (the file has to be unlocked to see the list at all).
    let names: std::collections::HashMap<String, String> = store.with_open(|o| {
        Ok(o.doc
            .host_names()
            .into_iter()
            .map(|(id, n)| (id.to_string(), n))
            .collect())
    })?;
    let (ssh_file, rdp_file) = sessions.key_files();
    let mut list = entries("ssh", &read(ssh_file)?);
    list.extend(entries("rdp", &read(rdp_file)?));
    list.extend(entries("proxmox", &read(&sessions.proxmox_certs_file())?));
    for k in &mut list {
        k.name = k.name.take().and_then(|id| names.get(&id).cloned());
    }
    Ok(list)
}

#[tauri::command(async)]
pub fn known_keys_remove(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    kind: String,
    line: usize,
    host: String,
    fingerprint: Option<String>,
) -> Res<()> {
    store.with_open(|_| Ok(()))?;
    let (ssh_file, rdp_file) = sessions.key_files();
    let proxmox_file = sessions.proxmox_certs_file();
    let (kind, path) = match kind.as_str() {
        "ssh" => ("ssh", ssh_file),
        "ca" => ("ca", ssh_file),
        "rdp" => ("rdp", rdp_file),
        "proxmox" => ("proxmox", proxmox_file.as_path()),
        _ => return Err(trs!("Nieznany rodzaj klucza.", "Unknown key type.").into()),
    };
    // The tree host the key was accepted for: without the pin it may be another server.
    let name = entries(kind, &read(path)?)
        .into_iter()
        .find(|e| e.line == line)
        .and_then(|e| e.name);
    // A typed host's pin served no host of the tree.
    let typed = name.as_deref() == Some(crate::store::QUICK_TAG);
    let tag = name.and_then(|n| Uuid::parse_str(&n).ok());
    // An RDP line names no host of the tree: every RDP host at that server. A CA: every SSH
    // host (bastions too) it vouched for.
    let ids = match kind {
        "rdp" => store.with_open(|o| Ok(rdp_hosts_at(&o.doc, &host)))?,
        "proxmox" => store.with_open(|o| Ok(proxmox_hosts_at(&o.doc, &host)))?,
        "ca" => store.with_open(|o| {
            Ok(ssh_hosts(&o.doc, |a, p| {
                ssh::known_hosts::ca_covers(&host, a, p)
            }))
        })?,
        // A line with no tag served every host at that address.
        _ if tag.is_none() && !typed => store.with_open(|o| {
            Ok(ssh_hosts(&o.doc, |a, p| {
                ssh::known_hosts::covers(&host, a, p)
            }))
        })?,
        _ => tag.into_iter().collect(),
    };
    // Typed hosts are in no tree: any of them may be at this server.
    let quick = match kind {
        "rdp" | "ca" => true,
        "ssh" => tag.is_none(),
        _ => false,
    };
    remove(kind, path, line, &host, fingerprint.as_deref())?;
    let failed_approvals = |e| {
        tr!(
            "Nie można zapisać ani odczytać zgód dla hostów: {e}",
            "Cannot save or read the host approvals: {e}"
        )
    };
    for id in ids {
        sessions.approved().revoke(id).map_err(failed_approvals)?;
    }
    if quick {
        sessions
            .approved()
            .revoke_quick()
            .map_err(failed_approvals)?;
    }
    Ok(())
}

/// The RDP hosts whose certificate is kept under `server` (`host:port`, as `KnownCerts`).
fn rdp_hosts_at(doc: &model::Document, server: &str) -> Vec<Uuid> {
    doc.host_names()
        .into_iter()
        .filter_map(|(id, _)| crate::store::connection_in(doc, id, "").ok())
        .filter_map(|c| {
            let h = c.hops.last()?;
            (h.protocol == model::Protocol::Rdp
                && server_key(&format!("{}:{}", h.address, h.port)) == server_key(server))
            .then(|| c.ids.last().copied())?
        })
        .collect()
}

/// The Proxmox entries whose address is `server` (`host:port`).
fn proxmox_hosts_at(doc: &model::Document, server: &str) -> Vec<Uuid> {
    doc.host_names()
        .into_iter()
        .filter_map(|(id, _)| {
            let url = doc.find(id)?.settings.proxmox_url.as_deref()?;
            let (host, port) = crate::proxmox::parse_url(url)?;
            (server_key(&format!("{host}:{port}")) == server_key(server)).then_some(id)
        })
        .collect()
}

/// The SSH hosts and bastions whose address and port `at` picks.
fn ssh_hosts(doc: &model::Document, at: impl Fn(&str, u16) -> bool) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = doc
        .host_names()
        .into_iter()
        .filter_map(|(id, _)| crate::store::connection_in(doc, id, "").ok())
        .flat_map(|c| c.ids.into_iter().zip(c.hops))
        .filter(|(_, h)| h.protocol == model::Protocol::Ssh && at(&h.address, h.port))
        .map(|(id, _)| id)
        .collect();
    // A bastion of many hosts, once.
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn remove(
    kind: &'static str,
    path: &Path,
    line: usize,
    host: &str,
    fingerprint: Option<&str>,
) -> Res<()> {
    use std::io::{Read as _, Write as _};
    // No `learn` of this program writes meanwhile (both take the same lock).
    let _pin = ssh::known_hosts::PIN_FILES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (old, text) = open(path).map_err(|e| failed(path, e))?;
    let rest = without(kind, &text, line, host, fingerprint)?;
    #[cfg(test)]
    tests::MEANWHILE.with(|f| f.take().map(|f| f(path)));
    // Atomic, and created 0600 like the file it replaces.
    vault::write_file(path, rest.as_bytes()).map_err(|e| {
        tr!(
            "Nie udało się zapisać pliku kluczy: {e}",
            "Could not save the key file: {e}"
        )
    })?;
    // A key another running copy of the program appended to the file just replaced: carry
    // it over.
    // shortcut: such a copy writing after this read is still lost (a window of one small
    // write; the in-process lock above covers this program's own `learn`s).
    let mut learned = Vec::new();
    old.take(ssh::known_hosts::MAX_FILE)
        .read_to_end(&mut learned)
        .map_err(|e| failed(path, e))?;
    if !learned.is_empty() {
        vault::open_private(std::fs::OpenOptions::new().append(true), path)
            .and_then(|mut f| f.write_all(&learned))
            .map_err(|e| {
                tr!(
                    "Klucz zapamiętany w międzyczasie nie został zachowany: {e}",
                    "A key remembered in the meantime was not kept: {e}"
                )
            })?;
    }
    Ok(())
}

fn changed() -> &'static str {
    trs!(
        "Plik kluczy zmienił się w międzyczasie. Odśwież listę i spróbuj ponownie.",
        "The key file changed in the meantime. Refresh the list and try again."
    )
}

/// Trusts a certificate authority for the servers matching `pattern`, after a yes in a system
/// window: the page alone cannot add one.
#[tauri::command]
pub async fn host_ca_add<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    pattern: String,
    key: String,
) -> Res<()> {
    use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind};
    store.require_unlocked()?;
    let pattern = pattern.trim();
    // Checked before anything of it is shown.
    let line = ssh::known_hosts::authority(pattern, &key)?;
    let fingerprint = ssh::known_hosts::describe(&line)
        .and_then(|d| d.fingerprint)
        .ok_or(trs!(
            "to nie jest klucz publiczny CA",
            "not a CA public key"
        ))?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .message(tr!(
            "Ufać temu urzędowi certyfikacji (CA)? Serwery z jego certyfikatem będą przyjmowane bez pytania.\n\nOdcisk klucza: {fingerprint}\nHosty: {pattern}",
            "Trust this certificate authority (CA)? Servers with its certificate will be accepted without asking.\n\nKey fingerprint: {fingerprint}\nHosts: {pattern}"
        ))
        .title(trs!("Urząd certyfikacji hostów", "Host certificate authority"))
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            trs!("Ufaj", "Trust").into(),
            trs!("Anuluj", "Cancel").into(),
        ))
        .show(move |yes| {
            let _ = tx.send(yes);
        });
    if !rx.await.unwrap_or(false) {
        // An error, or the window would say the authority was added.
        return Err(trs!("Anulowano.", "Cancelled.").into());
    }
    // The window may have waited long: a file locked meanwhile gets nothing.
    store.require_unlocked()?;
    ssh::known_hosts::add_authority(sessions.key_files().0, pattern, &key)
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Runs once between reading the file and replacing it (a `learn` meanwhile).
        pub(super) static MEANWHILE: std::cell::Cell<Option<fn(&Path)>> =
            const { std::cell::Cell::new(None) };
    }

    #[test]
    fn a_proxmox_certificate_is_listed_and_removed() {
        let text = "PVE:8006 SHA256:aaa\npve.:8006 SHA256:aaa\nother:8006 SHA256:bbb\n";
        let listed = entries("proxmox", text);
        assert_eq!(listed[0].kind, "proxmox");
        assert_eq!(listed[0].fingerprint.as_deref(), Some("SHA256:aaa"));
        let rest = without("proxmox", text, 1, "PVE:8006", Some("SHA256:aaa")).unwrap();
        assert_eq!(rest, "other:8006 SHA256:bbb\n");
    }

    #[test]
    fn removing_an_rdp_key_removes_its_other_spellings() {
        let text = "win:3389 SHA256:a\nWIN.:3389 SHA256:a\nwin:3389 SHA256:b\nwin:3390 SHA256:a\n";
        assert_eq!(
            without("rdp", text, 1, "win:3389", Some("SHA256:a")).unwrap(),
            "win:3389 SHA256:b\nwin:3390 SHA256:a\n"
        );
    }

    #[test]
    fn a_key_learned_during_a_removal_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rdp_known_hosts");
        std::fs::write(&path, "a:3389 SHA256:a\nb:3389 SHA256:b\n").unwrap();
        MEANWHILE.with(|f| {
            f.set(Some(|p: &Path| {
                use std::io::Write as _;
                let mut f = std::fs::OpenOptions::new().append(true).open(p).unwrap();
                f.write_all(b"c:3389 SHA256:c\n").unwrap();
            }))
        });
        remove("rdp", &path, 1, "a:3389", Some("SHA256:a")).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "b:3389 SHA256:b\nc:3389 SHA256:c\n"
        );
    }

    #[test]
    fn the_key_files_are_read_capped_and_only_as_plain_files() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(&dir.path().join("missing")).unwrap(), "");
        assert!(read(dir.path()).is_err(), "a folder");
        let big = dir.path().join("big");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(ssh::known_hosts::MAX_FILE + 1)
            .unwrap();
        assert!(read(&big).is_err(), "too large");
        #[cfg(unix)]
        {
            let fifo = dir.path().join("fifo");
            assert!(
                std::process::Command::new("mkfifo")
                    .arg(&fifo)
                    .status()
                    .unwrap()
                    .success()
            );
            assert!(read(&fifo).is_err(), "a FIFO, without hanging");
        }
    }

    const ED: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIDFTPYb4wG7bevSXeoaW3FCr6tsqHuK3EnTqBVW9t2fo";

    #[test]
    fn only_the_line_shown_is_removed_the_rest_stays_byte_for_byte() {
        let text = format!(
            "a ssh-ed25519 {ED}\n# uwaga\nb ssh-ed25519 {ED} mrm-host=x\nc ssh-ed25519 zepsute\n"
        );
        let list = entries("ssh", &text);
        assert_eq!(
            list.iter()
                .map(|k| (k.line, k.host.as_str()))
                .collect::<Vec<_>>(),
            [(1, "a"), (3, "b"), (4, "c")]
        );
        let fp = list[1].fingerprint.clone();
        let rest = without("ssh", &text, 3, "b", fp.as_deref()).unwrap();
        assert_eq!(
            rest,
            format!("a ssh-ed25519 {ED}\n# uwaga\nc ssh-ed25519 zepsute\n")
        );
        assert!(
            without("ssh", &text, 3, "a", fp.as_deref()).is_err(),
            "another host on that line now"
        );
        assert!(
            without("ssh", &text, 1, "a", Some("SHA256:inny")).is_err(),
            "another key"
        );
        // A damaged line can be removed too.
        assert!(without("ssh", &text, 4, "c", None).is_ok());
    }

    #[test]
    fn a_ca_is_listed_and_removed_apart_from_the_same_host_key() {
        let text = format!("*.lan ssh-ed25519 {ED}\n@cert-authority *.lan ssh-ed25519 {ED}\n");
        let list = entries("ssh", &text);
        assert_eq!(
            list.iter().map(|k| k.kind).collect::<Vec<_>>(),
            ["ssh", "ca"]
        );
        let fp = list[1].fingerprint.as_deref();
        assert!(without("ssh", &text, 2, "*.lan", fp).is_err());
        assert_eq!(
            without("ca", &text, 2, "*.lan", fp).unwrap(),
            format!("*.lan ssh-ed25519 {ED}\n")
        );
    }

    #[test]
    fn a_ca_written_twice_is_removed_whole() {
        let line = format!("@cert-authority *.lan ssh-ed25519 {ED}\n");
        let other = format!("@cert-authority *.wan ssh-ed25519 {ED}\n*.lan ssh-ed25519 {ED}\n");
        let text = format!("{line}{other}{line}");
        let fp = entries("ssh", &text)[0].fingerprint.clone();
        assert_eq!(
            without("ca", &text, 1, "*.lan", fp.as_deref()).unwrap(),
            other
        );
    }

    #[test]
    fn a_ca_covers_hosts_and_bastions_its_pattern_matches() {
        let mut doc = model::Document::new();
        let mut add = |name: &str, address: &str, port| {
            let mut n = model::Node::host(name, address);
            let s = &mut n.settings;
            (s.protocol, s.port) = (Some(model::Protocol::Ssh), Some(port));
            let id = n.id;
            doc.add(None, n).unwrap();
            id
        };
        let bastion = add("b", "gw.lan", 2222);
        let (inner, other) = (add("i", "10.0.0.2", 22), add("o", "a.wan", 22));
        doc.node_mut(inner).unwrap().settings.jump = Some(bastion);
        let under = |p: &str| ssh_hosts(&doc, |a, port| ssh::known_hosts::ca_covers(p, a, port));
        // Without the port, and with it.
        assert_eq!(under("*.lan"), [bastion]);
        assert_eq!(under("[gw.lan]:2222"), [bastion]);
        assert!(under("[gw.lan]:22").is_empty());
        assert_eq!(under("10.0.0.*,a.wan").len(), 2);
        let all = under("*,!a.wan");
        assert!(all.len() == 2 && !all.contains(&other));
    }

    #[test]
    fn rdp_lines() {
        let text = "win01:3389 SHA256:abc\nzepsute\n";
        let list = entries("rdp", text);
        assert_eq!(list[0].fingerprint.as_deref(), Some("SHA256:abc"));
        assert_eq!(list[1].fingerprint, None);
        assert_eq!(
            without("rdp", text, 1, "win01:3389", Some("SHA256:abc")).unwrap(),
            "zepsute\n"
        );
    }
}
