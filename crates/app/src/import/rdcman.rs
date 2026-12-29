//! Remote Desktop Connection Manager files (`.rdg`): the folders and RDP hosts with their
//! address, port and user (with the domain), inherited as RDCMan does it (no element, or
//! `inherit="FromParent"`). Passwords, gateways and start programs are not taken.

use std::collections::HashMap;

use model::Protocol;
use roxmltree::Node;

use super::{
    Host, Item, ItemKind, MAX_ITEMS, MAX_LEVELS, Parsed, Passwords, bad_address, bad_name,
    clean_name, clean_user,
};

const MAX_XML_NODES: u32 = 500_000;
/// Longest user, domain or profile name looked at (an inherited one is used once per host).
const MAX_VALUE: usize = 1024;

#[derive(Clone, Copy, Default)]
struct Inherited<'a> {
    user: &'a str,
    domain: &'a str,
    /// A profile named here whose user the file does not have.
    missing: Option<&'a str>,
    port: Option<u16>,
}

fn child<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children().find(|c| c.has_tag_name(name))
}

fn text<'a>(n: Node<'a, '_>, name: &str) -> &'a str {
    child(n, name)
        .and_then(|c| c.text())
        .map(str::trim)
        .filter(|t| t.len() <= MAX_VALUE)
        .unwrap_or("")
}

/// `name`, `displayName`, `comment`: under `<properties>`, or (old files) on the node itself.
fn property<'a>(n: Node<'a, '_>, name: &str) -> &'a str {
    let at = child(n, "properties").unwrap_or(n);
    child(at, name).and_then(|c| c.text()).unwrap_or("").trim()
}

/// The node's own settings of a kind, when it has any (old folders keep them under
/// `<properties>`).
fn own<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    child(n, name)
        .or_else(|| child(n, "properties").and_then(|p| child(p, name)))
        .filter(|c| c.attribute("inherit").is_none_or(|i| i == "None"))
}

pub(super) fn parse(bytes: &[u8]) -> Result<Parsed, String> {
    let not_rdg = || {
        trs!(
            "To nie jest plik RDCMan (.rdg).",
            "This is not an RDCMan (.rdg) file."
        )
        .to_string()
    };
    // UTF-8 or UTF-16 with a byte order mark.
    let (text, _, broken) = encoding_rs::UTF_8.decode(bytes);
    if broken {
        return Err(not_rdg());
    }
    if super::crowded_xml(&text) {
        return Err(not_rdg());
    }
    let options = roxmltree::ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_XML_NODES,
        entity_resolver: None,
    };
    let xml = roxmltree::Document::parse_with_options(&text, options).map_err(|_| not_rdg())?;
    let root = xml.root_element();
    if root.tag_name().name() != "RDCMan" {
        return Err(not_rdg());
    }
    let file = child(root, "file").ok_or_else(not_rdg)?;
    let mut out = Parsed {
        items: Vec::new(),
        skipped: Vec::new(),
        passwords: Passwords::None,
    };
    if xml
        .descendants()
        .any(|n| n.has_tag_name("password") && n.text().is_some_and(|t| !t.trim().is_empty()))
    {
        out.passwords = Passwords::Unsupported;
    }
    let mut profiles = HashMap::new();
    for p in child(file, "credentialsProfiles")
        .into_iter()
        .flat_map(|c| c.children())
    {
        profiles
            .entry(self::text(p, "profileName"))
            .or_insert((self::text(p, "userName"), self::text(p, "domain")));
    }
    let mut count = 0;
    let top = settings(file, Inherited::default(), &profiles, "RDCMan", &mut out);
    out.items = nodes(file, top, 0, &profiles, &mut count, &mut out);
    Ok(out)
}

