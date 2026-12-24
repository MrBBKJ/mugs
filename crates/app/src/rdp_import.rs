//! Hosts from `.rdp` files (Windows' Remote Desktop). A file is untrusted: its size is limited,
//! and only the address, user, picture, sound and what is shared are taken. Never its password,
//! start-up program or gateway. What it turns on of this computer's (drives, smart cards) is
//! asked about at the first connect, as for any change that was not made here.

use std::io::Read as _;
use std::path::Path;

use model::{Node, Protocol, RdpSound, RdpSpeed, Settings};
use serde::Serialize;
use tauri::{AppHandle, Runtime, State};
use uuid::Uuid;

use crate::store::Store;

/// mstsc writes a few KB; a signed file a little more.
const MAX_BYTES: u64 = 64 * 1024;
const MAX_FILES: usize = 500;

/// What became of the chosen files.
#[derive(Serialize, Default, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    added: Vec<Uuid>,
    failed: Vec<Failed>,
}

#[derive(Serialize, Debug)]
pub struct Failed {
    file: String,
    reason: String,
}

/// Asks for one or more `.rdp` files and adds a host for each into `parent` (`None`: the top
/// level). `None`: the user chose nothing.
#[tauri::command]
pub async fn rdp_import<R: Runtime>(
    app: AppHandle<R>,
    store: State<'_, Store>,
    parent: Option<Uuid>,
) -> Result<Option<Imported>, String> {
    use tauri_plugin_dialog::DialogExt as _;
    let session = store.session()?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title(trs!("Pliki połączeń RDP", "RDP connection files"))
        .add_filter("RDP", &["rdp"])
        .pick_files(move |p| {
            let _ = tx.send(p);
        });
    let Some(paths) = rx.await.ok().flatten() else {
        return Ok(None);
    };
    // Locked, or another hosts file opened, while the window was up: the choice is dropped.
    if store.session()? != session {
        return Ok(None);
    }
    if paths.len() > MAX_FILES {
        return Err(tr!(
            "Za dużo plików naraz: najwyżej {}.",
            "Too many files at once: at most {}.",
            MAX_FILES
        ));
    }
    let paths: Vec<_> = paths
        .into_iter()
        .filter_map(|p| p.into_path().ok())
        .collect();
    add(&store, parent, &paths).map(Some)
}

fn add(
    store: &Store,
    parent: Option<Uuid>,
    paths: &[std::path::PathBuf],
) -> Result<Imported, String> {
    let mut out = Imported::default();
    let mut nodes = Vec::new();
    for path in paths {
        match read(path).and_then(|bytes| node(path, &bytes)) {
            Ok(n) => nodes.push(n),
            Err(reason) => out.failed.push(Failed {
                file: shown(path),
                reason,
            }),
        }
    }
    if !nodes.is_empty() {
        out.added = nodes.iter().map(|n| n.id).collect();
        // Not `change_here`: that would record approvals, as if the user had typed what the
        // file says.
        store.change(|doc| {
            for n in nodes {
                doc.add(parent, n)?;
            }
            Ok(())
        })?;
    }
    Ok(out)
}

fn shown(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.chars()
        .filter(|&c| !c.is_control() && !model::hidden_char(c))
        .take(100)
        .collect()
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let failed = |e: std::io::Error| tr!("Nie można odczytać: {e}", "Cannot read it: {e}");
    // Looked at first: opening a pipe would wait for its writer.
    if !std::fs::metadata(path).map_err(failed)?.is_file() {
        return Err(trs!("To nie jest zwykły plik.", "This is not a regular file.").into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(failed)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(trs!("Plik jest za duży.", "The file is too large.").into());
    }
    Ok(bytes)
}

/// `host`, `host:port`, `[v6]` or `[v6]:port`.
pub(crate) fn address_port(full: &str) -> Option<(&str, Option<u16>)> {
    let (host, port) = if let Some(rest) = full.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        match rest {
            "" => (host, None),
            _ => (host, Some(rest.strip_prefix(':')?)),
        }
    } else {
        match full.split_once(':') {
            // More colons: an IPv6 address without a port.
            Some((host, port)) if !port.contains(':') => (host, Some(port)),
            _ => (full, None),
        }
    };
    let port = match port {
        Some(p) => Some(p.parse().ok().filter(|p| *p != 0)?),
        None => None,
    };
    Some((host, port))
}

