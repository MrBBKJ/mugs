//! PuTTY sessions: a registry export (`.reg`, `HKCU\Software\SimonTatham\PuTTY\Sessions`) or
//! Unix PuTTY's `~/.putty/sessions`, one `Key=value` file per session. Taken: address, port,
//! user, SSH or Telnet, key file and port forwardings; never a command or a proxy.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::Path;

use model::Protocol;

use super::{
    Host, Item, ItemKind, MAX_ITEMS, Parsed, Passwords, bad_address, bad_name, clean_name,
    clean_user,
};

/// The values read below (the others are not kept).
const USED: [&str; 8] = [
    "HostName",
    "PortNumber",
    "Protocol",
    "UserName",
    "PublicKeyFile",
    "PortForwardings",
    "RemoteCommand",
    "ProxyMethod",
];
/// Forwarding entries looked at per session (16 rules fit a host).
const MAX_ENTRIES: usize = 64;

type Values = HashMap<&'static str, String>;

/// The session folder as one stream of bytes for [`parse`]: `NUL name NUL contents` per
/// session, sorted by name, so the same folder gives the same preview hash and row numbers.
/// A `.reg` file never starts with NUL.
pub(super) fn read_dir(dir: &Path) -> Result<Vec<u8>, String> {
    let cannot = |e: std::io::Error| {
        tr!(
            "Nie udało się odczytać sesji PuTTY {}: {e}",
            "Could not read the PuTTY sessions {}: {e}",
            dir.display()
        )
    };
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(cannot)? {
        let entry = entry.map_err(cannot)?;
        // Looked at first: opening a pipe would wait for its writer.
        if std::fs::metadata(entry.path()).is_ok_and(|m| m.is_file()) {
            names.push(entry.file_name());
        }
    }
    names.sort_unstable();
    // One past the limit, so that `parse` can say there were more.
    names.truncate(MAX_ITEMS + 1);
    let mut out = Vec::new();
    for name in names {
        let mut bytes = Vec::new();
        vault::open_file(&dir.join(&name))
            .map_err(cannot)?
            .take(vault::MAX_FILE_LEN + 1)
            .read_to_end(&mut bytes)
            .map_err(cannot)?;
        // NUL separates sessions: a file with one is no session file.
        if bytes.contains(&0) {
            continue;
        }
        out.push(0);
        out.extend_from_slice(name.to_string_lossy().as_bytes());
        out.push(0);
        out.append(&mut bytes);
        if out.len() as u64 > vault::MAX_FILE_LEN {
            // The caller refuses it by size.
            break;
        }
    }
    if out.is_empty() {
        return Err(tr!(
            "Brak sesji PuTTY w {}.",
            "No PuTTY sessions in {}.",
            dir.display()
        ));
    }
    Ok(out)
}

pub(super) fn parse(bytes: &[u8]) -> Result<Parsed, String> {
    let mut out = Parsed {
        items: Vec::new(),
        skipped: Vec::new(),
        passwords: Passwords::None,
    };
    if let Some(rest) = bytes.strip_prefix(&[0]) {
        let mut parts = rest.split(|b| *b == 0);
        while let (Some(name), Some(text)) = (parts.next(), parts.next()) {
            let mut values = Values::new();
            for line in String::from_utf8_lossy(text).lines() {
                if let Some((k, v)) = line.split_once('=')
                    && let Some(k) = USED.iter().find(|u| **u == k)
                {
                    values.insert(k, v.to_string());
                }
            }
            session(&mut out, &unmungle(&String::from_utf8_lossy(name)), &values);
        }
    } else {
        reg(&mut out, bytes)?;
    }
    Ok(out)
}

fn reg(out: &mut Parsed, bytes: &[u8]) -> Result<(), String> {
    // regedit writes UTF-16 with a byte order mark; `REGEDIT4` files are in the ANSI page.
    let (mut text, _, broken) = encoding_rs::UTF_8.decode(bytes);
    if broken {
        text = ansi().decode(bytes).0;
    }
    if !(text.starts_with("Windows Registry Editor") || text.starts_with("REGEDIT4")) {
        return Err(trs!(
            "To nie jest plik rejestru (.reg).",
            "This is not a registry (.reg) file."
        )
        .into());
    }
    let mut current: Option<(String, Values)> = None;
    let mut found = false;
    for line in text.lines().chain(["["]) {
        let line = line.trim();
        if line.starts_with('[') {
            if let Some((name, values)) = current.take() {
                session(out, &name, &values);
            }
            current = session_key(line).map(|name| (unmungle(name), Values::new()));
            found |= current.is_some();
        } else if let Some((_, values)) = &mut current
            && let Some((k, v)) = value(line)
        {
            values.insert(k, v);
        }
    }
    if !found {
        return Err(trs!(
            "W pliku nie ma sesji PuTTY.",
            "There are no PuTTY sessions in the file."
        )
        .into());
    }
    Ok(())
}