/// What `n` and its children use; says what of `n`'s own is left out.
fn settings<'a>(
    n: Node<'a, '_>,
    mut here: Inherited<'a>,
    profiles: &HashMap<&'a str, (&'a str, &'a str)>,
    name: &str,
    out: &mut Parsed,
) -> Inherited<'a> {
    if let Some(c) = own(n, "logonCredentials") {
        (here.user, here.domain) = (text(c, "userName"), text(c, "domain"));
        here.missing = None;
        let profile = text(c, "profileName");
        if here.user.is_empty() && !profile.is_empty() && profile != "Custom" {
            match profiles.get(profile) {
                Some(&(u, d)) => (here.user, here.domain) = (u, d),
                None => here.missing = Some(profile),
            }
        }
    }
    if let Some(c) = own(n, "connectionSettings") {
        here.port = text(c, "port").parse().ok().filter(|p| *p > 0);
        if !text(c, "startProgram").is_empty() {
            out.skip(
                name,
                trs!(
                    "program startowy pominięty",
                    "the start program was skipped"
                ),
            );
        }
    }
    if own(n, "gatewaySettings").is_some_and(|c| text(c, "enabled").eq_ignore_ascii_case("true")) {
        out.skip(
            name,
            trs!(
                "brama pulpitu zdalnego pominięta",
                "the Remote Desktop gateway was skipped"
            ),
        );
    }
    here
}