/// A new RDP host as the file describes it, named after the file.
fn node(path: &Path, bytes: &[u8]) -> Result<Node, String> {
    // UTF-16 with a byte order mark, as mstsc writes it, or UTF-8.
    let (text, _, broken) = encoding_rs::UTF_8.decode(bytes);
    let not_rdp = || {
        trs!(
            "To nie jest plik RDP z adresem serwera.",
            "This is not an RDP file with a server address."
        )
        .to_string()
    };
    if broken {
        return Err(not_rdp());
    }
    // `name:type:value`; the last of a name counts.
    let fields: std::collections::HashMap<String, &str> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, ':');
            let name = parts.next()?.trim().to_ascii_lowercase();
            let (_type, value) = (parts.next()?, parts.next()?.trim());
            Some((name, value))
        })
        .collect();
    let field = |name: &str| fields.get(name).copied().filter(|v| !v.is_empty());
    let number = |name: &str| field(name).and_then(|v| v.parse::<u32>().ok());
    let flag = |name: &str| number(name).map(|v| v != 0);

    let (address, port) = field("full address")
        .and_then(address_port)
        .ok_or_else(not_rdp)?;
    let address = model::check_address(address).map_err(|_| not_rdp())?;
    let port = port.or_else(|| {
        number("server port")
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p != 0)
    });
    let username = field("username")
        .map(|user| match field("domain") {
            Some(domain) if !user.contains(['\\', '@']) => format!("{domain}\\{user}"),
            _ => user.to_string(),
        })
        .filter(|u| {
            u.chars().count() <= model::MAX_USERNAME_CHARS
                && !u.chars().any(|c| c.is_control() || model::hidden_char(c))
        });
    let settings = Settings {
        protocol: Some(Protocol::Rdp),
        port,
        username,
        rdp_colors: match number("session bpp") {
            Some(15 | 16) => Some(16),
            Some(24) => Some(24),
            Some(32) => Some(32),
            _ => None,
        },
        // 7 is "detect by itself": the default.
        rdp_speed: match number("connection type") {
            Some(1) => Some(RdpSpeed::Modem),
            Some(2..=5) => Some(RdpSpeed::Broadband),
            Some(6) => Some(RdpSpeed::Lan),
            _ => None,
        },
        rdp_sound: match number("audiomode") {
            Some(0) => Some(RdpSound::Local),
            Some(1) => Some(RdpSound::Server),
            Some(2) => Some(RdpSound::Off),
            _ => None,
        },
        // Only turned off by a file: on is the default, or what the folder says.
        rdp_clipboard: flag("redirectclipboard").filter(|on| !on),
        rdp_smart_cards: flag("redirectsmartcards").filter(|on| *on),
        rdp_drives: (field("drivestoredirect").is_some() || flag("redirectdrives") == Some(true))
            .then_some(true),
        ..Settings::default()
    };
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let name = crate::import::clean_name(&name).unwrap_or_else(|| address.to_string());
    let mut node = Node::host(&name, address);
    node.settings = settings;
    Ok(node)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "full address:s:[fe80::1]:3390\r\nserver port:i:1\r\nusername:s:jan\r\n\
        domain:s:FIRMA\r\nsession bpp:i:15\r\nconnection type:i:1\r\naudiomode:i:2\r\n\
        redirectclipboard:i:0\r\nredirectsmartcards:i:1\r\ndrivestoredirect:s:*\r\n\
        alternate shell:s:calc.exe\r\ngatewayhostname:s:evil\r\npassword 51:b:0100\r\n";

    fn parsed(bytes: &[u8]) -> Result<Node, String> {
        node(Path::new("/x/Biuro.rdp"), bytes)
    }

    #[test]
    fn a_file_becomes_a_host_without_password_program_or_gateway() {
        let utf16: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain(FILE.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        for bytes in [FILE.as_bytes(), &utf16] {
            let n = parsed(bytes).unwrap();
            assert_eq!(n.name, "Biuro");
            assert!(matches!(&n.kind, model::Kind::Host { address } if address == "fe80::1"));
            let want = Settings {
                protocol: Some(Protocol::Rdp),
                port: Some(3390),
                username: Some("FIRMA\\jan".into()),
                rdp_colors: Some(16),
                rdp_speed: Some(RdpSpeed::Modem),
                rdp_sound: Some(RdpSound::Off),
                rdp_clipboard: Some(false),
                rdp_smart_cards: Some(true),
                rdp_drives: Some(true),
                ..Settings::default()
            };
            assert_eq!(n.settings, want);
        }
        for bad in [
            "username:s:x\n",
            "full address:s:a b\n",
            "full address:s:host:0\n",
            "",
        ] {
            assert!(parsed(bad.as_bytes()).is_err(), "{bad:?}");
        }
        let on = parsed(b"full address:s:h\nredirectclipboard:i:1\n").unwrap();
        assert_eq!(on.settings.rdp_clipboard, None);
        assert_eq!(address_port("host:3391"), Some(("host", Some(3391))));
        assert_eq!(address_port("fe80::1"), Some(("fe80::1", None)));
    }

    #[test]
    fn what_a_file_shares_still_asks_and_large_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        store.set_path(dir.path().join("hosts.mrmv"));
        crate::store::create_for_test(&store, "Master haslo 1!");
        let good = dir.path().join("a.rdp");
        std::fs::write(&good, FILE).unwrap();
        let large = dir.path().join("b.rdp");
        std::fs::write(&large, vec![b'a'; MAX_BYTES as usize + 1]).unwrap();
        let done = add(&store, None, &[good, large, dir.path().to_path_buf()]).unwrap();
        assert_eq!((done.added.len(), done.failed.len()), (1, 2));
        let mut conn = store.connection(done.added[0]).unwrap();
        // Drives go only through Windows' own client.
        conn.rdp_backend = model::RdpBackend::System;
        let needs = crate::approvals::host_needs(&conn, true);
        for kind in [crate::approvals::DRIVES, crate::approvals::SMART_CARDS] {
            assert!(needs.iter().any(|n| n.kind == kind), "{kind}");
        }
    }
}