/// The session's name in `[HKEY_…\SimonTatham\PuTTY\Sessions\name]`.
fn session_key(line: &str) -> Option<&str> {
    const UNDER: &str = "\\simontatham\\putty\\sessions\\";
    let key = line.strip_prefix('[')?.strip_suffix(']')?;
    // `[-…]` deletes a key.
    if key.starts_with('-') {
        return None;
    }
    let at = key.to_ascii_lowercase().find(UNDER)?;
    Some(&key[at + UNDER.len()..]).filter(|n| !n.is_empty() && !n.contains('\\'))
}

/// `"Name"="text"` (with `\\` and `\"`) or `"Name"=dword:hex`, of the names used.
fn value(line: &str) -> Option<(&'static str, String)> {
    let (name, rest) = line.strip_prefix('"')?.split_once("\"=")?;
    let name = USED.iter().find(|u| **u == name)?;
    if let Some(hex) = rest.strip_prefix("dword:") {
        return Some((name, u32::from_str_radix(hex, 16).ok()?.to_string()));
    }
    let mut chars = rest.strip_prefix('"')?.strip_suffix('"')?.chars();
    let mut text = String::new();
    while let Some(c) = chars.next() {
        text.push(if c == '\\' { chars.next()? } else { c });
    }
    Some((name, text))
}

/// PuTTY writes session names with `%XX` for spaces and other bytes.
fn unmungle(name: &str) -> String {
    let mut bytes = Vec::with_capacity(name.len());
    let mut rest = name.as_bytes();
    while let [first, tail @ ..] = rest {
        let hex = |b: u8| char::from(b).to_digit(16);
        match (first, tail) {
            (b'%', [a, b, tail @ ..]) if hex(*a).is_some() && hex(*b).is_some() => {
                bytes.push((hex(*a).unwrap_or(0) * 16 + hex(*b).unwrap_or(0)) as u8);
                rest = tail;
            }
            _ => {
                bytes.push(*first);
                rest = tail;
            }
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|e| ansi().decode(e.as_bytes()).0.into_owned())
}

/// Windows PuTTY writes in the system's ANSI code page, which the file does not name.
// shortcut: guessed from the program's language; ask the user if other alphabets turn up.
fn ansi() -> &'static encoding_rs::Encoding {
    if lang::is_en() {
        encoding_rs::WINDOWS_1252
    } else {
        encoding_rs::WINDOWS_1250
    }
}