fn nodes<'a>(
    parent: Node<'a, '_>,
    up: Inherited<'a>,
    level: usize,
    profiles: &HashMap<&'a str, (&'a str, &'a str)>,
    count: &mut usize,
    out: &mut Parsed,
) -> Vec<Item> {
    let mut items = Vec::new();
    for n in parent.children() {
        let folder = match n.tag_name().name() {
            "group" => true,
            "server" => false,
            "smartGroup" => {
                out.skip(
                    property(n, "name"),
                    trs!("grupa inteligentna pominięta", "smart group skipped"),
                );
                continue;
            }
            _ => continue,
        };
        let address = property(n, "name");
        let shown = Some(property(n, "displayName"))
            .filter(|d| !folder && !d.is_empty())
            .unwrap_or(address);
        if *count >= MAX_ITEMS {
            out.skip(
                shown,
                tr!(
                    "więcej niż {MAX_ITEMS} elementów",
                    "more than {MAX_ITEMS} items"
                ),
            );
            continue;
        }
        let Some(name) = clean_name(shown) else {
            out.skip(shown, bad_name());
            continue;
        };
        if folder && level + 1 >= MAX_LEVELS {
            out.skip(
                &name,
                tr!(
                    "folder głębiej niż {MAX_LEVELS} poziomów: pominięty z zawartością",
                    "folder deeper than {MAX_LEVELS} levels: skipped with its contents"
                ),
            );
            continue;
        }
        *count += 1;
        let here = settings(n, up, profiles, &name, out);
        let notes = model::cut(model::clean_text(property(n, "comment")), model::MAX_NOTES);
        let kind = if folder {
            ItemKind::Folder(nodes(n, here, level + 1, profiles, count, out))
        } else {
            let Some((address, port)) = crate::rdp_import::address_port(address)
                .and_then(|(a, p)| Some((model::check_address(a).ok()?, p)))
            else {
                out.skip(&name, bad_address(address));
                continue;
            };
            if let Some(profile) = here.missing {
                out.skip(
                    &name,
                    tr!(
                        "profil poświadczeń „{profile}” spoza pliku: host bez użytkownika",
                        "credentials profile “{profile}” is not in the file: host without a user"
                    ),
                );
            }
            // RDCMan's placeholders for the server's own names.
            let dom = match here.domain {
                "[server]" => address,
                "[display]" => name.as_str(),
                d => d,
            };
            let u = here.user;
            let user = if !u.is_empty() && !dom.is_empty() && !u.contains(['\\', '@']) {
                clean_user(&format!("{dom}\\{u}"))
            } else {
                clean_user(u)
            };
            let user = user.unwrap_or_else(|why| {
                out.skip(&name, why);
                None
            });
            ItemKind::Host(Box::new(Host {
                address: address.to_string(),
                protocol: Some(Protocol::Rdp),
                port: port
                    .or(here.port)
                    .filter(|p| *p != Protocol::Rdp.default_port()),
                user,
                ..Host::default()
            }))
        };
        items.push(Item { name, notes, kind });
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    const RDG: &[u8] = include_bytes!("fixtures/rdcman.rdg");

    fn find<'a>(items: &'a [Item], name: &str) -> Option<&'a Item> {
        items.iter().find_map(|i| match &i.kind {
            _ if i.name == name => Some(i),
            ItemKind::Folder(c) => find(c, name),
            ItemKind::Host(_) => None,
        })
    }

    fn host<'a>(p: &'a Parsed, name: &str) -> &'a Host {
        match &find(&p.items, name).unwrap().kind {
            ItemKind::Host(h) => h,
            ItemKind::Folder(_) => panic!("folder"),
        }
    }

    #[test]
    fn folders_and_inherited_settings_come_without_secrets() {
        let p = parse(RDG).unwrap();
        assert_eq!(p.passwords, Passwords::Unsupported);
        let top: Vec<_> = p.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(top, ["root.corp", "Biuro", "stary"]);
        let of = |n: &str| {
            let h = host(&p, n);
            assert!(h.password.is_none() && h.protocol == Some(Protocol::Rdp));
            (h.address.as_str(), h.port, h.user.as_deref())
        };
        assert_eq!(of("root.corp"), ("root.corp", None, Some("CORP\\admin")));
        assert_eq!(of("web"), ("web.corp", Some(3390), Some("CORP\\admin")));
        assert_eq!(of("db"), ("db.corp", Some(3391), Some("FIRMA\\serwis")));
        assert_eq!(of("obcy"), ("obcy.corp", Some(3390), None));
        assert_eq!(of("old"), ("old.lab", None, Some("root@lab")));
        assert_eq!(find(&p.items, "web").unwrap().notes, "pietro 2");
        let why: Vec<_> = p
            .skipped
            .iter()
            .map(|s| format!("{}: {}", s.name, s.why))
            .collect();
        for part in ["program startowy", "brama", "Glob", "zly:", "sprytna"] {
            assert!(why.iter().any(|w| w.contains(part)), "{part}: {why:?}");
        }
    }

    #[test]
    fn old_layouts_and_placeholders_are_understood() {
        let p = parse(
            br#"<RDCMan><file><group><properties><name>g</name>
            <logonCredentials inherit="None"><userName>jan</userName><domain>[server]</domain>
            <password /></logonCredentials>
            <connectionSettings inherit="None"><port>3400</port></connectionSettings>
            </properties><server><name>srv1</name></server></group></file></RDCMan>"#,
        )
        .unwrap();
        assert_eq!(p.passwords, Passwords::None);
        let h = host(&p, "srv1");
        assert_eq!((h.port, h.user.as_deref()), (Some(3400), Some("srv1\\jan")));
    }

    #[test]
    fn hostile_files_are_refused_or_trimmed() {
        let dtd = br#"<!DOCTYPE x [<!ENTITY a "aaaa">]><RDCMan><file/></RDCMan>"#;
        assert!(parse(dtd).is_err(), "no DTD, no entity expansion");
        assert!(parse(b"<html/>").is_err());
        assert!(parse(b"<RDCMan/>").is_err());
        let wrap = |body: String| format!("<RDCMan><file>{body}</file></RDCMan>");
        // Deep enough to overflow a recursive walk without a limit.
        let deep = wrap(format!(
            "{}{}",
            "<group><name>g</name>".repeat(50_000),
            "</group>".repeat(50_000)
        ));
        let p = parse(deep.as_bytes()).unwrap();
        assert!(p.skipped.iter().any(|s| s.why.contains("głębiej")));
        let many = wrap(format!(
            "<logonCredentials><userName>{}</userName></logonCredentials>{}",
            "u".repeat(2000),
            "<server><name>a</name></server>".repeat(MAX_ITEMS + 10)
        ));
        let p = parse(many.as_bytes()).unwrap();
        assert_eq!(p.items.len(), MAX_ITEMS);
        assert!(matches!(&p.items[0].kind, ItemKind::Host(h) if h.user.is_none()));
    }
}