fn session(out: &mut Parsed, raw_name: &str, values: &Values) {
    let get = |k: &str| values.get(k).map(|v| v.trim()).filter(|v| !v.is_empty());
    let host_name = get("HostName");
    // PuTTY's template for new sessions.
    if raw_name == "Default Settings" && host_name.is_none() {
        return;
    }
    if out.items.len() >= MAX_ITEMS {
        out.skip(
            raw_name,
            tr!(
                "więcej niż {MAX_ITEMS} hostów",
                "more than {MAX_ITEMS} hosts"
            ),
        );
        return;
    }
    let Some(name) = clean_name(raw_name) else {
        out.skip(raw_name, bad_name());
        return;
    };
    let protocol = match get("Protocol") {
        None | Some("ssh") => Protocol::Ssh,
        Some("telnet") => Protocol::Telnet,
        Some(other) => {
            out.skip(
                &name,
                tr!(
                    "protokół {other} nie jest obsługiwany",
                    "protocol {other} is not supported"
                ),
            );
            return;
        }
    };
    // `user@host`: the user there wins over `UserName`, as in PuTTY.
    let (at_user, address) = match host_name.unwrap_or("").rsplit_once('@') {
        Some((u, a)) => (Some(u), a),
        None => (None, host_name.unwrap_or("")),
    };
    let address = address
        .strip_prefix('[')
        .and_then(|a| a.strip_suffix(']'))
        .unwrap_or(address);
    let Ok(address) = model::check_address(address).map(str::to_string) else {
        out.skip(&name, bad_address(address));
        return;
    };
    let mut host = Host {
        address,
        protocol: Some(protocol),
        ..Host::default()
    };
    if let Some(p) = get("PortNumber") {
        match p.parse::<u16>() {
            Ok(p) if p > 0 => host.port = (p != protocol.default_port()).then_some(p),
            _ => out.skip(&name, tr!("port „{p}” pominięty", "port “{p}” skipped")),
        }
    }
    if let Some(u) = at_user.filter(|u| !u.is_empty()).or(get("UserName")) {
        match clean_user(u) {
            Ok(u) => host.user = u,
            Err(why) => out.skip(&name, why),
        }
    }
    if get("ProxyMethod").is_some_and(|m| m != "0") {
        out.skip(
            &name,
            trs!(
                "proxy pominięte (host łączy się bez niego)",
                "proxy skipped (the host connects without it)"
            ),
        );
    }
    // The rest means something for SSH only.
    if protocol == Protocol::Ssh {
        if let Some(k) = get("PublicKeyFile") {
            // A network path: Windows would contact that machine at connect time.
            if model::is_network_path(k) {
                out.skip(
                    &name,
                    tr!(
                        "plik klucza „{k}” w sieci pominięty",
                        "key file “{k}” on the network skipped"
                    ),
                );
            } else if !model::check_ssh_key_path(k) {
                out.skip(
                    &name,
                    tr!("plik klucza „{k}” pominięty", "key file “{k}” skipped"),
                );
            } else {
                host.ssh_key = Some(k.to_string());
            }
        }
        if let Some(f) = get("PortForwardings") {
            host.forwards = forwards(out, &name, f);
        }
        if get("RemoteCommand").is_some() {
            out.skip(
                &name,
                trs!(
                    "RemoteCommand pominięte (poleceń z pliku program nie uruchamia)",
                    "RemoteCommand skipped (commands from a file are not run)"
                ),
            );
        }
    }
    out.items.push(Item {
        name,
        notes: String::new(),
        kind: ItemKind::Host(Box::new(host)),
    });
}

/// `L8080=db:5432,R9000=localhost:3000,D1080` (maybe with `4`/`6` first and an address before
/// the port) as the program's own rules; the bad ones are listed and left out.
fn forwards(out: &mut Parsed, name: &str, list: &str) -> Option<String> {
    // PuTTY's own escaping: `\` before `,`, `=` and `\` that are part of an entry.
    let mut entries = vec![(String::new(), None::<String>)];
    let mut chars = list.chars();
    while let Some(c) = chars.next() {
        if c == ',' {
            if entries.len() > MAX_ENTRIES {
                break;
            }
            entries.push((String::new(), None));
            continue;
        }
        let (key, val) = entries.last_mut().expect("never empty");
        if c == '=' && val.is_none() {
            *val = Some(String::new());
            continue;
        }
        let c = if c == '\\' {
            chars.next().unwrap_or(c)
        } else {
            c
        };
        val.as_mut().unwrap_or(key).push(c);
    }
    if entries.len() > MAX_ENTRIES {
        entries.truncate(MAX_ENTRIES);
        out.skip(
            name,
            trs!(
                "za dużo przekierowań: reszta pominięta",
                "too many forwardings: the rest skipped"
            ),
        );
    }
    let mut rules = String::new();
    for (key, val) in entries {
        if key.is_empty() {
            continue;
        }
        let val = val.unwrap_or_default();
        let spec = key.strip_prefix(['4', '6']).unwrap_or(&key);
        let line = if let Some(port) = spec.strip_prefix('D') {
            Some(format!("-D {port}"))
        } else if let Some(port) = spec.strip_prefix('L') {
            // Older PuTTY's dynamic forwarding: `L1080=D`.
            Some(match val.as_str() {
                "D" => format!("-D {port}"),
                _ => format!("-L {port}:{val}"),
            })
        } else {
            spec.strip_prefix('R')
                .map(|port| format!("-R {port}:{val}"))
        };
        let next = line
            .filter(|l| l.len() <= 600)
            .map(|l| format!("{rules}{l}\n"));
        match next {
            Some(n) if model::parse_forwards(&n).is_ok() => rules = n,
            _ => out.skip(
                name,
                tr!(
                    "przekierowanie „{key}={val}” pominięte",
                    "forwarding “{key}={val}” skipped"
                ),
            ),
        }
    }
    let rules: Vec<String> = model::parse_forwards(&rules)
        .ok()?
        .iter()
        .map(model::Forward::spec)
        .collect();
    (!rules.is_empty()).then(|| rules.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const REG: &str = include_str!("fixtures/putty.reg");

    fn host<'a>(p: &'a Parsed, name: &str) -> &'a Host {
        match &p.items.iter().find(|i| i.name == name).unwrap().kind {
            ItemKind::Host(h) => h,
            ItemKind::Folder(_) => panic!("folder"),
        }
    }

    fn why(p: &Parsed) -> Vec<String> {
        p.skipped
            .iter()
            .map(|s| format!("{}: {}", s.name, s.why))
            .collect()
    }

    fn utf16(text: &str) -> Vec<u8> {
        [0xff, 0xfe]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect()
    }

    #[test]
    fn a_registry_export_comes_without_commands() {
        for bytes in [REG.as_bytes().to_vec(), utf16(REG)] {
            let p = parse(&bytes).unwrap();
            let names: Vec<_> = p.items.iter().map(|i| i.name.as_str()).collect();
            assert_eq!(names, ["Serwer plików", "switch", "v6"]);
            let h = host(&p, "Serwer plików");
            assert_eq!(h.address, "files.corp");
            assert_eq!((h.port, h.user.as_deref()), (Some(2222), Some("jan")));
            assert_eq!(h.ssh_key.as_deref(), Some("C:\\keys\\id.ppk"));
            assert_eq!(
                h.forwards.as_deref(),
                Some(
                    "-L 8080:db:5432\n-R 9000:localhost:3000\n-D 1080\n-D 1081\n-L [::1]:81:web:80"
                )
            );
            let s = host(&p, "switch");
            assert_eq!(s.protocol, Some(Protocol::Telnet));
            assert_eq!((s.port, s.forwards.as_deref()), (None, None));
            assert_eq!(host(&p, "v6").address, "fe80::1");
            let why = why(&p);
            for part in [
                "D0.0.0.0:1082=",
                "L8080=other:1",
                "RemoteCommand",
                "proxy",
                "serial",
                "w sieci",
            ] {
                assert!(why.iter().any(|w| w.contains(part)), "{part}: {why:?}");
            }
        }
    }

    #[test]
    fn a_session_folder_is_read_in_the_same_order() {
        let dir = tempfile::tempdir().unwrap();
        let write = |n: &str, t: &[u8]| std::fs::write(dir.path().join(n), t).unwrap();
        write(
            "b%20host",
            b"HostName=root@b.example\nProtocol=ssh\nPortNumber=22\nPortForwardings=L80=a:80\n",
        );
        write("a", b"HostName=a.example\nPortNumber=2200\n");
        write("Default%20Settings", b"HostName=\n");
        write("bin", b"HostName=x\0y\n");
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let bytes = read_dir(dir.path()).unwrap();
        assert_eq!(bytes, read_dir(dir.path()).unwrap());
        let p = parse(&bytes).unwrap();
        let names: Vec<_> = p.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["a", "b host"]);
        assert_eq!(host(&p, "a").port, Some(2200));
        let b = host(&p, "b host");
        assert_eq!((b.port, b.user.as_deref()), (None, Some("root")));
        assert_eq!(b.forwards.as_deref(), Some("-L 80:a:80"));
        assert!(read_dir(&dir.path().join("none")).is_err());
        assert!(read_dir(&dir.path().join("sub")).is_err(), "empty");
    }

    #[test]
    fn hostile_files_are_refused_or_trimmed() {
        assert!(parse(b"HostName=x").is_err());
        assert!(parse(b"REGEDIT4\n[HKEY_CURRENT_USER\\Software\\Other]\n").is_err());
        let key = |n: &str| format!("[HKCU\\Software\\SimonTatham\\PuTTY\\Sessions\\{n}]\n");
        let mut reg = String::from("REGEDIT4\n");
        // A name that decodes to control characters only, and one with them inside.
        reg += &format!("{}\"HostName\"=\"a\"\n", key("%00%0A"));
        reg += &format!("{}\"HostName\"=\"a\"\n", key("x%E2%80%AEy"));
        reg += &format!(
            "{}\"HostName\"=\"a\"\n\"PortForwardings\"=\"{}\"\n",
            key("many"),
            "bad,".repeat(100_000)
        );
        reg += &format!("{}\"HostName\"=\"{}\"\n", key("long"), "a".repeat(100_000));
        for i in 0..=MAX_ITEMS {
            reg += &format!("{}\"HostName\"=\"a\"\n", key(&i.to_string()));
        }
        let p = parse(reg.as_bytes()).unwrap();
        assert_eq!(p.items.len(), MAX_ITEMS);
        assert_eq!(p.items[0].name, "xy");
        assert!(host(&p, "many").forwards.is_none());
        assert!(p.skipped.len() < 200);
        assert!(p.skipped.iter().all(|s| s.why.chars().count() <= 120));
    }
}
